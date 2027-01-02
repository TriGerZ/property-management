//! Concrete ledger application operations, independent of HTTP and templates.
pub(crate) mod payments;
pub(crate) mod postgres;

#[derive(Debug)]
pub(crate) enum LedgerError {
    InvalidCreditDate,
    ProtectedDue,
    DuplicatePaymentReference,
    ReceiptAlreadyIssued,
    StaleDueVersion,
    ProtectedReceiptHistory,
    Missing,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for LedgerError {
    fn from(value: sqlx::Error) -> Self {
        Self::Database(value)
    }
}

type Result<T> = std::result::Result<T, LedgerError>;
