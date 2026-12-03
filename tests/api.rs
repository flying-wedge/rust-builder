#![warn(clippy::missing_docs_in_private_items)]

//! Router-level integration tests for the versioned HTTP API.
//!
//! These tests exercise the real Axum router with `tower::ServiceExt::oneshot`, so middleware,
//! extractors, validation, status codes, headers, and JSON error normalization all run. Each
//! test gets an isolated database; concurrency tests share one router intentionally.
//!
//! Helpers in this file deliberately stay small:
//! - [`test_app`] builds an in-memory app for ordinary behaviour;
//! - [`test_app_with_pool`] keeps a file-backed temp database alive for restart-style assertions;
//! - [`test_app_and_pool`] exposes the pool for tests that need to age rows or inspect SQL;
//! - [`send`]/[`send_with_headers`] centralize request construction and body decoding.
//!
//! Assertions focus on observable behaviour (status/body/headers), not internal SQL.

use std::collections::HashSet;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{TimeDelta, Utc};

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode},
};
use customer_hub::{
    AppSettings, build_app, build_app_with,
    config::{AuthRole, AuthToken},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::sqlite::SqlitePoolOptions;
use tower::ServiceExt;

/// Return the repository's static asset directory for the router.
fn static_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("static")
}

/// Build a router backed by a fresh in-memory SQLite database with migrations applied.
async fn test_app() -> Router {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("in-memory database");

    sqlx::migrate!("./migrations")
        .run(&db)
        .await
        .expect("migrations");

    build_app(db, static_dir())
}

/// Sequence used to keep file-backed test databases unique.
static NEXT_DATABASE: AtomicU64 = AtomicU64::new(0);

/// Temporary SQLite database removed on drop.
struct TempDatabase {
    /// Database file path.
    path: PathBuf,
}

impl TempDatabase {
    /// Create a unique temporary database path.
    fn new() -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after the unix epoch")
            .as_nanos();
        let sequence = NEXT_DATABASE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "customer-hub-api-{}-{unique}-{sequence}.db",
            std::process::id()
        ));
        Self { path }
    }
}

impl Drop for TempDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.path.display()));
        }
    }
}

/// Build a router backed by a file database, keeping the temp-file guard alive.
async fn test_app_with_pool() -> (Router, TempDatabase) {
    let database = TempDatabase::new();
    let db = customer_hub::connect_db(&format!("sqlite://{}", database.path.display()))
        .await
        .expect("file database");
    (build_app(db, static_dir()), database)
}

/// Build a router plus a handle to its in-memory pool for direct SQL assertions.
async fn test_app_and_pool() -> (Router, sqlx::SqlitePool) {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("in-memory database");
    sqlx::migrate!("./migrations")
        .run(&db)
        .await
        .expect("migrations");
    (build_app(db.clone(), static_dir()), db)
}

/// Build a router with a specific bearer token and Host allowlist.
async fn test_app_with_auth(token: &str) -> Router {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("in-memory database");
    sqlx::migrate!("./migrations")
        .run(&db)
        .await
        .expect("migrations");
    build_app_with(
        db,
        static_dir(),
        AppSettings {
            request_timeout: std::time::Duration::from_secs(15),
            max_body_bytes: 2 * 1024 * 1024,
            allowed_hosts: vec!["127.0.0.1".into()],
            auth_token: Some(token.into()),
            ..AppSettings::default()
        },
    )
}

/// Build a router with explicit settings against a fresh in-memory database.
async fn test_app_with_settings(settings: AppSettings) -> Router {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("in-memory database");
    sqlx::migrate!("./migrations")
        .run(&db)
        .await
        .expect("migrations");
    build_app_with(db, static_dir(), settings)
}

/// Send a request and return the status and parsed JSON body.
async fn send(app: &Router, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (status, _headers, value) = send_with_headers(app, method, uri, &[], body).await;
    (status, value)
}

/// Send a request with extra headers and return status, headers, and the parsed JSON body.
async fn send_with_headers(
    app: &Router,
    method: Method,
    uri: &str,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let host = extra_headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("host"))
        .map_or("127.0.0.1", |(_, value)| *value);
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", host)
        .header("content-type", "application/json");

    if body.is_some() {
        request = request.header("accept", "application/json");
    }
    for (name, value) in extra_headers {
        if !name.eq_ignore_ascii_case("host") {
            request = request.header(*name, *value);
        }
    }

    let response = app
        .clone()
        .oneshot(
            request
                .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
                .expect("request"),
        )
        .await
        .expect("response");

    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("response body")
        .to_bytes();

    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("JSON response")
    };

    (status, headers, value)
}

/// Send a raw-body request and return status, headers, and unframed bytes.
async fn send_bytes_with_headers(
    app: &Router,
    method: Method,
    uri: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let host = extra_headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("host"))
        .map_or("127.0.0.1", |(_, value)| *value);
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", host);
    let has_content_type = extra_headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    if body.is_some() && !has_content_type {
        request = request.header("content-type", "application/json");
    }
    for (name, value) in extra_headers {
        if !name.eq_ignore_ascii_case("host") {
            request = request.header(*name, *value);
        }
    }

    let response = app
        .clone()
        .oneshot(
            request
                .body(body.map_or_else(Body::empty, |value| Body::from(value.to_owned())))
                .expect("request"),
        )
        .await
        .expect("response");

    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("response body")
        .to_bytes()
        .to_vec();

    (status, headers, bytes)
}

/// GET a path without a JSON body and return the raw headers and bytes.
async fn get_raw(app: &Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(uri)
                .header("host", "127.0.0.1")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");

    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("response body")
        .to_bytes()
        .to_vec();

    (status, headers, bytes)
}

/// Send a request with a caller-controlled content type and raw body.
/// Send a request with caller-controlled content type and raw body.
async fn send_raw(
    app: &Router,
    method: Method,
    uri: &str,
    content_type: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, Vec<u8>) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1");
    if let Some(content_type) = content_type {
        request = request.header("content-type", content_type);
    }

    let response = app
        .clone()
        .oneshot(
            request
                .body(body.map_or_else(Body::empty, |value| Body::from(value.to_owned())))
                .expect("request"),
        )
        .await
        .expect("response");

    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("response body")
        .to_bytes()
        .to_vec();

    (status, bytes)
}

/// Build a complete valid create payload for tests.
fn customer_payload(email: &str, status: &str) -> Value {
    json!({
        "firstName": "Ada",
        "lastName": "Lovelace",
        "email": email,
        "phone": "+1 555 0100",
        "company": "Analytical Engines Ltd",
        "status": status,
        "notes": "Prefers email."
    })
}

