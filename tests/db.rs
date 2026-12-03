#![warn(clippy::missing_docs_in_private_items)]

//! Database lifecycle checks: migrations, permissions, and online backups.
//!
//! These tests use a unique temporary directory per test so they can assert real file modes and
//! real SQLite behaviour without touching the repository's `data/` directory.

use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chrono::Utc;
use customer_hub::db;
use sqlx::sqlite::{SqlitePoolOptions, SqliteSynchronous};

/// Sequence used to keep parallel test directories unique.
static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

/// Temporary directory removed on drop, including on assertion failure.
struct TempDirectory {
    /// Root path for this test.
    path: PathBuf,
}

impl TempDirectory {
    /// Create a unique temporary directory for one test.
    fn new() -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after the unix epoch")
            .as_nanos();
        let sequence = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "customer-hub-db-{}-{unique}-{sequence}",
            std::process::id()
        ));
        Self { path }
    }

    /// Resolve a path inside the temporary directory.
    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[tokio::test]
/// A nested database path is created automatically before SQLite opens it.
async fn connect_creates_missing_parent_directories() {
    let directory = TempDirectory::new();
    let database = directory.file("nested/customer-hub.db");
    let url = format!("sqlite://{}", database.display());

    let pool = db::connect_db(&url).await.expect("connect and migrate");
    assert!(database.exists());

    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM customers")
        .fetch_one(&pool)
        .await
        .expect("count customers");
    assert_eq!(total, 0);

    db::shutdown(pool).await;
}

#[tokio::test]
/// The migrated schema has search_text, soft-delete, audit, FTS, and idempotency tables.
async fn migrations_include_the_search_corpus_column() {
    let directory = TempDirectory::new();
    let database = directory.file("customer-hub.db");
    let pool = db::connect_db(&format!("sqlite://{}", database.display()))
        .await
        .expect("connect and migrate");

    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('customers')")
            .fetch_all(&pool)
            .await
            .expect("table info");
    assert!(columns.iter().any(|column| column == "search_text"));
    assert!(columns.iter().any(|column| column == "deleted_at"));

    let tables: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table'")
            .fetch_all(&pool)
            .await
            .expect("tables");
    assert!(tables.iter().any(|table| table == "customer_events"));
    assert!(tables.iter().any(|table| table == "idempotency_keys"));
    assert!(tables.iter().any(|table| table == "customer_search"));

    db::shutdown(pool).await;
}

#[tokio::test]
/// Applying 0003/0004/0005 to an old database backfills search text and preserves rows.
async fn upgrading_an_existing_database_backfills_search_text() {
    let directory = TempDirectory::new();
    std::fs::create_dir_all(&directory.path).expect("create temp directory");
    let database = directory.file("upgrade.db");
    std::fs::File::create(&database).expect("create upgrade database file");
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&format!("sqlite://{}", database.display()))
        .await
        .expect("open upgrade database");

    sqlx::raw_sql(include_str!("../migrations/0001_init.sql"))
        .execute(&pool)
        .await
        .expect("apply 0001");
    sqlx::raw_sql(include_str!(
        "../migrations/0002_version_and_pagination_indexes.sql"
    ))
    .execute(&pool)
    .await
    .expect("apply 0002");

    sqlx::query(
        "INSERT INTO customers
            (first_name, last_name, email, company, status, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind("Ada")
    .bind("Lovelace")
    .bind("Ada@Example.com")
    .bind("Analytical Engines")
    .bind("active")
    .bind(Utc::now())
    .bind(Utc::now())
    .execute(&pool)
    .await
    .expect("seed pre-upgrade customer");

    sqlx::raw_sql(include_str!("../migrations/0003_search_text.sql"))
        .execute(&pool)
        .await
        .expect("apply 0003");
    sqlx::raw_sql(include_str!(
        "../migrations/0004_soft_delete_audit_idempotency.sql"
    ))
    .execute(&pool)
    .await
    .expect("apply 0004");
    sqlx::raw_sql(include_str!("../migrations/0005_customer_fts.sql"))
        .execute(&pool)
        .await
        .expect("apply 0005");

    let (search_text, deleted_at): (String, Option<String>) =
        sqlx::query_as("SELECT search_text, deleted_at FROM customers")
            .fetch_one(&pool)
            .await
            .expect("upgraded customer");
    assert!(search_text.contains("ada lovelace"));
    assert!(search_text.contains("analytical engines"));
    assert!(deleted_at.is_none());

    let fts_match: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_search WHERE customer_search MATCH 'lovelace'",
    )
    .fetch_one(&pool)
    .await
    .expect("FTS search");
    assert_eq!(fts_match, 1);

    pool.close().await;
}

