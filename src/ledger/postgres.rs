//! Shared PostgreSQL guards on the caller's connection; no transaction ownership.
use super::{LedgerError, Result};
use chrono::NaiveDate;
use sqlx::{FromRow, PgConnection};

#[derive(FromRow)]
pub(crate) struct Snapshot {
    pub(crate) version: String,
    pub(crate) rent_cents: i64,
    pub(crate) charges_cents: i64,
    pub(crate) charge_type: String,
    pub(crate) due_on: NaiveDate,
    pub(crate) identity_confirmed: bool,
    pub(crate) ownership: String,
    pub(crate) owner_name: String,
    pub(crate) owner_address: String,
    pub(crate) rental_address: String,
    pub(crate) tenant_name: String,
    pub(crate) tenant_address: String,
    pub(crate) active_credit: bool,
    pub(crate) credit_history: bool,
    pub(crate) protected: bool,
    pub(crate) has_amendments: bool,
}

// Check the due and both original and revised credit links. Share the exact
// token expression with reallocation targets (the rent_dues alias is d).
macro_rules! due_version_sql {
    () => {
        "concat(d.id,':',d.xmin::text,':',coalesce((SELECT max(id) FROM payments p WHERE p.due_id=d.id),0),
    ':',coalesce((SELECT max(id) FROM payment_changes c WHERE c.from_due=d.id OR c.due_id=d.id),0))"
    };
}
pub(crate) use due_version_sql;

// Even a reversed or reallocated credit preserves the original owner's provenance.
pub(crate) const SNAPSHOT: &str = concat!(
    "SELECT ",
    due_version_sql!(),
    " version,d.rent_cents,d.charges_cents,
    coalesce(d.charge_type,'') charge_type,d.due_on,d.identity_confirmed,d.ownership,
    coalesce(d.owner_name,'') owner_name,coalesce(d.owner_address,'') owner_address,
    d.rental_address,d.tenant_name,d.tenant_address,
    EXISTS(SELECT FROM allocated_payments p WHERE p.due_id=d.id) active_credit,
    (EXISTS(SELECT FROM payments p WHERE p.due_id=d.id) OR EXISTS(SELECT FROM payment_changes c
       WHERE c.from_due=d.id OR c.due_id=d.id)) credit_history,
    (d.cancelled_at IS NOT NULL OR d.reconciliation_required
     OR EXISTS(SELECT FROM receipts r WHERE r.due_id=d.id)
     OR EXISTS(SELECT FROM payment_receipt_ledger l WHERE l.due_id=d.id AND l.receipt_issued)) protected,
    EXISTS(SELECT FROM due_snapshot_changes h WHERE h.due_id=d.id) has_amendments
    FROM rent_dues d WHERE d.id=$1"
);

// Serialize both operations before reading the settlement or archived receipt.
pub(crate) async fn lock_due(db: &mut sqlx::PgConnection, id: i64) -> Result<bool> {
    let reconciliation_required: bool = sqlx::query_scalar(
        "SELECT reconciliation_required FROM rent_dues WHERE id=$1 AND cancelled_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(LedgerError::Missing)?;
    // Read under the same row lock as the departure confirmation. External
    // completion closes the task only; this initial due remains historical.
    if reconciliation_required {
        return Err(LedgerError::ProtectedDue);
    }
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM receipts WHERE due_id=$1)")
            .bind(id)
            .fetch_one(db)
            .await?,
    )
}

// Payment entry and reallocation always require the exact observed snapshot.
// The caller holds the due lock before reading this version.
pub(crate) async fn verify_payment_version(
    db: &mut PgConnection,
    id: i64,
    observed: &str,
) -> Result<()> {
    let current: Snapshot = sqlx::query_as(SNAPSHOT).bind(id).fetch_one(db).await?;
    if current.version != observed {
        return Err(LedgerError::StaleDueVersion);
    }
    Ok(())
}

// Caller holds the due lock. A same-day credit with a higher ID sorts after
// the archived prefix. This also protects receipts predating paid_at_issue.
pub(crate) async fn protect_history(
    db: &mut sqlx::PgConnection,
    due: i64,
    date: NaiveDate,
    id: i64,
) -> Result<()> {
    let protected: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM payment_receipt_ledger
        WHERE due_id=$1 AND receipt_issued AND (received_on,payment_id)>=($2,$3))",
    )
    .bind(due)
    .bind(date)
    .bind(id)
    .fetch_one(db)
    .await?;
    if protected {
        return Err(LedgerError::ProtectedReceiptHistory);
    }
    Ok(())
}
