use super::super::{
    AppError, detail, http::database_error_status, local_only, pages::PageQuery, recover_forms,
};
use super::closed_pool;
use axum::{
    body::Body,
    extract::{Path, Query, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Redirect},
};

#[tokio::test]
async fn web_errors_preserve_status_and_do_not_leak_database_details() {
    let cases = [
        (
            AppError::Invalid("Champ invalide"),
            StatusCode::BAD_REQUEST,
            "Champ invalide",
        ),
        (
            AppError::Missing,
            StatusCode::NOT_FOUND,
            "Élément introuvable",
        ),
        (
            AppError::DuplicatePaymentReference,
            StatusCode::CONFLICT,
            "Cette référence de paiement existe déjà",
        ),
        (
            AppError::Database(sqlx::Error::Protocol("secret connection details".into())),
            StatusCode::INTERNAL_SERVER_ERROR,
            "Erreur interne",
        ),
        (
            AppError::Database(sqlx::Error::RowNotFound),
            StatusCode::NOT_FOUND,
            "Élément introuvable",
        ),
        (
            AppError::Database(sqlx::Error::PoolClosed),
            StatusCode::SERVICE_UNAVAILABLE,
            "Service temporairement indisponible",
        ),
        (
            AppError::Database(sqlx::Error::Io(std::io::Error::other(
                "secret connection details",
            ))),
            StatusCode::SERVICE_UNAVAILABLE,
            "Service temporairement indisponible",
        ),
    ];
    for (error, status, message) in cases {
        let response = error.into_response();
        assert_eq!(response.status(), status);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let body = std::str::from_utf8(&body).unwrap();
        assert!(body.contains(message));
        assert!(!body.contains("secret connection details"));
    }
}

