//! HTTP request guards, error mapping and file responses.

use crate::ledger::LedgerError;

use axum::{
    body::Body,
    extract::{MatchedPath, Request},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

// Use only router-defined templates. A raw URI can contain tenant data.
pub async fn trace_request(req: Request, next: Next) -> Response {
    let route = req.extensions().get::<MatchedPath>().cloned();
    let started = std::time::Instant::now();
    let response = next.run(req).await;
    tracing::info!(
        route = %route.as_ref().map_or("unmatched", MatchedPath::as_str),
        status = response.status().as_u16(),
        elapsed_ms = started.elapsed().as_millis(),
        "Request completed"
    );
    response
}

pub async fn local_only(req: Request<Body>, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let authority = host.split(':').next().unwrap_or_default();
    if !matches!(authority, "localhost" | "127.0.0.1") {
        return StatusCode::FORBIDDEN.into_response();
    }
    if req.method() != axum::http::Method::GET && req.method() != axum::http::Method::HEAD {
        let expected = format!("http://{host}");
        let origin = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok());
        if origin != Some(expected.as_str()) {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let mut response = next.run(req).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
        .headers_mut()
        .insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'self'; style-src 'self'; frame-ancestors 'none'; form-action 'self'; base-uri 'none'"));
    response
}

#[derive(Debug)]
pub enum AppError {
    Invalid(&'static str),
    DuplicatePaymentReference,
    Database(sqlx::Error),
    Template,
    Missing,
}
impl From<sqlx::Error> for AppError {
    fn from(value: sqlx::Error) -> Self {
        Self::Database(value)
    }
}
impl From<LedgerError> for AppError {
    fn from(value: LedgerError) -> Self {
        match value {
            LedgerError::InvalidCreditDate => Self::Invalid("Montant ou date de crédit invalide"),
            LedgerError::ProtectedDue => {
                Self::Invalid("Décompte initial protégé : aucune nouvelle opération autorisée.")
            }
            LedgerError::DuplicatePaymentReference => Self::DuplicatePaymentReference,
            LedgerError::ReceiptAlreadyIssued => Self::Invalid(
                "Quittance déjà émise ; paiement supplémentaire à rapprocher séparément",
            ),
            LedgerError::StaleDueVersion => Self::Invalid(
                "L’échéance a changé. Vérifiez le nouveau décompte et les coordonnées avant de ressaisir le paiement.",
            ),
            LedgerError::ProtectedReceiptHistory => Self::Invalid(
                "Cette opération modifierait un reçu déjà émis. Vérifiez la chronologie des versements.",
            ),
            LedgerError::StaleIssuanceVersion => Self::Invalid(
                "Les données de l’échéance ont changé. Vérifiez le décompte et les coordonnées puis relancez la génération.",
            ),
            LedgerError::UnconfirmedReceiptIdentity => Self::Invalid(
                "Vérifiez les coordonnées historiques de cette échéance avant émission.",
            ),
            LedgerError::InvalidDue => Self::Invalid("Échéance invalide"),
            LedgerError::NotFullySettled => {
                Self::Invalid("Quittance impossible : paiement non intégralement rapproché")
            }
            LedgerError::MissingPaymentDate => Self::Invalid("Date de paiement manquante"),
            LedgerError::PartialReceiptUnavailable => Self::Invalid(
                "Reçu partiel indisponible : ce versement ne laisse pas de solde ou une quittance a déjà été émise.",
            ),
            LedgerError::ManualPartialReceiptRequired => {
                Self::Invalid(super::MANUAL_PARTIAL_RECEIPT)
            }
            LedgerError::PdfRendering(message) => Self::Invalid(message),
            LedgerError::Missing => Self::Missing,
            LedgerError::Database(error) => Self::Database(error),
        }
    }
}
impl From<askama::Error> for AppError {
    fn from(_: askama::Error) -> Self {
        Self::Template
    }
}
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Self::Invalid(msg) => (StatusCode::BAD_REQUEST, msg),
            Self::Missing => (StatusCode::NOT_FOUND, "Élément introuvable"),
            Self::DuplicatePaymentReference => (
                StatusCode::CONFLICT,
                "Cette référence de paiement existe déjà. Aucun paiement supplémentaire n’a été enregistré.",
            ),
            Self::Database(e) => {
                let code = e.as_database_error().and_then(|e| e.code());
                tracing::warn!(failure = "database", sqlstate = %code.as_deref().unwrap_or("unknown"), "Database operation failed");
                let status = match e {
                    sqlx::Error::RowNotFound => StatusCode::NOT_FOUND,
                    sqlx::Error::PoolClosed | sqlx::Error::PoolTimedOut | sqlx::Error::Io(_) => {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                    _ => database_error_status(code.as_deref()),
                };
                let message = match status {
                    StatusCode::NOT_FOUND => "Élément introuvable",
                    StatusCode::BAD_REQUEST => {
                        "Opération non enregistrée. Vérifiez les données saisies."
                    }
                    StatusCode::CONFLICT => {
                        "Opération non enregistrée. Vérifiez les références et les doublons."
                    }
                    StatusCode::SERVICE_UNAVAILABLE => {
                        "Service temporairement indisponible. Vérifiez le résultat enregistré avant de réessayer."
                    }
                    _ => "Erreur interne. Vérifiez le résultat enregistré avant de réessayer.",
                };
                (status, message)
            }
            Self::Template => {
                tracing::warn!(failure = "template", "Template rendering failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Erreur interne. Vérifiez le résultat enregistré avant de réessayer.",
                )
            }
        };
        let mut response = (status, message).into_response();
        response
            .extensions_mut()
            .insert(super::forms::ErrorMessage(message));
        response
    }
}
// Distinguish expected constraint failures from operational or programming errors.
pub(super) fn database_error_status(code: Option<&str>) -> StatusCode {
    match code {
        Some("23505" | "23P01" | "40001" | "40P01") => StatusCode::CONFLICT,
        Some("23502" | "23503" | "23514" | "22001" | "22003" | "22P02") => StatusCode::BAD_REQUEST,
        Some("57P01" | "57P02" | "57P03" | "53300") => StatusCode::SERVICE_UNAVAILABLE,
        Some(code) if code.starts_with("08") => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}
pub(super) type Result<T> = std::result::Result<T, AppError>;

pub(super) fn pdf_download(pdf: Vec<u8>, name: &str, id: i64) -> Result<Response> {
    let disposition = HeaderValue::from_str(&format!("attachment; filename={name}-{id}.pdf"))
        .map_err(|_| AppError::Invalid("Référence invalide"))?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/pdf"),
            ),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        pdf,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::super::forms::ErrorMessage;
    use super::*;

    #[tokio::test]
    async fn ledger_errors_preserve_french_status_and_recovery_message() {
        let cases = [
            (
                LedgerError::InvalidCreditDate,
                StatusCode::BAD_REQUEST,
                "Montant ou date de crédit invalide",
            ),
            (
                LedgerError::ProtectedDue,
                StatusCode::BAD_REQUEST,
                "Décompte initial protégé : aucune nouvelle opération autorisée.",
            ),
            (
                LedgerError::DuplicatePaymentReference,
                StatusCode::CONFLICT,
                "Cette référence de paiement existe déjà. Aucun paiement supplémentaire n’a été enregistré.",
            ),
            (
                LedgerError::ReceiptAlreadyIssued,
                StatusCode::BAD_REQUEST,
                "Quittance déjà émise ; paiement supplémentaire à rapprocher séparément",
            ),
            (
                LedgerError::StaleDueVersion,
                StatusCode::BAD_REQUEST,
                "L’échéance a changé. Vérifiez le nouveau décompte et les coordonnées avant de ressaisir le paiement.",
            ),
            (
                LedgerError::ProtectedReceiptHistory,
                StatusCode::BAD_REQUEST,
                "Cette opération modifierait un reçu déjà émis. Vérifiez la chronologie des versements.",
            ),
            (
                LedgerError::StaleIssuanceVersion,
                StatusCode::BAD_REQUEST,
                "Les données de l’échéance ont changé. Vérifiez le décompte et les coordonnées puis relancez la génération.",
            ),
            (
                LedgerError::UnconfirmedReceiptIdentity,
                StatusCode::BAD_REQUEST,
                "Vérifiez les coordonnées historiques de cette échéance avant émission.",
            ),
            (
                LedgerError::InvalidDue,
                StatusCode::BAD_REQUEST,
                "Échéance invalide",
            ),
            (
                LedgerError::NotFullySettled,
                StatusCode::BAD_REQUEST,
                "Quittance impossible : paiement non intégralement rapproché",
            ),
            (
                LedgerError::MissingPaymentDate,
                StatusCode::BAD_REQUEST,
                "Date de paiement manquante",
            ),
            (
                LedgerError::PartialReceiptUnavailable,
                StatusCode::BAD_REQUEST,
                "Reçu partiel indisponible : ce versement ne laisse pas de solde ou une quittance a déjà été émise.",
            ),
            (
                LedgerError::ManualPartialReceiptRequired,
                StatusCode::BAD_REQUEST,
                super::super::MANUAL_PARTIAL_RECEIPT,
            ),
            (
                LedgerError::PdfRendering("Montant invalide"),
                StatusCode::BAD_REQUEST,
                "Montant invalide",
            ),
            (
                LedgerError::Missing,
                StatusCode::NOT_FOUND,
                "Élément introuvable",
            ),
            (
                LedgerError::Database(sqlx::Error::RowNotFound),
                StatusCode::NOT_FOUND,
                "Élément introuvable",
            ),
            (
                LedgerError::Database(sqlx::Error::PoolClosed),
                StatusCode::SERVICE_UNAVAILABLE,
                "Service temporairement indisponible. Vérifiez le résultat enregistré avant de réessayer.",
            ),
            (
                LedgerError::Database(sqlx::Error::Protocol("FICTITIOUS CONNECTION VALUE".into())),
                StatusCode::INTERNAL_SERVER_ERROR,
                "Erreur interne. Vérifiez le résultat enregistré avant de réessayer.",
            ),
        ];
        for (error, status, message) in cases {
            let response = AppError::from(error).into_response();
            assert_eq!(response.status(), status);
            assert_eq!(
                response.extensions().get::<ErrorMessage>().unwrap().0,
                message
            );
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            assert_eq!(body.as_ref(), message.as_bytes());
        }
    }
}
