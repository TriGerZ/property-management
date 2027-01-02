//! Embedded assets and process/database probes.
use axum::{
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
};
use sqlx::PgPool;

pub async fn live() -> &'static str {
    "OK"
}

pub async fn style() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../../static/style.css"),
    )
}
pub async fn identity_mark() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/svg+xml")],
        include_str!("../../static/identity-mark.svg"),
    )
}
pub async fn ready(State(pool): State<PgPool>) -> StatusCode {
    if sqlx::query_scalar::<_, bool>("SELECT current_setting('TimeZone') = 'Europe/Paris'")
        .fetch_one(&pool)
        .await
        .unwrap_or(false)
    {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

pub async fn script() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../../static/app.js"),
    )
}
