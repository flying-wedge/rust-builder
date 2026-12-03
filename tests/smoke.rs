#![warn(clippy::missing_docs_in_private_items)]

//! Smoke tests: boot the real server on an ephemeral port and speak HTTP over TCP.
//!
//! Unlike the router-level integration tests, this exercises the full stack: a real SQLite
//! file, migrations, static file serving, the TCP listener, and the versioned API contract.
//!
//! Requests are written by hand so the tests also cover HTTP/1.1 framing and Host handling
//! without pulling in an HTTP client.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use chrono::Utc;
use customer_hub::{AppSettings, build_app_with, connect_db};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

/// Sequence used to keep smoke-test databases unique.
static NEXT_DATABASE: AtomicU64 = AtomicU64::new(0);

/// Temporary SQLite database and its WAL/SHM companions.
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
            "customer-hub-smoke-{}-{unique}-{sequence}.db",
            std::process::id()
        ));
        Self { path }
    }

    /// Open (and migrate) the temporary database.
    async fn connect(&self) -> sqlx::SqlitePool {
        connect_db(&format!("sqlite://{}", self.path.display()))
            .await
            .expect("open smoke-test database")
    }
}

impl Drop for TempDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.path.display()));
        }
    }
}

/// Repository static directory served by the smoke-test router.
fn static_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("static")
}

/// Start the router on an ephemeral TCP port with default settings.
async fn start_server(db: sqlx::SqlitePool) -> (SocketAddr, JoinHandle<()>) {
    start_server_with(db, AppSettings::default()).await
}

/// Start the router with explicit settings, as the binary does in production.
async fn start_server_with(
    db: sqlx::SqlitePool,
    settings: AppSettings,
) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind an ephemeral port");
    let address = listener.local_addr().expect("local address");
    let app = build_app_with(db, static_dir(), settings);

    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("server should run");
    });

    (address, server)
}

/// Send one HTTP/1.1 request and return the status code and raw body.
/// Send one HTTP/1.1 request and return the status and raw body.
async fn request(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> (u16, String) {
    let mut stream = TcpStream::connect(address).await.expect("connect");
    let body = body.unwrap_or("");
    let request = format!(
        "{method} {path} HTTP/1.1\r\n\
         Host: {address}\r\n\
         Connection: close\r\n\
         Accept: application/json\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         \r\n\
         {body}",
        body.len()
    );

    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    stream.flush().await.expect("flush request");

    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .await
        .expect("read response");
    let response = String::from_utf8(response).expect("UTF-8 response");

    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .expect("HTTP status code");
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();

    (status, body)
}

/// Send one HTTP/1.1 request with extra headers and return the status and raw body.
async fn request_with_headers(
    address: SocketAddr,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, String) {
    let mut stream = TcpStream::connect(address).await.expect("connect");
    let body = body.unwrap_or("");
    let headers = extra_headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect::<String>();
    let request = format!(
        "{method} {path} HTTP/1.1\r\n\
         Host: {address}\r\n\
         Connection: close\r\n\
         Accept: application/json\r\n\
         Content-Type: application/json\r\n\
         {headers}Content-Length: {}\r\n\
         \r\n\
         {body}",
        body.len()
    );

    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    stream.flush().await.expect("flush request");

    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .await
        .expect("read response");
    let response = String::from_utf8(response).expect("UTF-8 response");
    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .expect("HTTP status code");
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();

    (status, body)
}

#[tokio::test]
/// Boot the real stack and exercise health, frontend, create/get/stats, and soft delete.
async fn server_boots_and_serves_the_versioned_api_and_frontend() {
    let database = TempDatabase::new();
    let (address, server) = start_server(database.connect().await).await;

    let (status, body) = request(address, "GET", "/api/v1/health", None).await;
    assert_eq!(status, 200);
    let health: Value = serde_json::from_str(&body).expect("health JSON");
    assert_eq!(health["status"], "ok");
    assert_eq!(health["database"], "connected");
    assert_eq!(health["apiVersion"], "v1");

    let (status, body) = request(address, "GET", "/", None).await;
    assert_eq!(status, 200);
    assert!(body.contains("Customer Hub"));

    let payload = r#"{
        "firstName": "Ada",
        "lastName": "Lovelace",
        "email": "Ada@Example.com",
        "status": "active"
    }"#;
    let (status, body) = request(address, "POST", "/api/v1/customers", Some(payload)).await;
    assert_eq!(status, 201);
    let created: Value = serde_json::from_str(&body).expect("create JSON");
    assert_eq!(created["email"], "ada@example.com");
    assert_eq!(created["status"], "active");
    let id = created["id"].as_i64().expect("customer id");

    let (status, body) = request(address, "GET", &format!("/api/v1/customers/{id}"), None).await;
    assert_eq!(status, 200);
    let fetched: Value = serde_json::from_str(&body).expect("get JSON");
    assert_eq!(fetched["firstName"], "Ada");

    let (status, body) = request(address, "GET", "/api/v1/customers/stats", None).await;
    assert_eq!(status, 200);
    let stats: Value = serde_json::from_str(&body).expect("stats JSON");
    assert_eq!(stats["total"], 1);
    assert_eq!(stats["active"], 1);

    let (status, body) = request(address, "GET", "/api/customers", None).await;
    assert_eq!(status, 404);
    assert!(body.contains("/api/v1"));

    let (status, body) = request(address, "DELETE", &format!("/api/v1/customers/{id}"), None).await;
    assert_eq!(status, 204);
    assert!(body.is_empty());

    server.abort();
}

