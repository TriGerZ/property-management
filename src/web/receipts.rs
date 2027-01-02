//! HTTP issuance and archived PDF download routes.
use super::{AppError, Result, due_amendments, issuance, pdf_download};
use axum::{
    extract::{Path, Query, State},
    response::{Redirect, Response},
};
use sqlx::PgPool;

pub async fn issue_receipt(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Query(version): Query<due_amendments::IssuanceVersion>,
) -> Result<Redirect> {
    issuance::issue_full(&pool, id, &version).await?;
    Ok(Redirect::to(&format!("/rent/{id}#receipt-action")))
}
pub async fn download_receipt(State(pool): State<PgPool>, Path(id): Path<i64>) -> Result<Response> {
    let pdf: Vec<u8> = sqlx::query_scalar("SELECT pdf FROM receipts WHERE due_id=$1")
        .bind(id)
        .fetch_optional(&pool)
        .await?
        .ok_or(AppError::Missing)?;
    pdf_download(pdf, "quittance", id)
}

pub async fn issue_payment_receipt(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Query(version): Query<due_amendments::IssuanceVersion>,
) -> Result<Redirect> {
    let due_id = issuance::issue_partial(&pool, id, &version).await?;
    Ok(Redirect::to(&format!("/rent/{due_id}#payment-{id}")))
}

pub async fn download_payment_receipt(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
) -> Result<Response> {
    let pdf: Vec<u8> = sqlx::query_scalar("SELECT pdf FROM payment_receipts WHERE payment_id=$1")
        .bind(id)
        .fetch_optional(&pool)
        .await?
        .ok_or(AppError::Missing)?;
    pdf_download(pdf, "recu-paiement", id)
}
