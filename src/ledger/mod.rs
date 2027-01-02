//! Concrete ledger application operations, independent of HTTP and templates.
pub(crate) mod issuance;
pub(crate) mod payments;
pub(crate) mod postgres;

// Keep PostgreSQL bigint identities distinct throughout ledger operations.
// Typed SQLx helpers encode/decode the same values; the web boundary converts
// route and form IDs explicitly without changing the domain library.
#[derive(Clone, Copy, sqlx::Type)]
#[sqlx(transparent)]
pub(crate) struct DueId(pub(crate) i64);

#[derive(Clone, Copy, sqlx::Type)]
#[sqlx(transparent)]
pub(crate) struct PaymentId(pub(crate) i64);

#[derive(Debug)]
pub(crate) enum LedgerError {
    InvalidCreditDate,
    ProtectedDue,
    DuplicatePaymentReference,
    ReceiptAlreadyIssued,
    StaleDueVersion,
    ProtectedReceiptHistory,
    StaleIssuanceVersion,
    UnconfirmedReceiptIdentity,
    InvalidDue,
    NotFullySettled,
    MissingPaymentDate,
    PartialReceiptUnavailable,
    ManualPartialReceiptRequired,
    PdfRendering(&'static str),
    Missing,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for LedgerError {
    fn from(value: sqlx::Error) -> Self {
        Self::Database(value)
    }
}

type Result<T> = std::result::Result<T, LedgerError>;
