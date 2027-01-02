//! Assemble the HTTP routes and middleware around the existing pool.
use crate::{integration_guard, web};
use axum::{
    Router,
    routing::{get, post},
};
use sqlx::PgPool;

pub(crate) fn router(pool: PgPool) -> Router {
    Router::new()
        .route("/", get(web::page))
        .route("/style.css", get(web::style))
        .route("/identity-mark.svg", get(web::identity_mark))
        .route("/livez", get(web::live))
        .route("/readyz", get(web::ready))
        .route("/integration-check", get(integration_guard::check))
        .route("/app.js", get(web::script))
        .route("/properties", get(web::page).post(web::property))
        .route("/properties/new", get(web::page))
        .route("/properties/{id}", get(web::detail))
        .route("/properties/{id}/{section}", get(web::detail))
        .route("/leases", post(web::lease))
        .route(
            "/leases/{id}/financial-history",
            get(web::audit_history::history),
        )
        .route(
            "/leases/{id}/review",
            get(web::compliance::review).post(web::compliance::save),
        )
        .route("/rent/{id}/request", post(web::delivery::request))
        .route(
            "/rent/{id}/request/correction",
            post(web::delivery::correct_request),
        )
        .route(
            "/bank-credits",
            get(web::bank_credits::page).post(web::bank_credits::create),
        )
        .route("/bank-credits/{id}", post(web::bank_credits::action))
        .route("/rent", get(web::page))
        .route("/rent/{id}", get(web::due_detail))
        .route("/partial", post(web::partial))
        .route("/documents", get(web::page))
        .route(
            "/documents/{kind}/{id}/correction",
            get(web::document_review::review).post(web::document_review::save),
        )
        .route(
            "/documents/{kind}/{id}/correction/{event}/pdf",
            post(web::document_review::upload),
        )
        .route(
            "/documents/rectification/{id}/pdf",
            get(web::document_review::download),
        )
        .route("/settings", get(web::page).post(web::settings))
        .route("/rent/{id}/identity", post(web::confirm_identity))
        .route("/rent/{id}/amendment", post(web::due_amendments::amend))
        .route(
            "/rent/{id}/reconciliation",
            post(web::confirm_reconciliation),
        )
        .route("/payments/{id}/corrections", post(web::correct_payment))
        .route("/payments", post(web::create_payment))
        .route(
            "/receipts/{id}",
            get(web::download_receipt).post(web::issue_receipt),
        )
        .route(
            "/payment-receipts/{id}",
            get(web::download_payment_receipt).post(web::issue_payment_receipt),
        )
        .route(
            "/payment-receipts/{id}/delivery",
            post(web::delivery::partial_delivery),
        )
        .layer(axum::middleware::from_fn_with_state(
            pool.clone(),
            web::recover_forms,
        ))
        .layer(axum::middleware::from_fn(web::local_only))
        .layer(axum::middleware::from_fn(web::trace_request))
        .with_state(pool)
}
