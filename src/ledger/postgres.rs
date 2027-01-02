//! Shared PostgreSQL guards on the caller's connection; no transaction ownership.
use super::{DueId, LedgerError, PaymentId, Result};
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
pub(crate) async fn lock_due(db: &mut sqlx::PgConnection, id: DueId) -> Result<bool> {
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
    id: DueId,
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
    due: DueId,
    date: NaiveDate,
    id: PaymentId,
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

pub(crate) use {partial_refund_history_sql, partial_refund_prefix_sql};

#[derive(FromRow)]
pub(super) struct ReceiptData {
    pub(super) landlord_name: String,
    pub(super) landlord_address: String,
    pub(super) receipt_city: String,
    pub(super) tenant_name: String,
    pub(super) tenant_postal_address: String,
    pub(super) address: String,
    pub(super) period_start: NaiveDate,
    pub(super) period_end: NaiveDate,
    pub(super) last_payment: Option<NaiveDate>,
    pub(super) charge_type: String,
    pub(super) rent_cents: i64,
    pub(super) charges_cents: i64,
    pub(super) paid_cents: i64,
    pub(super) demo: bool,
}
#[derive(FromRow)]
pub(super) struct PartialCredit {
    pub(super) received_on: NaiveDate,
    pub(super) amount_cents: i64,
    pub(super) paid_to_date: i64,
    pub(super) receipt_eligible: bool,
    pub(super) receipt_refund_prefix: bool,
    pub(super) receipt_issued: bool,
}

pub(super) async fn receipt_data(db: &mut sqlx::PgConnection, id: DueId) -> Result<ReceiptData> {
    sqlx::query_as::<_,ReceiptData>(
            "SELECT coalesce(d.owner_name,'') AS landlord_name,coalesce(d.owner_address,'') AS landlord_address,
             coalesce(owner.receipt_city,'') receipt_city,d.tenant_name,d.tenant_address tenant_postal_address,
             d.rental_address AS address,d.period_start,d.period_end,l.last_payment,coalesce(d.charge_type,'') charge_type,
             d.rent_cents,d.charges_cents,l.paid AS paid_cents,current_database()='portfolio_demo' demo
             FROM rent_dues d JOIN rent_ledger l ON l.id=d.id LEFT JOIN landlord owner ON true
             WHERE d.id=$1 AND d.identity_confirmed"
        ).bind(id).fetch_optional(db).await?.ok_or(LedgerError::UnconfirmedReceiptIdentity)
}

pub(super) async fn business_date(db: &mut PgConnection) -> Result<NaiveDate> {
    Ok(sqlx::query_scalar("SELECT current_date")
        .fetch_one(db)
        .await?)
}

pub(super) async fn payment_reference_exists(
    db: &mut PgConnection,
    reference: &str,
) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM payments WHERE external_reference=$1)")
            .bind(reference)
            .fetch_one(db)
            .await?,
    )
}

pub(super) async fn insert_confirmed_payment(
    db: &mut PgConnection,
    due_id: DueId,
    reference: &str,
    received_on: NaiveDate,
    amount: i64,
) -> Result<PaymentId> {
    sqlx::query_scalar::<_,PaymentId>(
        "INSERT INTO payments(due_id,external_reference,received_on,amount_cents) VALUES($1,$2,$3,$4)
         ON CONFLICT (external_reference) DO NOTHING RETURNING id",
    )
    .bind(due_id)
    .bind(reference)
    .bind(received_on)
    .bind(amount)
    .fetch_optional(db)
    .await?.ok_or(LedgerError::DuplicatePaymentReference)
}

pub(super) async fn allocated_due_for_payment(
    db: &mut PgConnection,
    payment_id: PaymentId,
) -> Result<DueId> {
    sqlx::query_scalar("SELECT due_id FROM allocated_payments WHERE id=$1")
        .bind(payment_id)
        .fetch_optional(db)
        .await?
        .ok_or(LedgerError::Missing)
}

pub(super) async fn partial_credit(
    db: &mut PgConnection,
    payment_id: PaymentId,
    due_id: DueId,
) -> Result<PartialCredit> {
    Ok(sqlx::query_as::<_, PartialCredit>(concat!(
        "SELECT received_on,amount_cents,paid_to_date,receipt_eligible,receipt_issued,",
        partial_refund_prefix_sql!(),
        " FROM ",
        partial_refund_history_sql!(),
        " WHERE payment_id=$1 AND ledger.due_id=$2"
    ))
    .bind(payment_id)
    .bind(due_id)
    .fetch_one(db)
    .await?)
}

pub(super) async fn archive_full(
    db: &mut PgConnection,
    due_id: DueId,
    issued_on: NaiveDate,
    pdf: Vec<u8>,
    tenant_name: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO receipts(due_id,issued_on,pdf,tenant_name_at_issue) VALUES($1,$2,$3,$4)",
    )
    .bind(due_id)
    .bind(issued_on)
    .bind(pdf)
    .bind(tenant_name)
    .execute(&mut *db)
    .await?;
    // Preserve earlier request/consent. Historical and idempotent issuance
    // retries must not create tracking by themselves.
    sqlx::query("INSERT INTO receipt_requests(due_id,email_agreed) VALUES($1,false) ON CONFLICT(due_id) DO NOTHING")
        .bind(due_id).execute(db).await?;
    Ok(())
}

pub(super) async fn archive_partial(
    db: &mut PgConnection,
    payment_id: PaymentId,
    issued_on: NaiveDate,
    pdf: Vec<u8>,
    tenant_name: &str,
    paid_to_date: i64,
) -> Result<()> {
    sqlx::query("INSERT INTO payment_receipts(payment_id,issued_on,pdf,tenant_name_at_issue,paid_at_issue) VALUES($1,$2,$3,$4,$5)")
        .bind(payment_id)
        .bind(issued_on)
        .bind(pdf)
        .bind(tenant_name).bind(paid_to_date)
        .execute(&mut *db)
        .await?;
    sqlx::query("INSERT INTO payment_receipt_deliveries(payment_id) VALUES($1)")
        .bind(payment_id)
        .execute(db)
        .await?;
    Ok(())
}

impl Snapshot {
    pub(crate) fn matches_issuance_observation(&self, observed: Option<&str>) -> bool {
        match observed {
            Some(version) => version == self.version,
            None => !self.has_amendments,
        }
    }
}

pub(super) async fn verify_issuance_version(
    db: &mut PgConnection,
    id: DueId,
    observed: Option<&str>,
) -> Result<()> {
    let snapshot: Snapshot = sqlx::query_as(SNAPSHOT).bind(id).fetch_one(db).await?;
    if !snapshot.matches_issuance_observation(observed) {
        return Err(LedgerError::StaleIssuanceVersion);
    }
    Ok(())
}