#[tokio::test]
/// Cover create/read/list/update/delete plus the filtered stats endpoint.
async fn customer_crud_and_query_endpoints_work() {
    let app = test_app().await;

    let (status, health) = send(&app, Method::GET, "/api/v1/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health["status"], "ok");
    assert_eq!(health["database"], "connected");
    assert_eq!(health["apiVersion"], "v1");

    let (status, body) = send(&app, Method::GET, "/api/v1/customers", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 0);
    assert_eq!(body["customers"], json!([]));

    let (status, created) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("Ada@Example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["email"], "ada@example.com");
    assert_eq!(created["status"], "lead");
    assert_eq!(created["firstName"], "Ada");
    assert!(created["createdAt"].as_str().is_some());
    let id = created["id"].as_i64().expect("customer id");

    let (status, body) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("ADA@example.com", "active")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|message| message.contains("email"))
    );

    let (status, second) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(json!({
            "firstName": "Grace",
            "lastName": "Hopper",
            "email": "grace@example.com",
            "status": "active"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(second["status"], "active");
    assert!(second["phone"].is_null());

    let (status, body) = send(&app, Method::GET, "/api/v1/customers", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 2);
    assert_eq!(body["customers"][0]["firstName"], "Grace");

    let (status, body) = send(&app, Method::GET, "/api/v1/customers?q=LOVE", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
    assert_eq!(body["customers"][0]["firstName"], "Ada");

    let (status, body) = send(&app, Method::GET, "/api/v1/customers?status=active", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
    assert_eq!(body["customers"][0]["firstName"], "Grace");

    let (status, body) = send(&app, Method::GET, "/api/v1/customers/stats", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 2);
    assert_eq!(body["active"], 1);
    assert_eq!(body["leads"], 1);
    assert_eq!(body["inactive"], 0);

    let (status, body) = send(&app, Method::GET, &format!("/api/v1/customers/{id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lastName"], "Lovelace");

    let (status, updated) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/customers/{id}"),
        Some(json!({
            "firstName": "Augusta Ada",
            "lastName": "King",
            "email": "ada.king@example.com",
            "phone": "",
            "company": "Analytical Engines Ltd",
            "status": "inactive",
            "notes": "Countess of Lovelace."
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["firstName"], "Augusta Ada");
    assert_eq!(updated["status"], "inactive");
    assert!(updated["phone"].is_null());

    let (status, _) = send(
        &app,
        Method::PUT,
        "/api/v1/customers/9999",
        Some(customer_payload("missing@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = send(
        &app,
        Method::DELETE,
        &format!("/api/v1/customers/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(body.is_null());

    let (status, _) = send(&app, Method::GET, &format!("/api/v1/customers/{id}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = send(&app, Method::GET, "/api/v1/not-a-route", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body["error"].as_str().is_some());
}

#[tokio::test]
/// Reject missing names, invalid emails, unknown statuses, and overlong fields.
async fn invalid_customer_data_is_rejected() {
    let app = test_app().await;

    let (status, body) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(json!({
            "firstName": " ",
            "lastName": "Tester",
            "email": "not-an-email",
            "status": "lead"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "validation_failed");
    assert!(body["error"].as_str().is_some());
    assert!(body["requestId"].as_str().is_some());

    let (status, body) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("valid@example.com", "unknown")),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|message| message.contains("Status"))
    );

    let (status, _) = send(&app, Method::GET, "/api/v1/customers?status=bogus", None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/customers")
                .header("host", "127.0.0.1")
                .header("content-type", "application/json")
                .body(Body::from("{"))
                .expect("request"),
        )
        .await
        .expect("response");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("response body")
        .to_bytes();
    let body: Value = serde_json::from_slice(&bytes).expect("JSON error response");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|message| message.contains("JSON"))
    );
}

#[tokio::test]
/// Unversioned `/api` paths return the documented JSON 404 pointing at `/api/v1`.
async fn only_versioned_api_routes_are_served() {
    let app = test_app().await;

    let (status, health) = send(&app, Method::GET, "/api/v1/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health["apiVersion"], "v1");

    // The unversioned routes that existed before v1 must not silently keep working.
    for uri in ["/api/health", "/api/customers", "/api/customers/stats"] {
        let (status, body) = send(&app, Method::GET, uri, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri} should not be served");
        assert!(
            body["error"]
                .as_str()
                .is_some_and(|message| message.contains("/api/v1")),
            "{uri} should point callers at the versioned API"
        );
    }

    let (status, body) = send(&app, Method::GET, "/api/v2/customers", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body["error"].as_str().is_some());

    let (status, body) = send(&app, Method::GET, "/api/v1/customers/9999", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "not_found");
    assert!(body["error"].as_str().is_some());

    let (status, body) = send(&app, Method::GET, "/api", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "not_found");
}

#[tokio::test]
/// Liveness ignores the database while readiness proves a query succeeds.
async fn health_liveness_and_readiness_are_separate() {
    let app = test_app().await;

    let (status, live) = send(&app, Method::GET, "/api/v1/health/live", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live["status"], "ok");
    assert_eq!(live["apiVersion"], "v1");
    assert!(live.get("database").is_none());

    let (status, ready) = send(&app, Method::GET, "/api/v1/health/ready", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ready["database"], "connected");

    let (status, version) = send(&app, Method::GET, "/api/v1/version", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(version["apiVersion"], "v1");
    assert!(version["version"].as_str().is_some());

    let (status, _, metrics) =
        send_bytes_with_headers(&app, Method::GET, "/api/v1/metrics", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let metrics = String::from_utf8(metrics).expect("metrics text");
    assert!(metrics.contains("customer_hub_requests_total"));

    let (status, _) = send(&app, Method::GET, "/healthz", None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&app, Method::GET, "/readyz", None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send_with_headers(&app, Method::GET, "/docs", &[], None).await;
    assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
}

#[tokio::test]
/// Closing the pool breaks readiness but must not break liveness.
async fn liveness_survives_a_database_outage_but_readiness_fails() {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("in-memory database");
    sqlx::migrate!("./migrations")
        .run(&db)
        .await
        .expect("migrations");

    let app = build_app(db.clone(), static_dir());
    db.close().await;

    let (status, live) = send(&app, Method::GET, "/api/v1/health/live", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live["status"], "ok");

    for path in ["/api/v1/health", "/api/v1/health/ready"] {
        let (status, body) = send(&app, Method::GET, path, None).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        assert_eq!(body["code"], "internal_error");
    }
}

#[tokio::test]
/// Create returns Location/ETag; update bumps the version and rejects stale If-Match.
async fn create_returns_location_and_version_controls_updates() {
    let app = test_app().await;

    let (status, headers, created) = send_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers",
        &[],
        Some(customer_payload("versioned@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["version"], 1);
    let id = created["id"].as_i64().expect("customer id");
    assert_eq!(
        headers["location"],
        format!("/api/v1/customers/{id}").as_str()
    );

    let (status, _, updated) = send_with_headers(
        &app,
        Method::PUT,
        &format!("/api/v1/customers/{id}"),
        &[("if-match", "\"1\"")],
        Some(customer_payload("versioned@example.com", "active")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["version"], 2);

    let (status, _, conflict) = send_with_headers(
        &app,
        Method::PUT,
        &format!("/api/v1/customers/{id}"),
        &[("if-match", "\"1\"")],
        Some(customer_payload("versioned@example.com", "inactive")),
    )
    .await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(conflict["code"], "version_conflict");

    let (status, updated) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/customers/{id}"),
        Some(customer_payload("versioned@example.com", "inactive")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["version"], 3);
}

#[tokio::test]
/// PATCH merges fields and leaves omitted values unchanged.
async fn patch_updates_only_the_supplied_fields() {
    let app = test_app().await;

    let (status, created) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("patch@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_i64().expect("customer id");

    let (status, _, patched) = send_with_headers(
        &app,
        Method::PATCH,
        &format!("/api/v1/customers/{id}"),
        &[("if-match", "\"1\"")],
        Some(json!({ "lastName": "King" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(patched["firstName"], "Ada");
    assert_eq!(patched["lastName"], "King");
    assert_eq!(patched["phone"], "+1 555 0100");
    assert_eq!(patched["version"], 2);

    let (status, _, cleared) = send_with_headers(
        &app,
        Method::PATCH,
        &format!("/api/v1/customers/{id}"),
        &[],
        Some(json!({ "phone": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(cleared["phone"].is_null());
    assert_eq!(cleared["version"], 3);

    let (status, _, body) = send_with_headers(
        &app,
        Method::PATCH,
        &format!("/api/v1/customers/{id}"),
        &[],
        Some(json!({ "email": "not-an-email" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "validation_failed");

    let (status, _, _) = send_with_headers(
        &app,
        Method::PATCH,
        "/api/v1/customers/9999",
        &[],
        Some(json!({ "lastName": "Missing" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
/// Offset pagination reports the filtered total and does not leak beyond the page.
async fn list_supports_pagination_and_reports_total_matches() {
    let app = test_app().await;

    for index in 0..3 {
        let (status, _) = send(
            &app,
            Method::POST,
            "/api/v1/customers",
            Some(customer_payload(
                &format!("page-{index}@example.com"),
                "lead",
            )),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    let (status, page) = send(&app, Method::GET, "/api/v1/customers?limit=2", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 3);
    assert_eq!(page["limit"], 2);
    assert_eq!(page["offset"], 0);
    assert_eq!(page["hasMore"], true);
    assert_eq!(page["customers"].as_array().unwrap().len(), 2);

    let (status, page) = send(
        &app,
        Method::GET,
        "/api/v1/customers?limit=2&offset=2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 3);
    assert_eq!(page["hasMore"], false);
    assert_eq!(page["customers"].as_array().unwrap().len(), 1);

    for query in ["limit=0", "limit=201", "offset=-1", "offset=1000001"] {
        let (status, body) = send(
            &app,
            Method::GET,
            &format!("/api/v1/customers?{query}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
        assert_eq!(body["code"], "validation_failed");
    }
}

#[tokio::test]
/// Security, cache, CSP, and request-ID headers are present with the right policy.
async fn responses_include_security_cache_and_request_headers() {
    let app = test_app().await;

    let (status, headers, _) =
        send_with_headers(&app, Method::GET, "/api/v1/customers", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert!(headers.get("x-request-id").is_some());
    let policy = headers["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("object-src 'none'"));
    assert!(
        !policy.contains("unsafe-inline"),
        "the application keeps a strict inline-style policy"
    );
    assert_eq!(headers["cross-origin-opener-policy"], "same-origin");
    assert_eq!(headers["cross-origin-resource-policy"], "same-origin");

    let (status, headers, _) = get_raw(&app, "/swagger.html").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("style-src 'self' 'unsafe-inline'"),
        "Swagger UI injects a style element"
    );

    let (status, headers, _) = get_raw(&app, "/styles.css").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers["cache-control"], "no-cache",
        "asset cache busting is no longer manual"
    );

    let (status, headers, _) = get_raw(&app, "/js/api.js").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers["cache-control"], "no-cache",
        "unversioned ES modules must revalidate"
    );

    let (status, headers, _) = get_raw(&app, "/swagger/swagger-ui.css").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers["cache-control"], "no-cache",
        "vendored CSS is not versioned and must revalidate"
    );

    let (status, headers, _) = get_raw(&app, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["cache-control"], "no-cache");
}

#[tokio::test]
/// Path, method, media-type, and body-size rejections use the JSON envelope.
async fn framework_rejections_are_json() {
    let app = test_app().await;

    let (status, body) = send(&app, Method::GET, "/api/v1/customers/not-a-number", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|message| !message.is_empty())
    );

    let (status, body) = send(&app, Method::PATCH, "/api/v1/customers", None).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|message| !message.is_empty())
    );

    let (status, body) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(json!({
            "firstName": "Ada",
            "lastName": "Lovelace",
            "email": "unknown-field@example.com",
            "unexpected": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "validation_failed");
    assert!(
        body["details"]["unexpected"].is_string(),
        "unknown fields are reported per field"
    );

    for (content_type, payload, expected) in [
        (
            Some("text/plain"),
            Some("{}"),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (None, Some("{}"), StatusCode::UNSUPPORTED_MEDIA_TYPE),
        (Some("application/json"), Some(""), StatusCode::BAD_REQUEST),
    ] {
        let (status, bytes) = send_raw(
            &app,
            Method::POST,
            "/api/v1/customers",
            content_type,
            payload,
        )
        .await;
        assert_eq!(status, expected);
        let body: Value = serde_json::from_slice(&bytes).expect("JSON error response");
        assert!(
            body["error"]
                .as_str()
                .is_some_and(|message| !message.is_empty())
        );
    }

    let oversized = format!(
        r#"{{"firstName":"Ada","lastName":"Lovelace","email":"large@example.com","notes":"{}"}}"#,
        "x".repeat(2 * 1024 * 1024)
    );
    let (status, bytes) = send_raw(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some("application/json"),
        Some(&oversized),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let body: Value = serde_json::from_slice(&bytes).expect("JSON error response");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|message| !message.is_empty())
    );
}

#[tokio::test]
/// A closed database produces a generic JSON 500 without internal details.
async fn database_failures_return_json_500() {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("in-memory database");
    sqlx::migrate!("./migrations")
        .run(&db)
        .await
        .expect("migrations");

    let app = build_app(db.clone(), static_dir());
    db.close().await;

    let (status, body) = send(&app, Method::GET, "/api/v1/customers", None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body["error"].as_str().is_some());
}

#[tokio::test]
/// Concurrent creates of the same address produce exactly one success and one 409.
async fn duplicate_emails_are_rejected_under_concurrency() {
    let app = test_app().await;
    let payload = customer_payload("race@example.com", "lead");

    let (first, second) = tokio::join!(
        send(
            &app,
            Method::POST,
            "/api/v1/customers",
            Some(payload.clone())
        ),
        send(&app, Method::POST, "/api/v1/customers", Some(payload)),
    );

    assert!(matches!(
        (first.0, second.0),
        (StatusCode::CREATED, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::CREATED)
    ));
}

#[tokio::test]
/// Search treats LIKE metacharacters literally and enforces field/query limits.
async fn search_handles_wildcards_unicode_and_limits() {
    let app = test_app().await;

    for payload in [
        json!({
            "firstName": "Zoë",
            "lastName": "Öztürk",
            "email": "zoe@example.com",
            "company": "100% Organic",
            "status": "lead"
        }),
        json!({
            "firstName": "Ada",
            "lastName": "Lovelace",
            "email": "ada@example.com",
            "company": "Acme",
            "status": "active"
        }),
    ] {
        let (status, _) = send(&app, Method::POST, "/api/v1/customers", Some(payload)).await;
        assert_eq!(status, StatusCode::CREATED);
    }

    let (status, body) = send(&app, Method::GET, "/api/v1/customers?q=Zo%C3%AB", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);

    // `%` must be treated as a literal, not as a wildcard matching everyone.
    let (status, body) = send(&app, Method::GET, "/api/v1/customers?q=%25", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);

    let (status, body) = send(&app, Method::GET, "/api/v1/customers?q=_", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 0);

    let too_long = "x".repeat(101);
    let (status, _) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(json!({
            "firstName": too_long,
            "lastName": "Tester",
            "email": "long@example.com",
            "status": "lead"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, _) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(json!({
            "firstName": "Notes",
            "lastName": "Tester",
            "email": "notes@example.com",
            "status": "lead",
            "notes": "x".repeat(4_001)
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
/// Changing an address to one already owned by another active customer is a 409.
async fn updating_to_an_existing_email_is_a_conflict() {
    let app = test_app().await;

    let (_, first) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("first@example.com", "lead")),
    )
    .await;
    let (_, second) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("second@example.com", "active")),
    )
    .await;

    let second_id = second["id"].as_i64().expect("second customer id");
    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/customers/{second_id}"),
        Some(customer_payload("FIRST@example.com", "active")),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|message| message.contains("email"))
    );
    assert_eq!(first["email"], "first@example.com");
}

/// Decode a gzip response when needed, otherwise interpret it as UTF-8.
fn decode_body(headers: &HeaderMap, bytes: &[u8]) -> String {
    let gzip = headers
        .get("content-encoding")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("gzip"));
    if gzip {
        let mut decoder = flate2::read::GzDecoder::new(bytes);
        let mut decoded = String::new();
        decoder.read_to_string(&mut decoded).expect("gzip body");
        decoded
    } else {
        String::from_utf8(bytes.to_vec()).expect("utf8 body")
    }
}

#[tokio::test]
/// Framework errors are JSON before compression and never leak parser internals.
async fn framework_errors_are_json_and_gzip_safe() {
    let app = test_app().await;

    for (method, uri) in [
        (Method::GET, "/api/v1/customers/not-a-number"),
        (Method::PATCH, "/api/v1/customers"),
    ] {
        let (status, headers, bytes) = send_bytes_with_headers(
            &app,
            method.clone(),
            uri,
            &[("accept-encoding", "gzip")],
            None,
        )
        .await;

        assert!(status.is_client_error(), "{method} {uri}: {status}");
        assert_eq!(
            headers["content-type"], "application/json",
            "{method} {uri}"
        );
        let body = decode_body(&headers, &bytes);
        let value: Value = serde_json::from_str(&body).expect("JSON error body");
        assert!(value["error"].as_str().is_some(), "{body}");
        assert!(value["code"].as_str().is_some(), "{body}");
        assert!(value["requestId"].as_str().is_some(), "{body}");
        assert!(
            !body.contains("Invalid URL"),
            "internal detail leaked: {body}"
        );
    }
}

#[tokio::test]
/// PATCH rejects explicit nulls for required fields, unknown keys, and empty bodies.
async fn patch_rejects_null_required_fields_unknown_fields_and_empty_patches() {
    let app = test_app().await;
    let (_, created) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("patch-strict@example.com", "lead")),
    )
    .await;
    let id = created["id"].as_i64().expect("customer id");
    let uri = format!("/api/v1/customers/{id}");

    for payload in [
        json!({ "firstName": null }),
        json!({ "lastName": null }),
        json!({ "email": null }),
        json!({ "status": null }),
        json!({}),
    ] {
        let (status, _) = send(&app, Method::PATCH, &uri, Some(payload)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }

    let (status, _) = send(
        &app,
        Method::PATCH,
        &uri,
        Some(json!({ "unknownField": "value" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, customer) = send(&app, Method::GET, &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(customer["version"], 1);
}

#[tokio::test]
/// If-None-Match returns 304; If-Match gates PUT/PATCH/DELETE with 412.
async fn etags_support_conditional_reads_updates_and_deletes() {
    let app = test_app().await;
    let (_, created) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("etag@example.com", "lead")),
    )
    .await;
    let id = created["id"].as_i64().expect("customer id");
    let uri = format!("/api/v1/customers/{id}");

    let (status, headers, _) = send_with_headers(&app, Method::GET, &uri, &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["etag"], "\"1\"");

    let (status, headers, body) = send_with_headers(
        &app,
        Method::GET,
        &uri,
        &[("if-none-match", "W/\"1\"")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert_eq!(headers["etag"], "\"1\"");
    assert!(body.is_null());

    let (status, headers, updated) = send_with_headers(
        &app,
        Method::PUT,
        &uri,
        &[("if-match", "\"1\", \"2\"")],
        Some(customer_payload("etag@example.com", "active")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["version"], 2);
    assert_eq!(headers["etag"], "\"2\"");

    let (status, _, _) = send_with_headers(
        &app,
        Method::PUT,
        &uri,
        &[("if-match", "W/\"2\"")],
        Some(customer_payload("etag@example.com", "inactive")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _, _) =
        send_with_headers(&app, Method::DELETE, &uri, &[("if-match", "\"1\"")], None).await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);

    let (status, _, _) = send_with_headers(
        &app,
        Method::PUT,
        "/api/v1/customers/9999",
        &[("if-match", "*")],
        Some(customer_payload("missing-etag@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);

    let (status, _, _) =
        send_with_headers(&app, Method::DELETE, &uri, &[("if-match", "*")], None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
/// Host allowlisting and Origin equality block rebinding and cross-site mutations.
async fn host_and_origin_checks_block_rebinding_and_cross_site_writes() {
    let app = test_app().await;

    let (status, _, body) = send_with_headers(
        &app,
        Method::GET,
        "/api/v1/health",
        &[("host", "attacker.example")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(body["code"], "host_not_allowed");

    let (status, _, body) = send_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers",
        &[("origin", "https://attacker.example")],
        Some(customer_payload("csrf@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "origin_not_allowed");

    let (status, _, _) = send_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers",
        &[("origin", "http://127.0.0.1")],
        Some(customer_payload("same-origin@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test]
/// Unicode case folding works for names/companies, and query/offset limits are enforced.
async fn search_is_unicode_case_insensitive_and_query_limits_apply() {
    let app = test_app().await;
    let (status, _) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(json!({
            "firstName": "Zoë",
            "lastName": "Öztürk",
            "email": "zoe@example.com",
            "company": "Ångström Labs",
            "status": "lead"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    for query in ["ZO%C3%8B", "%C3%96ZT%C3%9CRK", "%C3%A5NGSTR%C3%96M"] {
        let (status, body) = send(
            &app,
            Method::GET,
            &format!("/api/v1/customers?q={query}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{query}");
        assert_eq!(body["total"], 1, "{query}");
    }

    let long_query = "x".repeat(201);
    let (status, _) = send(
        &app,
        Method::GET,
        &format!("/api/v1/customers?q={long_query}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, _) = send(&app, Method::GET, "/api/v1/customers?offset=1000001", None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
/// Two conditional PUTs with the same ETag allow exactly one writer.
async fn concurrent_conditional_updates_allow_exactly_one_winner() {
    let (app, _database) = test_app_with_pool().await;
    let (_, created) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("concurrent-put@example.com", "lead")),
    )
    .await;
    let id = created["id"].as_i64().expect("customer id");
    let uri = format!("/api/v1/customers/{id}");

    let (first, second) = tokio::join!(
        send_with_headers(
            &app,
            Method::PUT,
            &uri,
            &[("if-match", "\"1\"")],
            Some(customer_payload("concurrent-put@example.com", "active")),
        ),
        send_with_headers(
            &app,
            Method::PUT,
            &uri,
            &[("if-match", "\"1\"")],
            Some(customer_payload("concurrent-put@example.com", "inactive")),
        ),
    );

    let statuses = [first.0, second.0];
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::OK)
            .count(),
        1,
        "{statuses:?}"
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::PRECONDITION_FAILED)
            .count(),
        1,
        "{statuses:?}"
    );

    let (status, customer) = send(&app, Method::GET, &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(customer["version"], 2);
}

#[tokio::test]
/// Serialized PATCHes preserve each other's fields even without If-Match.
async fn concurrent_patches_without_if_match_do_not_drop_fields() {
    let (app, _database) = test_app_with_pool().await;
    let (_, created) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("concurrent-patch@example.com", "lead")),
    )
    .await;
    let id = created["id"].as_i64().expect("customer id");
    let uri = format!("/api/v1/customers/{id}");

    let (first, second) = tokio::join!(
        send(
            &app,
            Method::PATCH,
            &uri,
            Some(json!({ "lastName": "One" }))
        ),
        send(&app, Method::PATCH, &uri, Some(json!({ "company": "Two" }))),
    );
    assert_eq!(first.0, StatusCode::OK);
    assert_eq!(second.0, StatusCode::OK);

    let (status, customer) = send(&app, Method::GET, &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(customer["lastName"], "One");
    assert_eq!(customer["company"], "Two");
    assert_eq!(customer["version"], 3);
}

#[tokio::test]
/// Soft delete moves to trash, history records the actions, and the email can be reused.
async fn soft_delete_restore_history_and_email_reuse_work() {
    let app = test_app().await;
    let (status, created) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("trash@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_i64().expect("customer id");
    let uri = format!("/api/v1/customers/{id}");

    let (status, _) = send(&app, Method::DELETE, &uri, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = send(&app, Method::GET, &uri, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, trash) = send(&app, Method::GET, "/api/v1/customers?deleted=true", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(trash["total"], 1);
    assert_eq!(trash["customers"][0]["id"], id);
    assert!(trash["customers"][0]["deletedAt"].is_string());

    let (status, restored) = send(&app, Method::POST, &format!("{uri}/restore"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(restored["deletedAt"].is_null());

    let (status, history) = send(&app, Method::GET, &format!("{uri}/history"), None).await;
    assert_eq!(status, StatusCode::OK);
    let actions = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["action"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(actions.contains(&"create"));
    assert!(actions.contains(&"delete"));
    assert!(actions.contains(&"restore"));

    // A soft-deleted email can be reused; restoring the old row then conflicts.
    let (status, _) = send(&app, Method::DELETE, &uri, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, reused) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("trash@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_ne!(reused["id"], id);
    let (status, _) = send(&app, Method::POST, &format!("{uri}/restore"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
/// Bulk status/delete/restore updates the expected rows and respects trash scope.
async fn bulk_status_delete_and_restore_work() {
    let app = test_app().await;
    let mut ids = Vec::new();
    for index in 0..3 {
        let (status, created) = send(
            &app,
            Method::POST,
            "/api/v1/customers",
            Some(customer_payload(
                &format!("bulk-{index}@example.com"),
                "lead",
            )),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        ids.push(created["id"].as_i64().unwrap());
    }

    let (status, result) = send(
        &app,
        Method::POST,
        "/api/v1/customers/bulk",
        Some(json!({ "action": "status", "ids": ids, "status": "active" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["updated"], 3);
    let (status, page) = send(&app, Method::GET, "/api/v1/customers?status=active", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 3);

    let (status, result) = send(
        &app,
        Method::POST,
        "/api/v1/customers/bulk",
        Some(json!({ "action": "delete", "ids": ids })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["updated"], 3);

    let (status, trash) = send(&app, Method::GET, "/api/v1/customers?deleted=true", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(trash["total"], 3);

    let (status, result) = send(
        &app,
        Method::POST,
        "/api/v1/customers/bulk",
        Some(json!({ "action": "restore", "ids": ids })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["updated"], 3);
    let (status, page) = send(&app, Method::GET, "/api/v1/customers", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 3);
}

#[tokio::test]
/// Duplicate ids in one bulk request are processed once, not twice.
async fn bulk_actions_process_duplicate_ids_once() {
    let app = test_app().await;
    let (status, created) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("bulk-duplicate@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_i64().unwrap();

    let (status, result) = send(
        &app,
        Method::POST,
        "/api/v1/customers/bulk",
        Some(json!({ "action": "status", "ids": [id, id], "status": "active" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["updated"], 1);
    assert_eq!(result["missing"].as_array().unwrap().len(), 0);

    let (status, fetched) = send(&app, Method::GET, &format!("/api/v1/customers/{id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["version"], 2, "one update, not two");
}

#[tokio::test]
/// CSV/JSON export, partial-success import, and Idempotency-Key replay all work.
async fn export_import_and_idempotent_create_work() {
    let app = test_app().await;
    let (status, created) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("export@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["email"], "export@example.com");

    let (status, headers, bytes) = send_bytes_with_headers(
        &app,
        Method::GET,
        "/api/v1/customers/export?format=csv",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "text/csv; charset=utf-8");
    let csv = String::from_utf8(bytes).expect("CSV body");
    assert!(csv.contains("export@example.com"));

    let (status, _, bytes) = send_bytes_with_headers(
        &app,
        Method::GET,
        "/api/v1/customers/export?format=json",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let exported: Value = serde_json::from_slice(&bytes).expect("JSON export");
    assert_eq!(exported.as_array().unwrap().len(), 1);

    let (status, result) = send(
        &app,
        Method::POST,
        "/api/v1/customers/import",
        Some(json!([
            {
                "firstName": "Grace",
                "lastName": "Hopper",
                "email": "grace.import@example.com",
                "status": "active"
            },
            {
                "firstName": "",
                "lastName": "Invalid",
                "email": "not-an-email",
                "status": "lead"
            }
        ])),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["created"], 1);
    assert_eq!(result["failed"].as_array().unwrap().len(), 1);

    let key = format!("postman-{}", uuid_like());
    let payload = customer_payload("idempotent@example.com", "lead");
    let (first_status, _, first) = send_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers",
        &[("idempotency-key", &key)],
        Some(payload.clone()),
    )
    .await;
    let (second_status, _, second) = send_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers",
        &[("idempotency-key", &key)],
        Some(payload),
    )
    .await;
    assert_eq!(first_status, StatusCode::CREATED);
    assert_eq!(second_status, StatusCode::CREATED);
    assert_eq!(first["id"], second["id"]);
}

#[tokio::test]
/// Allowlisted sorting, keyset cursors, and filtered status counts agree.
async fn sorting_cursor_pagination_and_filtered_stats_work() {
    let app = test_app().await;
    for (first, last, status) in [
        ("Zoe", "Zulu", "lead"),
        ("Ada", "Alpha", "active"),
        ("Grace", "Middle", "inactive"),
    ] {
        let (status_code, _) = send(
            &app,
            Method::POST,
            "/api/v1/customers",
            Some(json!({
                "firstName": first,
                "lastName": last,
                "email": format!("{last}@example.com"),
                "status": status
            })),
        )
        .await;
        assert_eq!(status_code, StatusCode::CREATED);
    }

    let (status, page) = send(&app, Method::GET, "/api/v1/customers?sort=last_name", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["customers"][0]["lastName"], "Alpha");
    assert_eq!(page["statusCounts"]["total"], 3);

    let (status, page) = send(&app, Method::GET, "/api/v1/customers?limit=1", None).await;
    assert_eq!(status, StatusCode::OK);
    let cursor = page["nextCursor"].as_str().expect("next cursor").to_owned();
    let first_id = page["customers"][0]["id"].as_i64().unwrap();

    let (status, page) = send(
        &app,
        Method::GET,
        &format!("/api/v1/customers?limit=1&cursor={cursor}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(page["customers"][0]["id"].as_i64().unwrap(), first_id);

    let (status, stats) = send(
        &app,
        Method::GET,
        "/api/v1/customers/stats?status=active",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stats["total"], 1);
    assert_eq!(stats["active"], 1);

    let (status, page) = send(&app, Method::GET, "/api/v1/customers?status=active", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 1);
    // Facets describe the search/trash scope, not the selected status.
    assert_eq!(page["statusCounts"]["active"], 1);
    assert_eq!(page["statusCounts"]["leads"], 1);
    assert_eq!(page["statusCounts"]["inactive"], 1);
    assert_eq!(page["statusCounts"]["total"], 3);
}

#[tokio::test]
/// Export reports completeness instead of silently dropping rows past the cap.
async fn export_reports_truncation_and_total() {
    let (app, db) = test_app_and_pool().await;
    sqlx::query(
        "WITH RECURSIVE seq(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM seq WHERE x < 10001)
         INSERT INTO customers
             (first_name, last_name, email, status, created_at, updated_at, search_text)
         SELECT 'Bulk', 'Row', 'bulk-' || x || '@example.com', 'lead',
                '2026-01-01T00:00:00+00:00', '2026-01-01T00:00:00+00:00', 'bulk row'
         FROM seq",
    )
    .execute(&db)
    .await
    .expect("seed rows");

    let (status, headers, body) = get_raw(&app, "/api/v1/customers/export?format=csv").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-export-truncated"], "true");
    assert_eq!(headers["x-total-count"], "10001");
    let data_rows = String::from_utf8(body)
        .expect("csv is utf-8")
        .lines()
        .count()
        - 1;
    assert_eq!(data_rows, 10_000, "the documented cap still applies");
}

#[tokio::test]
/// A JSON export can be imported back without dropping or renaming fields.
async fn export_import_round_trip_preserves_fields() {
    let app = test_app().await;
    let (status, _) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(json!({
            "firstName": "Ada",
            "lastName": "Lovelace",
            "email": "rt-ada@example.com",
            "status": "active",
            "notes": "unicode ✓"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("rt-grace@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _, export) = get_raw(&app, "/api/v1/customers/export?format=json").await;
    assert_eq!(status, StatusCode::OK);

    let (status, list) = send(&app, Method::GET, "/api/v1/customers?limit=50", None).await;
    assert_eq!(status, StatusCode::OK);
    for customer in list["customers"].as_array().expect("customers") {
        let id = customer["id"].as_i64().expect("id");
        let (status, _) = send(
            &app,
            Method::DELETE,
            &format!("/api/v1/customers/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    let body = std::str::from_utf8(&export).expect("export is utf-8");
    let (status, _, bytes) = send_bytes_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers/import",
        &[("content-type", "application/json")],
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let result: Value = serde_json::from_slice(&bytes).expect("import response");
    assert_eq!(result["created"], 2);
    assert_eq!(result["valid"], 2);
    assert_eq!(result["failed"].as_array().expect("failures").len(), 0);

    let (status, page) = send(&app, Method::GET, "/api/v1/customers?q=rt-", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 2);
    let ada = page["customers"]
        .as_array()
        .expect("customers")
        .iter()
        .find(|customer| customer["email"] == "rt-ada@example.com")
        .expect("ada");
    assert_eq!(ada["notes"], "unicode ✓");
    assert!(ada["phone"].is_null());
}

#[tokio::test]
/// CSV import validates without writing, then writes the same rows on the real request.
async fn csv_import_supports_dry_run_and_export_columns() {
    let app = test_app().await;
    let csv = "first_name,last_name,email,phone,company,status,notes\n\
               Ada,Lovelace,csv-ada@example.com,,Analytical Engines,active,First programmer\n\
               Grace,Hopper,csv-grace@example.com,+1 555 0100,Navy,lead,\n";

    let (status, _, bytes) = send_bytes_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers/import?dryRun=true",
        &[("content-type", "text/csv")],
        Some(csv),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let preview: Value = serde_json::from_slice(&bytes).expect("preview");
    assert_eq!(preview["dryRun"], true);
    assert_eq!(preview["created"], 0);
    assert_eq!(preview["valid"], 2);
    assert_eq!(preview["failed"].as_array().expect("failures").len(), 0);

    let (status, _, bytes) = send_bytes_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers/import",
        &[("content-type", "text/csv")],
        Some(csv),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let result: Value = serde_json::from_slice(&bytes).expect("import response");
    assert_eq!(result["created"], 2);
    assert_eq!(result["valid"], 2);
    assert_eq!(result["dryRun"], false);

    let (status, page) = send(&app, Method::GET, "/api/v1/customers?q=csv-", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 2);
    let grace = page["customers"]
        .as_array()
        .expect("customers")
        .iter()
        .find(|customer| customer["email"] == "csv-grace@example.com")
        .expect("grace");
    assert_eq!(grace["phone"], "+1 555 0100");
    assert_eq!(grace["company"], "Navy");
}

#[tokio::test]
/// Every search term must match, even when one is shorter than the trigram minimum.
async fn mixed_length_search_terms_match_all_terms() {
    let app = test_app().await;
    let (status, _) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(json!({
            "firstName": "Ada",
            "lastName": "Lovelace",
            "email": "ada@example.com",
            "status": "active"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, page) = send(&app, Method::GET, "/api/v1/customers?q=lovelace%20e", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 1, "both terms match somewhere");

    let (status, page) = send(
        &app,
        Method::GET,
        "/api/v1/customers?q=lovelace%20zzz",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 0, "a non-matching short term still fails");
}

#[tokio::test]
/// History is paginated with a keyset cursor instead of returning every event.
async fn history_is_paginated_with_a_keyset_cursor() {
    let app = test_app().await;
    let (status, created) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("history-page@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_i64().expect("id");
    let uri = format!("/api/v1/customers/{id}");

    for note in ["one", "two", "three"] {
        let (status, _) = send(&app, Method::PATCH, &uri, Some(json!({ "notes": note }))).await;
        assert_eq!(status, StatusCode::OK);
    }

    let (status, first) = send(&app, Method::GET, &format!("{uri}/history?limit=2"), None).await;
    assert_eq!(status, StatusCode::OK);
    let events = first["events"].as_array().expect("events");
    assert_eq!(events.len(), 2);
    let next_before = first["nextBefore"].as_i64().expect("next before");
    assert!(events[0]["id"].as_i64().unwrap() > events[1]["id"].as_i64().unwrap());

    let (status, second) = send(
        &app,
        Method::GET,
        &format!("{uri}/history?limit=2&before={next_before}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let older = second["events"].as_array().expect("events");
    assert!(!older.is_empty());
    assert!(
        older
            .iter()
            .all(|event| event["id"].as_i64().unwrap() < next_before)
    );
}

#[tokio::test]
/// The events feed is incremental: `after` returns only newer events.
async fn events_feed_is_incremental() {
    let app = test_app().await;
    for email in ["feed-one@example.com", "feed-two@example.com"] {
        let (status, _) = send(
            &app,
            Method::POST,
            "/api/v1/customers",
            Some(customer_payload(email, "lead")),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    let (status, page) = send(&app, Method::GET, "/api/v1/events?after=0", None).await;
    assert_eq!(status, StatusCode::OK);
    let events = page["events"].as_array().expect("events");
    assert_eq!(events.len(), 2);
    let last = events.last().expect("last")["id"].as_i64().expect("id");

    let (status, created) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("feed-three@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let new_id = created["id"].as_i64().expect("id");

    let (status, page) = send(
        &app,
        Method::GET,
        &format!("/api/v1/events?after={last}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let events = page["events"].as_array().expect("events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["customerId"], new_id);
}

#[tokio::test]
/// A forged request ID is replaced; a safe client ID is preserved.
async fn request_ids_are_sanitised() {
    let app = test_app().await;
    let (status, headers, _) = send_with_headers(
        &app,
        Method::GET,
        "/api/v1/customers",
        &[("x-request-id", "forged id <script>")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let id = headers["x-request-id"].to_str().expect("request id");
    assert_eq!(id.len(), 36, "invalid IDs are replaced with a UUID: {id}");
    assert!(!id.contains(' '));
    assert!(!id.contains('<'));
    assert!(id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));

    let (status, headers, _) = send_with_headers(
        &app,
        Method::GET,
        "/api/v1/customers",
        &[("x-request-id", "client-request-1")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-request-id"], "client-request-1");
}

#[tokio::test]
/// A failing `If-Match` is 412 even when the row does not exist.
async fn failing_preconditions_return_412_for_missing_rows() {
    let app = test_app().await;

    let (status, _, _) = send_with_headers(
        &app,
        Method::DELETE,
        "/api/v1/customers/999999",
        &[("if-match", "*")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);

    let (status, _, _) =
        send_with_headers(&app, Method::GET, "/api/v1/customers/999999", &[], None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _, _) = send_with_headers(
        &app,
        Method::PUT,
        "/api/v1/customers/999999",
        &[("if-match", "\"1\"")],
        Some(customer_payload("missing@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
}

#[tokio::test]
/// CORS is closed by default and only opens for explicitly configured origins.
async fn cors_allows_only_configured_origins() {
    let app = test_app_with_settings(AppSettings {
        cors_allowed_origins: vec!["https://app.example.com".into()],
        ..AppSettings::default()
    })
    .await;

    let preflight = |origin: &'static str| {
        let app = app.clone();
        async move {
            app.oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/api/v1/customers")
                    .header("host", "127.0.0.1")
                    .header("origin", origin)
                    .header("access-control-request-method", "POST")
                    .header(
                        "access-control-request-headers",
                        "authorization,content-type,idempotency-key",
                    )
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response")
        }
    };

    let response = preflight("https://app.example.com").await;
    assert!(response.status().is_success());
    assert_eq!(
        response.headers()["access-control-allow-origin"],
        "https://app.example.com"
    );
    let allow_headers = response.headers()["access-control-allow-headers"]
        .to_str()
        .expect("headers")
        .to_ascii_lowercase();
    assert!(allow_headers.contains("authorization"));
    assert!(allow_headers.contains("idempotency-key"));

    let response = preflight("https://evil.example").await;
    assert!(
        response
            .headers()
            .get("access-control-allow-origin")
            .is_none(),
        "unlisted origins must not receive CORS headers"
    );

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/customers")
                .header("host", "127.0.0.1")
                .header("origin", "https://app.example.com")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(
        response.headers()["access-control-allow-origin"],
        "https://app.example.com"
    );
    assert!(
        response.headers()["access-control-expose-headers"]
            .to_str()
            .expect("headers")
            .to_ascii_lowercase()
            .contains("etag")
    );
}

#[tokio::test]
/// The configured actor is recorded on audit events.
async fn audit_events_record_the_configured_actor() {
    let app = test_app_with_settings(AppSettings {
        actor: Some("alice".into()),
        ..AppSettings::default()
    })
    .await;

    let (status, created) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("actor@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_i64().expect("id");

    let (status, history) = send(
        &app,
        Method::GET,
        &format!("/api/v1/customers/{id}/history"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let event = &history["events"][0];
    assert_eq!(event["action"], "create");
    assert_eq!(event["actor"], "alice");
    assert!(event["requestId"].is_string());
}

#[tokio::test]
/// A page with more results sends an RFC 8288 next link that preserves the scope.
async fn list_sends_a_scope_preserving_next_link() {
    let app = test_app().await;
    for index in 0..3 {
        let (status, _) = send(
            &app,
            Method::POST,
            "/api/v1/customers",
            Some(customer_payload(
                &format!("link-{index}@example.com"),
                "lead",
            )),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    let (status, headers, _) = send_with_headers(
        &app,
        Method::GET,
        "/api/v1/customers?limit=1&status=lead",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let link = headers["link"].to_str().expect("link header");
    assert!(link.starts_with("</api/v1/customers?"), "{link}");
    assert!(link.contains("rel=\"next\""), "{link}");
    assert!(link.contains("limit=1"), "{link}");
    assert!(link.contains("status=lead"), "{link}");
    assert!(link.contains("cursor="), "{link}");

    let path = link
        .split_once('<')
        .and_then(|(_, rest)| rest.split_once('>'))
        .map(|(path, _)| path)
        .expect("path");
    let (status, _, page) = send_with_headers(&app, Method::GET, path, &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["customers"].as_array().expect("customers").len(), 1);

    // Non-default sorts page by offset, and the link advertises that instead of a cursor.
    let (status, headers, _) = send_with_headers(
        &app,
        Method::GET,
        "/api/v1/customers?limit=1&sort=last_name",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let link = headers["link"].to_str().expect("link header");
    assert!(link.contains("sort=last_name"), "{link}");
    assert!(link.contains("offset=1"), "{link}");
    assert!(!link.contains("cursor="), "{link}");
}

#[tokio::test]
/// Named tokens enforce read/write roles and attribute audit events.
async fn named_tokens_enforce_roles_and_audit_actor() {
    let reader = "reader-token-1234567890";
    let writer = "writer-token-1234567890";
    let app = test_app_with_settings(AppSettings {
        auth_tokens: vec![
            AuthToken {
                name: "reader".into(),
                token: reader.into(),
                role: AuthRole::Read,
            },
            AuthToken {
                name: "writer".into(),
                token: writer.into(),
                role: AuthRole::Write,
            },
        ],
        ..AppSettings::default()
    })
    .await;

    let reader_header = format!("Bearer {reader}");
    let (status, _, _) = send_with_headers(
        &app,
        Method::GET,
        "/api/v1/customers",
        &[("authorization", reader_header.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, body) = send_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers",
        &[("authorization", reader_header.as_str())],
        Some(customer_payload("readonly@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "forbidden");

    let writer_header = format!("Bearer {writer}");
    let (status, _, created) = send_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers",
        &[("authorization", writer_header.as_str())],
        Some(customer_payload("writer@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_i64().expect("id");

    let (status, _, history) = send_with_headers(
        &app,
        Method::GET,
        &format!("/api/v1/customers/{id}/history"),
        &[("authorization", writer_header.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(history["events"][0]["actor"], "writer");

    // A rejected request increments the auth-failure counter exposed on the public metrics path.
    let (status, _) = send(&app, Method::GET, "/api/v1/customers", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, bytes) = get_raw(&app, "/api/v1/metrics").await;
    assert_eq!(status, StatusCode::OK);
    let metrics = String::from_utf8(bytes).expect("metrics are utf-8");
    assert!(
        metrics.contains("customer_hub_auth_failures_total 1"),
        "{metrics}"
    );
}

#[tokio::test]
/// An offset past the end still reports the correct total.
async fn list_reports_total_when_the_page_is_past_the_end() {
    let app = test_app().await;
    for email in ["past-one@example.com", "past-two@example.com"] {
        let (status, _) = send(
            &app,
            Method::POST,
            "/api/v1/customers",
            Some(customer_payload(email, "lead")),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    let (status, page) = send(&app, Method::GET, "/api/v1/customers?offset=100", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 2);
    assert_eq!(page["customers"].as_array().expect("customers").len(), 0);
}

#[tokio::test]
/// Duplicate responses advertise whether the caps truncated them.
async fn duplicates_report_truncation() {
    let app = test_app().await;
    for index in 0..2 {
        let (status, _) = send(
            &app,
            Method::POST,
            "/api/v1/customers",
            Some(json!({
                "firstName": "Dup",
                "lastName": "Person",
                "email": format!("dup-{index}@example.com"),
                "phone": "+1 555 0199",
                "status": "lead"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    let (status, headers, body) = get_raw(&app, "/api/v1/customers/duplicates").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-result-truncated"], "false");
    let groups: Value = serde_json::from_slice(&body).expect("groups");
    assert!(!groups.as_array().expect("groups").is_empty());
}

#[tokio::test]
/// A failed audit write rolls the mutation back instead of leaving an untracked row.
async fn audit_failure_rolls_back_the_mutation() {
    let (app, db) = test_app_and_pool().await;
    sqlx::query(
        "CREATE TRIGGER fail_audit BEFORE INSERT ON customer_events
         BEGIN SELECT RAISE(ABORT, 'audit unavailable'); END",
    )
    .execute(&db)
    .await
    .expect("create trigger");

    let (status, _) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(customer_payload("rollback@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);

    let (status, page) = send(&app, Method::GET, "/api/v1/customers", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        page["total"], 0,
        "the customer must not survive a failed audit"
    );
}

#[tokio::test]
/// Walking cursor and offset pagination visits every matching row exactly once.
async fn pagination_walk_visits_every_row_once() {
    let app = test_app().await;
    let statuses = ["lead", "active", "inactive"];
    for index in 0..37 {
        let (status, _) = send(
            &app,
            Method::POST,
            "/api/v1/customers",
            Some(customer_payload(
                &format!("walk-{index}@example.com"),
                statuses[index % statuses.len()],
            )),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    // Cursor pagination over the default sort.
    let mut seen = HashSet::new();
    let mut cursor: Option<String> = None;
    let mut visited = 0_usize;
    for _ in 0..20 {
        let uri = match &cursor {
            Some(cursor) => format!("/api/v1/customers?limit=7&cursor={cursor}"),
            None => "/api/v1/customers?limit=7".to_owned(),
        };
        let (status, page) = send(&app, Method::GET, &uri, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["total"], 37);
        let customers = page["customers"].as_array().expect("customers");
        visited += customers.len();
        for customer in customers {
            assert!(
                seen.insert(customer["id"].as_i64().expect("id")),
                "cursor pagination returned a duplicate row"
            );
        }
        match page["nextCursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    assert_eq!(seen.len(), 37);
    assert_eq!(visited, 37);

    // Offset pagination over a custom sort.
    let mut seen = HashSet::new();
    let mut offset = 0_usize;
    loop {
        let uri = format!("/api/v1/customers?limit=5&sort=last_name&offset={offset}");
        let (status, page) = send(&app, Method::GET, &uri, None).await;
        assert_eq!(status, StatusCode::OK);
        let customers = page["customers"].as_array().expect("customers");
        if customers.is_empty() {
            break;
        }
        offset += customers.len();
        for customer in customers {
            assert!(
                seen.insert(customer["id"].as_i64().expect("id")),
                "offset pagination returned a duplicate row"
            );
        }
        if !page["hasMore"].as_bool().expect("hasMore") {
            break;
        }
    }
    assert_eq!(seen.len(), 37);

    // A status filter pages only its own scope and reports the same total.
    let (status, page) = send(
        &app,
        Method::GET,
        "/api/v1/customers?status=active&limit=50",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 12);
    assert_eq!(page["customers"].as_array().expect("customers").len(), 12);
}

#[tokio::test]
/// Legacy browser icon probes are answered without touching the log at INFO.
async fn legacy_icon_paths_return_no_content() {
    let app = test_app().await;
    for path in [
        "/favicon.ico",
        "/apple-touch-icon.png",
        "/apple-touch-icon-precomposed.png",
    ] {
        let (status, _, _) = get_raw(&app, path).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}");
    }
    let (status, _, _) = get_raw(&app, "/robots.txt").await;
    assert_eq!(status, StatusCode::OK);
}

/// A unique-ish suffix for idempotency keys without adding a UUID dependency.
fn uuid_like() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos()
        .to_string()
}

#[tokio::test]
/// The optional bearer gate protects customers while probes stay public.
async fn optional_bearer_auth_protects_api_routes_but_not_health() {
    let token = "test-token-with-enough-length";
    let app = test_app_with_auth(token).await;

    let (status, body) = send(&app, Method::GET, "/api/v1/customers", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "unauthorized");

    let (status, _) = send(&app, Method::GET, "/api/v1/health", None).await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = send_with_headers(
        &app,
        Method::GET,
        "/api/v1/customers",
        &[("authorization", &format!("Bearer {token}"))],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
/// Duplicate detection returns groups for shared phone and normalized name.
async fn duplicate_detection_groups_same_phone_and_name() {
    let app = test_app().await;
    for (index, email) in ["dup-a@example.com", "dup-b@example.com"]
        .iter()
        .enumerate()
    {
        let (status, _) = send(
            &app,
            Method::POST,
            "/api/v1/customers",
            Some(json!({
                "firstName": "Ada",
                "lastName": "Lovelace",
                "email": email,
                "phone": "+1 555 0100",
                "status": if index == 0 { "lead" } else { "active" }
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    let (status, groups) = send(&app, Method::GET, "/api/v1/customers/duplicates", None).await;
    assert_eq!(status, StatusCode::OK);
    let groups = groups.as_array().unwrap();
    assert!(!groups.is_empty());
    assert!(groups.iter().any(
        |group| group["field"] == "phone" && group["customers"].as_array().unwrap().len() == 2
    ));
    assert!(
        groups
            .iter()
            .any(|group| group["field"] == "name"
                && group["customers"].as_array().unwrap().len() == 2)
    );
}

#[tokio::test]
/// Idempotency keys reject overlong values and stop replaying after the TTL.
async fn idempotency_keys_are_bounded_and_expire() {
    let (app, db) = test_app_and_pool().await;
    let key = "ttl-key";

    let first = customer_payload("ttl-first@example.com", "lead");
    let (status, _, created) = send_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers",
        &[("idempotency-key", key)],
        Some(first.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let first_id = created["id"].as_i64().unwrap();

    // A replay with the same body inside the TTL returns the original record.
    let (status, headers, replayed) = send_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers",
        &[("idempotency-key", key)],
        Some(first),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(replayed["id"], first_id);
    assert_eq!(
        headers["idempotency-replayed"], "true",
        "clients can distinguish a replay from a fresh create"
    );

    // Reusing the key with a different body is a conflict, not a silent replay.
    let (status, _, conflict) = send_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers",
        &[("idempotency-key", key)],
        Some(customer_payload("ttl-second@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflict["code"], "idempotency_conflict");

    sqlx::query("UPDATE idempotency_keys SET created_at = ? WHERE key = ?")
        .bind(Utc::now() - TimeDelta::hours(25))
        .bind(key)
        .execute(&db)
        .await
        .expect("age the key");

    let (status, _, recreated) = send_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers",
        &[("idempotency-key", key)],
        Some(customer_payload("ttl-third@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_ne!(recreated["id"], first_id, "expired keys must not replay");

    let long_key = "k".repeat(201);
    let (status, _, body) = send_with_headers(
        &app,
        Method::POST,
        "/api/v1/customers",
        &[("idempotency-key", &long_key)],
        Some(customer_payload("ttl-long@example.com", "lead")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "bad_request");
}

#[tokio::test]
/// Multi-word search is order-independent and short terms use the fallback.
async fn search_matches_all_terms_in_any_order() {
    let app = test_app().await;
    for (first, last, email) in [
        ("Ada", "Lovelace", "terms-ada@example.com"),
        ("Ada", "Byron", "terms-byron@example.com"),
    ] {
        let (status, _) = send(
            &app,
            Method::POST,
            "/api/v1/customers",
            Some(json!({
                "firstName": first,
                "lastName": last,
                "email": email,
                "status": "lead"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    for query in ["ada%20lovelace", "lovelace%20ada"] {
        let (status, body) = send(
            &app,
            Method::GET,
            &format!("/api/v1/customers?q={query}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{query}");
        assert_eq!(body["total"], 1, "{query}");
        assert_eq!(body["customers"][0]["lastName"], "Lovelace", "{query}");
    }

    // A term shorter than the trigram minimum falls back to substring search.
    let (status, body) = send(&app, Method::GET, "/api/v1/customers?q=lovelace%20b", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 0);

    let (status, body) = send(&app, Method::GET, "/api/v1/customers?q=byron", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
}

#[tokio::test]
/// Bulk, import, export, cursor, sort, and limit validation all return 422.
async fn request_validation_rejects_bad_bulk_import_export_and_pagination() {
    let app = test_app().await;

    for body in [
        json!({ "action": "status", "ids": [] }),
        json!({ "action": "status", "ids": [1] }),
        json!({ "action": "delete", "ids": (1..=201).collect::<Vec<_>>() }),
    ] {
        let (status, _, error) = send_with_headers(
            &app,
            Method::POST,
            "/api/v1/customers/bulk",
            &[],
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(error["code"], "validation_failed");
    }

    let too_many = Value::Array(
        (0..1_001)
            .map(|index| {
                json!({
                    "firstName": "Ada",
                    "lastName": "Lovelace",
                    "email": format!("import-{index}@example.com"),
                    "status": "lead"
                })
            })
            .collect(),
    );
    for body in [json!([]), too_many] {
        let (status, _, error) = send_with_headers(
            &app,
            Method::POST,
            "/api/v1/customers/import",
            &[],
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error["code"], "validation_failed");
    }

    for uri in [
        "/api/v1/customers/export?format=xml",
        "/api/v1/customers?cursor=not-a-cursor",
        "/api/v1/customers?limit=0",
        "/api/v1/customers?sort=password",
        "/api/v1/customers?cursor=bnVsbHwx&sort=last_name",
    ] {
        let (status, body) = send(&app, Method::GET, uri, None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        assert_eq!(body["code"], "validation_failed", "{uri}");
    }
}

#[tokio::test]
/// CSV values that look like spreadsheet formulas are prefixed and quoted.
async fn csv_export_neutralizes_formula_injection() {
    let app = test_app().await;
    let (status, _) = send(
        &app,
        Method::POST,
        "/api/v1/customers",
        Some(json!({
            "firstName": "=HYPERLINK(\"https://evil.example\")",
            "lastName": "Formula",
            "email": "formula@example.com",
            "company": "+cmd",
            "status": "lead"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, headers, bytes) = send_bytes_with_headers(
        &app,
        Method::GET,
        "/api/v1/customers/export?format=csv",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "text/csv; charset=utf-8");
    let csv = String::from_utf8(bytes).expect("CSV body");
    assert!(csv.contains("\"'=HYPERLINK(\"\"https://evil.example\"\")\""));
    assert!(csv.contains("'+cmd"));
}

#[tokio::test]
/// Prometheus counters include all responses but only count 5xx as errors.
async fn metrics_count_requests_and_ignore_client_errors() {
    let app = test_app().await;

    let (status, _, before) =
        send_bytes_with_headers(&app, Method::GET, "/api/v1/metrics", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let before = metric_value(
        &String::from_utf8(before).unwrap(),
        "customer_hub_requests_total",
    );

    for _ in 0..2 {
        let (status, _) = send(&app, Method::GET, "/api/v1/customers/999", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    let (status, _, after) =
        send_bytes_with_headers(&app, Method::GET, "/api/v1/metrics", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8(after).unwrap();
    let after = metric_value(&text, "customer_hub_requests_total");
    assert!(after >= before + 2, "before={before} after={after}");
    assert_eq!(metric_value(&text, "customer_hub_errors_total"), 0);
}

/// Extract a counter value from Prometheus text exposition output.
fn metric_value(text: &str, name: &str) -> u64 {
    text.lines()
        .find_map(|line| line.strip_prefix(&format!("{name} ")))
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or_else(|| panic!("missing {name} in:\n{text}"))
}

#[tokio::test]
/// Bearer scheme casing is accepted; failures include WWW-Authenticate and a request id.
async fn bearer_scheme_is_case_insensitive_and_failures_advertise_the_realm() {
    let token = "test-token-with-enough-length";
    let app = test_app_with_auth(token).await;

    for scheme in ["Bearer", "bearer", "BEARER"] {
        let (status, _, _) = send_with_headers(
            &app,
            Method::GET,
            "/api/v1/customers",
            &[("authorization", &format!("{scheme} {token}"))],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{scheme}");
    }

    let (status, headers, body) = send_with_headers(
        &app,
        Method::GET,
        "/api/v1/customers",
        &[("authorization", "Bearer wrong-token")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(headers["www-authenticate"], "Bearer realm=\"customer-hub\"");
    assert_eq!(body["code"], "unauthorized");
    assert!(body["requestId"].as_str().is_some());

    let (status, _, _) = send_with_headers(
        &app,
        Method::GET,
        "/api/v1/customers",
        &[("authorization", "Basic dXNlcjpwYXNz")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
/// The runtime OpenAPI document matches the path and schema expectations.
async fn openapi_contract_is_served() {
    let app = test_app().await;

    let (status, document) = send(&app, Method::GET, "/api/v1/openapi.json", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(document["info"]["version"], "v1");
    assert_eq!(document["info"]["title"], "Customer Hub API");

    assert_eq!(document["servers"][0]["url"], "/api/v1");

    for path in [
        "/health",
        "/health/live",
        "/health/ready",
        "/version",
        "/metrics",
        "/docs",
        "/customers",
        "/customers/stats",
        "/customers/bulk",
        "/customers/export",
        "/customers/import",
        "/customers/duplicates",
        "/customers/{id}",
        "/customers/{id}/restore",
        "/customers/{id}/history",
    ] {
        assert!(
            document["paths"].get(path).is_some(),
            "missing OpenAPI path {path}"
        );
    }
}
