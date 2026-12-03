//! HTTP assembly: router, middleware, probes, docs, metrics, and the OpenAPI document.
//!
//! ## Layer order matters
//!
//! Layers are added from the inside out; the last `.layer(...)` runs first for a request and
//! last for a response. The current order intentionally gives us:
//!
//! 1. request metrics (outermost, so every response is counted),
//! 2. security headers and cache policy,
//! 3. request-ID generation/propagation,
//! 4. Host/Origin validation and optional bearer auth,
//! 5. compression,
//! 6. JSON error normalization and request-ID injection,
//! 7. panic recovery, timeout, body-size limit, and tracing (innermost).
//!
//! JSON normalization sits *inside* compression so it always reads uncompressed text. Error
//! enrichment sits outside the handlers but inside compression so it can rewrite the body before
//! the response is encoded.
//!
//! ## Public versus protected routes
//!
//! Health, version, OpenAPI, docs, and metrics stay public even when `AUTH_TOKEN` is set; probes
//! and scrapers should not need a secret. Everything else under [`crate::API_PREFIX`] requires
//! `Authorization: Bearer <token>`.

use std::{
    fmt,
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{
        HeaderName, HeaderValue, Method, StatusCode,
        header::{
            ACCEPT, AUTHORIZATION, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE,
            ETAG, HOST, IF_MATCH, LINK, LOCATION, ORIGIN, TRANSFER_ENCODING, WWW_AUTHENTICATE,
        },
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use serde::Serialize;
use tower_http::{
    catch_panic::CatchPanicLayer,
    compression::CompressionLayer,
    cors::{AllowHeaders, AllowMethods, AllowOrigin, CorsLayer, ExposeHeaders},
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    services::ServeDir,
    timeout::TimeoutLayer,
    trace::TraceLayer,
};
use utoipa::{OpenApi, ToSchema};

use crate::{
    API_PREFIX, API_VERSION, AppState, Principal,
    config::{AuthRole, AuthToken},
    customer::{
        bulk_customers, create_customer, customer_history, customer_stats, delete_customer,
        events_feed, export_customers, get_customer, import_customers, list_customers,
        patch_customer, restore_customer, update_customer,
    },
    error::{AppError, ErrorBody, code_for_status},
};

/// Runtime knobs that are easier to inject than rebuild from environment variables.
///
/// [`crate::config::Config`] produces these values in the binary, while integration tests use
/// them to exercise timeouts, body limits, allowed hosts, authentication, and CORS without
/// mutating process-wide environment variables.
#[derive(Clone)]
pub struct AppSettings {
    /// Maximum time a request may spend in the router before a `408` is returned.
    pub request_timeout: Duration,
    /// Maximum request body size in bytes; larger bodies get `413`.
    pub max_body_bytes: usize,
    /// Host names accepted in the `Host` header. `*` disables the check.
    pub allowed_hosts: Vec<String>,
    /// Legacy single bearer token required for API requests.
    ///
    /// Ignored when [`Self::auth_tokens`] is non-empty.
    pub auth_token: Option<String>,
    /// Named bearer tokens with roles.
    pub auth_tokens: Vec<AuthToken>,
    /// Optional actor name recorded on audit events.
    pub actor: Option<String>,
    /// Explicit browser origins allowed to call the API. Empty disables CORS.
    pub cors_allowed_origins: Vec<String>,
}

impl fmt::Debug for AppSettings {
    /// Print every field except the bearer token, which is redacted.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AppSettings")
            .field("request_timeout", &self.request_timeout)
            .field("max_body_bytes", &self.max_body_bytes)
            .field("allowed_hosts", &self.allowed_hosts)
            .field(
                "auth_token",
                &self.auth_token.as_ref().map(|_| "[redacted]"),
            )
            .field(
                "auth_tokens",
                &self
                    .auth_tokens
                    .iter()
                    .map(|entry| format!("{}:{:?}:[redacted]", entry.name, entry.role))
                    .collect::<Vec<_>>(),
            )
            .field("actor", &self.actor)
            .field("cors_allowed_origins", &self.cors_allowed_origins)
            .finish()
    }
}

impl Default for AppSettings {
    /// Local-development defaults: loopback hosts, a 15-second timeout, a 2 MiB body cap, no
    /// authentication, and no CORS. Production settings come from [`crate::config::Config`].
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(15),
            max_body_bytes: 2 * 1024 * 1024,
            allowed_hosts: vec!["localhost".into(), "127.0.0.1".into(), "::1".into()],
            auth_token: None,
            auth_tokens: Vec::new(),
            actor: None,
            cors_allowed_origins: Vec::new(),
        }
    }
}

/// Build the complete application with local-development defaults.
///
/// This is the convenience used by tests and embedders. The binary calls [`build_app_with_state`]
/// so validated environment settings apply and the state handle is available for draining.
pub fn build_app(db: sqlx::SqlitePool, static_dir: impl Into<PathBuf>) -> Router {
    build_app_with(db, static_dir, AppSettings::default())
}

/// Build the complete application without exposing the shared state.
///
/// # Panics
///
/// See [`build_app_with_state`].
pub fn build_app_with(
    db: sqlx::SqlitePool,
    static_dir: impl Into<PathBuf>,
    settings: AppSettings,
) -> Router {
    build_app_with_state(db, static_dir, settings).0
}

