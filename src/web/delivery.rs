//! Track the operator's declarations about actual signed handover, not PDF generation.
use super::{AppError, Form, Path, PgPool, Redirect, Result, State, lock_due, required};
use crate::ledger::DueId;
use chrono::NaiveDate;
use serde::Deserialize;
use sqlx::{FromRow, PgConnection};

#[derive(Deserialize)]
pub struct Handover {
    #[serde(default)]
    pub(super) requested_on: String,
    pub(super) consent: String,
    pub(super) delivered_on: String,
    pub(super) channel: String,
    pub(super) signed: Option<String>,
}

fn optional_date(value: &str) -> Result<Option<NaiveDate>> {
    if value.is_empty() {
        return Ok(None);
    }
    value
        .parse()
        .map(Some)
        .map_err(|_| AppError::Invalid("Date invalide."))
}

fn consent(value: &str) -> Result<bool> {
    match value {
        "yes" => Ok(true),
        "no" => Ok(false),
        _ => Err(AppError::Invalid("Accord invalide.")),
    }
}

pub(super) struct Declaration<'a> {
    pub(super) requested: Option<NaiveDate>,
    pub(super) agreed: bool,
    pub(super) delivered: Option<NaiveDate>,
    pub(super) channel: Option<&'a str>,
}

impl Handover {
    pub(super) fn validate(
        &self,
        today: NaiveDate,
        issued: Option<NaiveDate>,
        existing_request: Option<NaiveDate>,
    ) -> Result<Declaration<'_>> {
        // A blank optional input must not silently erase a recorded actual request.
        let requested = optional_date(&self.requested_on)?.or(existing_request);
        let delivered = optional_date(&self.delivered_on)?;
        let agreed = consent(&self.consent)?;
        let channel = match (delivered, self.channel.as_str()) {
            (None, "") => None,
            (Some(_), "paper") => Some("paper"),
            (Some(_), "email") if agreed => Some("email"),
            _ => {
                return Err(AppError::Invalid(
                    "Vérifiez la date, le canal et l’accord explicite pour le courriel.",
                ));
            }
        };
        if requested.is_some_and(|day| day > today)
            || delivered.is_some_and(|day| {
                day > today
                    || requested.is_some_and(|request| day < request)
                    || issued.is_none_or(|issue| day < issue)
                    || self.signed.as_deref() != Some("yes")
            })
        {
            return Err(AppError::Invalid(
                "Vérifiez les dates de demande, de génération et de remise du document signé.",
            ));
        }
        if delivered.is_none() && self.signed.as_deref() == Some("yes") {
            return Err(AppError::Invalid(
                "Indiquez la date réelle de remise du document signé.",
            ));
        }
        Ok(Declaration {
            requested,
            agreed,
            delivered,
            channel,
        })
    }
}

#[derive(FromRow)]
struct RequestState {
    request_revision: String,
    requested_on: Option<NaiveDate>,
    consent: bool,
    delivered_on: Option<NaiveDate>,
    delivery_tracked: bool,
    issued_on: Option<NaiveDate>,
    today: NaiveDate,
}

impl RequestState {
    fn verify(&self, revision: &str) -> Result<()> {
        if self.request_revision != revision {
            return Err(AppError::Invalid(
                "Le suivi de la demande a changé. Vérifiez les informations actuelles avant de recommencer.",
            ));
        }
        Ok(())
    }
}

async fn request_state(db: &mut PgConnection, id: i64) -> Result<RequestState> {
    Ok(sqlx::query_as(
        "SELECT request_revision,requested_on,consent,delivered_on,delivery_tracked,issued_on,current_date AS today
         FROM receipt_request_state WHERE due_id=$1",
    )
    .bind(id)
    .fetch_one(db)
    .await?)
}

#[derive(Deserialize)]
pub struct FullRequest {
    request_revision: String,
    #[serde(flatten)]
    handover: Handover,
}

