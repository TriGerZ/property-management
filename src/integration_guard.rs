// The integration runner must prove it owns a disposable app before making any writes.
// This endpoint returns 404 on normal installations and on every unexpected database.
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use sqlx::PgPool;

const TOKEN_HEADER: &str = "x-integration-test-token";

fn token_matches(configured: Option<&str>, provided: Option<&str>) -> bool {
    configured.is_some_and(|token| token.len() >= 32 && Some(token) == provided)
}

fn disposable_database(database: &str) -> bool {
    matches!(database, "property_management_test" | "portfolio_demo")
}

pub async fn check(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let token = std::env::var("INTEGRATION_TEST_TOKEN").ok();
    let provided = headers
        .get(TOKEN_HEADER)
        .and_then(|value| value.to_str().ok());
    if !token_matches(token.as_deref(), provided) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(database) = sqlx::query_scalar::<_, String>("SELECT current_database()")
        .fetch_one(&pool)
        .await
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !disposable_database(&database) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(empty) = sqlx::query_scalar::<_, bool>(
        "SELECT NOT (EXISTS (SELECT FROM landlord) OR EXISTS (SELECT FROM properties)
         OR EXISTS (SELECT FROM leases) OR EXISTS (SELECT FROM rent_dues)
         OR EXISTS (SELECT FROM payments) OR EXISTS (SELECT FROM receipts)
         OR EXISTS (SELECT FROM payment_receipts))",
    )
    .fetch_one(&pool)
    .await
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if empty {
        "property-management:disposable-empty".into_response()
    } else {
        "property-management:disposable-ready".into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_long_exact_configured_token_enables_the_guard() {
        let token = "fictional-test-token-1234567890123456789";
        assert!(token_matches(Some(token), Some(token)));
        assert!(!token_matches(None, Some(token)));
        assert!(!token_matches(Some(token), None));
        assert!(!token_matches(Some(token), Some("wrong")));
        assert!(!token_matches(Some("short"), Some("short")));
    }

    #[test]
    fn only_disposable_database_names_are_allowed() {
        assert!(disposable_database("property_management_test"));
        assert!(disposable_database("portfolio_demo"));
        for database in [
            "property_management",
            "postgres",
            "portfolio_demo_backup",
            "",
        ] {
            assert!(!disposable_database(database));
        }
    }
}
