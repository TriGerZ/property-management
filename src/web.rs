use askama::Template;
use axum::{
    Form,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use chrono::{Datelike, NaiveDate};
use property_management::rent::RentDue;
use serde::Deserialize;
use sqlx::{FromRow, PgPool};

use crate::receipt;

mod corrections;
pub use corrections::{confirm_identity, correct_payment};
pub mod audit_history;
mod availability;
pub mod bank_credits;
pub mod compliance;
pub mod delivery;
pub mod document_review;
pub mod due_amendments;
mod dues;
mod forms;
mod http;
mod lease_terms;
mod navigation;
pub use forms::recover_forms;
mod termination;
mod validation;

use availability::{OccupiedPeriod, Window, free_windows};
use dues::{Due, RentSummary, summarize_dues};
pub use http::{AppError, local_only};
use http::{Result, pdf_download};
use navigation::{Browse, paginate_documents, paginate_rents, rent_query};
use validation::{
    bounded_text, cents, check_due, required, valid_charge_type, valid_rooms, valid_surface,
};

pub async fn style() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../static/style.css"),
    )
}
pub async fn identity_mark() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/svg+xml")],
        include_str!("../static/identity-mark.svg"),
    )
}
pub async fn ready(State(pool): State<PgPool>) -> StatusCode {
    if sqlx::query_scalar::<_, bool>("SELECT current_setting('TimeZone') = 'Europe/Paris'")
        .fetch_one(&pool)
        .await
        .unwrap_or(false)
    {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

pub async fn script() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../static/app.js"),
    )
}
const STALE_PROFILE: &str = "Les paramètres du bailleur ont changé ou le formulaire n’est plus valide. Les coordonnées enregistrées sont affichées. Vérifiez-les puis refaites vos modifications.";
const STALE_PROPERTY: &str = "Ce bien a changé ou le formulaire n’est plus valide. Les informations enregistrées sont affichées. Vérifiez-les puis refaites vos modifications.";

fn valid_row_version(version: &str) -> bool {
    version
        .parse::<u32>()
        .is_ok_and(|value| value > 0 && value.to_string() == version)
}

#[derive(Default, FromRow, Deserialize)]
pub struct Profile {
    #[serde(default)]
    profile_version: String,
    name: String,
    address: String,
    email: String,
    phone: String,
    #[serde(default)]
    receipt_city: String,
}
impl Profile {
    fn observed_version(&self) -> &str {
        if self.profile_version.is_empty() {
            "new"
        } else {
            &self.profile_version
        }
    }

    fn receipt_city_missing(&self) -> bool {
        self.receipt_city.trim().is_empty()
    }
}
pub async fn settings(State(pool): State<PgPool>, Form(f): Form<Profile>) -> Result<Redirect> {
    let name = required(&f.name)?;
    let address = bounded_text(&f.address, 200)?;
    let email = bounded_text(&f.email, 254)?;
    let phone = bounded_text(&f.phone, 200)?;
    let receipt_city = bounded_text(&f.receipt_city, 100)?;
    // The singleton unique key serializes initial inserts; a concurrent winner
    // must not be overwritten. For edits PostgreSQL rechecks the observed xmin
    // predicate after acquiring the existing row lock.
    let statement = if f.profile_version == "new" {
        "INSERT INTO landlord(name,address,email,phone,receipt_city) VALUES($1,$2,$3,$4,$5)
         ON CONFLICT(singleton) DO NOTHING"
    } else if valid_row_version(&f.profile_version) {
        "UPDATE landlord SET name=$1,address=$2,email=$3,phone=$4,receipt_city=$5 WHERE xmin::text=$6"
    } else {
        return Err(AppError::Invalid(STALE_PROFILE));
    };
    let query = sqlx::query(statement)
        .bind(name)
        .bind(address)
        .bind(email)
        .bind(phone)
        .bind(receipt_city);
    let query = if f.profile_version == "new" {
        query
    } else {
        query.bind(&f.profile_version)
    };
    if query.execute(&pool).await?.rows_affected() != 1 {
        return Err(AppError::Invalid(STALE_PROFILE));
    }
    Ok(Redirect::to("/settings?saved"))
}
#[derive(Default, FromRow)]
pub struct Property {
    id: i64,
    property_version: String,
    label: String,
    address: String,
    kind: String,
    surface: String,
    rooms: String,
    ownership: String,
    occupied: bool,
    landlord_name: String,
    landlord_address: String,
    use_profile: bool,
    tenant_name: String,
    current_amount: i64,
}
#[derive(Deserialize)]
pub struct PropertyForm {
    id: i64,
    #[serde(default)]
    property_version: String,
    label: String,
    address: String,
    kind: String,
    surface: String,
    rooms: String,
    ownership: String,
    use_profile: Option<bool>,
    landlord_name: Option<String>,
    landlord_address: Option<String>,
    confirm_duplicate: Option<i64>,
}

#[derive(Template)]
#[template(path = "property-confirm.html")]
struct PropertyConfirmation {
    form: PropertyForm,
    matching_id: i64,
}

fn property_url(id: i64, section: &str) -> Redirect {
    Redirect::to(&format!("/properties/{id}/{section}"))
}
pub async fn property(State(pool): State<PgPool>, Form(f): Form<PropertyForm>) -> Result<Response> {
    let label = required(&f.label)?;
    let address = required(&f.address)?;
    if f.id < 0 || !matches!(f.ownership.as_str(), "personal" | "sci") {
        return Err(AppError::Invalid("Bien ou détention invalide"));
    }
    let kind = bounded_text(&f.kind, 200)?;
    let surface = valid_surface(&f.surface)?;
    let rooms = valid_rooms(&f.rooms)?;
    let landlord_name = f
        .landlord_name
        .as_deref()
        .map(|name| bounded_text(name, 200))
        .transpose()?;
    let landlord_address = f
        .landlord_address
        .as_deref()
        .map(|address| bounded_text(address, 200))
        .transpose()?;
    if f.ownership == "sci" && f.use_profile != Some(false) {
        return Err(AppError::Invalid(
            "Sélectionnez un bailleur propre au bien et renseignez les coordonnées de la SCI.",
        ));
    }
    if f.use_profile == Some(false) {
        required(f.landlord_name.as_deref().unwrap_or_default())?;
        required(f.landlord_address.as_deref().unwrap_or_default())?;
    }
    if f.id > 0 && !valid_row_version(&f.property_version) {
        return Err(AppError::Invalid(STALE_PROPERTY));
    }
    // Serialize the duplicate check with property edits/creation. An exact
    // normalized name/address match is a warning, not a uniqueness constraint:
    // separate units may share the same street address and display name.
    // The highest matching ID is a confirmation snapshot: subsequent inserts
    // cause a fresh warning rather than letting a repeated submission create
    // another identical property. Unchanged edits need no new confirmation.
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT singleton FROM landlord FOR UPDATE")
        .execute(&mut *tx)
        .await?;
    if f.id > 0 {
        let observed = sqlx::query_scalar::<_, String>(
            "SELECT xmin::text FROM properties WHERE id=$1 FOR UPDATE",
        )
        .bind(f.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Missing)?;
        if observed != f.property_version {
            return Err(AppError::Invalid(STALE_PROPERTY));
        }
    }
    let matching_id = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM properties WHERE id<>$1 AND lower(trim(label))=lower($2)
         AND lower(trim(address))=lower($3)
         AND NOT EXISTS (SELECT 1 FROM properties existing WHERE existing.id=$1
            AND lower(trim(existing.label))=lower($2) AND lower(trim(existing.address))=lower($3))
         ORDER BY id DESC LIMIT 1",
    )
    .bind(f.id)
    .bind(label)
    .bind(address)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(matching_id) = matching_id
        && f.confirm_duplicate != Some(matching_id)
    {
        tx.rollback().await?;
        return Ok((
            StatusCode::CONFLICT,
            Html(
                PropertyConfirmation {
                    form: f,
                    matching_id,
                }
                .render()?,
            ),
        )
            .into_response());
    }
    let statement = if f.id == 0 {
        "INSERT INTO properties(label,address,kind,surface,rooms,ownership,landlord_name,use_profile,landlord_address)
         SELECT $1,$2,$3,nullif($4,'')::numeric,nullif($5,'')::integer,$6,
         CASE WHEN coalesce($8,true) THEN name ELSE $9 END,
         coalesce($8,true),coalesce($10,'') FROM landlord WHERE $7::bigint=0 RETURNING id"
    } else {
        "UPDATE properties SET label=$1,address=$2,kind=$3,surface=nullif($4,'')::numeric,
         rooms=nullif($5,'')::integer,ownership=$6,use_profile=coalesce($8,use_profile),
         landlord_name=CASE WHEN $8=false THEN $9 ELSE landlord_name END,
         landlord_address=CASE WHEN $8=false THEN $10 ELSE landlord_address END
         WHERE id=$7 RETURNING id"
    };
    let id = sqlx::query_scalar(statement)
        .bind(label)
        .bind(address)
        .bind(kind)
        .bind(surface)
        .bind(rooms)
        .bind(f.ownership)
        .bind(f.id)
        .bind(f.use_profile)
        .bind(landlord_name)
        .bind(landlord_address)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(if f.id == 0 {
            AppError::Invalid("Vérifiez le bien et les paramètres du bailleur.")
        } else {
            AppError::Missing
        })?;
    tx.commit().await?;
    Ok(property_url(id, "overview").into_response())
}