/// Build the complete application and return its shared state.
///
/// The state handle lets the binary flip the draining flag on `SIGTERM` before the listener
/// closes, so readiness fails while in-flight requests still complete.
///
/// `static_dir` is served as a fallback, so unknown non-API paths become static-file 404s while
/// `/api/...` paths get a JSON error. The router owns a clone of `db`; callers keep their own
/// clone for shutdown/backups.
///
/// # Panics
///
/// Panics only if a layer's compile-time header name is malformed (it is not) or if Axum rejects
/// the route tree (it is validated by tests and startup).
pub fn build_app_with_state(
    db: sqlx::SqlitePool,
    static_dir: impl Into<PathBuf>,
    settings: AppSettings,
) -> (Router, AppState) {
    let static_files = ServeDir::new(static_dir.into()).append_index_html_on_directories(true);

    let api = Router::new()
        .route("/health", get(health))
        .route("/health/live", get(health_live))
        .route("/health/ready", get(health_ready))
        .route("/version", get(version))
        .route("/openapi.json", get(openapi_json))
        .route("/customers", get(list_customers).post(create_customer))
        .route("/customers/stats", get(customer_stats))
        .route("/customers/bulk", axum::routing::post(bulk_customers))
        .route(
            "/customers/duplicates",
            get(crate::customer::duplicate_customers),
        )
        .route("/customers/export", get(export_customers))
        .route("/customers/import", axum::routing::post(import_customers))
        .route(
            "/customers/{id}",
            get(get_customer)
                .put(update_customer)
                .patch(patch_customer)
                .delete(delete_customer),
        )
        .route(
            "/customers/{id}/restore",
            axum::routing::post(restore_customer),
        )
        .route("/customers/{id}/history", get(customer_history))
        .route("/events", get(events_feed))
        .route("/metrics", get(metrics))
        .route("/docs", get(docs_redirect));

    let mut auth_tokens = settings.auth_tokens.clone();
    if auth_tokens.is_empty()
        && let Some(token) = settings.auth_token.clone()
    {
        auth_tokens.push(AuthToken {
            name: settings.actor.clone().unwrap_or_else(|| "api".to_owned()),
            token,
            role: AuthRole::Write,
        });
    }

    let state = AppState {
        db,
        write_lock: Arc::new(tokio::sync::Mutex::new(())),
        allowed_hosts: Arc::new(settings.allowed_hosts.clone()),
        auth_tokens: Arc::new(auth_tokens),
        actor: settings.actor.clone().map(Arc::new),
        draining: Arc::new(AtomicBool::new(false)),
        metrics: Arc::new(crate::metrics::Metrics::default()),
    };

    let base = Router::new()
        .nest(API_PREFIX, api)
        .route("/healthz", get(health_live))
        .route("/readyz", get(health_ready))
        .route("/metrics", get(metrics))
        .route("/docs", get(docs_redirect))
        // Browsers request these legacy paths even when an inline SVG icon is declared.
        .route("/favicon.ico", get(no_content))
        .route("/apple-touch-icon.png", get(no_content))
        .route("/apple-touch-icon-precomposed.png", get(no_content))
        .route("/api", any(api_not_found))
        .route("/api/", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found))
        .with_state(state.clone())
        .fallback_service(static_files)
        .layer(
            TraceLayer::new_for_http().make_span_with(|request: &axum::http::Request<_>| {
                let request_id = request
                    .headers()
                    .get("x-request-id")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or("-");
                tracing::info_span!(
                    "http_request",
                    method = %request.method(),
                    path = request.uri().path(),
                    request_id = %request_id
                )
            }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(
            settings.max_body_bytes,
        ))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            settings.request_timeout,
        ))
        .layer(CatchPanicLayer::custom(
            |payload: Box<dyn std::any::Any + Send>| {
                let message = payload
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("non-string panic payload");
                tracing::error!(panic = %message, "request handler panicked");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ErrorBody::new(
                        "The request could not be completed.",
                        "internal_error",
                    )),
                )
                    .into_response()
            },
        ))
        // Normalize framework errors before compression so we never read compressed text.
        .layer(middleware::from_fn(json_api_errors))
        .layer(middleware::from_fn(attach_error_request_id))
        .layer(CompressionLayer::new())
        // Inside the request-id layers so rejected requests still carry an ID.
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));

    // CORS sits outside auth (so preflight is not rejected) but inside Host validation.
    let base = match cors_layer(&settings.cors_allowed_origins) {
        Some(cors) => base.layer(cors),
        None => base,
    };

    let router = base
        .layer(middleware::from_fn_with_state(
            state.clone(),
            validate_host_and_origin,
        ))
        .layer(PropagateRequestIdLayer::x_request_id())
        .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
        // Runs before SetRequestId so a client-supplied ID is either safe or replaced.
        .layer(middleware::from_fn(sanitize_request_id))
        .layer(middleware::from_fn(response_headers))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            record_metrics,
        ))
        .layer(middleware::from_fn(access_log));

    (router, state)
}

/// Build an explicit-origin CORS layer, or `None` when CORS is disabled.
///
/// Only the configured origins are allowed; credentials are not enabled because the service uses
/// a bearer header rather than cookies.
fn cors_layer(origins: &[String]) -> Option<CorsLayer> {
    if origins.is_empty() {
        return None;
    }
    let origins = origins
        .iter()
        .filter_map(|origin| HeaderValue::from_str(origin).ok())
        .collect::<Vec<_>>();
    if origins.is_empty() {
        return None;
    }
    let request_headers = vec![
        CONTENT_TYPE,
        AUTHORIZATION,
        ACCEPT,
        IF_MATCH,
        HeaderName::from_static("idempotency-key"),
    ];
    let exposed = vec![
        ETAG,
        LINK,
        LOCATION,
        HeaderName::from_static("x-request-id"),
        HeaderName::from_static("x-total-count"),
        HeaderName::from_static("x-export-truncated"),
        HeaderName::from_static("x-result-truncated"),
        HeaderName::from_static("idempotency-replayed"),
    ];
    let methods = vec![
        Method::GET,
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
    ];
    Some(
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_methods(AllowMethods::list(methods))
            .allow_headers(AllowHeaders::list(request_headers))
            .expose_headers(ExposeHeaders::list(exposed))
            .max_age(Duration::from_secs(600)),
    )
}