#[tokio::test]
/// Root probes, metrics, version, docs, Swagger, JS, JSON 404s, and validation all work.
async fn server_serves_system_routes_docs_and_static_assets() {
    let database = TempDatabase::new();
    let (address, server) = start_server(database.connect().await).await;

    for path in ["/healthz", "/readyz"] {
        let (status, body) = request(address, "GET", path, None).await;
        assert_eq!(status, 200, "{path}");
        assert!(body.contains("\"status\":\"ok\""), "{path}: {body}");
    }

    let (status, body) = request(address, "GET", "/api/v1/version", None).await;
    assert_eq!(status, 200);
    assert!(body.contains("\"apiVersion\":\"v1\""));

    let (status, body) = request(address, "GET", "/metrics", None).await;
    assert_eq!(status, 200);
    assert!(body.contains("customer_hub_requests_total"));

    let (status, _) = request(address, "GET", "/docs", None).await;
    assert_eq!(status, 308, "docs redirects to the vendored Swagger UI");

    let (status, body) = request(address, "GET", "/swagger.html", None).await;
    assert_eq!(status, 200);
    assert!(body.contains("Swagger UI"));

    let (status, body) = request(address, "GET", "/js/api.js", None).await;
    assert_eq!(status, 200);
    assert!(body.contains("API_BASE"));

    let (status, body) = request(address, "GET", "/api/v1/customers?limit=0", None).await;
    assert_eq!(status, 422);
    assert!(body.contains("validation_failed"));

    let (status, body) = request(address, "GET", "/api/v1/does-not-exist", None).await;
    assert_eq!(status, 404);
    assert!(body.contains("/api/v1"));

    server.abort();
}

#[tokio::test]
/// The bearer gate protects customers while health stays public.
async fn server_enforces_the_optional_bearer_token() {
    let token = "smoke-token-with-enough-length";
    let database = TempDatabase::new();
    let (address, server) = start_server_with(
        database.connect().await,
        AppSettings {
            auth_token: Some(token.into()),
            ..AppSettings::default()
        },
    )
    .await;

    let (status, body) = request(address, "GET", "/api/v1/customers", None).await;
    assert_eq!(status, 401);
    assert!(body.contains("unauthorized"));

    let (status, _) = request(address, "GET", "/api/v1/health", None).await;
    assert_eq!(status, 200, "probes stay public");

    let (status, _) = request_with_headers(
        address,
        "GET",
        "/api/v1/customers",
        &[("Authorization", &format!("Bearer {token}"))],
        None,
    )
    .await;
    assert_eq!(status, 200);

    let (status, _) = request_with_headers(
        address,
        "GET",
        "/api/v1/customers",
        &[("Authorization", &format!("bearer {token}"))],
        None,
    )
    .await;
    assert_eq!(status, 200, "the scheme is case-insensitive");

    server.abort();
}

#[tokio::test]
/// Reopening the same SQLite file re-runs migrations safely and keeps rows.
async fn migrations_and_data_survive_a_restart() {
    let database = TempDatabase::new();
    let url = format!("sqlite://{}", database.path.display());

    let first = connect_db(&url).await.expect("first connection");
    sqlx::query(
        "INSERT INTO customers
            (first_name, last_name, email, status, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind("Ada")
    .bind("Lovelace")
    .bind("ada@example.com")
    .bind("lead")
    .bind(Utc::now())
    .bind(Utc::now())
    .execute(&first)
    .await
    .expect("seed customer");
    first.close().await;

    let second = connect_db(&url)
        .await
        .expect("reconnecting must re-run migrations safely");
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM customers")
        .fetch_one(&second)
        .await
        .expect("count customers");

    assert_eq!(total, 1);
    second.close().await;
}
