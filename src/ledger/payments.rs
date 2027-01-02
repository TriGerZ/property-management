//! Recording a confirmed direct credit owns the transaction and its check order.
use super::{
    DueId, LedgerError, Result,
    postgres::{
        business_date, insert_confirmed_payment, lock_due, payment_reference_exists,
        protect_history, verify_payment_version,
    },
};
use chrono::NaiveDate;
use sqlx::PgPool;

/// Record a confirmed, validated credit. The caller has parsed positive cents,
/// normalized the reference, and checked that the selected due ID is positive.
/// The business date uses PostgreSQL, as do the guarded accounting writes.
pub(crate) async fn record_confirmed_credit(
    pool: &PgPool,
    due_id: DueId,
    observed_version: &str,
    reference: &str,
    received_on: NaiveDate,
    amount: i64,
) -> Result<()> {
    let today = {
        let mut connection = pool.acquire().await?;
        business_date(&mut connection).await?
    };
    if received_on > today {
        return Err(LedgerError::InvalidCreditDate);
    }
    let mut tx = pool.begin().await?;
    let issued = lock_due(&mut tx, due_id).await?;
    // A replayed form remains a duplicate after a payment or receipt changed
    // the observed snapshot. The unique constraint also covers cross-route races.
    let duplicate = payment_reference_exists(&mut tx, reference).await?;
    if duplicate {
        return Err(LedgerError::DuplicatePaymentReference);
    }
    if issued {
        return Err(LedgerError::ReceiptAlreadyIssued);
    }
    verify_payment_version(&mut tx, due_id, observed_version).await?;
    let payment_id =
        insert_confirmed_payment(&mut tx, due_id, reference, received_on, amount).await?;
    protect_history(&mut tx, due_id, received_on, payment_id).await?;
    tx.commit().await?;
    Ok(())
}
