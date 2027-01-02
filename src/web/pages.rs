//! Server-rendered page handlers and their presentation models.
use super::{
    AppError, LeaseForm, MANUAL_PARTIAL_RECEIPT, Result,
    availability::{OccupiedPeriod, Window, free_windows},
    bank_credits, bounded_text, check_due, compliance, corrections, delivery, document_review,
    dues::{Due, RentSummary, summarize_dues},
    forms, lease_terms,
    navigation::{self, Browse, paginate_documents, paginate_rents, rent_query},
    properties::{Property, STALE_PROPERTY},
    schedule,
    settings::{Profile, STALE_PROFILE},
    termination, valid_charge_type,
};
use crate::ledger::postgres::{partial_refund_history_sql, partial_refund_prefix_sql};
use askama::Template;
use axum::{
    extract::{OriginalUri, Path, Query, State},
    response::Html,
};
use chrono::{Datelike, NaiveDate};
use serde::Deserialize;
use sqlx::{FromRow, PgPool};

#[derive(Default, FromRow)]
pub(super) struct Lease {
    pub(super) qualifying_share: String,
    pub(super) advance_months: String,
    pub(super) signed_on: String,
    pub(super) energy_class: String,

    pub(super) id: i64,
    pub(super) tenant_name: String,
    pub(super) tenant_email: String,
    pub(super) tenant_postal_address: String,
    pub(super) kind: String,
    pub(super) start_on: String,
    pub(super) end_on: String,
    pub(super) departure_on: String,
    pub(super) keys_returned_on: String,
    pub(super) reconciliation_required: bool,
    pub(super) rent_cents: Option<i64>,
    pub(super) charges_cents: Option<i64>,
    pub(super) charge_type: String,
    pub(super) due_day: String,
    pub(super) deposit: String,
    pub(super) deposit_basis_rent_cents: Option<i64>,
    pub(super) deposit_basis_kind: Option<String>,
    pub(super) deposit_basis_advance_months: Option<i16>,
    pub(super) deposit_plan_editable: bool,
    pub(super) status: String,
    pub(super) lease_version: String,
    pub(super) terms_effective_on: String,
    pub(super) display_terms_on: String,
    pub(super) display_rent_cents: Option<i64>,
    pub(super) display_charges_cents: Option<i64>,
    pub(super) display_charge_type: String,
    pub(super) display_due_day: String,
    pub(super) financial_tracking: bool,
    pub(super) tracking_start_on: String,
    pub(super) tracking_date_editable: bool,
}

pub(super) struct TargetVerification {
    pub(super) period: String,
    pub(super) parties: String,
    pub(super) owner: String,
}

impl TargetVerification {
    pub(super) fn new(
        id: i64,
        dates: (NaiveDate, NaiveDate),
        balance: String,
        parties: (&str, &str),
        owner: (&str, &str, &str),
    ) -> Self {
        let (start, end) = dates;
        let (property, tenant) = parties;
        let (ownership, name, address) = owner;
        let nature = if ownership == "sci" {
            "SCI"
        } else {
            "En propre"
        };
        Self {
            period: format!(
                "n° {id} · {} – {} · solde avant affectation : {balance}",
                start.format("%d/%m/%Y"),
                end.format("%d/%m/%Y")
            ),
            parties: format!("Bien : {property} · Locataire : {tenant}"),
            owner: format!("Bailleur de l’échéance : {nature} · {name} · {address}"),
        }
    }
}

#[derive(Clone, FromRow)]
pub(super) struct Payment {
    pub(super) payment_id: i64,
    pub(super) revision: i64,
    pub(super) due_id: i64,
    pub(super) label: String,
    pub(super) tenant_name: String,
    pub(super) period_start: NaiveDate,
    pub(super) received_on: NaiveDate,
    pub(super) external_reference: String,
    pub(super) amount_cents: i64,
    pub(super) receipt_eligible: bool,
    pub(super) receipt_refund_prefix: bool,
    pub(super) receipt_issued: bool,
    pub(super) final_receipt_issued: bool,
    pub(super) reconciliation_required: bool,
    pub(super) delivery_tracked: bool,
    pub(super) delivery_revision: String,
    pub(super) consent: bool,
    pub(super) delivered: String,
    pub(super) channel: String,
}
impl Payment {
    pub(super) fn needs_manual_receipt(&self) -> bool {
        self.receipt_refund_prefix
            && self.receipt_eligible
            && !self.receipt_issued
            && !self.final_receipt_issued
            && !self.reconciliation_required
    }