#[cfg(unix)]
#[tokio::test]
/// Database, WAL/SHM, and backup files are owner-only on Unix.
async fn database_and_backup_files_are_private() {
    use std::os::unix::fs::PermissionsExt;

    let directory = TempDirectory::new();
    let database = directory.file("customer-hub.db");
    let backup = directory.file("backups/customer-hub-backup.db");
    let pool = db::connect_db(&format!("sqlite://{}", database.display()))
        .await
        .expect("connect and migrate");

    let mode = std::fs::metadata(&database)
        .expect("database metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "database must not be readable by other users");

    db::backup_to(&pool, &backup).await.expect("online backup");
    let mode = std::fs::metadata(&backup)
        .expect("backup metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "backup must not be readable by other users");

    db::shutdown(pool).await;
}

#[tokio::test]
/// VACUUM INTO refuses to clobber an existing backup destination.
async fn backup_refuses_to_overwrite_an_existing_file() {
    let directory = TempDirectory::new();
    let database = directory.file("customer-hub.db");
    let backup = directory.file("backup.db");
    let pool = db::connect_db(&format!("sqlite://{}", database.display()))
        .await
        .expect("connect and migrate");

    std::fs::write(&backup, b"do not overwrite").expect("existing backup");
    assert!(db::backup_to(&pool, &backup).await.is_err());

    db::shutdown(pool).await;
}

#[tokio::test]
/// A backup is a readable SQLite database containing the same rows.
async fn backup_to_creates_a_readable_copy() {
    let directory = TempDirectory::new();
    let database = directory.file("customer-hub.db");
    let backup = directory.file("backups/customer-hub-backup.db");
    let pool = db::connect_db(&format!("sqlite://{}", database.display()))
        .await
        .expect("connect and migrate");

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
    .execute(&pool)
    .await
    .expect("seed customer");

    db::backup_to(&pool, &backup).await.expect("online backup");
    assert!(backup.exists());

    let restored = db::connect_db(&format!("sqlite://{}", backup.display()))
        .await
        .expect("open backup");
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM customers")
        .fetch_one(&restored)
        .await
        .expect("count restored customers");
    assert_eq!(total, 1);

    db::shutdown(restored).await;
    db::shutdown(pool).await;
}

#[tokio::test]
/// Operational commands cannot open a database that does not exist.
async fn open_existing_refuses_a_missing_database() {
    let directory = TempDirectory::new();
    let database = directory.file("missing.db");
    let error = db::open_existing(
        &format!("sqlite://{}", database.display()),
        2,
        Duration::from_secs(1),
        SqliteSynchronous::Normal,
    )
    .await
    .expect_err("missing database must fail");

    assert!(
        error.to_string().contains("database does not exist"),
        "unexpected error: {error}"
    );
    assert!(!database.exists(), "open_existing must not create the file");
}

#[tokio::test]
/// The applied schema version matches the migrations embedded in this build.
async fn schema_version_matches_embedded_migrations() {
    let directory = TempDirectory::new();
    let database = directory.file("customer-hub.db");
    let pool = db::connect_db(&format!("sqlite://{}", database.display()))
        .await
        .expect("connect and migrate");

    assert_eq!(
        db::schema_version(&pool).await.expect("schema version"),
        db::expected_schema_version()
    );
    assert!(
        db::pending_migrations(&pool)
            .await
            .expect("pending migrations")
            .is_empty()
    );
    db::shutdown(pool).await;
}

#[tokio::test]
/// The default list sort uses the active-scope index instead of a temp B-tree.
async fn default_list_sort_uses_the_active_index() {
    let directory = TempDirectory::new();
    let database = directory.file("customer-hub.db");
    let pool = db::connect_db(&format!("sqlite://{}", database.display()))
        .await
        .expect("connect and migrate");

    sqlx::query(
        "WITH RECURSIVE seq(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM seq WHERE x < 2000)
         INSERT INTO customers
             (first_name, last_name, email, status, created_at, updated_at, search_text)
         SELECT 'Bulk', 'Row', 'plan-' || x || '@example.com', 'lead',
                '2026-01-01T00:00:00+00:00', '2026-01-01T00:00:00+00:00', 'bulk row'
         FROM seq",
    )
    .execute(&pool)
    .await
    .expect("seed customers");

    let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(
        "EXPLAIN QUERY PLAN
         SELECT id FROM customers
         WHERE deleted_at IS NULL
         ORDER BY created_at DESC, id DESC
         LIMIT 50",
    )
    .fetch_all(&pool)
    .await
    .expect("query plan");
    let detail = plan
        .iter()
        .map(|(_, _, _, detail)| detail.as_str())
        .collect::<Vec<_>>()
        .join(" | ");

    assert!(
        detail.contains("idx_customers_active_created"),
        "expected the active-created index, got: {detail}"
    );
    assert!(
        !detail.contains("TEMP B-TREE"),
        "the default sort should not materialise a temp B-tree: {detail}"
    );

    db::shutdown(pool).await;
}

#[tokio::test]
/// History pagination uses the customer/id index instead of scanning the primary key.
async fn history_pages_use_the_customer_id_index() {
    let directory = TempDirectory::new();
    let database = directory.file("customer-hub.db");
    let pool = db::connect_db(&format!("sqlite://{}", database.display()))
        .await
        .expect("connect and migrate");

    sqlx::query(
        "WITH RECURSIVE seq(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM seq WHERE x < 5000)
         INSERT INTO customer_events (customer_id, action, created_at)
         SELECT 2, 'patch', '2026-01-01T00:00:00+00:00' FROM seq",
    )
    .execute(&pool)
    .await
    .expect("seed events");

    let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(
        "EXPLAIN QUERY PLAN
         SELECT id FROM customer_events
         WHERE customer_id = 1 AND id < 100000
         ORDER BY id DESC LIMIT 51",
    )
    .fetch_all(&pool)
    .await
    .expect("query plan");
    let detail = plan
        .iter()
        .map(|(_, _, _, detail)| detail.as_str())
        .collect::<Vec<_>>()
        .join(" | ");

    assert!(
        detail.contains("idx_customer_events_customer_id"),
        "expected the customer/id index, got: {detail}"
    );

    db::shutdown(pool).await;
}

#[tokio::test]
/// Purge removes old rows in batches and records a maintenance event.
async fn purge_batches_and_records_maintenance() {
    let directory = TempDirectory::new();
    let database = directory.file("customer-hub.db");
    let pool = db::connect_db(&format!("sqlite://{}", database.display()))
        .await
        .expect("connect and migrate");

    sqlx::query(
        "INSERT INTO customers
             (first_name, last_name, email, status, created_at, updated_at, search_text, deleted_at)
         VALUES ('Old', 'Trash', 'old@example.com', 'lead',
                 '2020-01-01T00:00:00+00:00', '2020-01-01T00:00:00+00:00', 'old', '2020-01-02T00:00:00+00:00'),
                ('New', 'Trash', 'new@example.com', 'lead',
                 '2026-01-01T00:00:00+00:00', '2026-01-01T00:00:00+00:00', 'new', '2026-01-02T00:00:00+00:00')",
    )
    .execute(&pool)
    .await
    .expect("seed customers");
    sqlx::query(
        "INSERT INTO customer_events (customer_id, action, created_at)
         VALUES (1, 'delete', '2020-01-02T00:00:00+00:00'),
                (2, 'delete', '2026-01-02T00:00:00+00:00')",
    )
    .execute(&pool)
    .await
    .expect("seed events");
    sqlx::query(
        "INSERT INTO idempotency_keys (key, method, path, status, response_json, created_at)
         VALUES ('old-key', 'POST', '/api/v1/customers', 201, '{}', '2020-01-01T00:00:00+00:00'),
                ('new-key', 'POST', '/api/v1/customers', 201, '{}', '2026-01-01T00:00:00+00:00')",
    )
    .execute(&pool)
    .await
    .expect("seed idempotency");

    let cutoff: chrono::DateTime<chrono::Utc> = "2025-01-01T00:00:00Z".parse().expect("cutoff");
    let (customers, events) =
        customer_hub::customer::repository::purge_trashed_before(&pool, cutoff)
            .await
            .expect("purge trashed");
    assert_eq!(customers, 1);
    assert_eq!(events, 1);

    let events = customer_hub::customer::repository::purge_events_before(&pool, cutoff)
        .await
        .expect("purge events");
    assert_eq!(
        events, 0,
        "the old customer's event was removed with the customer"
    );

    let keys = customer_hub::customer::repository::purge_idempotency_before(&pool, cutoff)
        .await
        .expect("purge idempotency");
    assert_eq!(keys, 1);

    customer_hub::customer::repository::record_maintenance(
        &pool,
        "purge",
        "{\"trashedCustomers\":1}",
        Some("cli"),
    )
    .await
    .expect("record maintenance");
    let recorded: (String, Option<String>) =
        sqlx::query_as("SELECT action, actor FROM maintenance_events")
            .fetch_one(&pool)
            .await
            .expect("maintenance row");
    assert_eq!(recorded.0, "purge");
    assert_eq!(recorded.1.as_deref(), Some("cli"));

    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM customers")
        .fetch_one(&pool)
        .await
        .expect("count customers");
    assert_eq!(remaining, 1, "the recent trash row is retained");

    db::shutdown(pool).await;
}

#[tokio::test]
/// Every released schema can be upgraded to the current one.
async fn every_schema_version_upgrades_to_current() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let migrations = manifest.join("migrations");
    let mut files = std::fs::read_dir(&migrations)
        .expect("read migrations")
        .map(|entry| entry.expect("entry").file_name())
        .filter(|name| name.to_string_lossy().ends_with(".sql"))
        .collect::<Vec<_>>();
    files.sort();

    for count in 1..=files.len() {
        let directory = TempDirectory::new();
        let partial = directory.file("partial");
        std::fs::create_dir_all(&partial).expect("create partial migration dir");
        for file in files.iter().take(count) {
            std::fs::copy(migrations.join(file), partial.join(file)).expect("copy migration");
        }

        let database = directory.file("upgrade.db");
        std::fs::create_dir_all(database.parent().expect("parent")).expect("create database dir");
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&database)
            .create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("open database");

        sqlx::migrate::Migrator::new(partial.as_path())
            .await
            .expect("load partial migrations")
            .run(&pool)
            .await
            .expect("apply partial migrations");
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .expect("apply remaining migrations");

        assert_eq!(
            db::schema_version(&pool).await.expect("schema version"),
            db::expected_schema_version(),
            "upgrade from migration {count} failed"
        );
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM customers")
            .fetch_one(&pool)
            .await
            .expect("query upgraded schema");
        assert_eq!(rows, 0);
        pool.close().await;
    }
}