/// Drop a client-supplied `X-Request-Id` unless it is short and safe.
///
/// A forged value would otherwise be echoed and written into audit rows. When it is invalid the
/// header is removed and [`SetRequestIdLayer`] generates a UUID.
async fn sanitize_request_id(mut request: Request, next: Next) -> Response {
    let safe = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            !value.is_empty()
                && value.len() <= 64
                && value.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
                })
        });
    if !safe {
        request.headers_mut().remove("x-request-id");
    }
    next.run(request).await
}

/// Emit one INFO access-log line per request, skipping high-frequency probes.
///
/// `TraceLayer` keeps the span context (method, path, request id); this middleware adds the
/// status and latency that operators need at the default log level.
async fn access_log(request: Request, next: Next) -> Response {
    let started = Instant::now();
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let response = next.run(request).await;
    let status = response.status();
    let latency_ms = started.elapsed().as_millis() as u64;
    let request_id = response
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("-");

    // Probes are quiet when healthy but must be visible when they fail.
    if is_probe_path(&path) {
        if status.is_server_error() {
            tracing::warn!(
                method = %method,
                path = %path,
                status = status.as_u16(),
                latency_ms,
                request_id,
                "probe failed"
            );
        }
        return response;
    }

    // Static assets are DEBUG for every outcome; a page load must not flood the log.
    let static_asset =
        !path.starts_with("/api") && !matches!(path.as_str(), "/docs" | "/swagger.html");
    if status.is_server_error() {
        tracing::error!(
            method = %method,
            path = %path,
            status = status.as_u16(),
            latency_ms,
            request_id,
            "request completed"
        );
    } else if static_asset {
        tracing::debug!(
            method = %method,
            path = %path,
            status = status.as_u16(),
            latency_ms,
            request_id,
            "request completed"
        );
    } else {
        tracing::info!(
            method = %method,
            path = %path,
            status = status.as_u16(),
            latency_ms,
            request_id,
            "request completed"
        );
    }
    response
}

/// True for probe/scrape paths that would otherwise flood the access log.
fn is_probe_path(path: &str) -> bool {
    matches!(
        path,
        "/healthz"
            | "/readyz"
            | "/metrics"
            | "/api/v1/metrics"
            | "/api/v1/health"
            | "/api/v1/health/live"
            | "/api/v1/health/ready"
    )
}

/// Readiness response: the process can serve and the database answered.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    /// Always `"ok"` when the handler returns `200`.
    status: &'static str,
    /// `"connected"` after a successful `SELECT 1`.
    database: &'static str,
    /// The versioned API contract, currently [`crate::API_VERSION`].
    api_version: &'static str,
}

/// Failure body for readiness checks (draining or schema mismatch).
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessFailure {
    /// `"draining"` or `"unready"`.
    pub status: &'static str,
    /// Machine-readable reason for an unready database, when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    /// Migration version applied to the database, when it differs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<i64>,
    /// Migration version compiled into this binary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_schema_version: Option<i64>,
    /// The versioned API contract.
    pub api_version: &'static str,
}

/// Liveness response: the process is running; the database is intentionally not checked.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LiveHealth {
    /// Always `"ok"`.
    status: &'static str,
    /// The versioned API contract, currently [`crate::API_VERSION`].
    api_version: &'static str,
}

/// Build metadata exposed at `GET /api/v1/version`.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    /// Cargo package version compiled into the binary.
    version: &'static str,
    /// REST API version, currently [`crate::API_VERSION`].
    api_version: &'static str,
    /// Optional Git commit supplied at build time through `GIT_SHA`.
    #[serde(skip_serializing_if = "Option::is_none")]
    git_sha: Option<&'static str>,
    /// Optional build timestamp supplied through `BUILD_TIME`.
    #[serde(skip_serializing_if = "Option::is_none")]
    build_time: Option<&'static str>,
    /// Migration version applied to the database; absent when the database cannot be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    schema_version: Option<i64>,
    /// Migration version compiled into this binary.
    expected_schema_version: i64,
}

#[utoipa::path(
    get,
    path = "/health",
    tag = "system",
    summary = "Readiness check (database and schema included)",
    security(()),
    responses(
        (status = 200, description = "The service, database, and schema are healthy", body = Health),
        (status = 500, description = "The database check failed", body = ErrorBody),
        (status = 503, description = "Draining or schema mismatch", body = ReadinessFailure)
    )
)]
/// `GET /health` — readiness alias kept for compatibility with existing probes.
async fn health(State(state): State<AppState>) -> Result<Response, AppError> {
    ready(&state).await
}

#[utoipa::path(
    get,
    path = "/health/ready",
    tag = "system",
    summary = "Readiness check (database and schema included)",
    security(()),
    responses(
        (status = 200, description = "The service, database, and schema are healthy", body = Health),
        (status = 500, description = "The database check failed", body = ErrorBody),
        (status = 503, description = "Draining or schema mismatch", body = ReadinessFailure)
    )
)]
/// `GET /health/ready` — readiness check that proves the database answers and the schema matches.
async fn health_ready(State(state): State<AppState>) -> Result<Response, AppError> {
    ready(&state).await
}

/// Shared readiness implementation for `/health` and `/health/ready`.
///
/// Readiness fails while draining (so a load balancer stops routing before the listener closes)
/// and when the applied migration version differs from the one compiled into this binary. A
/// failed connection becomes [`AppError::Database`] and a JSON `500` with no internal detail.
async fn ready(state: &AppState) -> Result<Response, AppError> {
    if state.is_draining() {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ReadinessFailure {
                status: "draining",
                reason: None,
                schema_version: None,
                expected_schema_version: None,
                api_version: API_VERSION,
            }),
        )
            .into_response());
    }

    sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(&state.db)
        .await?;

    let applied = crate::db::schema_version(&state.db).await?;
    let expected = crate::db::expected_schema_version();
    if applied != expected {
        tracing::error!(
            applied,
            expected,
            "database schema is not at the expected version"
        );
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ReadinessFailure {
                status: "unready",
                reason: Some("schema"),
                schema_version: Some(applied),
                expected_schema_version: Some(expected),
                api_version: API_VERSION,
            }),
        )
            .into_response());
    }

    Ok(Json(Health {
        status: "ok",
        database: "connected",
        api_version: API_VERSION,
    })
    .into_response())
}