    fn manual_receipt_note(&self) -> &'static str {
        MANUAL_PARTIAL_RECEIPT
    }

    pub(super) fn needs_delivery(&self) -> bool {
        !self.reconciliation_required
            && self.receipt_issued
            && self.delivery_tracked
            && self.delivered.is_empty()
            && !self.final_receipt_issued
    }
}
#[derive(FromRow)]
pub(super) struct Pending {
    pub(super) lease_id: i64,
    pub(super) label: String,
    pub(super) tenant_name: String,
    pub(super) period_start: NaiveDate,
    pub(super) period_end: NaiveDate,
    pub(super) rent_cents: i64,
    pub(super) charges_cents: i64,
    pub(super) due_on: NaiveDate,
    pub(super) charge_type: Option<String>,
    pub(super) partial_terms_known: bool,
    pub(super) rebuilt: bool,
    pub(super) lease_version: String,
    pub(super) lease_start: NaiveDate,
    pub(super) lease_end: Option<NaiveDate>,
}
pub(super) struct PartialProposal<'a> {
    pub(super) rent: i64,
    pub(super) charges: i64,
    pub(super) due_on: NaiveDate,
    pub(super) charge_type: &'a str,
    pub(super) days: u32,
    pub(super) month_days: u32,
}
impl Pending {
    pub(super) fn proposal(&self) -> Option<PartialProposal<'_>> {
        if self.rebuilt || !self.partial_terms_known {
            return None;
        }
        let first = self.period_start.with_day(1)?;
        let last = first
            .checked_add_months(chrono::Months::new(1))?
            .pred_opt()?;
        // Never propose a second prorated amount for a gap left by an existing due.
        if self.period_start != first.max(self.lease_start)
            || self.period_end != last.min(self.lease_end.unwrap_or(last))
            || self.period_end < self.period_start
        {
            return None;
        }
        let charge_type = valid_charge_type(self.charge_type.as_deref()?).ok()?;
        let days = (self.period_end - self.period_start).num_days() as u32 + 1;
        let month_days = last.day();
        let rent = termination::prorate(self.rent_cents, days, month_days);
        let charges = termination::prorate(self.charges_cents, days, month_days);
        check_due(rent, charges).ok()?;
        Some(PartialProposal {
            rent,
            charges,
            due_on: self.due_on.max(self.period_start),
            charge_type,
            days,
            month_days,
        })
    }
}
pub(super) fn month_date(value: &str) -> Option<NaiveDate> {
    if value.len() != 7 {
        return None;
    }
    NaiveDate::parse_from_str(&format!("{value}-01"), "%Y-%m-%d").ok()
}
pub(super) fn adjacent_month(date: NaiveDate, offset: i32) -> NaiveDate {
    let index = date.year() * 12 + date.month0() as i32 + offset;
    NaiveDate::from_ymd_opt(index.div_euclid(12), index.rem_euclid(12) as u32 + 1, 1)
        .unwrap_or(date)
}
impl Page {
    fn lease_input(&self) -> LeaseForm {
        if let Some((form, _, _)) = &self.lease_draft {
            return form.clone();
        }
        let edit = &self.edit;
        LeaseForm {
            id: edit.id,
            lease_version: edit.lease_version.clone(),
            archived: String::new(),
            qualifying_share: edit.qualifying_share.clone(),
            advance_months: edit.advance_months.clone(),
            signed_on: edit.signed_on.clone(),
            energy_class: edit.energy_class.clone(),
            property_id: self.property.id,
            tenant_name: edit.tenant_name.clone(),
            tenant_email: edit.tenant_email.clone(),
            tenant_postal_address: Some(edit.tenant_postal_address.clone()),
            kind: edit.kind.clone(),
            start_on: edit.start_on.clone(),
            end_on: edit.end_on.clone(),
            departure_on: edit.departure_on.clone(),
            keys_returned_on: edit.keys_returned_on.clone(),
            rent: edit
                .rent_cents
                .map(|amount| self.money(amount))
                .unwrap_or_default(),
            charges: edit
                .charges_cents
                .map(|amount| self.money(amount))
                .unwrap_or_default(),
            charge_type: edit.charge_type.clone(),
            due_day: edit.due_day.clone(),
            deposit: edit.deposit.clone(),
            deposit_basis_rent: edit
                .deposit_basis_rent_cents
                .filter(|_| !edit.deposit_plan_editable)
                .map(|amount| self.money(amount))
                .unwrap_or_default(),
            deposit_basis_kind: edit
                .deposit_basis_kind
                .clone()
                .filter(|_| !edit.deposit_plan_editable)
                .unwrap_or_default(),
            deposit_basis_advance: edit
                .deposit_basis_advance_months
                .filter(|_| !edit.deposit_plan_editable)
                .map(|months| months.to_string())
                .unwrap_or_default(),
            ..Default::default()
        }
    }

