use sqlx::postgres::PgPoolOptions;
use tracing_subscriber::prelude::*;
use web::router::router;

mod config;
mod integration_guard;
mod ledger;
mod receipt;
mod web;

fn diagnostics(
    writer: impl for<'a> tracing_subscriber::fmt::MakeWriter<'a> + Send + Sync + 'static,
) -> impl tracing::Subscriber + Send + Sync {
    // Exclude dependency diagnostics such as SQLx slow statement text.
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::filter::Targets::new()
                .with_target("property_management", tracing::Level::INFO),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(writer),
        )
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    diagnostics(std::io::stdout).init();
    let config::Config { database_url, bind } = config::Config::from_env()?;
    let pool = PgPoolOptions::new()
        .max_connections(5)
        // SQLx otherwise uses UTC even when PostgreSQL's server default is Paris.
        // Lease deadlines and receipt dates follow the French business calendar.
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET TIME ZONE 'Europe/Paris'")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&database_url)
        .await?;
    sqlx::migrate!().run(&pool).await?;
    let app = router(pool);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(%bind, "Local application started");
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    #[cfg(unix)]
    let shutdown = async move {
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    };
    #[cfg(not(unix))]
    let shutdown = tokio::signal::ctrl_c();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            if shutdown.await.is_err() {
                tracing::error!("Shutdown signal listener failed");
            }
            tracing::info!("Draining active requests");
        })
        .await?;
    Ok(())
}