#[utoipa::path(
    get,
    path = "/health/live",
    tag = "system",
    summary = "Liveness check (process only)",
    security(()),
    responses(
        (status = 200, description = "The process is running", body = LiveHealth)
    )
)]
/// `GET /health/live` — process liveness without touching SQLite.
async fn health_live() -> Json<LiveHealth> {
    Json(LiveHealth {
        status: "ok",
        api_version: API_VERSION,
    })
}

#[utoipa::path(
    get,
    path = "/version",
    tag = "system",
    summary = "Build and API version",
    security(()),
    responses(
        (status = 200, description = "The running build version", body = Version)
    )
)]
/// `GET /version` — compile-time package and optional Git/build metadata.
async fn version(State(state): State<AppState>) -> Json<Version> {
    let schema_version = crate::db::schema_version(&state.db).await.ok();
    Json(Version {
        version: env!("CARGO_PKG_VERSION"),
        api_version: API_VERSION,
        git_sha: option_env!("GIT_SHA"),
        build_time: option_env!("BUILD_TIME"),
        schema_version,
        expected_schema_version: crate::db::expected_schema_version(),
    })
}

#[utoipa::path(
    get,
    path = "/metrics",
    tag = "system",
    summary = "Prometheus metrics",
    security(()),
    responses((status = 200, description = "Text exposition format"))
)]
/// Render Prometheus text metrics for the current process.
///
/// The response is public so a scraper does not need the API token. Counters are process-local
/// and reset on restart; long-term storage belongs to Prometheus.
async fn metrics(State(state): State<AppState>) -> impl IntoResponse {
    let gauges = collect_gauges(&state.db).await.ok();
    (
        [(CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")],
        state.metrics.render_with(gauges.as_ref()),
    )
}

/// Collect database-backed gauges for a metrics scrape.
///
/// A failed query omits the gauges rather than failing the scrape; the counters remain useful.
async fn collect_gauges(pool: &sqlx::SqlitePool) -> Result<crate::metrics::Gauges, sqlx::Error> {
    let (customers, customers_active, customers_leads, customers_inactive, customers_trashed): (
        i64,
        i64,
        i64,
        i64,
        i64,
    ) = sqlx::query_as(
        "SELECT
             COUNT(*) FILTER (WHERE deleted_at IS NULL),
             COUNT(*) FILTER (WHERE deleted_at IS NULL AND status = 'active'),
             COUNT(*) FILTER (WHERE deleted_at IS NULL AND status = 'lead'),
             COUNT(*) FILTER (WHERE deleted_at IS NULL AND status = 'inactive'),
             COUNT(*) FILTER (WHERE deleted_at IS NOT NULL)
         FROM customers",
    )
    .fetch_one(pool)
    .await?;
    let audit_events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM customer_events")
        .fetch_one(pool)
        .await?;
    let schema_version = crate::db::schema_version(pool).await?;
    let page_count: i64 = sqlx::query_scalar("PRAGMA page_count")
        .fetch_one(pool)
        .await?;
    let page_size: i64 = sqlx::query_scalar("PRAGMA page_size")
        .fetch_one(pool)
        .await?;

    Ok(crate::metrics::Gauges {
        customers,
        customers_active,
        customers_leads,
        customers_inactive,
        customers_trashed,
        audit_events,
        schema_version,
        expected_schema_version: crate::db::expected_schema_version(),
        db_size_bytes: (page_count.max(0) as u64) * (page_size.max(0) as u64),
    })
}

#[utoipa::path(
    get,
    path = "/docs",
    tag = "system",
    summary = "Redirect to the Swagger UI",
    security(()),
    responses((status = 308, description = "Permanent redirect to /swagger.html"))
)]
/// Permanently redirect `/docs` to the vendored Swagger UI.
///
/// A redirect keeps the friendly `/docs` URL while the actual HTML remains a static asset that
/// can be cached and served without a Rust template.
async fn docs_redirect() -> axum::response::Redirect {
    axum::response::Redirect::permanent("/swagger.html")
}

/// Empty response for browser icon probes that would otherwise 404 on every page load.
async fn no_content() -> StatusCode {
    StatusCode::NO_CONTENT
}

/// Unknown API paths get a JSON 404 instead of being treated as static files.
///
/// The fallback must be explicit because the router also serves the frontend; without it an
/// unknown `/api/...` request would look like a missing static file.
async fn api_not_found() -> impl IntoResponse {
    (
        StatusCode::NOT_FOUND,
        Json(ErrorBody::new(
            format!(
                "The requested API endpoint does not exist. Endpoints are versioned under {API_PREFIX}."
            ),
            "not_found",
        )),
    )
}

/// Reject unexpected `Host` values (DNS rebinding) and cross-origin mutations.
async fn validate_host_and_origin(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let request_id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let host = request
        .headers()
        .get(HOST)
        .and_then(|value| value.to_str().ok());

    // Fail closed for every protocol version. HTTP/2 carries `:authority` instead of `Host`;
    // the server currently speaks HTTP/1.1 only, so enabling `http2` means teaching this check
    // to read `:authority` first.
    if host.is_none() {
        return json_error_with_request(
            StatusCode::BAD_REQUEST,
            "missing_host",
            "The Host header is required.",
            request_id.clone(),
        );
    }

    if let Some(host) = host {
        let hostname = host_without_port(host);
        let allowed = state
            .allowed_hosts
            .iter()
            .any(|allowed| allowed == "*" || allowed.eq_ignore_ascii_case(hostname));
        if !allowed {
            return json_error_with_request(
                StatusCode::MISDIRECTED_REQUEST,
                "host_not_allowed",
                "The Host header is not allowed.",
                request_id.clone(),
            );
        }
    }

    if is_mutation(request.method())
        && let Some(origin) = request
            .headers()
            .get(ORIGIN)
            .and_then(|value| value.to_str().ok())
        && !origin_matches_host(origin, host)
    {
        return json_error_with_request(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Cross-origin state-changing requests are not allowed.",
            request_id,
        );
    }

    next.run(request).await
}