#[derive(Clone, Default, Deserialize)]
pub struct LeaseForm {
    #[serde(default)]
    archived: String,
    #[serde(default)]
    tracking_start_on: String,
    #[serde(default)]
    tracking_mode: String,
    #[serde(default)]
    tracking_date_choice: String,
    #[serde(default)]
    qualifying_share: String,
    #[serde(default)]
    advance_months: String,
    #[serde(default)]
    signed_on: String,
    #[serde(default)]
    energy_class: String,

    id: i64,
    #[serde(default)]
    lease_version: String,
    #[serde(default)]
    terms_effective_on: String,
    confirm_old_terms: Option<String>,
    property_id: i64,
    tenant_name: String,
    tenant_email: String,
    tenant_postal_address: Option<String>,
    kind: String,
    start_on: String,
    end_on: String,
    rent: String,
    charges: String,
    charge_type: String,
    due_day: String,
    deposit: String,
    #[serde(default)]
    deposit_basis_rent: String,
    #[serde(default)]
    deposit_basis_kind: String,
    #[serde(default)]
    deposit_basis_advance: String,
    #[serde(default)]
    correct_deposit_basis: Option<String>,
    #[serde(default)]
    deposit_basis_correction_reason: String,
    #[serde(default)]
    departure_on: String,
    #[serde(default)]
    keys_returned_on: String,
    confirm_reconciliation: Option<bool>,
    return_to_wizard: Option<bool>,
    retire_unpaid: Option<bool>,
    exit_key: Option<String>,
    final_rent: Option<i64>,
    final_charges: Option<i64>,
    final_deadline: Option<NaiveDate>,
    #[serde(skip)]
    exit_review: Option<Box<termination::Review>>,
}
impl LeaseForm {
    fn postal_address(&self) -> &str {
        self.tenant_postal_address.as_deref().unwrap_or_default()
    }
}
// A historical contract and its financial coverage are distinct. A date
// explicitly selected by the operator is the first day for which dues may
// be created; it is not evidence that preceding periods were paid.
fn new_tracking(
    archived: bool,
    mode: &str,
    value: &str,
    start: NaiveDate,
    end: Option<NaiveDate>,
    today: NaiveDate,
) -> Result<(bool, Option<NaiveDate>)> {
    match (mode, value.is_empty()) {
        ("", true) if archived => return Ok((false, None)),
        ("", true) if start >= today.with_day(1).unwrap() => return Ok((true, Some(start))),
        ("start", true) => return Ok((true, None)),
        ("", false) | ("date", false) => {}
        _ => {
            return Err(AppError::Invalid(
                "Choisissez le suivi depuis le début du bail ou renseignez une date de suivi.",
            ));
        }
    }
    let day = value
        .parse::<NaiveDate>()
        .ok()
        .filter(|day| *day >= start && end.is_none_or(|last| *day <= last))
        .ok_or(AppError::Invalid(
            "Le début du suivi financier doit se situer dans la période du bail.",
        ))?;
    Ok((true, Some(day)))
}

// Only a not-yet-started lease with an original fixed cutoff can be
// reconfirmed without inventing rent for historical days. Old default and
// explicit-date entries have identical stored facts, so never guess intent.
fn tracking_date_candidate(
    tracked: bool,
    old_start: NaiveDate,
    cutoff: Option<NaiveDate>,
    start: NaiveDate,
    today: NaiveDate,
) -> bool {
    tracked && old_start > today && cutoff == Some(old_start) && start >= today && start < old_start
}

fn tracking_date_change(
    eligible: bool,
    choice: &str,
    start: NaiveDate,
) -> Result<Option<NaiveDate>> {
    match (eligible, choice) {
        (true, "align") => Ok(Some(start)),
        (true, "keep") | (false, "") => Ok(None),
        (true, "") => Err(AppError::Invalid(
            "Le nouveau début du bail précède le début du suivi financier. Choisissez de suivre les loyers dès le nouveau début ou de conserver la date de suivi enregistrée.",
        )),
        _ => Err(AppError::Invalid(
            "Ce choix de suivi financier n’est plus disponible. Rechargez la fiche du bail.",
        )),
    }
}

// Read all revisions, not just the current review. Cleared or retired facts
// still exclude this narrow pre-start exception. Nonfinancial review answers
// alone are not evidence of a movement. Use the same predicate in the UI and
// after acquiring the lease lock (fresh statement, not a pre-lock snapshot).
macro_rules! no_tracking_evidence {
    () => {
        "NOT EXISTS(SELECT FROM rent_dues d WHERE d.lease_id=l.id)
         AND NOT EXISTS(SELECT FROM lease_term_history h WHERE h.lease_id=l.id)
         AND NOT EXISTS(SELECT FROM lease_deposit_basis_changes c WHERE c.lease_id=l.id)
         AND NOT EXISTS(SELECT FROM lease_reviews r CROSS JOIN LATERAL jsonb_each_text(r.facts) f
            WHERE r.lease_id=l.id AND f.key IN ('paid','actual','statement','received','deductions',
                'deposit_state','deposit_keys','deposit_returned_on','deposit_returned_amount',
                'deposit_reference','deposit_correction_reason') AND coalesce(f.value,'')<>'')"
    };
}

#[derive(Clone, Copy, Debug)]
enum LeaseStep {
    Tenants = 0,
    Dates = 1,
    Financial = 2,
}

enum LeaseSaveOutcome {
    Saved,
    ConfirmPeriods,
    Overlap(OccupiedPeriod),
}

#[derive(Debug)]
enum LeaseSaveError {
    Validation(AppError, LeaseStep),
    Other(AppError),
    Review(Box<termination::Review>),
}
impl From<AppError> for LeaseSaveError {
    fn from(error: AppError) -> Self {
        Self::Other(error)
    }
}
impl From<sqlx::Error> for LeaseSaveError {
    fn from(error: sqlx::Error) -> Self {
        Self::Other(error.into())
    }
}
fn at_step<T>(result: Result<T>, step: LeaseStep) -> std::result::Result<T, LeaseSaveError> {
    result.map_err(|error| LeaseSaveError::Validation(error, step))
}

