#![forbid(unsafe_code)]
#![warn(clippy::missing_docs_in_private_items)]
#![deny(rustdoc::broken_intra_doc_links)]

//! Binary entry point for Customer Hub.
//!
//! The binary is a thin shell around the library crate:
//!
//! - [`serve`] loads configuration, opens SQLite, builds the Axum router, drains readiness on
//!   shutdown, and checkpoints the database.
//! - `healthcheck` speaks a minimal HTTP/1.1 request to the readiness endpoint so containers and
//!   systemd can probe without a second HTTP client dependency.
//! - `check-config`, `migrate` (with `--dry-run`), `backup`, `purge`, and `version` are
//!   operational subcommands used by runbooks and deployment units.
//!
//! Keeping startup code here means the library remains embeddable and testable without a live
//! process, while integration tests can still exercise the same CLI through
//! `CARGO_BIN_EXE_customer-hub`.

use std::{net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::{Context, anyhow, bail};
use chrono::{TimeDelta, Utc};
use clap::{Parser, Subcommand};
use customer_hub::{
    AppSettings,
    config::{Config, DbSynchronous, LogFormat},
    customer::repository,
    db,
};
use sqlx::sqlite::SqliteSynchronous;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing_subscriber::EnvFilter;

/// Parsed command-line surface.
///
/// With no subcommand the binary behaves as `serve`, which keeps `docker run customer-hub` and
/// the systemd unit simple.
#[derive(Debug, Parser)]
#[command(name = "customer-hub", version, about)]
struct Cli {
    /// Selected subcommand; `None` means `serve`.
    #[command(subcommand)]
    command: Option<Command>,
}

/// Operational subcommands. Errors are returned with enough context for logs and exit codes.
#[derive(Debug, Subcommand)]
enum Command {
    /// Run the HTTP server (the default when no subcommand is given).
    Serve,
    /// Check the readiness endpoint of a running instance.
    Healthcheck {
        /// Host to connect to. Wildcard bind addresses are rewritten to loopback.
        #[arg(long, env = "HEALTHCHECK_HOST", default_value = "127.0.0.1")]
        host: String,
        /// Port to connect to; also accepted through `PORT`.
        #[arg(long, env = "PORT", default_value_t = 3000)]
        port: u16,
    },
    /// Validate the environment configuration and exit.
    CheckConfig,
    /// Apply pending database migrations and exit.
    Migrate {
        /// List pending migrations without applying them.
        #[arg(long)]
        dry_run: bool,
    },
    /// Create a consistent online backup and exit.
    Backup {
        /// Destination file. Must not already exist.
        destination: PathBuf,
    },
    /// Permanently delete old trash, audit events, and expired idempotency records.
    Purge {
        /// Days a trashed customer must remain before permanent deletion.
        #[arg(long, default_value_t = 90)]
        trash_older_than_days: u64,
        /// Days of audit history to keep.
        #[arg(long, default_value_t = 365)]
        events_older_than_days: u64,
        /// Also delete expired idempotency records.
        #[arg(long)]
        idempotency: bool,
        /// Report what would be deleted without deleting anything.
        #[arg(long)]
        dry_run: bool,
        /// Required to actually delete rows.
        #[arg(long)]
        yes: bool,
    },
    /// Print the build version.
    Version,
}

/// Load `.env`, parse the CLI, and dispatch to the selected operational mode.
///
/// `dotenvy` is intentionally best-effort: a missing `.env` is normal in containers, while a
/// malformed environment is reported later by [`Config::from_env`] with the offending variable.
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();

    match Cli::parse().command.unwrap_or(Command::Serve) {
        Command::Serve => serve().await,
        Command::Healthcheck { host, port } => healthcheck(&host, port).await,
        Command::CheckConfig => {
            let config = Config::from_env()?;
            println!(
                "configuration ok: {}:{} (database {})",
                config.host, config.port, config.database_url
            );
            Ok(())
        }
        Command::Migrate { dry_run } => migrate(dry_run).await,
        Command::Backup { destination } => backup(&destination).await,
        Command::Purge {
            trash_older_than_days,
            events_older_than_days,
            idempotency,
            dry_run,
            yes,
        } => {
            purge(
                trash_older_than_days,
                events_older_than_days,
                idempotency,
                dry_run,
                yes,
            )
            .await
        }
        Command::Version => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
    }
}

/// Map the configured durability mode to SQLite's synchronous setting.
fn sqlite_synchronous(mode: DbSynchronous) -> SqliteSynchronous {
    match mode {
        DbSynchronous::Normal => SqliteSynchronous::Normal,
        DbSynchronous::Full => SqliteSynchronous::Full,
    }
}

/// Open the configured database, creating and migrating it when needed.
async fn connect(config: &Config) -> anyhow::Result<sqlx::SqlitePool> {
    db::connect_with_options(
        &config.database_url,
        config.max_connections,
        config.busy_timeout,
        sqlite_synchronous(config.synchronous),
    )
    .await
}

/// Convert a repository failure into a CLI error without losing the detail.
fn repository_error(error: repository::RepositoryError) -> anyhow::Error {
    anyhow!("{error:?}")
}