pub async fn request(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(f): Form<FullRequest>,
) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    lock_due(&mut tx, DueId(id)).await?;
    super::document_review::guard_standard(&mut tx, false, id).await?;
    let state = request_state(&mut tx, id).await?;
    state.verify(&f.request_revision)?;
    let d = f
        .handover
        .validate(state.today, state.issued_on, state.requested_on)?;
    if state.issued_on.is_none() && state.delivery_tracked {
        // Appending the first actual request to a consent-only or retracted
        // declaration is normal entry, not a correction. Any change to
        // existing facts requires the explicit reasoned workflow.
        if (d.requested, d.agreed) == (state.requested_on, state.consent) {
            tx.commit().await?;
            return Ok(Redirect::to(&format!("/rent/{id}#delivery")));
        }
        if state.requested_on.is_some() || d.requested.is_none() || d.agreed != state.consent {
            return Err(AppError::Invalid(
                "Utilisez la rectification de la demande pour modifier le suivi déjà enregistré.",
            ));
        }
    }
    if state.issued_on.is_none() && d.requested.is_none() && !d.agreed {
        return Err(AppError::Invalid(
            "Indiquez la demande reçue ou l’accord explicite du locataire.",
        ));
    }
    sqlx::query("INSERT INTO receipt_requests(due_id,requested_on,email_agreed,delivered_on,channel,signed_confirmed)
        VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(due_id) DO UPDATE SET requested_on=$2,email_agreed=$3,delivered_on=$4,channel=$5,signed_confirmed=$6
        WHERE receipt_requests.delivered_on IS NULL RETURNING due_id")
        .bind(id).bind(d.requested).bind(d.agreed).bind(d.delivered).bind(d.channel).bind(d.delivered.is_some())
        .fetch_optional(&mut *tx).await?.ok_or(AppError::Invalid("Remise déjà enregistrée."))?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/rent/{id}#delivery")))
}

#[derive(Deserialize)]
pub struct RequestCorrection {
    request_revision: String,
    requested_on: String,
    consent: String,
    retract: Option<String>,
    reason: String,
}

impl RequestCorrection {
    fn validate(&self, state: &RequestState) -> Result<(Option<NaiveDate>, bool)> {
        if !state.delivery_tracked || state.issued_on.is_some() || state.delivered_on.is_some() {
            return Err(AppError::Invalid(
                "Cette rectification concerne uniquement un suivi déjà enregistré avant émission.",
            ));
        }
        state.verify(&self.request_revision)?;
        required(&self.reason)?;
        let requested = optional_date(&self.requested_on)?;
        if requested.is_some_and(|date| date > state.today) {
            return Err(AppError::Invalid("Vérifiez la date réelle de la demande."));
        }
        match (state.requested_on, requested, self.retract.as_deref()) {
            (Some(_), None, Some("yes")) | (None, _, None) | (Some(_), Some(_), None) => {}
            _ => {
                return Err(AppError::Invalid(
                    "Pour retirer une demande saisie par erreur, laissez la date vide et confirmez son retrait. Ne retirez pas une demande réellement reçue.",
                ));
            }
        }
        let agreed = consent(&self.consent)?;
        if (requested, agreed) == (state.requested_on, state.consent) {
            return Err(AppError::Invalid(
                "Aucune modification de la demande ou de l’accord.",
            ));
        }
        Ok((requested, agreed))
    }
}

pub async fn correct_request(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(f): Form<RequestCorrection>,
) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    if lock_due(&mut tx, DueId(id)).await? {
        return Err(AppError::Invalid(
            "Quittance déjà émise. Utilisez les corrections du document.",
        ));
    }
    let state = request_state(&mut tx, id).await?;
    let (requested, agreed) = f.validate(&state)?;
    sqlx::query(
        "INSERT INTO receipt_request_changes(due_id,old_requested_on,old_email_agreed,new_requested_on,new_email_agreed,reason)
         VALUES($1,$2,$3,$4,$5,$6)",
    )
    .bind(id)
    .bind(state.requested_on)
    .bind(state.consent)
    .bind(requested)
    .bind(agreed)
    .bind(required(&f.reason)?)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE receipt_requests SET requested_on=$2,email_agreed=$3 WHERE due_id=$1")
        .bind(id)
        .bind(requested)
        .bind(agreed)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/rent/{id}#delivery")))
}

#[derive(FromRow)]
pub(super) struct RequestChange {
    pub(super) due_id: i64,
    pub(super) old_requested_on: Option<NaiveDate>,
    pub(super) old_email_agreed: bool,
    pub(super) new_requested_on: Option<NaiveDate>,
    pub(super) new_email_agreed: bool,
    pub(super) reason: String,
    pub(super) changed_on: NaiveDate,
}

impl RequestChange {
    fn declaration(requested: Option<NaiveDate>, consent: bool) -> String {
        format!(
            "{} · {}",
            requested.map_or_else(
                || "Aucune demande enregistrée".into(),
                |date| format!("Demande déclarée le {}", date.format("%d/%m/%Y"))
            ),
            if consent {
                "Accord pour courriel recueilli"
            } else {
                "Accord pour courriel non confirmé"
            }
        )
    }