    fn lease_error(&self) -> &str {
        self.lease_draft
            .as_ref()
            .map_or("", |(_, message, _)| message.as_str())
    }

    fn has_open_lease(&self) -> bool {
        self.occupied_periods
            .iter()
            .any(|period| period.end_on.is_none())
    }

    fn lease_step(&self) -> usize {
        self.lease_draft.as_ref().map_or(0, |(_, _, step)| *step)
    }

    fn selected_window(&self, form: &LeaseForm) -> usize {
        let start = if form.start_on.is_empty() {
            Some(self.today)
        } else {
            form.start_on.parse().ok()
        };
        if let Some(index) = self
            .availability
            .iter()
            .position(|window| start.is_some_and(|date| window.contains(date)))
        {
            index + 1
        } else if self.availability.len() == 1 && form.start_on.is_empty() {
            1
        } else {
            0
        }
    }

    pub(super) fn all_actions_resolved(&self) -> bool {
        self.section.is_empty()
            && !self.properties.is_empty()
            && !self.issuer_setup_needed()
            && self.vacant == 0
            && self.unscheduled == 0
            && self.pending.is_empty()
            && self.tasks.is_empty()
            && self.partial_receipt_tasks.is_empty()
            && self.deposit_tasks.is_empty()
            && self.unmatched_credits == 0
            && !self.browse.document_reviews.iter().any(|r| r.pending())
    }