/// Enforce the optional shared bearer token.
///
/// With no `AUTH_TOKEN` this is a pass-through. Public health/docs/metrics paths stay available
/// so orchestrators and scrapers work without a secret. A wrong or missing token returns a JSON
/// `401` plus `WWW-Authenticate`.
async fn require_auth(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if state.auth_tokens.is_empty() {
        return next.run(request).await;
    }

    let path = request.uri().path();
    let is_api = path == "/api" || path.starts_with("/api/");
    if !is_api || is_public_api_path(path) {
        return next.run(request).await;
    }

    let presented = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(bearer_token);
    let matched = presented.and_then(|token| {
        state
            .auth_tokens
            .iter()
            .find(|candidate| constant_time_eq(token.as_bytes(), candidate.token.as_bytes()))
    });

    let request_id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);

    let Some(token) = matched else {
        state.metrics.record_auth_failure();
        tracing::warn!(
            path = %path,
            request_id = request_id.as_deref().unwrap_or("-"),
            "bearer token rejected"
        );
        let mut response = json_error_with_request(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "A valid bearer token is required.",
            request_id,
        );
        response.headers_mut().insert(
            WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"customer-hub\""),
        );
        return response;
    };

    if is_mutation(request.method()) && token.role != AuthRole::Write {
        tracing::warn!(
            path = %path,
            actor = %token.name,
            request_id = request_id.as_deref().unwrap_or("-"),
            "read-only token attempted a mutation"
        );
        return json_error_with_request(
            StatusCode::FORBIDDEN,
            "forbidden",
            "This bearer token is read-only.",
            request_id,
        );
    }

    let principal = Principal {
        name: token.name.clone(),
        role: token.role,
    };
    let mut request = request;
    request.extensions_mut().insert(principal);
    next.run(request).await
}

/// Public API paths shared by auth and tests so the allowlist cannot drift silently.
const PUBLIC_API_PATHS: &[&str] = &["/health", "/version", "/openapi.json", "/docs", "/metrics"];

/// Health, version, docs, OpenAPI, and metrics stay readable so probes and
/// scrapers work without a secret. Everything else under `/api` needs auth.
fn is_public_api_path(path: &str) -> bool {
    let Some(suffix) = path.strip_prefix(API_PREFIX) else {
        return false;
    };
    PUBLIC_API_PATHS.contains(&suffix) || suffix.starts_with("/health/")
}

/// Parse `Authorization: Bearer <token>`. The scheme is case-insensitive per
/// RFC 7235, and tokens cannot contain whitespace.
fn bearer_token(value: &str) -> Option<&str> {
    let mut parts = value.split_whitespace();
    let scheme = parts.next()?;
    let token = parts.next()?;
    if parts.next().is_some() || !scheme.eq_ignore_ascii_case("Bearer") {
        return None;
    }
    Some(token)
}

/// Compare two byte strings without returning early on the first mismatch.
///
/// Length is still observable (as it is for any string comparison), but the per-byte loop does
/// not leak the position of the first differing byte through timing.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

/// Record request count, latency, and 5xx count after the inner stack finishes.
///
/// This layer is outermost so it also observes rejections produced by Host/Origin/auth/timeout
/// middleware, not only successful handler responses.
async fn record_metrics(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let started = Instant::now();
    let class = classify_route(request.uri().path(), request.method());
    let response = next.run(request).await;
    state
        .metrics
        .record(class, response.status(), started.elapsed());
    response
}

/// Classify a request into one of the bounded metric label values.
fn classify_route(path: &str, method: &Method) -> crate::metrics::RouteClass {
    use crate::metrics::RouteClass;

    if is_probe_path(path) {
        return RouteClass::Probe;
    }

    let system_path = matches!(
        path,
        "/healthz" | "/readyz" | "/metrics" | "/docs" | "/api/v1/version" | "/api/v1/docs"
    ) || path.ends_with("/openapi.json");

    if system_path {
        RouteClass::System
    } else if path.starts_with("/api") {
        if is_mutation(method) {
            RouteClass::Write
        } else {
            RouteClass::Read
        }
    } else {
        RouteClass::Static
    }
}

