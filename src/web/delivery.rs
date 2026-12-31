//! Track the operator's declarations about actual signed handover, not PDF generation.
use super::{AppError, Form, Path, PgPool, Redirect, Result, State, lock_due};
use chrono::NaiveDate;
use serde::Deserialize;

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
        let agreed = match self.consent.as_str() {
            "yes" => true,
            "no" => false,
            _ => return Err(AppError::Invalid("Accord invalide.")),
        };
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

pub async fn request(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(f): Form<Handover>,
) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    lock_due(&mut tx, id).await?;
    super::document_review::guard_standard(&mut tx, false, id).await?;
    let (today, issued_on, existing_request): (NaiveDate, Option<NaiveDate>, Option<NaiveDate>) =
        sqlx::query_as("SELECT current_date,(SELECT issued_on FROM receipts WHERE due_id=$1),(SELECT requested_on FROM receipt_requests WHERE due_id=$1)")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    let d = f.validate(today, issued_on, existing_request)?;
    if issued_on.is_none() && d.requested.is_none() && !d.agreed {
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

pub async fn partial_delivery(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(f): Form<Handover>,
) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    let due_id: i64 = sqlx::query_scalar("SELECT due_id FROM allocated_payments WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Missing)?;
    let final_issued = lock_due(&mut tx, due_id).await?;
    super::document_review::guard_standard(&mut tx, true, id).await?;
    // Recheck the archive against the locked due: an unissued or reallocated
    // payment cannot acquire a delivery record for the wrong document.
    let (today, issued_on): (NaiveDate, NaiveDate) = sqlx::query_as(
        "SELECT current_date,r.issued_on FROM payment_receipts r JOIN allocated_payments p ON p.id=r.payment_id WHERE r.payment_id=$1 AND p.due_id=$2",
    ).bind(id).bind(due_id).fetch_optional(&mut *tx).await?.ok_or(AppError::Invalid("Générez le reçu avant de renseigner sa remise."))?;
    let d = f.validate(today, Some(issued_on), None)?;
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
