//! Receipt issuance owns the transaction from the first ledger read through archival.
use super::{
    AppError, PartialCredit, Result, due_amendments::IssuanceVersion, lock_due, receipt_data,
};
use crate::receipt;
use chrono::NaiveDate;
use sqlx::PgPool;

pub(super) async fn issue_full(
    pool: &PgPool,
    due_id: i64,
    issuance: &IssuanceVersion,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    if !lock_due(&mut tx, due_id).await? {
        issuance.verify(&mut tx, due_id).await?;
        let d = receipt_data(&mut tx, due_id).await?;
        let last_payment = d.full_payment_date()?;
        let now: NaiveDate = sqlx::query_scalar("SELECT current_date")
            .fetch_one(&mut *tx)
            .await?;
        let pdf = d.pdf(last_payment, now, None)?;
        sqlx::query(
            "INSERT INTO receipts(due_id,issued_on,pdf,tenant_name_at_issue) VALUES($1,$2,$3,$4)",
        )
        .bind(due_id)
        .bind(now)
        .bind(pdf)
        .bind(&d.tenant_name)
        .execute(&mut *tx)
        .await?;
        // Preserve earlier request/consent. Historical and idempotent issuance
        // retries must not create tracking by themselves.
        sqlx::query("INSERT INTO receipt_requests(due_id,email_agreed) VALUES($1,false) ON CONFLICT(due_id) DO NOTHING")
            .bind(due_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn issue_partial(
    pool: &PgPool,
    payment_id: i64,
    issuance: &IssuanceVersion,
) -> Result<i64> {
    let mut tx = pool.begin().await?;
    let due_id: i64 = sqlx::query_scalar("SELECT due_id FROM allocated_payments WHERE id=$1")
        .bind(payment_id)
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
    .bind(payment_id)
    .bind(due_id)
    .fetch_one(&mut *tx)
    .await?;
    if !p.receipt_issued {
        issuance.verify(&mut tx, due_id).await?;
        p.validate_new_receipt(final_issued)?;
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
            .bind(payment_id)
            .bind(today)
            .bind(pdf)
            .bind(&d.tenant_name).bind(p.paid_to_date)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO payment_receipt_deliveries(payment_id) VALUES($1)")
            .bind(payment_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(due_id)
}