/// Methods whose `Origin` header must match the request `Host`.
///
/// `GET`, `HEAD`, and `OPTIONS` are safe by HTTP semantics and remain readable cross-origin only
/// when the browser chooses to send them; they do not change state here.
fn is_mutation(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

/// Strip an optional port while preserving IPv6 literals.
///
/// Bracket forms (`[::1]:3000`, `[::1]`) are handled first. A bare IPv6 literal is recognized by
/// `IpAddr` parsing so its colons are not mistaken for a port separator.
fn host_without_port(host: &str) -> &str {
    let host = host.trim();
    if let Some(rest) = host.strip_prefix('[')
        && let Some((hostname, _)) = rest.split_once(']')
    {
        return hostname;
    }
    // A bare IPv6 literal has colons but no port.
    if host.parse::<std::net::IpAddr>().is_ok() {
        return host;
    }
    host.split(':').next().unwrap_or(host)
}

/// Check that an `Origin` authority equals the request `Host`.
///
/// Only `http`/`https` schemes are accepted. The comparison is case-insensitive and includes the
/// port, so `https://example.com` does not authorize a request to `example.com:8443`.
fn origin_matches_host(origin: &str, host: Option<&str>) -> bool {
    let Some(host) = host else {
        return false;
    };
    let Some((scheme, authority)) = origin.trim().split_once("://") else {
        return false;
    };
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && authority.eq_ignore_ascii_case(host.trim())
}

/// Build a JSON error response with an optional correlation ID.
///
/// Middleware uses this before the request reaches a handler, so it cannot rely on `AppError`.
fn json_error_with_request(
    status: StatusCode,
    code: &'static str,
    message: &'static str,
    request_id: Option<String>,
) -> Response {
    (
        status,
        Json(ErrorBody::new(message, code).with_request_id(request_id)),
    )
        .into_response()
}

/// Axum's built-in rejections (bad path parameters, wrong methods, unsupported media types)
/// are plain text. Normalize every API error into the same JSON envelope.
async fn json_api_errors(request: Request, next: Next) -> Response {
    let is_api = request.uri().path().starts_with("/api");
    let request_id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let response = next.run(request).await;

    if !is_api {
        return response;
    }

    let status = response.status();
    if !status.is_client_error() && !status.is_server_error() {
        return response;
    }

    let already_json = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    if already_json {
        return response;
    }

    let (mut parts, _body) = response.into_parts();
    // Never echo framework/parser internals, and never leak a stale encoding header.
    let message = default_error_message(status);
    parts.headers.remove(CONTENT_ENCODING);
    parts.headers.remove(TRANSFER_ENCODING);
    parts.headers.remove(CONTENT_LENGTH);
    parts
        .headers
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

    let (error_parts, error_body) =
        Json(ErrorBody::new(message, code_for_status(status)).with_request_id(request_id))
            .into_response()
            .into_parts();
    if let Some(length) = error_parts.headers.get(CONTENT_LENGTH) {
        parts.headers.insert(CONTENT_LENGTH, length.clone());
    }

    Response::from_parts(parts, error_body)
}

/// Add the request ID to application error bodies, not only framework errors.
async fn attach_error_request_id(request: Request, next: Next) -> Response {
    let request_id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let response = next.run(request).await;

    if !response.status().is_client_error() && !response.status().is_server_error() {
        return response;
    }
    if !response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"))
    {
        return response;
    }

    // Do not consume a body larger than the rewrite budget: dropping it would leave the
    // original Content-Length in place and produce a truncated response.
    let oversized = response
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|length| length > 64 * 1024);
    if oversized {
        return response;
    }

    let (mut parts, body) = response.into_parts();
    let bytes = to_bytes(body, 64 * 1024).await.unwrap_or_default();
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    if value.get("requestId").is_none()
        && let Some(request_id) = request_id
    {
        value["requestId"] = serde_json::Value::String(request_id);
    }
    let bytes = serde_json::to_vec(&value).unwrap_or_default();
    parts.headers.remove(CONTENT_LENGTH);
    parts.headers.insert(
        CONTENT_LENGTH,
        HeaderValue::from_str(&bytes.len().to_string()).unwrap_or(HeaderValue::from_static("0")),
    );
    Response::from_parts(parts, Body::from(bytes))
}

/// Apply security headers and a path-aware cache policy to every response.
///
/// API responses are `no-store`; only the versioned application stylesheet is immutable. Static
/// HTML, JavaScript modules, and vendored Swagger assets revalidate so upgrades are not masked by
/// a year-long cache. The CSP is strict for the app and allows inline styles only for Swagger UI.
async fn response_headers(request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    let mut response = next.run(request).await;

    // API responses are never stored. Static assets revalidate so a deploy cannot be masked by
    // a long-lived browser cache; the old `?v=` token was manual and easy to forget.
    let cache_control = if path.starts_with("/api") {
        "no-store"
    } else {
        "no-cache"
    };

    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(cache_control));
    headers.insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        axum::http::header::X_FRAME_OPTIONS,
        HeaderValue::from_static("DENY"),
    );
    headers.insert(
        axum::http::header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("camera=(), microphone=(), geolocation=()"),
    );
    // Swagger UI injects a small <style> element, so its page needs inline
    // styles. The application itself keeps the stricter policy.
    let docs = path == "/swagger.html" || path.starts_with("/swagger/");
    let content_security_policy = if docs {
        "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; \
         script-src 'self'; connect-src 'self'; frame-ancestors 'none'; \
         frame-src 'none'; object-src 'none'; base-uri 'self'; form-action 'self'"
    } else {
        "default-src 'self'; img-src 'self' data:; style-src 'self'; \
         script-src 'self'; connect-src 'self'; frame-ancestors 'none'; \
         frame-src 'none'; object-src 'none'; base-uri 'self'; form-action 'self'"
    };
    headers.insert(
        axum::http::header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(content_security_policy),
    );
    headers.insert(
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        HeaderName::from_static("x-permitted-cross-domain-policies"),
        HeaderValue::from_static("none"),
    );

    response
}

/// Safe, generic message for framework-generated errors.
///
/// The original body may contain parser or routing internals; replacing it keeps error responses
/// useful to clients without leaking implementation detail.
fn default_error_message(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST => "The request could not be processed.",
        StatusCode::UNAUTHORIZED => "Authentication is required.",
        StatusCode::FORBIDDEN => "You do not have permission to perform this action.",
        StatusCode::NOT_FOUND => "The requested resource could not be found.",
        StatusCode::METHOD_NOT_ALLOWED => "That HTTP method is not supported for this endpoint.",
        StatusCode::CONFLICT => "The request conflicts with the current state of the resource.",
        StatusCode::PRECONDITION_FAILED => "The resource changed before the request completed.",
        StatusCode::PAYLOAD_TOO_LARGE => "The request body is too large.",
        StatusCode::REQUEST_TIMEOUT => "The request took too long to complete.",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => {
            "Use Content-Type: application/json for request bodies."
        }
        StatusCode::UNPROCESSABLE_ENTITY => "The request data is invalid.",
        StatusCode::MISDIRECTED_REQUEST => "The Host header is not allowed.",
        _ => "The request could not be completed.",
    }
}

