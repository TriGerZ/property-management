use axum::{
    Router,
    routing::{get, post},
};
use sqlx::postgres::PgPoolOptions;
use std::{env, net::SocketAddr};

mod receipt;
mod web;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt().init();
    let database_url = env::var("DATABASE_URL")?;
    let bind: SocketAddr = env::var("BIND_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8080".into())
        .parse()?;
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await?;
    sqlx::migrate!().run(&pool).await?;
    let app = Router::new()
        .route("/", get(web::dashboard))
        .route("/style.css", get(web::style))
        .route("/livez", get(|| async { "OK" }))
        .route("/readyz", get(web::ready))
        .route("/properties", post(web::create_property))
        .route("/leases", post(web::create_lease))
        .route("/dues", post(web::create_due))
        .route("/payments", post(web::create_payment))
        .route(
            "/receipts/{id}",
            get(web::download_receipt).post(web::issue_receipt),
        )
        .layer(axum::middleware::from_fn(web::local_only))
        .with_state(pool);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(%bind, "Application locale démarrée");
    axum::serve(listener, app).await?;
    Ok(())
}