pub async fn lease(State(pool): State<PgPool>, Form(mut f): Form<LeaseForm>) -> Result<Response> {
    let mut status = StatusCode::BAD_REQUEST;
    let (message, step) = if f.return_to_wizard == Some(true) {
        status = StatusCode::OK;
        f.exit_key = None;
        f.retire_unpaid = None;
        f.confirm_reconciliation = None;
        (String::new(), LeaseStep::Dates)
    } else {
        match save_lease(&pool, &f).await {
            Ok(LeaseSaveOutcome::Saved) => {
                return Ok(property_url(f.property_id, "leases").into_response());
            }
            Ok(LeaseSaveOutcome::ConfirmPeriods) => {
                return Ok(property_url(f.property_id, "rent?pending=1#pending").into_response());
            }
            Ok(LeaseSaveOutcome::Overlap(period)) => (
                format!(
                    "Impossible d’enregistrer ce bail : une location occupe déjà la période {}. Choisissez une période disponible ou renseignez la fin du bail précédent si le locataire est parti.",
                    period.label()
                ),
                LeaseStep::Dates,
            ),
            Err(LeaseSaveError::Review(review)) => {
                if !review.blocked && f.exit_key.is_none() {
                    status = StatusCode::OK;
                }
                f.exit_review = Some(review);
                (String::new(), LeaseStep::Dates)
            }
            Err(LeaseSaveError::Validation(AppError::Invalid(message), step))
                if f.property_id > 0 && f.id >= 0 =>
            {
                (message.to_owned(), step)
            }
            Err(LeaseSaveError::Validation(error, _) | LeaseSaveError::Other(error)) => {
                return Err(error);
            }
        }
    };
    let id = f.property_id;
    let q = PageQuery {
        edit: (f.id > 0).then_some(f.id),
        ..PageQuery::default()
    };
    let html = render_with_draft(
        pool,
        "lease",
        Some(id),
        None,
        q,
        Some((f, message, step as usize)),
    )
    .await?;
    Ok((status, html).into_response())
}

fn validate_reconciled_dates(
    dates: (Option<NaiveDate>, Option<NaiveDate>, Option<NaiveDate>),
    departure: Option<NaiveDate>,
    keys_returned: Option<NaiveDate>,
) -> std::result::Result<(), LeaseSaveError> {
    if let (prior_departure, prior_keys, Some(resolved)) = dates
        && (prior_departure.is_some_and(|date| Some(date) != departure)
            || prior_keys.is_some_and(|date| Some(date) != keys_returned)
            || departure.is_some_and(|date| date > resolved)
            || keys_returned.is_some_and(|date| date > resolved))
    {
        return Err(LeaseSaveError::Validation(
            AppError::Invalid(
                "La régularisation est enregistrée. Les dates connues ne peuvent plus être modifiées ; une date manquante doit précéder ou coïncider avec la régularisation.",
            ),
            LeaseStep::Dates,
        ));
    }
    Ok(())
}

fn validate_financial_tracking(
    tracked: bool,
    rent: Option<i64>,
    charges: Option<i64>,
    deposit: Option<i64>,
    charge_type: Option<&str>,
    due_day: Option<i32>,
) -> std::result::Result<(), LeaseSaveError> {
    if tracked
        && (rent.is_none()
            || charges.is_none()
            || deposit.is_none()
            || charge_type.is_none()
            || due_day.is_none())
    {
        return Err(LeaseSaveError::Validation(
            AppError::Invalid(
                "Les conditions financières doivent être renseignées pour un bail suivi.",
            ),
            LeaseStep::Financial,
        ));
    }
    Ok(())
}

// A gap overlapping retired evidence requires manual confirmation even if
// it spans a full month. Keep this compile-time SQL fragment identical in
// the scheduler, list and confirmation handler; all inputs remain bound.
macro_rules! retired_overlap {
    () => {
        "EXISTS(SELECT FROM rent_dues old WHERE old.lease_id=m.lease_id
         AND old.cancelled_at IS NOT NULL AND old.period_start<=m.period_end AND old.period_end>=m.period_start)"
    };
}

