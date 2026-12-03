//! SQLite connection setup, migrations, file permissions, and online backups.
//!
//! SQLite is used in WAL mode with a single writer. The application serializes mutations at the
//! API layer; this module focuses on safe defaults:
//!
//! - `foreign_keys`, `busy_timeout`, `trusted_schema=OFF`, and `secure_delete=ON`;
//! - in-memory databases are capped at one connection because each connection would otherwise
//!   see a different database;
//! - database, WAL/SHM, and backup files are restricted to mode `0600` on Unix;
//! - backups use `VACUUM INTO`, which is consistent while the server is running.
//!
//! Migrations are embedded at compile time and are forward-only. Never edit an applied migration;
//! add a new one instead.

use std::{
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};

use anyhow::{Context, bail};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

use crate::config::ensure_parent_directory;

/// Default pool size for file-backed databases.
pub const DEFAULT_MAX_CONNECTIONS: u32 = 5;

/// Default time a writer waits for SQLite's lock before returning `SQLITE_BUSY`.
pub const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Highest migration version embedded in this build.
///
/// Readiness compares the applied `_sqlx_migrations` version with this value so a
/// half-migrated or stale database is reported unready instead of failing on the
/// first customer query.
pub fn expected_schema_version() -> i64 {
    sqlx::migrate!("./migrations")
        .migrations
        .iter()
        .map(|migration| migration.version)
        .max()
        .unwrap_or(0)
}

/// Versions embedded in this build that have not been applied to `pool`.
///
/// Returns every embedded version when the migration table does not exist yet, so
/// `migrate --dry-run` can describe a fresh database.
///
/// # Errors
///
/// Currently never fails for a readable database; the result is kept for symmetry with
/// [`schema_version`].
pub async fn pending_migrations(pool: &SqlitePool) -> Result<Vec<i64>, sqlx::Error> {
    let applied: Vec<i64> = sqlx::query_scalar("SELECT version FROM _sqlx_migrations")
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let mut pending = sqlx::migrate!("./migrations")
        .migrations
        .iter()
        .map(|migration| migration.version)
        .filter(|version| !applied.contains(version))
        .collect::<Vec<_>>();
    pending.sort_unstable();
    Ok(pending)
}

/// Resolve the on-disk path of a SQLite URL without connecting.
///
/// # Errors
///
/// Returns an error when the URL cannot be parsed.
pub fn database_path(database_url: &str) -> anyhow::Result<PathBuf> {
    Ok(SqliteConnectOptions::from_str(database_url)
        .with_context(|| format!("invalid DATABASE_URL: {database_url}"))?
        .get_filename()
        .to_path_buf())
}

/// Open a SQLite database with the application's default pool settings.
///
/// This is the convenience used by tests and simple embedders. The binary calls
/// [`connect_with_options`] so `DB_MAX_CONNECTIONS`, `DB_BUSY_TIMEOUT_MS`, and
/// `DB_SYNCHRONOUS` apply.
pub async fn connect_db(database_url: &str) -> anyhow::Result<SqlitePool> {
    connect_with(database_url, DEFAULT_MAX_CONNECTIONS, DEFAULT_BUSY_TIMEOUT).await
}

/// Open a SQLite database with the default (normal) synchronous mode.
///
/// # Errors
///
/// See [`connect_with_options`].
pub async fn connect_with(
    database_url: &str,
    max_connections: u32,
    busy_timeout: Duration,
) -> anyhow::Result<SqlitePool> {
    connect_with_options(
        database_url,
        max_connections,
        busy_timeout,
        SqliteSynchronous::Normal,
    )
    .await
}

/// Open a SQLite database, create its parent directory, apply pragmas, and run migrations.
///
/// # Errors
///
/// Returns an error for an invalid URL, an unwritable directory, a failed connection, or a
/// migration failure. The caller is expected to abort startup: serving with a partially migrated
/// schema would be worse than failing fast.
///
/// # Panics
///
/// Does not panic; all failures are returned through `anyhow`.
pub async fn connect_with_options(
    database_url: &str,
    max_connections: u32,
    busy_timeout: Duration,
    synchronous: SqliteSynchronous,
) -> anyhow::Result<SqlitePool> {
    restrict_file_creation();

    let options = base_options(database_url, busy_timeout, synchronous)?.create_if_missing(true);

    let filename = options.get_filename().to_path_buf();
    let in_memory =
        filename.as_path() == Path::new(":memory:") || database_url.contains("mode=memory");
    if !in_memory {
        ensure_parent_directory(&filename)?;
    }

    // In-memory SQLite databases are private to a connection, so never pool more than one.
    let max_connections = if in_memory { 1 } else { max_connections };

    let pool = SqlitePoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(options)
        .await
        .with_context(|| format!("could not connect to SQLite database at {database_url}"))?;

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .context("could not apply database migrations")?;

    if !in_memory {
        restrict_database_files(&filename)?;
    }

    Ok(pool)
}

