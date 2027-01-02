use askama::Template;
use axum::{
    Form,
    extract::{Path, State},
    http::StatusCode,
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
mod properties;
mod settings;
mod system;
pub use forms::recover_forms;
mod termination;
mod validation;

use availability::OccupiedPeriod;
use dues::Due;
pub use http::{AppError, local_only, trace_request};
use http::{Result, pdf_download};
use pages::{
    Page, PageQuery, Payment, TargetVerification, month_date, render_with_draft,
    render_with_form_draft,
};
pub use properties::property;
use properties::property_url;
pub use settings::settings;
pub use system::{identity_mark, live, ready, script, style};
use validation::{bounded_text, cents, check_due, required, valid_charge_type};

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
        plan_rewrite = at_step(
            signed_basis.signing_plan_rewrite(
                &f.kind,
                terms.advance,
                compliance::SigningRent {
                    proposed: rent,
                    previous: previous.rent_cents,
                    initial_scheduled: previous.initial_scheduled_rent,
                    plan_rewrite,
                    effective: effective.is_some(),
                },
            ),
            LeaseStep::Financial,
        )?;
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

// Shared schedule and refund macros above are visible to both issuance and pages.
mod issuance;
mod pages;
mod receipts;
pub use pages::{detail, due_detail, page};
pub use receipts::{
    download_payment_receipt, download_receipt, issue_payment_receipt, issue_receipt,
};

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
        .inspect_err(|_| tracing::warn!(failure = "pdf", "PDF rendering failed"))
        .map_err(AppError::Invalid)
    }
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

impl PartialCredit {
    fn validate_new_receipt(&self, final_issued: bool) -> Result<()> {
        if final_issued || !self.receipt_eligible {
            return Err(AppError::Invalid(
                "Reçu partiel indisponible : ce versement ne laisse pas de solde ou une quittance a déjà été émise.",
            ));
        }
        if self.receipt_refund_prefix {
            return Err(AppError::Invalid(MANUAL_PARTIAL_RECEIPT));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
