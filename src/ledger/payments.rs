//! Recording a confirmed direct credit owns the transaction and its check order.
use super::{
    LedgerError, Result,
    postgres::{lock_due, protect_history, verify_payment_version},
};
use chrono::NaiveDate;
use sqlx::PgPool;

/// Record a confirmed, validated credit. The caller has parsed positive cents,
/// normalized the reference, and checked that the selected due ID is positive.
/// The business date uses PostgreSQL, as do the guarded accounting writes.
pub(crate) async fn record_confirmed_credit(
    pool: &PgPool,
    due_id: i64,
    observed_version: &str,
    reference: &str,
    received_on: NaiveDate,
    amount: i64,
) -> Result<()> {
    let today: NaiveDate = sqlx::query_scalar("SELECT current_date")
        .fetch_one(pool)
        .await?;
    if received_on > today {
        return Err(LedgerError::InvalidCreditDate);
    }
    let mut tx = pool.begin().await?;
    let issued = lock_due(&mut tx, due_id).await?;
    // A replayed form remains a duplicate after a payment or receipt changed
    // the observed snapshot. The unique constraint also covers cross-route races.
    let duplicate: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM payments WHERE external_reference=$1)")
            .bind(reference)
            .fetch_one(&mut *tx)
            .await?;
    if duplicate {
        return Err(LedgerError::DuplicatePaymentReference);
    }
    if issued {
        return Err(LedgerError::ReceiptAlreadyIssued);
    }
    verify_payment_version(&mut tx, due_id, observed_version).await?;
    let payment_id = sqlx::query_scalar::<_,i64>(
        "INSERT INTO payments(due_id,external_reference,received_on,amount_cents) VALUES($1,$2,$3,$4)
         ON CONFLICT (external_reference) DO NOTHING RETURNING id",
    )
    .bind(due_id)
    .bind(reference)
    .bind(received_on)
    .bind(amount)
    .fetch_optional(&mut *tx)
    .await?.ok_or(LedgerError::DuplicatePaymentReference)?;
    protect_history(&mut tx, due_id, received_on, payment_id).await?;
    tx.commit().await?;
    Ok(())
}
