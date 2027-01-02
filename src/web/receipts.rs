//! HTTP issuance and archived PDF download routes.
use super::{AppError, Result, pdf_download};
use crate::ledger::{DueId, PaymentId, issuance};
use axum::{
    extract::{Path, Query, State},
    response::{Redirect, Response},
};
use serde::Deserialize;
use sqlx::PgPool;

#[derive(Deserialize)]
pub struct IssuanceVersion {
    version: Option<String>,
}

pub async fn issue_receipt(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Query(version): Query<IssuanceVersion>,
) -> Result<Redirect> {
    issuance::issue_full(&pool, DueId(id), version.version.as_deref()).await?;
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
    Query(version): Query<IssuanceVersion>,
) -> Result<Redirect> {
    let due_id = issuance::issue_partial(&pool, PaymentId(id), version.version.as_deref()).await?;
    Ok(Redirect::to(&format!("/rent/{}#payment-{id}", due_id.0)))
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