    // Inputs keep an ungrouped decimal representation, accepted by the cent parser.
    pub(super) fn money(&self, value: impl std::borrow::Borrow<i64>) -> String {
        let value = *value.borrow();
        format!(
            "{}{},{:02}",
            if value < 0 { "−" } else { "" },
            value.unsigned_abs() / 100,
            value.unsigned_abs() % 100
        )
    }
    pub(super) fn display_money(&self, value: impl std::borrow::Borrow<i64>) -> String {
        let value = *value.borrow();
        let digits = (value.unsigned_abs() / 100).to_string();
        let mut grouped = String::new();
        for (index, ch) in digits.chars().enumerate() {
            if index > 0 && (digits.len() - index).is_multiple_of(3) {
                grouped.push('\u{202f}');
            }
            grouped.push(ch);
        }
        format!(
            "{}{grouped},{:02}",
            if value < 0 { "−" } else { "" },
            value.unsigned_abs() % 100
        )
    }
    pub(super) fn nav(&self) -> &str {
        if self.property.id > 0 || matches!(self.section.as_str(), "properties" | "properties/new")
        {
            "properties"
        } else if self.section == "due" {
            "rent"
        } else {
            &self.section
        }
    }
    pub(super) fn rent_path(&self) -> String {
        if self.property.id > 0 {
            format!("/properties/{}/rent", self.property.id)
        } else {
            "/rent".into()
        }
    }
    pub(super) fn date_label(&self, value: impl AsRef<str>) -> String {
        let value = value.as_ref();
        NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .map(|date| date.format("%d/%m/%Y").to_string())
            .unwrap_or_else(|_| value.to_owned())
    }
}
#[derive(Template)]
#[template(path = "page.html")]
pub(super) struct Page {
    pub(super) section: String,
    pub(super) profile: Profile,
    pub(super) properties: Vec<Property>,
    pub(super) property: Property,
    pub(super) leases: Vec<Lease>,
    pub(super) edit: Lease,
    pub(super) lease_draft: Option<(LeaseForm, String, usize)>,
    pub(super) form_draft: forms::Draft,
    pub(super) availability: Vec<Window>,
    pub(super) occupied_periods: Vec<OccupiedPeriod>,
    pub(super) dues: Vec<Due>,
    pub(super) tasks: Vec<Due>,
    pub(super) payments: Vec<Payment>,
    pub(super) review: corrections::Review,
    pub(super) request_changes: Vec<delivery::RequestChange>,
    pub(super) partial_receipts: Vec<Payment>,
    pub(super) partial_receipt_tasks: Vec<Payment>,
    pub(super) deposit_tasks: Vec<compliance::DepositTask>,
    pub(super) unmatched_credits: i64,
    pub(super) pending: Vec<Pending>,
    pub(super) today: NaiveDate,
    pub(super) expected: i64,
    pub(super) received: i64,
    pub(super) remaining: i64,
    pub(super) occupied: usize,
    pub(super) vacant: usize,
    pub(super) property_count: usize,
    pub(super) unscheduled: i64,
    pub(super) saved: bool,
    pub(super) demo: bool,
    pub(super) month: String,
    pub(super) month_label: String,
    pub(super) month_filter: String,
    pub(super) previous_month: String,
    pub(super) next_month: String,
    pub(super) filter: String,
    pub(super) browse: Browse,
}
#[derive(Default, Deserialize)]
pub struct PageQuery {
    pub(super) edit: Option<i64>,
    pub(super) month: Option<String>,
    pub(super) filter: Option<String>,
    pub(super) saved: Option<String>,
    pub(super) property: Option<i64>,
    pub(super) search: Option<String>,
    pub(super) document_type: Option<String>,
    pub(super) delivery: Option<String>,
    pub(super) page: Option<usize>,
    pub(super) from: Option<String>,
    pub(super) pending: Option<u8>,
}
pub async fn detail(
    State(pool): State<PgPool>,
    Path(params): Path<std::collections::HashMap<String, String>>,
    Query(q): Query<PageQuery>,
) -> Result<Html<String>> {
    let id = params
        .get("id")
        .and_then(|id| id.parse().ok())
        .filter(|id: &i64| *id > 0)
        .ok_or(AppError::Missing)?;
    let section = params
        .get("section")
        .map(String::as_str)
        .unwrap_or("overview");
    if !matches!(
        section,
        "overview" | "leases" | "lease" | "rent" | "documents" | "edit"
    ) {
        return Err(AppError::Missing);
    }
    render(pool, section, Some(id), None, q).await
}
pub async fn due_detail(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    OriginalUri(uri): OriginalUri,
) -> Result<Html<String>> {
    // A due's identity is its path. Malformed optional navigation fields
    // must not prevent access to it; fall back to the direct-link context.
    let q = Query::<PageQuery>::try_from_uri(&uri)
        .map(|Query(q)| q)
        .unwrap_or_default();
    render(pool, "due", None, Some(id), q).await
}
pub async fn page(
    State(pool): State<PgPool>,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<PageQuery>,
) -> Result<Html<String>> {
    render(pool, uri.path().trim_start_matches('/'), None, None, q).await
}
async fn render(
    pool: PgPool,
    section: &str,
    id: Option<i64>,
    due_id: Option<i64>,
    q: PageQuery,
) -> Result<Html<String>> {
    render_with_draft(pool, section, id, due_id, q, None).await
}