/// Run the HTTP server until Ctrl+C/SIGTERM, then drain, stop accepting, and checkpoint SQLite.
///
/// The pool is cloned into the router; after the listener stops we still hold the original clone
/// so [`db::shutdown`] can run `PRAGMA optimize` and a WAL checkpoint. The drain delay gives load
/// balancers a window to observe failing readiness before connections are refused.
async fn serve() -> anyhow::Result<()> {
    let config = Config::from_env()?;
    init_logging(&config);

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        database = %config.database_url,
        static_dir = %config.static_dir.display(),
        schema_version = db::expected_schema_version(),
        "starting Customer Hub"
    );

    let db = connect(&config).await?;
    // Populate planner statistics at startup, not only on a graceful stop.
    db::optimize(&db).await;

    let (app, state) = customer_hub::build_app_with_state(
        db.clone(),
        config.static_dir.clone(),
        AppSettings {
            request_timeout: config.request_timeout,
            max_body_bytes: config.max_body_bytes,
            allowed_hosts: config.allowed_hosts.clone(),
            auth_token: None,
            auth_tokens: config.auth_tokens.clone(),
            actor: config.auth_actor.clone(),
            cors_allowed_origins: config.cors_allowed_origins.clone(),
        },
    );

    let address = SocketAddr::new(config.host, config.port);
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .with_context(|| format!("could not bind to {address}"))?;

    tracing::info!("Customer Hub is running at http://{address}");

    // Keep planner statistics fresh during long uptimes instead of only at shutdown.
    let maintenance_database = db.clone();
    let maintenance = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(6 * 60 * 60)).await;
            db::optimize(&maintenance_database).await;
            tracing::debug!("refreshed SQLite planner statistics");
        }
    });

    let result = serve_listener(
        listener,
        app,
        state,
        config.drain_delay,
        config.shutdown_timeout,
    )
    .await;
    maintenance.abort();
    result?;

    if tokio::time::timeout(config.shutdown_timeout, db::shutdown(db))
        .await
        .is_err()
    {
        tracing::warn!("database shutdown timed out");
    }

    Ok(())
}

/// Probe `/api/v1/health/ready` over a raw TCP stream.
///
/// This deliberately avoids an HTTP client dependency and follows the same Host validation as a
/// real client. A wildcard bind address is rewritten to loopback because it is not a destination.
async fn healthcheck(host: &str, port: u16) -> anyhow::Result<()> {
    let connect_host = match host {
        "0.0.0.0" | "::" | "[::]" => "127.0.0.1",
        other => other,
    };
    let address = format!("{connect_host}:{port}");
    let mut stream = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::TcpStream::connect(&address),
    )
    .await
    .with_context(|| format!("timed out connecting to {address}"))?
    .with_context(|| format!("could not connect to {address}"))?;

    let request = format!(
        "GET /api/v1/health/ready HTTP/1.1\r\n\
         Host: {connect_host}:{port}\r\n\
         Connection: close\r\n\
         \r\n"
    );
    stream.write_all(request.as_bytes()).await?;

    let mut response = String::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_string(&mut response))
        .await
        .context("timed out reading the readiness response")??;
    let status = response.lines().next().unwrap_or_default();
    if status.contains(" 200 ") {
        Ok(())
    } else {
        bail!("readiness check failed: {status}");
    }
}