    pub(super) fn before(&self) -> String {
        Self::declaration(self.old_requested_on, self.old_email_agreed)
    }

    pub(super) fn after(&self) -> String {
        Self::declaration(self.new_requested_on, self.new_email_agreed)
    }
}

pub(super) async fn request_changes(
    pool: &PgPool,
    due_id: Option<i64>,
    retired_lease_id: Option<i64>,
) -> Result<Vec<RequestChange>> {
    Ok(sqlx::query_as(
        "SELECT c.due_id,c.old_requested_on,c.old_email_agreed,c.new_requested_on,c.new_email_agreed,
            c.reason,c.recorded_at::date AS changed_on
         FROM receipt_request_changes c JOIN rent_dues d ON d.id=c.due_id
         WHERE ($1::bigint IS NULL OR c.due_id=$1)
           AND ($2::bigint IS NULL OR (d.lease_id=$2 AND d.cancelled_at IS NOT NULL))
         ORDER BY c.id DESC",
    )
    .bind(due_id)
    .bind(retired_lease_id)
    .fetch_all(pool)
    .await?)
}

// Read the token with the visible declaration on every page and again under
// the due lock. A legacy archive without a tracking row is not a blank row.
// A final quittance also changes which handover actions are available.
macro_rules! partial_delivery_revision_sql {
    () => {
        "concat(ledger.payment_id,':',ledger.due_id,':',coalesce(delivery.xmin::text,'-'),':',ledger.final_receipt_issued::text)"
    };
}
pub(super) use partial_delivery_revision_sql;

#[derive(Deserialize)]
pub struct PartialDelivery {
    #[serde(default)]
    delivery_revision: String,
    #[serde(flatten)]
    handover: Handover,
}

impl PartialDelivery {
    fn verify(&self, revision: &str) -> Result<()> {
        if self.delivery_revision != revision || revision.is_empty() {
            return Err(AppError::Invalid(
                "Le suivi de la remise du reçu a changé. Vérifiez les informations actuelles avant de recommencer.",
            ));
        }
        Ok(())
    }
}