#[tokio::test]
/// Duplicate grouping scans expression indexes instead of the table.
async fn duplicate_grouping_uses_expression_indexes() {
    let directory = TempDirectory::new();
    let database = directory.file("customer-hub.db");
    let pool = db::connect_db(&format!("sqlite://{}", database.display()))
        .await
        .expect("connect and migrate");

    let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(
        "EXPLAIN QUERY PLAN
         SELECT 'phone', lower(trim(phone)) FROM customers
           WHERE deleted_at IS NULL AND phone IS NOT NULL AND trim(phone) <> ''
           GROUP BY lower(trim(phone)) HAVING COUNT(*) > 1
         UNION ALL
         SELECT 'name', lower(trim(first_name) || ' ' || trim(last_name)) FROM customers
           WHERE deleted_at IS NULL
           GROUP BY lower(trim(first_name) || ' ' || trim(last_name)) HAVING COUNT(*) > 1
         LIMIT 201",
    )
    .fetch_all(&pool)
    .await
    .expect("query plan");
    let detail = plan
        .iter()
        .map(|(_, _, _, detail)| detail.as_str())
        .collect::<Vec<_>>()
        .join(" | ");

    assert!(detail.contains("idx_customers_phone_key"), "{detail}");
    assert!(detail.contains("idx_customers_name_key"), "{detail}");
    assert!(!detail.contains("SCAN customers\n"), "{detail}");

    db::shutdown(pool).await;
}