/// Apply pending migrations, or report them with `--dry-run`.
///
/// A dry run against a missing database reports every embedded migration instead of creating the
/// file, so an operator can inspect the plan without side effects.
async fn migrate(dry_run: bool) -> anyhow::Result<()> {
    let config = Config::from_env()?;
    let expected = db::expected_schema_version();

    if dry_run {
        let path = db::database_path(&config.database_url)?;
        if !path.exists() {
            println!("database does not exist; migrations 1..={expected} would be applied");
            return Ok(());
        }
        let pool = db::open_existing(
            &config.database_url,
            config.max_connections,
            config.busy_timeout,
            sqlite_synchronous(config.synchronous),
        )
        .await?;
        let pending = db::pending_migrations(&pool).await?;
        pool.close().await;
        if pending.is_empty() {
            println!("schema is up to date at version {expected}");
        } else {
            println!(
                "pending migrations: {}",
                pending
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        return Ok(());
    }

    let pool = connect(&config).await?;
    db::shutdown(pool).await;
    println!("migrations applied; schema version {expected}");
    Ok(())
}

/// Create a backup of an **existing** database without creating or migrating anything.
async fn backup(destination: &std::path::Path) -> anyhow::Result<()> {
    let config = Config::from_env()?;
    let pool = db::open_existing(
        &config.database_url,
        config.max_connections,
        config.busy_timeout,
        sqlite_synchronous(config.synchronous),
    )
    .await?;
    let backup = db::backup_to(&pool, destination).await?;
    pool.close().await;
    println!("backup written to {}", backup.display());
    Ok(())
}

/// Permanently remove old trash, audit events, and (optionally) idempotency records.
///
/// Destructive runs require `--yes`; `--dry-run` prints counts and writes nothing. A `VACUUM`
/// reclaims space afterwards.
async fn purge(
    trash_older_than_days: u64,
    events_older_than_days: u64,
    idempotency: bool,
    dry_run: bool,
    yes: bool,
) -> anyhow::Result<()> {
    if !dry_run && !yes {
        bail!("refusing to purge without --yes; run with --dry-run to preview");
    }

    let config = Config::from_env()?;
    // Maintenance must never turn a mistyped DATABASE_URL into a new empty database.
    let pool = db::open_existing(
        &config.database_url,
        config.max_connections,
        config.busy_timeout,
        sqlite_synchronous(config.synchronous),
    )
    .await?;
    let now = Utc::now();
    let trash_cutoff = now - TimeDelta::days(trash_older_than_days as i64);
    let events_cutoff = now - TimeDelta::days(events_older_than_days as i64);
    let idempotency_cutoff = now - TimeDelta::hours(repository::IDEMPOTENCY_TTL_HOURS);

    let preview = repository::purge_preview(&pool, trash_cutoff, events_cutoff, idempotency_cutoff)
        .await
        .map_err(repository_error)?;

    if dry_run {
        println!(
            "would delete: {} trashed customers, {} audit events, {} idempotency records",
            preview.trashed,
            preview.events,
            if idempotency { preview.idempotency } else { 0 }
        );
        db::shutdown(pool).await;
        return Ok(());
    }

    let (trashed, trashed_events) = repository::purge_trashed_before(&pool, trash_cutoff)
        .await
        .map_err(repository_error)?;
    let events = repository::purge_events_before(&pool, events_cutoff)
        .await
        .map_err(repository_error)?;
    let idempotency_records = if idempotency {
        repository::purge_idempotency_before(&pool, idempotency_cutoff)
            .await
            .map_err(repository_error)?
    } else {
        0
    };
    repository::vacuum(&pool).await.map_err(repository_error)?;

    let details = serde_json::json!({
        "trashedCustomers": trashed,
        "trashedCustomerEvents": trashed_events,
        "auditEvents": events,
        "idempotencyRecords": idempotency_records,
        "trashCutoff": trash_cutoff.to_rfc3339(),
        "eventsCutoff": events_cutoff.to_rfc3339(),
    })
    .to_string();
    if let Err(error) = repository::record_maintenance(&pool, "purge", &details, Some("cli")).await
    {
        tracing::error!(error = %error, "could not record the maintenance event");
    }
    db::shutdown(pool).await;

    println!(
        "purged: {trashed} trashed customers, {trashed_events} customer events, {events} audit events, {idempotency_records} idempotency records"
    );
    Ok(())
}

/// Install the global tracing subscriber.
///
/// `RUST_LOG` wins; otherwise the app and `tower_http` emit at info. JSON mode is intended for
/// container/systemd log collectors, text mode for local development.
fn init_logging(config: &Config) {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "customer_hub=info,tower_http=info".into());

    match config.log_format {
        LogFormat::Text => tracing_subscriber::fmt().with_env_filter(filter).init(),
        LogFormat::Json => tracing_subscriber::fmt()
            .json()
            .with_env_filter(filter)
            .init(),
    }
}

/// Serve `app` on `listener` with a draining window and a bounded graceful-shutdown timeout.
///
/// `tokio::select!` races the server future against the OS signal. On a signal we flip readiness
/// to `503`, wait `drain_delay`, then ask Axum to stop accepting and wait for in-flight requests,
/// but never longer than `shutdown_timeout`.
async fn serve_listener(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    state: customer_hub::AppState,
    drain_delay: Duration,
    shutdown_timeout: Duration,
) -> anyhow::Result<()> {
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server = async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await
    };
    tokio::pin!(server);

    tokio::select! {
        result = &mut server => {
            result.context("server stopped unexpectedly")?;
        }
        () = shutdown_signal() => {
            state.start_draining();
            tracing::info!(
                drain_secs = drain_delay.as_secs(),
                timeout_secs = shutdown_timeout.as_secs(),
                "draining before shutdown"
            );
            // Keep polling the server while readiness reports draining; otherwise the
            // listening socket stops being serviced and probes cannot observe the 503.
            let drain = tokio::time::sleep(drain_delay);
            tokio::pin!(drain);
            tokio::select! {
                result = &mut server => {
                    result.context("server stopped unexpectedly")?;
                    return Ok(());
                }
                () = &mut drain => {}
            }
            let _ = shutdown_tx.send(());
            match tokio::time::timeout(shutdown_timeout, &mut server).await {
                Ok(result) => result.context("server stopped unexpectedly")?,
                Err(_) => tracing::warn!(
                    timeout_secs = shutdown_timeout.as_secs(),
                    "graceful shutdown timed out; remaining connections were closed"
                ),
            }
        }
    }

    Ok(())
}

/// Wait for Ctrl+C or SIGTERM, whichever arrives first.
///
/// Windows has no SIGTERM path, so the future is pending there and Ctrl+C remains available.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to listen for Ctrl+C");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to listen for SIGTERM")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }

    tracing::info!("shutting down");
}