pub async fn partial_delivery(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(f): Form<PartialDelivery>,
) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    let due_id: i64 = sqlx::query_scalar("SELECT due_id FROM allocated_payments WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Missing)?;
    let final_issued = lock_due(&mut tx, DueId(due_id)).await?;
    super::document_review::guard_standard(&mut tx, true, id).await?;
    // Recheck the archive against the locked due: an unissued or reallocated
    // payment cannot acquire a delivery record for the wrong document.
    let (today, issued_on, revision): (NaiveDate, NaiveDate, String) = sqlx::query_as(concat!(
        "SELECT current_date,r.issued_on,",
        partial_delivery_revision_sql!(),
        " FROM payment_receipt_ledger ledger JOIN payment_receipts r USING(payment_id)
         LEFT JOIN payment_receipt_deliveries delivery USING(payment_id)
         WHERE ledger.payment_id=$1 AND ledger.due_id=$2"
    ))
    .bind(id)
    .bind(due_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Invalid(
        "Générez le reçu avant de renseigner sa remise.",
    ))?;
    f.verify(&revision)?;
    let d = f.handover.validate(today, Some(issued_on), None)?;
    if final_issued && d.delivered.is_none() {
        return Err(AppError::Invalid(
            "Ce reçu a été remplacé par la quittance. Renseignez uniquement une remise réellement effectuée.",
        ));
    }
    if d.requested.is_some() {
        return Err(AppError::Invalid(
            "Un reçu de paiement partiel ne nécessite pas de demande enregistrée.",
        ));
    }
    sqlx::query("INSERT INTO payment_receipt_deliveries(payment_id,email_agreed,delivered_on,channel,signed_confirmed)
        VALUES($1,$2,$3,$4,$5) ON CONFLICT(payment_id) DO UPDATE SET email_agreed=$2,delivered_on=$3,channel=$4,signed_confirmed=$5
        WHERE payment_receipt_deliveries.delivered_on IS NULL RETURNING payment_id")
        .bind(id).bind(d.agreed).bind(d.delivered).bind(d.channel).bind(d.delivered.is_some())
        .fetch_optional(&mut *tx).await?.ok_or(AppError::Invalid("Remise déjà enregistrée."))?;
    tx.commit().await?;
    Ok(Redirect::to(&format!(
        "/rent/{due_id}#payment-delivery-{id}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preissue_request_correction_requires_observed_revision_and_explicit_retraction() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let mut state = RequestState {
            request_revision: "12:7:9:false".into(),
            requested_on: Some(today.pred_opt().unwrap()),
            consent: true,
            delivered_on: None,
            delivery_tracked: true,
            issued_on: None,
            today,
        };
        let mut f = RequestCorrection {
            request_revision: state.request_revision.clone(),
            requested_on: String::new(),
            consent: "yes".into(),
            retract: None,
            reason: "Erroneous entry".into(),
        };
        assert!(f.validate(&state).is_err());
        f.requested_on = today.to_string();
        assert_eq!(f.validate(&state).unwrap(), (Some(today), true));
        f.retract = Some("yes".into());
        assert!(f.validate(&state).is_err()); // Date and explicit withdrawal conflict.
        f.requested_on.clear();
        assert_eq!(f.validate(&state).unwrap(), (None, true)); // Keep independent consent.
        f.consent = "no".into();
        assert_eq!(f.validate(&state).unwrap(), (None, false)); // Explicitly correct both.
        f.reason.clear();
        assert!(f.validate(&state).is_err());
        f.reason = "Verified entry error".into();
        state.request_revision = "12:7:10:false".into();
        assert!(f.validate(&state).is_err());
        f.request_revision = state.request_revision.clone();
        state.issued_on = Some(today);
        assert!(f.validate(&state).is_err());
        state.issued_on = None;
        state.requested_on = None;
        assert!(f.validate(&state).is_err()); // No second withdrawal.
        f.retract = None;
        assert_eq!(f.validate(&state).unwrap(), (None, false)); // Consent-only correction.
        state.consent = false;
        assert!(f.validate(&state).is_err()); // No-op correction.
        state.delivery_tracked = false;
        f.requested_on = today.to_string();
        assert!(f.validate(&state).is_err());
    }

    #[test]
    fn partial_delivery_rejects_missing_or_stale_observation() {
        let mut f = PartialDelivery {
            delivery_revision: "7:12:-:false".into(),
            handover: Handover {
                requested_on: String::new(),
                consent: "yes".into(),
                delivered_on: String::new(),
                channel: String::new(),
                signed: None,
            },
        };
        assert!(f.verify("7:12:-:false").is_ok());
        assert!(f.verify("7:12:8:false").is_err()); // First tracking row.
        assert!(f.verify("8:12:-:false").is_err()); // Another receipt.
        assert!(f.verify("7:13:-:false").is_err()); // Another due.
        assert!(f.verify("7:12:-:true").is_err()); // Final receipt issued.
        f.delivery_revision = "7:12:8:false".into();
        assert!(f.verify("7:12:8:false").is_ok());
        assert!(f.verify("7:12:9:false").is_err()); // Another declaration, even equal facts.
        f.delivery_revision.clear();
        assert!(f.verify("7:12:8:false").is_err());
        assert!(f.verify("").is_err());
    }

    #[test]
    fn voluntary_delivery_requires_signature_date_and_consent_but_not_request() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let mut f = Handover {
            requested_on: String::new(),
            consent: "yes".into(),
            delivered_on: today.to_string(),
            channel: "email".into(),
            signed: Some("yes".into()),
        };
        let d = f.validate(today, Some(today), None).unwrap();
        assert!(d.requested.is_none());
        assert_eq!(d.delivered, Some(today));
        assert_eq!(
            f.validate(today, Some(today), Some(today))
                .unwrap()
                .requested,
            Some(today)
        );
        assert!(f.validate(today, None, None).is_err());
        f.consent = "no".into();
        assert!(f.validate(today, Some(today), None).is_err());
        f.channel = "paper".into();
        assert!(f.validate(today, Some(today), None).is_ok());
        f.signed = None;
        assert!(f.validate(today, Some(today), None).is_err());
        f.signed = Some("yes".into());
        f.delivered_on = today.pred_opt().unwrap().to_string();
        assert!(f.validate(today, Some(today), None).is_err());
        f.delivered_on = today.succ_opt().unwrap().to_string();
        assert!(f.validate(today, Some(today), None).is_err());
        f.requested_on = today.succ_opt().unwrap().to_string();
        f.delivered_on.clear();
        f.channel.clear();
        f.signed = None;
        assert!(f.validate(today, None, None).is_err());
        f.requested_on = today.to_string();
        assert!(f.validate(today, None, None).is_ok());
    }
}