async fn save_lease(
    pool: &PgPool,
    f: &LeaseForm,
) -> std::result::Result<LeaseSaveOutcome, LeaseSaveError> {
    let amount = |value: &str| {
        if value.is_empty() {
            Ok(None)
        } else {
            cents(value).map(Some)
        }
    };
    let rent = at_step(amount(&f.rent), LeaseStep::Financial)?;
    let charges = at_step(amount(&f.charges), LeaseStep::Financial)?;
    if let (Some(rent), Some(charges)) = (rent, charges) {
        at_step(check_due(rent, charges), LeaseStep::Financial)?;
    }
    let deposit = at_step(amount(&f.deposit), LeaseStep::Financial)?;
    let supplied_basis = at_step(compliance::DepositBasis::from_form(f), LeaseStep::Financial)?;
    let charge_type = if f.charge_type.is_empty() {
        None
    } else {
        Some(at_step(
            valid_charge_type(&f.charge_type),
            LeaseStep::Financial,
        )?)
    };
    let due_day = if f.due_day.is_empty() {
        None
    } else {
        Some(
            f.due_day
                .parse::<i32>()
                .ok()
                .filter(|day| (1..=31).contains(day))
                .ok_or(LeaseSaveError::Validation(
                    AppError::Invalid("Jour d’échéance invalide"),
                    LeaseStep::Financial,
                ))?,
        )
    };
    let tenant_name = at_step(required(&f.tenant_name), LeaseStep::Tenants)?;
    if f.id < 0 || f.property_id <= 0 {
        return Err(AppError::Invalid("Bien ou bail invalide").into());
    }
    if !matches!(f.kind.as_str(), "empty" | "furnished" | "other") {
        return Err(LeaseSaveError::Validation(
            AppError::Invalid("Type de bail invalide"),
            LeaseStep::Dates,
        ));
    }
    let tenant_email = at_step(bounded_text(&f.tenant_email, 254), LeaseStep::Tenants)?;
    let tenant_postal_address = at_step(
        f.tenant_postal_address
            .as_deref()
            .map(|address| bounded_text(address, 200))
            .transpose(),
        LeaseStep::Tenants,
    )?;
    let start = f.start_on.parse::<NaiveDate>().map_err(|_| {
        LeaseSaveError::Validation(
            AppError::Invalid("Date de début invalide."),
            LeaseStep::Dates,
        )
    })?;
    let end = if f.end_on.is_empty() {
        None
    } else {
        Some(f.end_on.parse::<NaiveDate>().map_err(|_| {
            LeaseSaveError::Validation(AppError::Invalid("Date de fin invalide"), LeaseStep::Dates)
        })?)
    };
    if end.is_some_and(|e| e < start) {
        return Err(LeaseSaveError::Validation(
            AppError::Invalid("La fin précède le début du bail."),
            LeaseStep::Dates,
        ));
    }
    let mut tx = pool.begin().await?;
    let today: NaiveDate = sqlx::query_scalar("SELECT current_date")
        .fetch_one(&mut *tx)
        .await?;
    let departure = at_step(
        termination::actual_date(&f.departure_on, start, end, today),
        LeaseStep::Dates,
    )?;
    let keys_returned = at_step(
        termination::actual_date(&f.keys_returned_on, start, end, today),
        LeaseStep::Dates,
    )?;
    sqlx::query("SELECT id FROM properties WHERE id=$1 FOR UPDATE")
        .bind(f.property_id)
        .fetch_one(&mut *tx)
        .await?;
    let overlap: Option<OccupiedPeriod> = sqlx::query_as(
        "SELECT start_on,end_on FROM leases WHERE property_id=$1 AND id<>$2
         AND daterange(start_on,end_on,'[]') && daterange($3,$4,'[]') ORDER BY start_on LIMIT 1",
    )
    .bind(f.property_id)
    .bind(f.id)
    .bind(start)
    .bind(end)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(period) = overlap {
        tx.rollback().await?;
        return Ok(LeaseSaveOutcome::Overlap(period));
    }
    let terms = at_step(compliance::Terms::parse(f), LeaseStep::Dates)?;
    // An explicitly recorded, already completed tenancy must not be rewritten
    // to pass today's prospective checks. Its review still reports discrepancies.
    #[derive(FromRow)]
    struct ExistingDeposit {
        financial_tracking: bool,
        version: String,
        deposit_cents: Option<i64>,
        deposit_basis_rent_cents: Option<i64>,
        deposit_basis_kind: Option<String>,
        deposit_basis_advance_months: Option<i16>,
        deposit_basis_provisional: bool,
        start_on: NaiveDate,
        tracking_start_on: Option<NaiveDate>,
        rent_cents: Option<i64>,
        initial_scheduled_rent: Option<i64>,
        has_financial_history: bool,
    }
    let existing = if f.id > 0 {
        let existing: ExistingDeposit = sqlx::query_as(
            "SELECT financial_tracking,xmin::text version,deposit_cents,deposit_basis_rent_cents,deposit_basis_kind,deposit_basis_advance_months,deposit_basis_provisional,start_on,tracking_start_on,rent_cents,
             (SELECT h.rent_cents FROM lease_term_history h WHERE lease_id=leases.id AND valid_until>$3 ORDER BY valid_until LIMIT 1) initial_scheduled_rent,
             (EXISTS(SELECT FROM lease_term_history h WHERE lease_id=leases.id) OR EXISTS(SELECT FROM rent_dues d WHERE lease_id=leases.id)) has_financial_history
             FROM leases WHERE id=$1 AND property_id=$2 FOR UPDATE",
        )
        .bind(f.id)
        .bind(f.property_id)
        .bind(start)
        .fetch_one(&mut *tx)
        .await?;
        if f.lease_version != existing.version {
            return Err(LeaseSaveError::Validation(
                AppError::Invalid(
                    "Ce bail a été modifié. Rechargez la fiche depuis Locations avant de reprendre cette saisie.",
                ),
                LeaseStep::Dates,
            ));
        }
        sqlx::query("SELECT id FROM rent_dues WHERE lease_id=$1 AND reconciliation_required ORDER BY id FOR UPDATE")
            .bind(f.id).execute(&mut *tx).await?;
        let dates: (Option<NaiveDate>, Option<NaiveDate>, Option<NaiveDate>) = sqlx::query_as(
            "SELECT departure_on,keys_returned_on,(SELECT min(reconciliation_resolved_on) FROM rent_dues WHERE lease_id=leases.id AND reconciliation_required) FROM leases WHERE id=$1",
        ).bind(f.id).fetch_one(&mut *tx).await?;
        validate_reconciled_dates(dates, departure, keys_returned)?;
        Some(existing)
    } else {
        None
    };
    let existing_tracking = existing.as_ref().map(|lease| lease.financial_tracking);
    if f.id > 0
        && (!f.archived.is_empty()
            || !f.tracking_start_on.is_empty()
            || !f.tracking_mode.is_empty())
    {
        return Err(LeaseSaveError::Validation(
            AppError::Invalid(
                "Le périmètre du suivi financier ne peut pas être modifié après la création du bail.",
            ),
            LeaseStep::Dates,
        ));
    }
    let tracking_date_eligible = if existing.as_ref().is_some_and(|lease| {
        tracking_date_candidate(
            lease.financial_tracking,
            lease.start_on,
            lease.tracking_start_on,
            start,
            today,
        )
    }) {
        // Schedulers and financial/review mutations serialize on the lease.
        // Re-read evidence after the FOR UPDATE above, including events that
        // committed while this transaction was waiting for that lock.
        sqlx::query_scalar::<_, bool>(concat!(
            "SELECT ",
            no_tracking_evidence!(),
            " FROM leases l WHERE l.id=$1"
        ))
        .bind(f.id)
        .fetch_one(&mut *tx)
        .await?
    } else {
        false
    };
    let revised_cutoff = at_step(
        tracking_date_change(tracking_date_eligible, &f.tracking_date_choice, start),
        LeaseStep::Dates,
    )?;
    let archived = if f.archived.is_empty() && existing_tracking != Some(false) {
        false
    } else {
        if (!f.archived.is_empty() && f.archived != "yes") || end.is_none_or(|last| last >= today) {
            return Err(LeaseSaveError::Validation(
                AppError::Invalid("L’archivage concerne uniquement une location déjà terminée."),
                LeaseStep::Dates,
            ));
        }
        true
    };
    let (financial_tracking, tracking_start_on) = if f.id == 0 {
        at_step(
            new_tracking(
                archived,
                &f.tracking_mode,
                &f.tracking_start_on,
                start,
                end,
                today,
            ),
            LeaseStep::Dates,
        )?
    } else {
        (true, None) // ignored by the existing-lease update
    };
    let tracked = existing_tracking.unwrap_or(financial_tracking);
    validate_financial_tracking(tracked, rent, charges, deposit, charge_type, due_day)?;
    // A future, not-yet-signed proposal is not evidence that a deposit
    // has been constituted. Correct its initial terms until signing/start
    // becomes effective, but never substitute a later scheduled rent.
    let open_plan = existing.as_ref().is_some_and(|lease| {
        // The provisional marker is evidence that a signature was not yet
        // confirmed. Time passing over a proposed signature date is not a
        // signing event.
        lease.deposit_basis_provisional && lease.start_on > today
    });
    let effective = f
        .terms_effective_on
        .parse::<NaiveDate>()
        .ok()
        .filter(|day| day.day() == 1 && *day >= today.with_day(1).unwrap());
    let old_deposit = existing.as_ref().and_then(|lease| lease.deposit_cents);
    let old_basis = existing.as_ref().and_then(|lease| {
        compliance::DepositBasis::stored(
            lease.deposit_basis_rent_cents,
            lease.deposit_basis_kind.clone(),
            lease.deposit_basis_advance_months,
        )
    });
    let correction = at_step(
        compliance::DepositCorrection::parse(
            f,
            old_basis.as_ref(),
            old_deposit,
            deposit,
            supplied_basis.as_ref(),
            open_plan,
        ),
        LeaseStep::Financial,
    )?;
    if !archived && f.id > 0 && !open_plan && old_deposit != deposit && correction.is_none() {
        return Err(LeaseSaveError::Validation(
            AppError::Invalid(
                "Pour rectifier le montant contractuel du dépôt, confirmez les conditions d’origine et indiquez le motif de la rectification.",
            ),
            LeaseStep::Financial,
        ));
    }
    let signing_now = open_plan && terms.signed.is_some_and(|day| day <= today);
    if signing_now && supplied_basis.is_none() {
        return Err(LeaseSaveError::Validation(
            AppError::Invalid(
                "Pour confirmer la signature, renseignez les conditions d’origine vérifiées du contrat signé, indépendamment des nouvelles conditions de loyer.",
            ),
            LeaseStep::Financial,
        ));
    }
    let initial_edit = f.terms_effective_on.is_empty() || effective.is_some_and(|day| day <= start);
    // A still-future proposal without created dues or prior term history may
    // be corrected directly. It has no earlier financial facts to archive.
    let mut plan_rewrite = open_plan
        && start > today
        && initial_edit
        && existing
            .as_ref()
            .is_some_and(|lease| !lease.has_financial_history);
    if signing_now
        && let (Some(signed_basis), Some(previous)) = (supplied_basis.as_ref(), existing.as_ref())
    {
        // Only rent and charges have an effective-date history. Do not
        // accept a different original regime/frequency through the ordinary
        // signing form: that requires a separately evidenced correction.
        if signed_basis.kind != f.kind || signed_basis.advance != terms.advance {
            return Err(LeaseSaveError::Validation(
                AppError::Invalid(
                    "Pour confirmer la signature, le type et la périodicité d’origine du dépôt doivent correspondre aux conditions du contrat signé.",
                ),
                LeaseStep::Financial,
            ));
        }
        // A genuine rewrite of an uncontracted initial proposal may use
        // the new rent. Otherwise verify the rent applicable at the start,
        // never the latest future rent merely because the amounts match.
        if !(plan_rewrite && Some(signed_basis.rent) == rent) {
            let prior_rent = previous.initial_scheduled_rent.or(previous.rent_cents);
            let already_scheduled = previous.initial_scheduled_rent == Some(signed_basis.rent)
                && rent == previous.rent_cents;
            let new_amendment = effective.is_some() && rent != previous.rent_cents;
            if prior_rent != Some(signed_basis.rent)
                || (Some(signed_basis.rent) != rent && !(already_scheduled || new_amendment))
            {
                return Err(LeaseSaveError::Validation(
                    AppError::Invalid(
                        "Confirmez d’abord les conditions initiales du bail signé, puis renseignez séparément leur changement effectif.",
                    ),
                    LeaseStep::Financial,
                ));
            }
            // If signature and amendment coexist, retain the previous
            // initial rent instead of treating the amendment as a draft edit.
            plan_rewrite = false;
        }
    }
    let initial_basis = if f.id == 0
        && !archived
        && (start >= today || tracking_start_on.is_none_or(|day| day == start))
    {
        rent.map(|rent| compliance::DepositBasis::declared(rent, &f.kind, terms.advance))
    } else if let Some(previous) = existing.as_ref().filter(|_| open_plan) {
        let initial_rent = if plan_rewrite
            || rent != previous.rent_cents && effective.is_some_and(|day| day <= start)
        {
            rent
        } else {
            previous.initial_scheduled_rent.or(previous.rent_cents)
        };
        initial_rent.map(|rent| compliance::DepositBasis::declared(rent, &f.kind, terms.advance))
    } else {
        old_basis.clone()
    };
    let explicitly_verified = supplied_basis.is_some();
    let deposit_basis = if correction.is_some() || signing_now {
        supplied_basis
    } else {
        at_step(
            compliance::DepositBasis::preserve(initial_basis, supplied_basis),
            LeaseStep::Financial,
        )?
    };
    let deposit_basis_provisional = (f.id == 0 || open_plan)
        && !archived
        && !explicitly_verified
        && deposit_basis.is_some()
        && start > today
        && terms.signed.is_none_or(|day| day > today);
    if !archived {
        at_step(
            compliance::validate_deposit_change(
                old_deposit,
                deposit,
                f.id == 0 || open_plan,
                deposit_basis.as_ref(),
                correction.is_some(),
            ),
            LeaseStep::Financial,
        )?;
    }
    // Contact edits and closing an existing tenancy can retain legacy terms.
    // Reopening, extending or moving it must recheck the proposed conditions.
    type Previous = (
        String,
        String,
        Option<i64>,
        Option<i64>,
        bool,
        Option<i16>,
        Option<NaiveDate>,
        Option<String>,
    );
    let previous: Option<Previous> = sqlx::query_as(
        "SELECT coalesce(kind,''),coalesce(charge_type,''),rent_cents,deposit_cents,qualifying_share,advance_months,signed_on,energy_class
         FROM leases WHERE id=$1 AND property_id=$2 AND start_on=$3
         AND (end_on IS NULL OR $4::date<=end_on) FOR UPDATE")
        .bind(f.id).bind(f.property_id).bind(start).bind(end).fetch_optional(&mut *tx).await?;
    if !archived
        && !previous.as_ref().is_some_and(
            |(kind, mode, base, old_deposit, share, advance, _, _)| {
                kind == &f.kind
                    && Some(mode.as_str()) == charge_type
                    && *base == rent
                    && *old_deposit == deposit
                    && *share == terms.shared
                    && *advance == terms.advance
            },
        )
    {
        at_step(
            terms.charge_mode(&f.kind, charge_type.unwrap_or_default()),
            LeaseStep::Financial,
        )?;
    }
    if !archived
        && !previous
            .as_ref()
            .is_some_and(|(kind, _, _, _, _, _, signed, label)| {
                kind == &f.kind && *signed == terms.signed && *label == terms.label
            })
    {
        at_step(terms.energy(&f.kind), LeaseStep::Dates)?;
    }
    if f.id > 0 {
        termination::adjust(&mut tx, f, start, end).await?;
    }
    if f.id > 0 && tracked && !plan_rewrite {
        lease_terms::preserve_before_change(
            &mut tx,
            f,
            start,
            end,
            today,
            (rent, charges, charge_type, due_day),
        )
        .await?;
    }
    let statement = if f.id == 0 {
        "INSERT INTO leases(property_id,tenant_name,tenant_email,kind,start_on,end_on,rent_cents,charges_cents,charge_type,due_day,deposit_cents,tenant_postal_address,departure_on,keys_returned_on,financial_tracking,tracking_start_on)
 SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,coalesce($13,''),$14,$15,$16,$17 WHERE $12::bigint=0 RETURNING id"
    } else {
        "UPDATE leases SET tenant_name=$2,tenant_email=$3,kind=$4,start_on=$5,end_on=$6,rent_cents=$7,charges_cents=$8,charge_type=$9,due_day=$10,deposit_cents=$11,tenant_postal_address=coalesce($13,tenant_postal_address),departure_on=$14,keys_returned_on=$15
 WHERE property_id=$1 AND id=$12 RETURNING id"
    };
    let query = sqlx::query_scalar(statement)
        .bind(f.property_id)
        .bind(tenant_name)
        .bind(tenant_email)
        .bind(&f.kind)
        .bind(start)
        .bind(end)
        .bind(rent)
        .bind(charges)
        .bind(charge_type)
        .bind(due_day)
        .bind(deposit)
        .bind(f.id)
        .bind(tenant_postal_address)
        .bind(departure)
        .bind(keys_returned);
    let query = if f.id == 0 {
        query.bind(financial_tracking).bind(tracking_start_on)
    } else {
        query
    };
    let lease_id: i64 = query
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(LeaseSaveError::Validation(
            AppError::Invalid("Ces dates excluent une échéance existante."),
            LeaseStep::Dates,
        ))?;
    sqlx::query(
        "UPDATE leases SET qualifying_share=$2, advance_months=$3, signed_on=$4, energy_class=$5,
        financial_tracking=CASE WHEN $6 THEN $7 ELSE financial_tracking END,
        tracking_start_on=CASE WHEN $6 THEN $8 ELSE coalesce($13,tracking_start_on) END,
        deposit_basis_rent_cents=$9, deposit_basis_kind=$10, deposit_basis_advance_months=$11, deposit_basis_provisional=$12 WHERE id=$1",
    )
    .bind(lease_id)
    .bind(terms.shared)
    .bind(terms.advance)
    .bind(terms.signed)
    .bind(terms.label)
    .bind(f.id == 0)
    .bind(financial_tracking)
    .bind(tracking_start_on)
    .bind(deposit_basis.as_ref().map(|basis| basis.rent))
    .bind(deposit_basis.as_ref().map(|basis| basis.kind.as_str()))
    .bind(deposit_basis.as_ref().and_then(|basis| basis.advance))
    .bind(deposit_basis_provisional)
    .bind(revised_cutoff)
    .execute(&mut *tx)
    .await?;
    if let Some(correction) = correction {
        correction
            .record(
                &mut tx,
                lease_id,
                existing
                    .as_ref()
                    .is_some_and(|lease| lease.deposit_basis_provisional),
            )
            .await?;
    }
    if f.id == 0 && !archived && financial_tracking {
        sqlx::query("UPDATE leases SET partial_terms_known=start_on>=date_trunc('month',current_date)::date WHERE id=$1")
            .bind(lease_id).execute(&mut *tx).await?;
    }
    insert_months(&mut tx, Some(lease_id)).await?;
    let confirm_periods = f.retire_unpaid == Some(true)
        && sqlx::query_scalar::<_, bool>(concat!(
            "SELECT EXISTS(SELECT FROM pending_periods m WHERE m.lease_id=$1 AND ",
            retired_overlap!(),
            ")"
        ))
        .bind(lease_id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(if confirm_periods {
        LeaseSaveOutcome::ConfirmPeriods
    } else {
        LeaseSaveOutcome::Saved
    })
}

async fn schedule(pool: &PgPool) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM leases WHERE financial_tracking AND due_day IS NOT NULL ORDER BY id FOR SHARE")
        .execute(&mut *tx)
        .await?;
    insert_months(&mut tx, None).await?;
    tx.commit().await?;
    Ok(())
}

async fn insert_months(db: &mut sqlx::PgConnection, lease: Option<i64>) -> Result<()> {
    sqlx::query(concat!(
        "INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents,charge_type)
         SELECT m.lease_id,m.period_start,m.period_end,m.due_on,m.rent_cents,m.charges_cents,m.scheduled_charge_type
         FROM pending_periods m
         WHERE NOT m.partial AND NOT ", retired_overlap!(), " AND ($1::bigint IS NULL OR m.lease_id=$1)
         ORDER BY m.lease_id,m.period_start ON CONFLICT(lease_id,period_start) WHERE cancelled_at IS NULL DO NOTHING"
    ))
    .bind(lease)
    .execute(db)
    .await?;
    Ok(())
}
#[derive(Deserialize)]
pub struct PartialForm {
    lease_id: i64,
    start: NaiveDate,
    end: NaiveDate,
    due_on: NaiveDate,
    rent: String,
    charges: String,
    charge_type: String,
    proposal_revision: Option<String>,
    lease_revision: Option<String>,
}
pub async fn partial(State(pool): State<PgPool>, Form(f): Form<PartialForm>) -> Result<Redirect> {
    if f.lease_id <= 0 || f.end < f.start {
        return Err(AppError::Invalid("Période ou bail invalide"));
    }
    let rent = cents(&f.rent)?;
    let charges = cents(&f.charges)?;
    check_due(rent, charges)?;
    // The operator confirms the terms for this historical partial period, not
    // necessarily the current lease terms after a subsequent amendment.
    let charge_type = valid_charge_type(&f.charge_type)?;
    let mut tx = pool.begin().await?;
    let (version, known): (String, bool) =
        sqlx::query_as("SELECT xmin::text,partial_terms_known FROM leases WHERE id=$1 FOR UPDATE")
            .bind(f.lease_id)
            .fetch_one(&mut *tx)
            .await?;
    if f.lease_revision
        .as_ref()
        .is_some_and(|draft| draft != &version)
        || f.proposal_revision
            .as_ref()
            .is_some_and(|draft| !known || draft != &version)
    {
        return Err(AppError::Invalid(
            "Conditions du bail modifiées. Rechargez et vérifiez les montants de cette période.",
        ));
    }
    let rebuilt: bool = sqlx::query_scalar(concat!(
        "SELECT ",
        retired_overlap!(),
        " FROM pending_periods m
         WHERE (m.partial OR ",
        retired_overlap!(),
        ") AND m.lease_id=$1 AND m.period_start=$2 AND m.period_end=$3"
    ))
    .bind(f.lease_id)
    .bind(f.start)
    .bind(f.end)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Invalid("Période déjà traitée ou invalide."))?;
    if rebuilt && f.lease_revision.as_deref() != Some(version.as_str()) {
        return Err(AppError::Invalid(
            "Rechargez la période retirée et vérifiez les nouvelles dates et les montants avant de confirmer.",
        ));
    }
    let due_id: i64 = sqlx::query_scalar(
        "INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents,charge_type)
         VALUES($1,$2,$3,$4,$5,$6,$7) RETURNING id",
    )
    .bind(f.lease_id)
    .bind(f.start)
    .bind(f.end)
    .bind(f.due_on)
    .bind(rent)
    .bind(charges)
    .bind(charge_type)
    .fetch_one(&mut *tx)
    .await?;
    if rebuilt {
        // Never confirm today's property parties just because a corrected
        // interval starts today. Copy the old draft if exactly one retired
        // snapshot covers the whole interval; otherwise require review of
        // today's proposal against the historical evidence.
        sqlx::query("UPDATE rent_dues SET identity_confirmed=false WHERE id=$1")
            .bind(due_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE rent_dues n SET tenant_name=o.tenant_name,tenant_address=o.tenant_address,
             rental_address=o.rental_address,ownership=o.ownership,owner_name=o.owner_name,owner_address=o.owner_address
             FROM rent_dues o WHERE n.id=$1 AND o.lease_id=n.lease_id AND o.cancelled_at IS NOT NULL
             AND o.period_start<=n.period_start AND o.period_end>=n.period_end
             AND NOT EXISTS(SELECT FROM rent_dues other WHERE other.lease_id=n.lease_id AND other.cancelled_at IS NOT NULL
                 AND other.id<>o.id AND other.period_start<=n.period_end AND other.period_end>=n.period_start)"
        ).bind(due_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    // The global list defaults to the current month; always show the newly
    // confirmed historical due, with a return link scoped to its own period.
    Ok(Redirect::to(&format!(
        "/rent/{due_id}?saved=partial&from=property&month={}",
        f.start.format("%Y-%m")
    )))
}
#[derive(Default, FromRow)]
struct Lease {
    qualifying_share: String,
    advance_months: String,
    signed_on: String,
    energy_class: String,

    id: i64,
    tenant_name: String,
    tenant_email: String,
    tenant_postal_address: String,
    kind: String,
    start_on: String,
    end_on: String,
    departure_on: String,
    keys_returned_on: String,
    reconciliation_required: bool,
    rent_cents: Option<i64>,
    charges_cents: Option<i64>,
    charge_type: String,
    due_day: String,
    deposit: String,
    deposit_basis_rent_cents: Option<i64>,
    deposit_basis_kind: Option<String>,
    deposit_basis_advance_months: Option<i16>,
    deposit_plan_editable: bool,
    status: String,
    lease_version: String,
    terms_effective_on: String,
    display_terms_on: String,
    display_rent_cents: Option<i64>,
    display_charges_cents: Option<i64>,
    display_charge_type: String,
    display_due_day: String,
    financial_tracking: bool,
    tracking_start_on: String,
    tracking_date_editable: bool,
}
// A refund is an outgoing event; the current allocation projection cannot
// attest to the amount originally received or the cumulative balance on that
// earlier day. Find the first refunded credit in each explicitly associated
// due in one grouped scan, including fully refunded zero and undated legacy
// refund revisions. Before dated refunds were introduced, the application
// allowed a subsequent date correction or transfer. Include that same credit's
// currently recorded association/date too, without discarding its historical
// refund evidence or treating unrelated credits as refunded. payment_state
// retains zero allocations; the tuple order matches payment_receipt_ledger.
macro_rules! partial_refund_history_sql {
    () => {
        "payment_receipt_ledger ledger LEFT JOIN (
          SELECT DISTINCT ON (associated.due_id) associated.due_id AS refunded_due,
                 associated.credit_date,c.payment_id AS credit_id
          FROM payment_changes c JOIN payment_state state ON state.id=c.payment_id
          CROSS JOIN LATERAL (VALUES (c.due_id,c.received_on),(c.from_due,c.received_on),
              (state.due_id,state.received_on)) associated(due_id,credit_date)
          WHERE c.kind='refund' AND associated.due_id IS NOT NULL
          ORDER BY associated.due_id,associated.credit_date,c.payment_id
        ) refund_history ON refund_history.refunded_due=ledger.due_id"
    };
}

macro_rules! partial_refund_prefix_sql {
    () => {
        "coalesce((refund_history.credit_date,refund_history.credit_id)<=(ledger.received_on,ledger.payment_id),false) AS receipt_refund_prefix"
    };
}

const MANUAL_PARTIAL_RECEIPT: &str = "Un remboursement est enregistré sur ce versement ou un versement antérieur de cette échéance. Le décompte affiche les affectations actuelles, pas le cumul historique à la date du versement. Établissez et transmettez le reçu manuellement à partir des justificatifs, hors application.";

#[derive(Clone, FromRow)]
struct Payment {
    payment_id: i64,
    revision: i64,
    due_id: i64,
    label: String,
    tenant_name: String,
    period_start: NaiveDate,
    received_on: NaiveDate,
    external_reference: String,
    amount_cents: i64,
    receipt_eligible: bool,
    receipt_refund_prefix: bool,
    receipt_issued: bool,
    final_receipt_issued: bool,
    reconciliation_required: bool,
    delivery_tracked: bool,
    delivery_revision: String,
    consent: bool,
    delivered: String,
    channel: String,
}
impl Payment {
    fn needs_manual_receipt(&self) -> bool {
        self.receipt_refund_prefix
            && self.receipt_eligible
            && !self.receipt_issued
            && !self.final_receipt_issued
            && !self.reconciliation_required
    }

    fn manual_receipt_note(&self) -> &'static str {
        MANUAL_PARTIAL_RECEIPT
    }

    fn needs_delivery(&self) -> bool {
        !self.reconciliation_required
            && self.receipt_issued
            && self.delivery_tracked
            && self.delivered.is_empty()
            && !self.final_receipt_issued
    }
}
#[derive(FromRow)]
struct Pending {
    lease_id: i64,
    label: String,
    tenant_name: String,
    period_start: NaiveDate,
    period_end: NaiveDate,
    rent_cents: i64,
    charges_cents: i64,
    due_on: NaiveDate,
    charge_type: Option<String>,
    partial_terms_known: bool,
    rebuilt: bool,
    lease_version: String,
    lease_start: NaiveDate,
    lease_end: Option<NaiveDate>,
}
struct PartialProposal<'a> {
    rent: i64,
    charges: i64,
    due_on: NaiveDate,
    charge_type: &'a str,
    days: u32,
    month_days: u32,
}
impl Pending {
    fn proposal(&self) -> Option<PartialProposal<'_>> {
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
fn month_date(value: &str) -> Option<NaiveDate> {
    if value.len() != 7 {
        return None;
    }
    NaiveDate::parse_from_str(&format!("{value}-01"), "%Y-%m-%d").ok()
}
fn adjacent_month(date: NaiveDate, offset: i32) -> NaiveDate {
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

    fn all_actions_resolved(&self) -> bool {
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
    fn money(&self, value: impl std::borrow::Borrow<i64>) -> String {
        let value = *value.borrow();
        format!(
            "{}{},{:02}",
            if value < 0 { "−" } else { "" },
            value.unsigned_abs() / 100,
            value.unsigned_abs() % 100
        )
    }
    fn display_money(&self, value: impl std::borrow::Borrow<i64>) -> String {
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
    fn nav(&self) -> &str {
        if self.property.id > 0 || matches!(self.section.as_str(), "properties" | "properties/new")
        {
            "properties"
        } else if self.section == "due" {
            "rent"
        } else {
            &self.section
        }
    }
    fn rent_path(&self) -> String {
        if self.property.id > 0 {
            format!("/properties/{}/rent", self.property.id)
        } else {
            "/rent".into()
        }
    }
    fn date_label(&self, value: impl AsRef<str>) -> String {
        let value = value.as_ref();
        NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .map(|date| date.format("%d/%m/%Y").to_string())
            .unwrap_or_else(|_| value.to_owned())
    }
}
#[derive(Template)]
#[template(path = "page.html")]
struct Page {
    section: String,
    profile: Profile,
    properties: Vec<Property>,
    property: Property,
    leases: Vec<Lease>,
    edit: Lease,
    lease_draft: Option<(LeaseForm, String, usize)>,
    form_draft: forms::Draft,
    availability: Vec<Window>,
    occupied_periods: Vec<OccupiedPeriod>,
    dues: Vec<Due>,
    tasks: Vec<Due>,
    payments: Vec<Payment>,
    review: corrections::Review,
    request_changes: Vec<delivery::RequestChange>,
    partial_receipts: Vec<Payment>,
    partial_receipt_tasks: Vec<Payment>,
    deposit_tasks: Vec<compliance::DepositTask>,
    unmatched_credits: i64,
    pending: Vec<Pending>,
    today: NaiveDate,
    expected: i64,
    received: i64,
    remaining: i64,
    occupied: usize,
    vacant: usize,
    property_count: usize,
    unscheduled: i64,
    saved: bool,
    demo: bool,
    month: String,
    month_label: String,
    month_filter: String,
    previous_month: String,
    next_month: String,
    filter: String,
    browse: Browse,
}
use axum::extract::{OriginalUri, Query};
#[derive(Default, Deserialize)]
pub struct PageQuery {
    edit: Option<i64>,
    month: Option<String>,
    filter: Option<String>,
    saved: Option<String>,
    property: Option<i64>,
    search: Option<String>,
    document_type: Option<String>,
    page: Option<usize>,
    from: Option<String>,
    pending: Option<u8>,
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

async fn render_with_draft(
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
async fn render_with_form_draft(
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
    let document_reviews = if matches!(section, "" | "rent" | "documents" | "due") {
        document_review::states(&pool).await?
    } else {
        vec![]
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
#[derive(Deserialize)]
pub struct PaymentForm {
    due_id: i64,
    #[serde(default)]
    due_version: String,
    external_reference: String,
    received_on: NaiveDate,
    amount: String,
}
#[derive(Deserialize)]
pub struct ReconciliationForm {
    resolved_on: NaiveDate,
    note: String,
}

pub async fn confirm_reconciliation(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(f): Form<ReconciliationForm>,
) -> Result<Redirect> {
    let note = required(&f.note)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT l.id FROM leases l JOIN rent_dues d ON d.lease_id=l.id WHERE d.id=$1 FOR UPDATE OF l")
        .bind(id).fetch_optional(&mut *tx).await?.ok_or(AppError::Missing)?;
    let saved: Option<i64> = sqlx::query_scalar(
        "UPDATE rent_dues SET reconciliation_resolved_on=$2,reconciliation_note=$3
         WHERE id=$1 AND reconciliation_required AND reconciliation_resolved_on IS NULL
           AND $2<=current_date AND EXISTS(SELECT FROM leases l WHERE l.id=rent_dues.lease_id
               AND $2>=greatest(l.start_on,l.departure_on,l.keys_returned_on)) RETURNING id",
    )
    .bind(id)
    .bind(f.resolved_on)
    .bind(note)
    .fetch_optional(&mut *tx)
    .await?;
    if saved.is_none() {
        return Err(AppError::Invalid(
            "Vérifiez la date : cette régularisation est introuvable, non requise ou déjà enregistrée.",
        ));
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("/rent/{id}#reconciliation")))
}

pub async fn create_payment(
    State(pool): State<PgPool>,
    Form(f): Form<PaymentForm>,
) -> Result<Redirect> {
    let amount = cents(&f.amount)?;
    if amount == 0 {
        return Err(AppError::Invalid("Montant ou date de crédit invalide"));
    }
    let reference = required(&f.external_reference)?;
    if f.due_id <= 0 {
        return Err(AppError::Invalid("Échéance invalide"));
    }
    let today: NaiveDate = sqlx::query_scalar("SELECT current_date")
        .fetch_one(&pool)
        .await?;
    if f.received_on > today {
        return Err(AppError::Invalid("Montant ou date de crédit invalide"));
    }
    let mut tx = pool.begin().await?;
    let issued = lock_due(&mut tx, f.due_id).await?;
    // A replayed form remains a duplicate after a payment or receipt changed
    // the observed snapshot. The unique constraint also covers cross-route races.
    let duplicate: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM payments WHERE external_reference=$1)")
            .bind(reference)
            .fetch_one(&mut *tx)
            .await?;
    if duplicate {
        return Err(AppError::DuplicatePaymentReference);
    }
    if issued {
        return Err(AppError::Invalid(
            "Quittance déjà émise ; paiement supplémentaire à rapprocher séparément",
        ));
    }
    due_amendments::verify_payment_version(&mut tx, f.due_id, &f.due_version).await?;
    let payment_id = sqlx::query_scalar::<_,i64>(
        "INSERT INTO payments(due_id,external_reference,received_on,amount_cents) VALUES($1,$2,$3,$4)
         ON CONFLICT (external_reference) DO NOTHING RETURNING id",
    )
    .bind(f.due_id)
    .bind(reference)
    .bind(f.received_on)
    .bind(amount)
    .fetch_optional(&mut *tx)
    .await?.ok_or(AppError::DuplicatePaymentReference)?;
    corrections::protect_history(&mut tx, f.due_id, f.received_on, payment_id).await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/rent/{}", f.due_id)))
}

// Serialize both operations before reading the settlement or archived receipt.
async fn lock_due(db: &mut sqlx::PgConnection, id: i64) -> Result<bool> {
    let reconciliation_required: bool = sqlx::query_scalar(
        "SELECT reconciliation_required FROM rent_dues WHERE id=$1 AND cancelled_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(AppError::Missing)?;
    // Read under the same row lock as the departure confirmation. External
    // completion closes the task only; this initial due remains historical.
    if reconciliation_required {
        return Err(AppError::Invalid(
            "Décompte initial protégé : aucune nouvelle opération autorisée.",
        ));
    }
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM receipts WHERE due_id=$1)")
            .bind(id)
            .fetch_one(db)
            .await?,
    )
}
#[derive(FromRow)]
struct ReceiptData {
    landlord_name: String,
    landlord_address: String,
    receipt_city: String,
    tenant_name: String,
    tenant_postal_address: String,
    address: String,
    period_start: NaiveDate,
    period_end: NaiveDate,
    last_payment: Option<NaiveDate>,
    charge_type: String,
    rent_cents: i64,
    charges_cents: i64,
    paid_cents: i64,
    demo: bool,
}
async fn receipt_data(db: &mut sqlx::PgConnection, id: i64) -> Result<ReceiptData> {
    sqlx::query_as::<_,ReceiptData>(
            "SELECT coalesce(d.owner_name,'') AS landlord_name,coalesce(d.owner_address,'') AS landlord_address,
             coalesce(owner.receipt_city,'') receipt_city,d.tenant_name,d.tenant_address tenant_postal_address,
             d.rental_address AS address,d.period_start,d.period_end,l.last_payment,coalesce(d.charge_type,'') charge_type,
             d.rent_cents,d.charges_cents,l.paid AS paid_cents,current_database()='portfolio_demo' demo
             FROM rent_dues d JOIN rent_ledger l ON l.id=d.id LEFT JOIN landlord owner ON true
             WHERE d.id=$1 AND d.identity_confirmed"
        ).bind(id).fetch_optional(db).await?.ok_or(AppError::Invalid("Vérifiez les coordonnées historiques de cette échéance avant émission."))
}

impl ReceiptData {
    fn full_payment_date(&self) -> Result<NaiveDate> {
        if !(RentDue {
            rent_cents: self.rent_cents as u64,
            charges_cents: self.charges_cents as u64,
        })
        .receipt_eligible(self.paid_cents as u64)
        .map_err(|_| AppError::Invalid("Échéance invalide"))?
        {
            return Err(AppError::Invalid(
                "Quittance impossible : paiement non intégralement rapproché",
            ));
        }
        self.last_payment
            .ok_or(AppError::Invalid("Date de paiement manquante"))
    }

    fn pdf(
        &self,
        paid_on: NaiveDate,
        issue_date: NaiveDate,
        partial: Option<receipt::PartialSettlement>,
    ) -> Result<Vec<u8>> {
        let doc = receipt::Receipt {
            landlord: &self.landlord_name,
            landlord_address: &self.landlord_address,
            tenant: &self.tenant_name,
            tenant_postal_address: &self.tenant_postal_address,
            address: &self.address,
            period_start: &self.period_start.format("%d/%m/%Y").to_string(),
            period_end: &self.period_end.format("%d/%m/%Y").to_string(),
            paid_on: &paid_on.format("%d/%m/%Y").to_string(),
            issued_on: &issue_date.format("%d/%m/%Y").to_string(),
            issued_at: &self.receipt_city,
            charge_type: &self.charge_type,
            rent_cents: self.rent_cents,
            charges_cents: self.charges_cents,
            demo: self.demo,
        };
        match partial {
            Some(partial) => receipt::generate_partial(&doc, partial),
            None => receipt::generate(&doc),
        }
        .map_err(AppError::Invalid)
    }
}

pub async fn issue_receipt(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Query(issuance): Query<due_amendments::IssuanceVersion>,
) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    if !lock_due(&mut tx, id).await? {
        issuance.verify(&mut tx, id).await?;
        let d = receipt_data(&mut tx, id).await?;
        let last_payment = d.full_payment_date()?;
        let now: NaiveDate = sqlx::query_scalar("SELECT current_date")
            .fetch_one(&mut *tx)
            .await?;
        let pdf = d.pdf(last_payment, now, None)?;
        sqlx::query(
            "INSERT INTO receipts(due_id,issued_on,pdf,tenant_name_at_issue) VALUES($1,$2,$3,$4)",
        )
        .bind(id)
        .bind(now)
        .bind(pdf)
        .bind(&d.tenant_name)
        .execute(&mut *tx)
        .await?;
        // Preserve earlier request/consent. Historical and idempotent issuance
        // retries must not create tracking by themselves.
        sqlx::query("INSERT INTO receipt_requests(due_id,email_agreed) VALUES($1,false) ON CONFLICT(due_id) DO NOTHING")
            .bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("/rent/{id}#receipt-action")))
}
pub async fn download_receipt(State(pool): State<PgPool>, Path(id): Path<i64>) -> Result<Response> {
    let pdf: Vec<u8> = sqlx::query_scalar("SELECT pdf FROM receipts WHERE due_id=$1")
        .bind(id)
        .fetch_optional(&pool)
        .await?
        .ok_or(AppError::Missing)?;
    pdf_download(pdf, "quittance", id)
}

#[derive(FromRow)]
struct PartialCredit {
    received_on: NaiveDate,
    amount_cents: i64,
    paid_to_date: i64,
    receipt_eligible: bool,
    receipt_refund_prefix: bool,
    receipt_issued: bool,
}

pub async fn issue_payment_receipt(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Query(issuance): Query<due_amendments::IssuanceVersion>,
) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    let due_id: i64 = sqlx::query_scalar("SELECT due_id FROM allocated_payments WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Missing)?;
    // Serialize with both payment entry and final rent receipt issuance.
    let final_issued = lock_due(&mut tx, due_id).await?;
    let p = sqlx::query_as::<_, PartialCredit>(concat!(
        "SELECT received_on,amount_cents,paid_to_date,receipt_eligible,receipt_issued,",
        partial_refund_prefix_sql!(),
        " FROM ",
        partial_refund_history_sql!(),
        " WHERE payment_id=$1 AND ledger.due_id=$2"
    ))
    .bind(id)
    .bind(due_id)
    .fetch_one(&mut *tx)
    .await?;
    if !p.receipt_issued {
        issuance.verify(&mut tx, due_id).await?;
        if final_issued || !p.receipt_eligible {
            return Err(AppError::Invalid(
                "Reçu partiel indisponible : ce versement ne laisse pas de solde ou une quittance a déjà été émise.",
            ));
        }
        if p.receipt_refund_prefix {
            return Err(AppError::Invalid(MANUAL_PARTIAL_RECEIPT));
        }
        let d = receipt_data(&mut tx, due_id).await?;
        let today: NaiveDate = sqlx::query_scalar("SELECT current_date")
            .fetch_one(&mut *tx)
            .await?;
        let pdf = d.pdf(
            p.received_on,
            today,
            Some(receipt::PartialSettlement {
                payment_cents: p.amount_cents,
                paid_to_date_cents: p.paid_to_date,
            }),
        )?;
        sqlx::query("INSERT INTO payment_receipts(payment_id,issued_on,pdf,tenant_name_at_issue,paid_at_issue) VALUES($1,$2,$3,$4,$5)")
            .bind(id)
            .bind(today)
            .bind(pdf)
            .bind(&d.tenant_name).bind(p.paid_to_date)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO payment_receipt_deliveries(payment_id) VALUES($1)")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("/rent/{due_id}#payment-{id}")))
}

pub async fn download_payment_receipt(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
) -> Result<Response> {
    let pdf: Vec<u8> = sqlx::query_scalar("SELECT pdf FROM payment_receipts WHERE payment_id=$1")
        .bind(id)
        .fetch_optional(&pool)
        .await?
        .ok_or(AppError::Missing)?;
    pdf_download(pdf, "recu-paiement", id)
}

#[cfg(test)]
mod tests;