/// Machine-readable contract served at `GET /api/v1/openapi.json`.
///
/// Paths are relative to the declared `/api/v1` server, matching the way the frontend and
/// Postman collection call the API. The checked-in snapshot in `tests/snapshots/openapi.json`
/// is updated intentionally with `UPDATE_OPENAPI=1 cargo test --test openapi`.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Customer Hub API",
        version = "v1",
        description = "A small customer directory with JSON endpoints versioned under /api/v1. \
                       Set AUTH_TOKEN to require `Authorization: Bearer <token>`; health, version, \
                       docs, and metrics stay public."
    ),
    servers(
        (url = "/api/v1", description = "Current API version")
    ),
    modifiers(&SecurityAddon),
    security(("bearer_auth" = [])),
    paths(
        health,
        health_live,
        health_ready,
        version,
        metrics,
        docs_redirect,
        crate::customer::routes::list_customers,
        crate::customer::routes::customer_stats,
        crate::customer::routes::get_customer,
        crate::customer::routes::create_customer,
        crate::customer::routes::update_customer,
        crate::customer::routes::patch_customer,
        crate::customer::routes::delete_customer,
        crate::customer::routes::restore_customer,
        crate::customer::routes::customer_history,
        crate::customer::routes::events_feed,
        crate::customer::routes::bulk_customers,
        crate::customer::routes::duplicate_customers,
        crate::customer::routes::export_customers,
        crate::customer::routes::import_customers,
    ),
    components(schemas(
        Health,
        ReadinessFailure,
        LiveHealth,
        Version,
        crate::error::ErrorBody,
        crate::customer::Customer,
        crate::customer::CustomerInput,
        crate::customer::CustomerPatch,
        crate::customer::CustomerList,
        crate::customer::CustomerStats,
        crate::customer::CustomerEvent,
        crate::customer::DuplicateGroup,
        crate::customer::BulkRequest,
        crate::customer::BulkResult,
        crate::customer::BulkFailure,
        crate::customer::ImportResult,
        crate::customer::ImportFailure,
        crate::customer::ImportRow,
        crate::customer::HistoryPage,
        crate::customer::EventsPage,
    )),
    tags(
        (name = "system", description = "Service health"),
        (name = "customers", description = "Customer directory operations")
    )
)]
pub struct ApiDoc;

/// Register the optional bearer-token scheme with the generated document.
///
/// The token is one shared opaque secret, so the scheme documents the header shape rather than
/// an OAuth flow.
struct SecurityAddon;

impl utoipa::Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};

        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer_auth",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("opaque")
                    .build(),
            ),
        );

        add_response_and_media_documentation(openapi);
    }
}

/// Patch generated response headers, media types, and examples that utoipa cannot express.
///
/// The generated document is mutated through its typed structures; the checked-in snapshot and
/// contract tests verify the result.
fn add_response_and_media_documentation(openapi: &mut utoipa::openapi::OpenApi) {
    use utoipa::openapi::{
        Content, RefOr,
        header::Header,
        path::{Operation, PathItem},
        response::Response as OpenApiResponse,
        schema::Schema,
    };

    fn operation_mut<'a>(item: &'a mut PathItem, method: &str) -> Option<&'a mut Operation> {
        match method {
            "get" => item.get.as_mut(),
            "put" => item.put.as_mut(),
            "post" => item.post.as_mut(),
            "patch" => item.patch.as_mut(),
            "delete" => item.delete.as_mut(),
            _ => None,
        }
    }

    fn response_mut<'a>(
        operation: &'a mut Operation,
        status: &str,
    ) -> Option<&'a mut OpenApiResponse> {
        match operation.responses.responses.get_mut(status) {
            Some(RefOr::T(response)) => Some(response),
            _ => None,
        }
    }

    fn add_header(response: &mut OpenApiResponse, name: &str, description: &str) {
        let mut header = Header::default();
        header.description = Some(description.to_owned());
        response.headers.insert(name.to_owned(), RefOr::T(header));
    }

    fn add_media(response: &mut OpenApiResponse, media_type: &str) {
        response
            .content
            .entry(media_type.to_owned())
            .or_insert_with(|| RefOr::T(Content::default()));
    }

    // Every response carries the propagated request ID.
    for item in openapi.paths.paths.values_mut() {
        for method in ["get", "put", "post", "patch", "delete"] {
            let Some(operation) = operation_mut(item, method) else {
                continue;
            };
            let statuses = operation
                .responses
                .responses
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            for status in statuses {
                if let Some(RefOr::T(response)) = operation.responses.responses.get_mut(&status) {
                    add_header(
                        response,
                        "X-Request-Id",
                        "Correlation ID for logs and audit events.",
                    );
                }
            }
        }
    }

    if let Some(operation) = openapi
        .paths
        .paths
        .get_mut("/customers")
        .and_then(|item| item.get.as_mut())
        && let Some(response) = response_mut(operation, "200")
    {
        add_header(
            response,
            "Link",
            "RFC 8288 `rel=\"next\"` link preserving filters and sort.",
        );
    }
    if let Some(operation) = openapi
        .paths
        .paths
        .get_mut("/customers")
        .and_then(|item| item.post.as_mut())
        && let Some(response) = response_mut(operation, "201")
    {
        add_header(response, "Location", "URL of the created customer.");
        add_header(
            response,
            "ETag",
            "Strong version tag for the created customer.",
        );
        add_header(
            response,
            "Idempotency-Replayed",
            "`true` when a cached create response was replayed.",
        );
    }
    if let Some(item) = openapi.paths.paths.get_mut("/customers/{id}") {
        for method in ["get", "put", "patch"] {
            if let Some(operation) = operation_mut(item, method)
                && let Some(response) = response_mut(operation, "200")
            {
                add_header(
                    response,
                    "ETag",
                    "Strong version tag; send it back in `If-Match`.",
                );
            }
        }
    }
    if let Some(operation) = openapi
        .paths
        .paths
        .get_mut("/customers/export")
        .and_then(|item| item.get.as_mut())
        && let Some(response) = response_mut(operation, "200")
    {
        add_header(
            response,
            "X-Total-Count",
            "Number of rows matching the export filters.",
        );
        add_header(
            response,
            "X-Export-Truncated",
            "`true` when the server export cap was reached.",
        );
        add_media(response, "text/csv");
        add_media(response, "application/json");
    }
    if let Some(operation) = openapi
        .paths
        .paths
        .get_mut("/customers/import")
        .and_then(|item| item.post.as_mut())
        && let Some(RefOr::T(body)) = operation.request_body.as_mut()
    {
        body.content
            .entry("text/csv".to_owned())
            .or_insert_with(|| RefOr::T(Content::default()));
    }
    if let Some(operation) = openapi
        .paths
        .paths
        .get_mut("/customers/duplicates")
        .and_then(|item| item.get.as_mut())
        && let Some(response) = response_mut(operation, "200")
    {
        add_header(
            response,
            "X-Result-Truncated",
            "`true` when group/member caps were reached.",
        );
    }

    if let Some(components) = openapi.components.as_mut() {
        if let Some(RefOr::T(Schema::Object(object))) = components.schemas.get_mut("ErrorBody") {
            object.example = Some(serde_json::json!({
                "error": "Enter a valid email address, for example name@company.com.",
                "code": "validation_failed",
                "requestId": "2f0f1c3e-...",
                "details": { "email": "Enter a valid email address." }
            }));
        }
        if let Some(RefOr::T(Schema::Object(object))) = components.schemas.get_mut("CustomerInput")
        {
            object.example = Some(serde_json::json!({
                "firstName": "Ada",
                "lastName": "Lovelace",
                "email": "ada@example.com",
                "phone": "+1 555 0100",
                "company": "Analytical Engines Ltd",
                "status": "active",
                "notes": "Prefers email."
            }));
        }
    }
}

