//! HTTP boundary for a confirmed direct credit.
use super::{AppError, Form, NaiveDate, PgPool, Redirect, Result, State, cents, required};
use crate::ledger::{DueId, payments::record_confirmed_credit};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct PaymentForm {
    pub(super) due_id: i64,
    #[serde(default)]
    pub(super) due_version: String,
    pub(super) external_reference: String,
    pub(super) received_on: NaiveDate,
    pub(super) amount: String,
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
    record_confirmed_credit(
        &pool,
        DueId(f.due_id),
        &f.due_version,
        reference,
        f.received_on,
        amount,
    )
    .await?;
    Ok(Redirect::to(&format!("/rent/{}", f.due_id)))
}