/// Open an **existing** SQLite database without creating it or applying migrations.
///
/// Operational commands such as `backup` must never turn a mistyped `DATABASE_URL`
/// into a brand-new empty database, and a backup must not mutate the source schema.
/// This path therefore fails when the file is absent and leaves migrations alone.
///
/// # Errors
///
/// Returns an error when the URL is not a file database, the file does not exist, or
/// the connection fails.
pub async fn open_existing(
    database_url: &str,
    max_connections: u32,
    busy_timeout: Duration,
    synchronous: SqliteSynchronous,
) -> anyhow::Result<SqlitePool> {
    let options = base_options(database_url, busy_timeout, synchronous)?.create_if_missing(false);
    let filename = options.get_filename().to_path_buf();

    if filename.as_path() == Path::new(":memory:") || database_url.contains("mode=memory") {
        bail!(
            "an existing database file is required, but DATABASE_URL points at an in-memory database"
        );
    }
    if !filename.exists() {
        bail!(
            "database does not exist: {} (check DATABASE_URL before running this command)",
            filename.display()
        );
    }

    restrict_file_creation();
    let pool = SqlitePoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(options)
        .await
        .with_context(|| format!("could not connect to SQLite database at {database_url}"))?;

    restrict_database_files(&filename)?;
    Ok(pool)
}

/// Build the pragma set shared by every connection.
///
/// `trusted_schema=OFF` prevents a malicious schema from invoking unsafe functions;
/// `secure_delete=ON` zeroes freed pages; `synchronous` is chosen by configuration
/// so durability and throughput can be traded deliberately.
fn base_options(
    database_url: &str,
    busy_timeout: Duration,
    synchronous: SqliteSynchronous,
) -> anyhow::Result<SqliteConnectOptions> {
    Ok(SqliteConnectOptions::from_str(database_url)
        .with_context(|| format!("invalid DATABASE_URL: {database_url}"))?
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(synchronous)
        .busy_timeout(busy_timeout)
        .pragma("wal_autocheckpoint", "1000")
        .pragma("journal_size_limit", "67108864")
        // Do not let a malicious or unexpected schema invoke unsafe functions.
        .pragma("trusted_schema", "OFF")
        // Zero freed pages so deleted customer data does not linger in the file.
        .pragma("secure_delete", "ON"))
}

/// Return the highest applied migration version, or `0` for an empty schema.
///
/// # Errors
///
/// Returns a SQLx error when the migration table cannot be read.
pub async fn schema_version(pool: &SqlitePool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations")
        .fetch_one(pool)
        .await
}

/// Refresh SQLite's query-planner statistics.
///
/// Without this, a long-running process never runs `ANALYZE` and can pick a
/// low-selectivity index (or a full scan plus temp B-tree) for months. Startup
/// calls it once, and the maintenance task calls it periodically.
pub async fn optimize(pool: &SqlitePool) {
    let _ = sqlx::query("PRAGMA optimize").execute(pool).await;
}

/// Restrict the database and its WAL/SHM companions on Unix.
///
/// The companions may not exist yet; [`restrict_file_permissions`] ignores missing files.
#[cfg(unix)]
fn restrict_database_files(path: &Path) -> anyhow::Result<()> {
    restrict_file_permissions(path)?;
    for suffix in ["-wal", "-shm"] {
        let companion = PathBuf::from(format!("{}{suffix}", path.display()));
        restrict_file_permissions(&companion)?;
    }
    Ok(())
}

/// No-op on platforms without Unix permission bits.
#[cfg(not(unix))]
fn restrict_database_files(_path: &Path) -> anyhow::Result<()> {
    Ok(())
}

/// Set a private umask once per process so every created file is owner-only by default.
///
/// systemd and Docker set their own umask, but `cargo run` and direct binary use do not. The
/// `Once` avoids racing multiple test pools. On non-Unix platforms this is a no-op.
fn restrict_file_creation() {
    #[cfg(unix)]
    {
        use std::sync::Once;

        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let _ = rustix::process::umask(rustix::fs::Mode::from_bits_truncate(0o077));
        });
    }
}

/// Set an existing file to owner-read/write only; missing files are not an error.
#[cfg(unix)]
fn restrict_file_permissions(path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    if path.exists() {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("could not restrict permissions on {}", path.display()))?;
    }
    Ok(())
}

/// No-op on platforms without Unix permission bits.
#[cfg(not(unix))]
fn restrict_file_permissions(_path: &Path) -> anyhow::Result<()> {
    Ok(())
}

/// Run maintenance and close the pool. Called during graceful shutdown.
///
/// Failures are intentionally ignored: this runs after the listener has stopped and must not
/// turn a clean shutdown into a startup error. `wal_checkpoint(TRUNCATE)` keeps the WAL small and
/// makes the on-disk files easier to copy when the process is not running.
pub async fn shutdown(pool: SqlitePool) {
    optimize(&pool).await;
    let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&pool)
        .await;
    pool.close().await;
}

/// Create a consistent online backup using SQLite's `VACUUM INTO`.
///
/// `VACUUM INTO` reads a consistent snapshot without blocking readers and writes a compact copy.
/// The destination must not already exist so a typo cannot overwrite the last good backup. The
/// resulting file is restricted to `0600` before the path is returned.
///
/// # Errors
///
/// Returns an error if the parent directory cannot be created, the destination exists, SQLite
/// refuses the operation, or permissions cannot be tightened.
pub async fn backup_to(pool: &SqlitePool, destination: &Path) -> anyhow::Result<PathBuf> {
    ensure_parent_directory(destination)?;

    if destination.exists() {
        bail!(
            "backup destination already exists: {}",
            destination.display()
        );
    }

    // The destination is a local filesystem path supplied by the operator, not request data.
    // Single quotes are doubled, which is SQLite's escape for a string literal.
    let escaped = destination.to_string_lossy().replace('\'', "''");
    sqlx::query(sqlx::AssertSqlSafe(format!("VACUUM INTO '{escaped}'")))
        .execute(pool)
        .await
        .with_context(|| {
            format!(
                "could not back up the database to {}",
                destination.display()
            )
        })?;

    restrict_file_permissions(destination)?;

    Ok(destination.to_path_buf())
}
