#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![warn(clippy::missing_docs_in_private_items)]
#![deny(rustdoc::broken_intra_doc_links)]

//! # Customer Hub
//!
//! A small, local-first customer directory built as a Rust/Axum HTTP service with SQLite storage
//! and a no-build vanilla JavaScript frontend.
//!
//! The crate is deliberately a **modular monolith**:
//!
//! - [`config`] turns environment variables into validated, typed configuration.
//! - [`db`] opens SQLite with the app's pragmas, runs embedded migrations, and owns backups.
//! - [`api`] assembles the router, middleware, health probes, docs, metrics, and OpenAPI.
//! - [`customer`] contains the domain model, SQL repository, and HTTP handlers.
//! - [`error`] defines the stable JSON error envelope shared by every endpoint.
//! - [`metrics`] holds the small Prometheus counter registry.
//!
//! ## Design choices
//!
//! - **One writer, many readers.** SQLite uses WAL mode and the application serializes mutations
//!   through [`AppState::write_lock`]. Read requests never take that lock, so list/search traffic
//!   stays concurrent.
//! - **Versioned HTTP contract.** Every endpoint lives under [`API_PREFIX`]; unversioned `/api`
//!   paths return a JSON 404 that points at the versioned routes.
//! - **Validated domain values.** Incoming payloads become
//!   [`customer::model::NewCustomer`] and [`customer::model::Email`] only after validation, so
//!   the repository never has to re-check shape.
//! - **Soft delete by default.** `DELETE` sets `deleted_at`; restore and audit history are
//!   first-class operations. A permanent purge is intentionally not exposed over HTTP.
//! - **Optional shared auth.** Setting `AUTH_TOKEN` adds one bearer-token gate. It is not a
//!   multi-user authorization system; identity and RBAC belong at a proxy.
//! - **Test at the boundary you change.** Pure helpers get unit tests, HTTP behaviour gets
//!   router-level integration tests, and the real TCP/SQLite stack gets smoke tests.
//!
//! ## Related documentation
//!
//! - `README.md` — setup, API walkthrough, and verification commands.
//! - `docs/architecture.md` — layers, data model, and security boundaries.
//! - `docs/runbook.md` — deployment, backups, and incident procedures.
//! - `docs/quality-review.md` — review findings and remaining roadmap.
//!
//! # Example
//!
//! The usual entry point for an embedder or an integration test is:
//!
//! ```no_run
//! # async fn example() -> anyhow::Result<()> {
//! use customer_hub::{build_app, connect_db};
//!
//! let db = connect_db("sqlite::memory:").await?;
//! let app = build_app(db, "static");
//! // `app` is an `axum::Router` ready for `axum::serve` or `tower::ServiceExt::oneshot`.
//! # Ok(())
//! # }
//! ```

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use sqlx::SqlitePool;
use tokio::sync::Mutex;

use crate::config::{AuthRole, AuthToken};

pub mod api;
pub mod config;
pub mod customer;
pub mod db;
pub mod error;
pub mod metrics;

/// Current REST API version. Every endpoint lives under [`API_PREFIX`].
pub const API_VERSION: &str = "v1";

/// URL prefix shared by every versioned endpoint.
///
/// Handlers build `Location` headers and audit URLs from this constant so a future version only
/// needs to change this value (and the route tree), not individual string literals.
pub const API_PREFIX: &str = "/api/v1";

/// Identity resolved from the bearer token for one request.
///
/// Inserted into request extensions by the auth middleware and read by handlers that write
/// audit events.
#[derive(Debug, Clone)]
pub struct Principal {
    /// Token name supplied in `AUTH_TOKENS` (or the `AUTH_ACTOR` label for the legacy token).
    pub name: String,
    /// Permission granted by the token.
    pub role: AuthRole,
}

/// Shared, cloneable application state handed to every Axum handler.
///
/// Cloning is cheap: the pool and middleware state are reference-counted. Tests and the real
/// server build this once and reuse it for every request.
#[derive(Clone)]
pub struct AppState {
    /// SQLite connection pool. Reads may use any connection; mutations are serialized below.
    pub db: SqlitePool,
    /// Serializes writes for SQLite's single-writer model while reads stay concurrent.
    ///
    /// Every mutating handler takes this lock before checking preconditions and writing, which
    /// keeps version checks and audit writes ordered. A future server database could replace
    /// this with real transactions/row locks.
    pub write_lock: Arc<Mutex<()>>,
    /// Host names accepted in the `Host` header; `*` disables the check.
    ///
    /// This is DNS-rebinding defense, not authentication. It is intentionally separate from
    /// the public-bind guard in [`config::Config`].
    pub allowed_hosts: Arc<Vec<String>>,
    /// Bearer tokens with their roles. Empty means the API is unauthenticated.
    ///
    /// Health, version, OpenAPI, docs, and metrics remain public so probes and scrapers work
    /// without a secret.
    pub auth_tokens: Arc<Vec<AuthToken>>,
    /// Optional actor name recorded on audit events.
    ///
    /// A shared token cannot identify a person; this lets a deployment label the audit trail
    /// with the token's role or the proxy's service name until real per-user identity exists.
    pub actor: Option<Arc<String>>,
    /// Set while the process is draining after a shutdown signal.
    ///
    /// Readiness returns `503` so a load balancer stops routing before the listener closes.
    pub draining: Arc<AtomicBool>,
    /// In-process Prometheus counters. They reset when the process restarts.
    pub metrics: Arc<crate::metrics::Metrics>,
}

impl AppState {
    /// True once the process has begun a graceful shutdown.
    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Relaxed)
    }

    /// Mark the process as draining; readiness starts failing immediately.
    pub fn start_draining(&self) {
        self.draining.store(true, Ordering::Relaxed);
    }
}

pub use api::{AppSettings, build_app, build_app_with, build_app_with_state, openapi_document};
pub use db::{connect_db, connect_with};