pub(super) async fn render_with_draft(
    pool: PgPool,
    section: &str,
    id: Option<i64>,
    due_id: Option<i64>,
    q: PageQuery,
    lease_draft: Option<(LeaseForm, String, usize)>,
) -> Result<Html<String>> {
    render_impl(
        pool,
        section,
        id,
        due_id,
        q,
        lease_draft,
        forms::Draft::default(),
    )
    .await
}
pub(super) async fn render_with_form_draft(
    pool: PgPool,
    section: &str,
    id: Option<i64>,
    due_id: Option<i64>,
    q: PageQuery,
    draft: forms::Draft,
) -> Result<Html<String>> {
    render_impl(pool, section, id, due_id, q, None, draft).await
}
async fn render_impl(
    pool: PgPool,
    section: &str,
    id: Option<i64>,
    due_id: Option<i64>,
    mut q: PageQuery,
    lease_draft: Option<(LeaseForm, String, usize)>,
    mut form_draft: forms::Draft,
) -> Result<Html<String>> {
    let rent_return = if section == "due" {
        let context = navigation::RentReturn::from_query(&q);
        let saved = q.saved.take();
        // Navigation fields are irrelevant to the due itself. A malformed
        // context must not prevent opening a valid due or recovering its form.
        q = context
            .as_ref()
            .map_or_else(PageQuery::default, navigation::RentReturn::page_query);
        q.saved = saved;
        context
    } else {
        None
    };
    let (today, demo): (NaiveDate, bool) =
        sqlx::query_as("SELECT current_date,current_database()='portfolio_demo'")
            .fetch_one(&pool)
            .await?;
    let month_filter = q.month.unwrap_or_else(|| {
        if section == "rent" && id.is_none() && !form_draft.active() {
            today.format("%Y-%m").to_string()
        } else {
            String::new()
        }
    });
    let month_start = if month_filter.is_empty() {
        today.with_day(1).unwrap_or(today)
    } else {
        month_date(&month_filter).ok_or(AppError::Invalid("Choisissez un mois valide."))?
    };
    let filter = q.filter.unwrap_or_else(|| "all".into());
    let selected_property = q.property.unwrap_or(0).max(0);
    let scope = id.or(
        (selected_property > 0 && matches!(section, "rent" | "documents"))
            .then_some(selected_property),
    );
    let search = bounded_text(q.search.as_deref().unwrap_or_default(), 200)?.to_string();
    let document_type = match q.document_type.as_deref() {
        Some("receipt") => "receipt",
        Some("quittance") => "quittance",
        _ => "all",
    }
    .to_owned();
    let page_number = q.page.unwrap_or(1);
    let profile = sqlx::query_as::<_, Profile>("SELECT *,xmin::text profile_version FROM landlord")
        .fetch_optional(&pool)
        .await?
        .unwrap_or_default();
    let mut properties = if id.is_none()
        && !matches!(section, "" | "properties" | "rent" | "documents")
    {
        vec![]
    } else {
        sqlx::query_as::<_, Property>(
            concat!("SELECT p.id,p.xmin::text property_version,p.label,p.address,p.kind,coalesce(p.surface::text,'') surface,
             coalesce(p.rooms::text,'') rooms,p.ownership,p.landlord_name,p.landlord_address,p.use_profile,
             active.id IS NOT NULL occupied,coalesce(active.tenant_name,'') tenant_name,
             coalesce(active.rent_cents+active.charges_cents,0)::bigint current_amount
             FROM properties p LEFT JOIN LATERAL (
               SELECT l.id,l.tenant_name,effective.rent_cents,effective.charges_cents
                FROM leases l", lease_terms::effective_terms_join!(), "
                WHERE l.property_id=p.id AND current_date BETWEEN l.start_on AND coalesce(l.end_on,current_date)
                ORDER BY l.start_on DESC,l.id DESC LIMIT 1
             ) active ON true WHERE $1::bigint IS NULL OR p.id=$1 ORDER BY p.label"),
        )
        .bind(id)
        .fetch_all(&pool)
        .await?
    };
    let property = if id.is_some() {
        properties.pop().ok_or(AppError::Missing)?
    } else {
        Property::default()
    };
    if id.is_none() && scope.is_some_and(|key| !properties.iter().any(|p| p.id == key)) {
        return Err(AppError::Missing);
    }
    // Recovery may load a newer row than the POST observed (including a
    // validation failure concurrent with an edit). Never attach the fresh
    // revision to stale editable values.
    if section == "settings" {
        form_draft.discard_if_stale(
            "settings",
            0,
            "profile_version",
            profile.observed_version(),
            STALE_PROFILE,
        );
    } else if section == "edit" {
        form_draft.discard_if_stale(
            "property",
            property.id,
            "property_version",
            &property.property_version,
            STALE_PROPERTY,
        );
    }
    let property_count = properties.len();
    let vacant = properties.iter().filter(|p| !p.occupied).count();
    let occupied = property_count - vacant;
    if section == "properties" {
        properties.retain(|p| match filter.as_str() {
            "occupied" => p.occupied,
            "vacant" => !p.occupied,
            _ => true,
        });
    }
    let mut leases = vec![];
    let mut edit = Lease::default();
    if matches!(section, "overview" | "leases" | "lease") {
        leases = sqlx::query_as::<_, Lease>(
            concat!("SELECT l.id,CASE WHEN l.qualifying_share THEN 'yes' ELSE '' END qualifying_share,
             coalesce(l.advance_months::text,'') advance_months,coalesce(l.signed_on::text,'') signed_on,
             coalesce(l.energy_class,'') energy_class,l.tenant_name,coalesce(l.tenant_email,'') tenant_email,l.tenant_postal_address,coalesce(l.kind,'') kind,
             l.start_on::text,coalesce(l.end_on::text,'') end_on,
             coalesce(l.departure_on::text,'') departure_on,coalesce(l.keys_returned_on::text,'') keys_returned_on,
             EXISTS(SELECT FROM rent_dues d WHERE d.lease_id=l.id AND d.reconciliation_required AND d.reconciliation_resolved_on IS NULL) reconciliation_required,
             l.rent_cents,l.charges_cents,
             coalesce(l.charge_type,'') charge_type,coalesce(l.due_day::text,'') due_day,
             l.deposit_basis_rent_cents,l.deposit_basis_kind,l.deposit_basis_advance_months,
             (l.deposit_basis_provisional AND l.start_on>current_date) AS deposit_plan_editable,
             coalesce(replace((l.deposit_cents/100.0)::numeric(15,2)::text,'.',','),'') deposit,
             CASE WHEN l.start_on>current_date THEN 'À venir' WHEN l.end_on<current_date THEN 'Terminé'
             ELSE 'En cours' END status,l.financial_tracking,
             coalesce(greatest(l.start_on,l.tracking_start_on)::text,'') tracking_start_on,
             (l.financial_tracking AND l.start_on>current_date AND coalesce(l.tracking_start_on=l.start_on,false)
               AND ", no_tracking_evidence!(), ") tracking_date_editable,
             l.xmin::text lease_version,coalesce((SELECT max(valid_until)::text FROM lease_term_history history WHERE history.lease_id=l.id),'') terms_effective_on,
             reference.day::text display_terms_on,effective.rent_cents display_rent_cents,effective.charges_cents display_charges_cents,
             coalesce(effective.charge_type,'') display_charge_type,coalesce(effective.due_day::text,'') display_due_day
             FROM leases l", lease_terms::effective_terms_join!(), " WHERE l.property_id=$1 ORDER BY l.start_on DESC"),
        )
        .bind(id)
        .fetch_all(&pool)
        .await?;
        if let Some(key) = q.edit
            && section == "lease"
        {
            edit = leases.remove(
                leases
                    .iter()
                    .position(|l| l.id == key)
                    .ok_or(AppError::Missing)?,
            );
        }
    }
    let occupied_periods =
        if section == "lease" {
            sqlx::query_as::<_, OccupiedPeriod>(
            "SELECT start_on,end_on FROM leases WHERE property_id=$1 AND id<>$2 ORDER BY start_on",
        ).bind(id).bind(edit.id).fetch_all(&pool).await?
        } else {
            vec![]
        };
    let availability = free_windows(&occupied_periods);
    let mut dues = vec![];
    let mut pending = vec![];
    let mut unscheduled = 0;
    if matches!(section, "" | "rent") {
        if !form_draft.active() {
            schedule(&pool).await?;
        }
        pending = sqlx::query_as(concat!(
            "SELECT m.*,p.label,m.scheduled_charge_type AS charge_type,l.partial_terms_known,", retired_overlap!(), " AS rebuilt,l.xmin::text AS lease_version,l.start_on AS lease_start,l.end_on AS lease_end
             FROM pending_periods m JOIN properties p ON p.id=m.property_id JOIN leases l ON l.id=m.lease_id
             WHERE (m.partial OR ", retired_overlap!(), ") AND ($1::bigint IS NULL OR p.id=$1)
             ORDER BY m.period_start,p.label"
        ))
        .bind(id)
        .fetch_all(&pool)
        .await?;
        unscheduled = sqlx::query_scalar(
            "SELECT count(*) FROM leases WHERE financial_tracking AND due_day IS NULL AND ($1::bigint IS NULL OR property_id=$1)"
        ).bind(id).fetch_one(&pool).await?;
    }
    // Capture the due/credit review token before loading its financial rows.
    // A concurrent correction after this read invalidates the issuance token.
    let review = corrections::review(&pool, due_id).await?;
    if matches!(section, "" | "rent" | "documents" | "due") {
        dues = sqlx::query_as::<_, Due>(
            "SELECT ledger.*,coalesce(requested_on::text,'') requested,
             state.request_revision,state.consent,coalesce(delivered_on::text,'') delivered,
             coalesce(channel,'') channel, state.delivery_tracked FROM rent_ledger ledger JOIN receipt_request_state state ON state.due_id=ledger.id WHERE ($1::bigint IS NULL OR property_id=$1)
             AND (NOT $2 OR issued) AND ($3::bigint IS NULL OR id=$3) ORDER BY period_start DESC,id",
        )
        .bind(scope)
        .bind(section == "documents")
        .bind(due_id)
        .fetch_all(&pool)
        .await?;
    }
    let request_changes = if due_id.is_some() {
        delivery::request_changes(&pool, due_id, None).await?
    } else {
        vec![]
    };
    let payments = if let Some(key) = due_id {
        if dues.is_empty() {
            return Err(AppError::Missing);
        }
        sqlx::query_as::<_, Payment>(
            concat!("SELECT ledger.*,", partial_refund_prefix_sql!(), ",delivery.payment_id IS NOT NULL AS delivery_tracked,",
             delivery::partial_delivery_revision_sql!(), " AS delivery_revision,
             coalesce(delivery.email_agreed,false) consent,coalesce(delivery.delivered_on::text,'') delivered,
             coalesce(delivery.channel,'') channel FROM ", partial_refund_history_sql!(), "
             LEFT JOIN payment_receipt_deliveries delivery USING(payment_id) WHERE due_id=$1 ORDER BY received_on,ledger.payment_id"),
        )
        .bind(key)
        .fetch_all(&pool)
        .await?
    } else {
        vec![]
    };
    let mut partial_receipts = if section == "documents" {
        sqlx::query_as::<_, Payment>(
            concat!("SELECT ledger.*,false AS receipt_refund_prefix,delivery.payment_id IS NOT NULL AS delivery_tracked,",
             delivery::partial_delivery_revision_sql!(), " AS delivery_revision,
             coalesce(delivery.email_agreed,false) consent,coalesce(delivery.delivered_on::text,'') delivered,
             coalesce(delivery.channel,'') channel FROM payment_receipt_ledger ledger
             LEFT JOIN payment_receipt_deliveries delivery USING(payment_id) WHERE receipt_issued
             AND ($1::bigint IS NULL OR property_id=$1) ORDER BY received_on DESC,ledger.payment_id DESC"),
        )
        .bind(scope)
        .fetch_all(&pool)
        .await?
    } else {
        vec![]
    };
    let mut partial_receipt_tasks = if section.is_empty() {
        sqlx::query_as::<_, Payment>(
            concat!("SELECT ledger.*,", partial_refund_prefix_sql!(), ",delivery.payment_id IS NOT NULL AS delivery_tracked,",
             delivery::partial_delivery_revision_sql!(), " AS delivery_revision,
             coalesce(delivery.email_agreed,false) consent,coalesce(delivery.delivered_on::text,'') delivered,
             coalesce(delivery.channel,'') channel FROM ", partial_refund_history_sql!(), "
             LEFT JOIN payment_receipt_deliveries delivery USING(payment_id) WHERE NOT ledger.reconciliation_required AND NOT final_receipt_issued AND (
             (receipt_eligible AND NOT receipt_issued) OR
             (receipt_issued AND delivery.payment_id IS NOT NULL AND delivery.delivered_on IS NULL)) ORDER BY received_on,ledger.payment_id"),
        )
        .fetch_all(&pool)
        .await?
    } else {
        vec![]
    };
    let unmatched_credits = if section.is_empty() {
        bank_credits::pending_count(&pool).await?
    } else {
        0
    };
    let deposit_tasks = if section.is_empty() {
        compliance::deposit_tasks(&pool).await?
    } else {
        vec![]
    };
    let RentSummary {
        mut tasks,
        expected,
        received,
        remaining,
    } = summarize_dues(
        &mut dues,
        section,
        month_start,
        !month_filter.is_empty(),
        &filter,
        &today,
    );
    let identity_pending = if matches!(section, "" | "rent") {
        sqlx::query_scalar(
            "SELECT id FROM rent_dues WHERE NOT identity_confirmed AND cancelled_at IS NULL",
        )
        .fetch_all(&pool)
        .await?
        .into_iter()
        .collect()
    } else {
        Default::default()
    };
    let document_reviews = if matches!(section, "" | "rent" | "documents" | "due") {
        document_review::states(&pool).await?
    } else {
        vec![]
    };
    let delivery = navigation::DELIVERY_FILTERS
        .iter()
        .find(|(key, _)| Some(*key) == q.delivery.as_deref())
        .map_or("all", |(key, _)| *key);
    if section == "documents" {
        navigation::filter_deliveries(
            &mut dues,
            &mut partial_receipts,
            delivery,
            &document_reviews,
        );
    }
    let pagination = match section {
        "rent" => paginate_rents(&mut dues, page_number),
        "documents" => paginate_documents(
            &mut dues,
            &mut partial_receipts,
            (!month_filter.is_empty()).then_some(month_start),
            &document_type,
            &search,
            page_number,
        ),
        _ => Default::default(),
    };
    let rent_return = rent_return.map(|context| context.with_due_property(dues[0].property_id));
    let back_url = if section == "due" {
        rent_return.as_ref().map_or_else(
            || {
                format!(
                    "/rent?{}",
                    rent_query(
                        &dues[0].period_start.format("%Y-%m").to_string(),
                        "all",
                        0,
                        1
                    )
                )
            },
            navigation::RentReturn::list_url,
        )
    } else {
        String::new()
    };
    // A rectification has its own action; the original is not a new delivery task.
    tasks.retain(|d| {
        !d.issued
            || d.reconciliation_required
            || !document_reviews
                .iter()
                .any(|r| !r.partial && r.id == d.id && !r.rectification.is_empty())
    });
    partial_receipt_tasks.retain(|p| {
        !document_reviews
            .iter()
            .any(|r| r.partial && r.id == p.payment_id && !r.rectification.is_empty())
    });
    let browse = Browse {
        property_id: if id.is_some() { 0 } else { selected_property },
        search,
        document_type,
        delivery,
        pagination,
        identity_pending,
        back_url,
        rent_return,
        show_pending: q.pending == Some(1) || pending.len() <= 2 || form_draft.active(),
        document_reviews,
    };
    let months = [
        "Janvier",
        "Février",
        "Mars",
        "Avril",
        "Mai",
        "Juin",
        "Juillet",
        "Août",
        "Septembre",
        "Octobre",
        "Novembre",
        "Décembre",
    ];
    Ok(Html(
        Page {
            section: section.into(),
            profile,
            properties,
            property,
            leases,
            edit,
            lease_draft,
            form_draft,
            availability,
            occupied_periods,
            dues,
            tasks,
            payments,
            review,
            request_changes,
            partial_receipts,
            partial_receipt_tasks,
            deposit_tasks,
            unmatched_credits,
            pending,
            today,
            expected,
            received,
            remaining,
            occupied,
            vacant,
            property_count,
            unscheduled,
            saved: if section == "due" {
                q.saved.as_deref() == Some("partial")
            } else {
                q.saved.is_some()
            },
            demo,
            month: month_start.format("%Y-%m").to_string(),
            month_label: format!(
                "{} {}",
                months[month_start.month0() as usize],
                month_start.year()
            ),
            month_filter,
            previous_month: adjacent_month(month_start, -1).format("%Y-%m").to_string(),
            next_month: adjacent_month(month_start, 1).format("%Y-%m").to_string(),
            filter,
            browse,
        }
        .render()?,
    ))
}