#[tokio::test]
async fn local_middleware_rejects_external_hosts_and_cross_origin_writes() {
    use axum::http::Method;
    use tower::ServiceExt;
    let app = crate::router(closed_pool().await);
    let cases = [
        (Method::GET, Some("localhost:8080"), None, StatusCode::OK),
        (Method::HEAD, Some("127.0.0.1:8082"), None, StatusCode::OK),
        (Method::GET, None, None, StatusCode::FORBIDDEN),
        (
            Method::GET,
            Some("localhost.example.com"),
            None,
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            Some("localhost:8080"),
            None,
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            Some("localhost:8080"),
            Some("https://example.com"),
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            Some("localhost:8080"),
            Some("http://localhost:8081"),
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            Some("localhost:8080"),
            Some("http://localhost:8080"),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
        (
            Method::DELETE,
            Some("127.0.0.1:8082"),
            Some("http://127.0.0.1:8082"),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    ];
    for (method, host, origin, expected) in cases {
        let mut request = Request::builder().method(method.clone()).uri("/livez");
        if let Some(host) = host {
            request = request.header(header::HOST, host);
        }
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            expected,
            "{method}, {host:?}, {origin:?}"
        );
        if expected != StatusCode::FORBIDDEN {
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            assert_eq!(
                response.headers()[header::X_CONTENT_TYPE_OPTIONS],
                "nosniff"
            );
            assert_eq!(response.headers()[header::X_FRAME_OPTIONS], "DENY");
            let policy = response.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap();
            assert!(policy.contains("frame-ancestors 'none'"));
            assert!(policy.contains("form-action 'self'"));
        }
    }
}

#[tokio::test]
async fn malformed_property_routes_return_not_found_without_database_access() {
    use std::collections::HashMap;
    let pool = closed_pool().await;
    for params in [
        HashMap::new(),
        HashMap::from([("id".into(), "not-a-number".into())]),
        HashMap::from([("id".into(), "-1".into())]),
        HashMap::from([
            ("id".into(), "1".into()),
            ("section".into(), "unknown".into()),
        ]),
    ] {
        assert!(matches!(
            detail(
                State(pool.clone()),
                Path(params),
                Query(PageQuery::default())
            )
            .await,
            Err(AppError::Missing)
        ));
    }
}

#[test]
fn postgres_sqlstates_distinguish_invalid_conflict_unavailable_and_internal() {
    for (code, status) in [
        ("23505", StatusCode::CONFLICT),
        ("23P01", StatusCode::CONFLICT),
        ("23514", StatusCode::BAD_REQUEST),
        ("23503", StatusCode::BAD_REQUEST),
        ("22P02", StatusCode::BAD_REQUEST),
        ("08006", StatusCode::SERVICE_UNAVAILABLE),
        ("57P03", StatusCode::SERVICE_UNAVAILABLE),
        ("42601", StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        assert_eq!(database_error_status(Some(code)), status, "{code}");
    }
    assert_eq!(
        database_error_status(None),
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

#[tokio::test]
async fn real_router_serves_assets_probes_and_rejects_bad_routes_and_forms() {
    use tower::ServiceExt;
    let app = crate::router(closed_pool().await);
    for (path, status, content_type) in [
        ("/livez", StatusCode::OK, "text/plain"),
        ("/readyz", StatusCode::SERVICE_UNAVAILABLE, ""),
        ("/style.css", StatusCode::OK, "text/css"),
        ("/app.js", StatusCode::OK, "text/javascript"),
        ("/identity-mark.svg", StatusCode::OK, "image/svg+xml"),
        ("/unknown", StatusCode::NOT_FOUND, ""),
        ("/properties/not-an-id", StatusCode::NOT_FOUND, ""),
        ("/properties/1/unknown", StatusCode::NOT_FOUND, ""),
        ("/rent/not-an-id", StatusCode::BAD_REQUEST, ""),
        ("/payments", StatusCode::METHOD_NOT_ALLOWED, ""),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header(header::HOST, "localhost:8080")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{path}");
        if !content_type.is_empty() {
            assert!(
                response.headers()[header::CONTENT_TYPE]
                    .to_str()
                    .unwrap()
                    .starts_with(content_type),
                "{path}"
            );
            assert!(
                !axum::body::to_bytes(response.into_body(), 1_000_000)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }
    for (path, fields, status) in [
        (
            "/settings",
            "name=&address=&email=&phone=",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/settings",
            "name=Example&address=&email=&phone=&profile_version=new",
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            "/payments",
            "due_id=1&amount=no&external_reference=TEST&received_on=2025-01-05",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/payments",
            "due_id=1&received_on=invalid",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header(header::HOST, "localhost:8080")
                    .header(header::ORIGIN, "http://localhost:8080")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(fields))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{path}: {fields}");
        let body = axum::body::to_bytes(response.into_body(), 1_000_000)
            .await
            .unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains("id=\"form-error\""));
        assert!(html.contains("/style.css"));
        if status.is_server_error() {
            assert!(html.contains("Résultat à vérifier"));
            assert!(!html.contains("Opération non enregistrée"));
            assert!(!html.contains("<form"));
        }
    }
}

#[tokio::test]
async fn ledger_routes_report_unavailable_storage_without_acknowledging_writes() {
    use tower::ServiceExt;
    let app = crate::router(closed_pool().await);
    for (path, body) in [
        ("/", None),
        ("/properties/1", None),
        ("/rent/1", None),
        ("/receipts/1", None),
        ("/payment-receipts/1", None),
        ("/receipts/1", Some("")),
        ("/payment-receipts/1", Some("")),
        (
            "/properties",
            Some("id=0&label=Test&address=Test&kind=Studio&rooms=1&surface=30&ownership=personal"),
        ),
        (
            "/properties",
            Some(
                "id=1&label=Test&address=Test&kind=Studio&rooms=1&surface=30&ownership=sci&use_profile=false&landlord_name=Test&landlord_address=Test&property_version=123",
            ),
        ),
        (
            "/leases",
            Some(
                "id=1&property_id=1&tenant_name=Example&tenant_email=&kind=empty&charge_type=flat&due_day=1&deposit=900&rent=900&charges=100&start_on=2024-01-01&end_on=2024-02-01&retire_unpaid=true",
            ),
        ),
        (
            "/partial",
            Some(
                "lease_id=1&start=2024-01-01&end=2024-01-10&due_on=2024-01-01&rent=10&charges=0&charge_type=flat",
            ),
        ),
        (
            "/payments",
            Some("due_id=1&amount=100&received_on=2024-01-01&external_reference=TEST"),
        ),
        (
            "/payments/1/corrections",
            Some("due_id=1&revision=0&kind=transfer&target=2&reason=Test"),
        ),
        (
            "/payments/1/corrections",
            Some("due_id=1&revision=0&kind=reverse&reason=Test"),
        ),
        (
            "/rent/1/identity",
            Some(
                "ownership=personal&tenant_name=Example&tenant_address=Test&rental_address=Test&owner_name=Owner&owner_address=Test",
            ),
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(if body.is_some() { "POST" } else { "GET" })
                    .uri(path)
                    .header(header::HOST, "localhost:8080")
                    .header(header::ORIGIN, "http://localhost:8080")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body.unwrap_or_default()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
    }
}

#[tokio::test]
async fn failed_form_server_response_does_not_invite_replay() {
    use axum::{Router, http::Method, middleware, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tower::ServiceExt;

    let calls = Arc::new(AtomicUsize::new(0));
    let internal = {
        let calls = calls.clone();
        move || {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                AppError::Database(sqlx::Error::Protocol(
                    "fictional private database detail".into(),
                ))
            }
        }
    };
    let unavailable = {
        let calls = calls.clone();
        move || {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                AppError::Database(sqlx::Error::PoolClosed)
            }
        }
    };
    let app = Router::new()
        .route("/settings", post(internal))
        .route("/payments", post(unavailable))
        .layer(middleware::from_fn_with_state(
            closed_pool().await,
            recover_forms,
        ))
        .layer(middleware::from_fn(local_only));
    let request = |path: &str, host: &str, origin: &str, body: String| {
        Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::HOST, host)
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap()
    };
    for (path, status) in [
        ("/settings", StatusCode::INTERNAL_SERVER_ERROR),
        ("/payments", StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let response = app
            .clone()
            .oneshot(request(
                path,
                "localhost:8080",
                "http://localhost:8080",
                "name=FICTIVE_PRIVATE_DRAFT&due_id=1".into(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        let body = axum::body::to_bytes(response.into_body(), 1_000_000)
            .await
            .unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains("Résultat à vérifier"));
        assert!(!html.contains("<form"));
        assert!(!html.contains("FICTIVE_PRIVATE_DRAFT"));
        assert!(!html.contains("fictional private database detail"));
        assert!(!html.contains("Opération non enregistrée"));
    }
    for (host, origin) in [
        ("other.invalid", "http://other.invalid"),
        ("localhost:8080", "http://other.invalid"),
    ] {
        let response = app
            .clone()
            .oneshot(request("/settings", host, origin, "name=Fictif".into()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let response = app
        .oneshot(request(
            "/settings",
            "localhost:8080",
            "http://localhost:8080",
            "x".repeat(2 * 1024 * 1024 + 1),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn rent_context_only_decorates_known_due_redirects_and_safe_recovery() {
    use axum::{
        Router,
        http::{StatusCode, header},
        middleware,
        routing::post,
    };
    use tower::ServiceExt;
    let app = Router::new()
        .route("/payments", post(|| async { Redirect::to("/rent/12") }))
        .route(
            "/receipts/12",
            post(|| async { Redirect::to("/rent/12#receipt-action") }),
        )
        .route(
            "/payments/7/corrections",
            post(|| async { Redirect::to("/rent/88") }),
        )
        .route(
            "/payment-receipts/7/delivery",
            post(|| async { Redirect::to("https://other.invalid/rent/12") }),
        )
        .route("/settings", post(|| async { Redirect::to("/rent/12") }))
        .route(
            "/rent/12/request",
            post(|| async { AppError::Database(sqlx::Error::PoolClosed) }),
        )
        .layer(middleware::from_fn_with_state(
            closed_pool().await,
            recover_forms,
        ));
    let context = "from=property&month=&filter=late&property=7&page=2";
    let request = |path: &str| {
        Request::builder()
            .method("POST")
            .uri(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("due_id=12"))
            .unwrap()
    };
    for (path, expected) in [
        (
            format!("/payments?{context}"),
            format!("/rent/12?{context}"),
        ),
        (
            format!("/receipts/12?version=12%3A1&{context}"),
            format!("/rent/12?{context}#receipt-action"),
        ),
        (
            format!("/payments/7/corrections?{context}"),
            format!("/rent/88?{context}"),
        ),
        (
            format!("/payment-receipts/7/delivery?{context}"),
            "https://other.invalid/rent/12".into(),
        ),
        (format!("/settings?{context}"), "/rent/12".into()),
        (
            "/payments?from=rent&month=2024-99&property=7".into(),
            "/rent/12".into(),
        ),
        (
            "/payments?from=rent&month=2026-%0A1&property=7".into(),
            "/rent/12".into(),
        ),
        (
            "/payments?from=rent&month=2026-%0D1&property=7".into(),
            "/rent/12".into(),
        ),
        (
            "/payments?from=rent&month=2026-%091&property=7".into(),
            "/rent/12".into(),
        ),
        (
            "/payments?from=rent&month=2026-%201&property=7".into(),
            "/rent/12".into(),
        ),
        ("/payments".into(), "/rent/12".into()),
    ] {
        let response = app.clone().oneshot(request(&path)).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
        assert_eq!(
            response.headers().get(header::LOCATION).unwrap(),
            expected.as_str(),
            "{path}"
        );
    }
    let response = app
        .oneshot(request(&format!("/rent/12/request?{context}")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(response.into_body(), 1_000_000)
        .await
        .unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(
        html.contains(
            "/rent/12?from=property&#38;month=&#38;filter=late&#38;property=7&#38;page=2"
        ),
        "{html}"
    );
    assert!(!html.contains("<form"));
}

#[tokio::test]
async fn diagnostics_exclude_request_data_and_error_details() {
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let logs = Capture::default();
    let writer = logs.clone();
    let subscriber = crate::diagnostics(move || writer.clone());
    // Another test may first log this same error on a thread without a subscriber.
    // Keep tracing in multi-dispatch mode so that thread cannot disable our events.
    let _other = tracing::Dispatch::new(tracing_subscriber::registry());
    let _guard = tracing::subscriber::set_default(subscriber);
    tracing::warn!(target: "sqlx::query", "SELECT PrivateSql");
    let app = crate::router(closed_pool().await);
    for (method, path, status) in [
        ("GET", "/livez?name=PrivateQuery", 200),
        ("GET", "/PrivatePath", 404),
        ("POST", "/receipts/987654321?version=PrivateVersion", 503),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("Host", "localhost")
            .header("Origin", "http://localhost")
            .header("Authorization", "Bearer PrivateCredential")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(Body::from("tenant_name=PrivateTenant"))
            .unwrap();
        assert_eq!(app.clone().oneshot(request).await.unwrap().status(), status);
    }
    let database = AppError::Database(sqlx::Error::Protocol("PrivateDatabase".into()));
    assert_eq!(database.into_response().status(), 500);
    let template = AppError::from(askama::Error::Custom("PrivateTemplate".into()));
    assert_eq!(template.into_response().status(), 500);
    assert!(crate::ledger::issuance::tests::invalid_receipt_pdf_for_diagnostics().is_err());
    let output = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(!output.contains("Private"));
    assert!(!output.contains("987654321"));
    for expected in [
        "route=/livez status=200",
        "route=unmatched status=404",
        "route=/receipts/{id} status=503",
        "elapsed_ms=",
        r#"failure="database""#,
        r#"failure="template""#,
        r#"failure="pdf""#,
    ] {
        assert!(output.contains(expected), "Missing {expected}");
    }
}