/// Build the OpenAPI document without going through HTTP.
///
/// Contract and snapshot tests call this directly, which keeps schema drift checks fast and
/// independent of the static file server.
pub fn openapi_document() -> utoipa::openapi::OpenApi {
    ApiDoc::openapi()
}

/// Serve the generated OpenAPI document as JSON.
async fn openapi_json() -> Json<utoipa::openapi::OpenApi> {
    Json(openapi_document())
}

#[cfg(test)]
mod tests {
    //! Unit tests for middleware helpers that are hard to isolate through HTTP alone:
    //! bearer parsing, constant-time comparison, public-path classification, host/origin
    //! parsing, and generic error messages.

    use super::*;

    #[test]
    fn bearer_scheme_is_case_insensitive_and_requires_one_token() {
        for value in [
            "Bearer token-value",
            "bearer token-value",
            "BEARER   token-value  ",
        ] {
            assert_eq!(bearer_token(value), Some("token-value"), "{value}");
        }

        for value in [
            "",
            "Bearer",
            "Bearer ",
            "Bearer two tokens",
            "Basic token-value",
            "token-value",
        ] {
            assert_eq!(bearer_token(value), None, "{value}");
        }
    }

    #[test]
    fn constant_time_eq_compares_bytes_without_early_exit() {
        assert!(constant_time_eq(b"same-token", b"same-token"));
        assert!(!constant_time_eq(b"same-token", b"same-tokeN"));
        assert!(!constant_time_eq(b"short", b"longer-token"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn public_api_paths_cover_probes_docs_and_metrics() {
        for path in [
            "/api/v1/health",
            "/api/v1/health/live",
            "/api/v1/health/ready",
            "/api/v1/version",
            "/api/v1/openapi.json",
            "/api/v1/docs",
            "/api/v1/metrics",
        ] {
            assert!(is_public_api_path(path), "{path}");
        }

        for path in [
            "/api/v1/customers",
            "/api/v1/customers/stats",
            "/api/v2/health",
            "/apix/health",
            "/",
        ] {
            assert!(!is_public_api_path(path), "{path}");
        }
    }

    #[test]
    fn host_is_compared_without_ports_and_handles_ipv6() {
        assert_eq!(host_without_port("example.com:8443"), "example.com");
        assert_eq!(host_without_port("127.0.0.1:3000"), "127.0.0.1");
        assert_eq!(host_without_port("[::1]:3000"), "::1");
        assert_eq!(host_without_port(" ::1 "), "::1");
        assert_eq!(host_without_port("localhost"), "localhost");
    }

    #[test]
    fn origin_matching_requires_the_same_authority() {
        assert!(origin_matches_host(
            "http://127.0.0.1:3000",
            Some("127.0.0.1:3000")
        ));
        assert!(origin_matches_host(
            "HTTPS://Example.COM",
            Some("example.com")
        ));
        assert!(!origin_matches_host("https://example.com", None));
        assert!(!origin_matches_host(
            "https://evil.example",
            Some("example.com")
        ));
        assert!(!origin_matches_host(
            "file://example.com",
            Some("example.com")
        ));
        assert!(!origin_matches_host(
            "https://example.com/path",
            Some("example.com")
        ));
    }

    #[test]
    fn app_settings_debug_redacts_the_token() {
        let settings = AppSettings {
            auth_token: Some("super-secret-token-value".into()),
            ..AppSettings::default()
        };
        let rendered = format!("{settings:?}");
        assert!(!rendered.contains("super-secret-token-value"));
        assert!(rendered.contains("[redacted]"));
    }

    #[test]
    fn framework_error_messages_cover_known_and_unknown_statuses() {
        assert_eq!(
            default_error_message(StatusCode::UNAUTHORIZED),
            "Authentication is required."
        );
        assert_eq!(
            default_error_message(StatusCode::MISDIRECTED_REQUEST),
            "The Host header is not allowed."
        );
        assert_eq!(
            default_error_message(StatusCode::IM_A_TEAPOT),
            "The request could not be completed."
        );
    }
}
