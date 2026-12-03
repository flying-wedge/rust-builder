//! SQL persistence for customers, audit events, and idempotency records.
//!
//! All values are bound as SQL parameters. The only interpolated SQL fragments are compile-time
//! constants: `COLUMNS`, trusted sort columns from [`crate::customer::model::SortColumn`], and
//! the fixed export limit. This keeps the injection boundary easy to audit.
//!
//! ## Soft delete
//!
//! `deleted_at IS NULL` selects active rows. The email uniqueness index is partial
//! (`WHERE deleted_at IS NULL`), so a trashed address can be reused. Restoring the old row then
//! fails with [`RepositoryError::DuplicateEmail`], which the HTTP layer maps to `409`.
//!
//! ## Audit and idempotency
//!
//! Mutations append a `customer_events` row; the repository serializes before/after snapshots to
//! JSON strings because SQLite has no native JSON column type. Create responses cached under an
//! `Idempotency-Key` are replayed for [`IDEMPOTENCY_TTL_HOURS`] and pruned on write.

use std::fmt;

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde_json::Value;
use sqlx::{FromRow, SqliteConnection, SqlitePool};

use crate::customer::model::{
    Cursor, Customer, CustomerEvent, CustomerFilter, CustomerStats, CustomerStatus, DuplicateGroup,
    HistoryQuery, NewCustomer, Sort,
};

/// Column list shared by every customer query so row mapping stays consistent.
const COLUMNS: &str = "id, first_name, last_name, email, phone, company, status, notes, \
                       created_at, updated_at, version, deleted_at";

/// Hard cap for an export response. Exports are intended for a filtered working set, not a full
/// data warehouse dump; the handler reports truncation through `X-Export-Truncated` and
/// `X-Total-Count` so a client can detect that it needs a narrower scope.
pub const EXPORT_LIMIT: i64 = 10_000;

/// Cached create responses are only replayed for a day; keys are not an
/// unbounded permanent record of request bodies.
pub const IDEMPOTENCY_TTL_HOURS: i64 = 24;

/// Minimum length for an FTS5 trigram token. Shorter terms use the LIKE
/// fallback, which also lets mixed queries such as `ada b` stay predictable.
const MIN_FTS_TERM_CHARS: usize = 3;

/// Oldest idempotency timestamp still eligible for replay.
fn idempotency_cutoff() -> DateTime<Utc> {
    Utc::now() - TimeDelta::hours(IDEMPOTENCY_TTL_HOURS)
}

/// Append-only audit event action.
///
/// Keeping actions in an enum prevents a typo from becoming a permanent event and gives the
/// history/events APIs a stable vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditAction {
    /// A new customer was created.
    Create,
    /// A full replacement was applied.
    Replace,
    /// A partial update was applied.
    Patch,
    /// A bulk status change was applied.
    Status,
    /// The customer moved to the trash.
    Delete,
    /// The customer was restored.
    Restore,
    /// The customer came from an import.
    Import,
    /// A maintenance purge removed rows (reserved for system events).
    Purge,
}

impl AuditAction {
    /// Stable string persisted in `customer_events.action`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Replace => "replace",
            Self::Patch => "patch",
            Self::Status => "status",
            Self::Delete => "delete",
            Self::Restore => "restore",
            Self::Import => "import",
            Self::Purge => "purge",
        }
    }
}

/// Domain-level persistence failures. The HTTP layer maps these to stable statuses/codes.
#[derive(Debug)]
pub enum RepositoryError {
    /// No row matched the id (or the active/trashed state precondition).
    NotFound,
    /// The partial unique email index rejected a create/update/restore.
    DuplicateEmail,
    /// The row exists but the supplied `If-Match` version is stale.
    VersionConflict,
    /// A stored value violates the domain model (for example, an unknown status).
    CorruptData(String),
    /// A JSON snapshot or idempotency body could not be (de)serialized.
    Serialization(String),
    /// Any other SQLx failure; the detail is logged by the HTTP layer.
    Database(sqlx::Error),
}

impl fmt::Display for RepositoryError {
    /// Human-readable message for CLI output and logs.
    ///
    /// HTTP handlers map these variants to [`crate::error::AppError`] first, so database
    /// details are still never returned to clients.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => formatter.write_str("customer not found"),
            Self::DuplicateEmail => formatter.write_str("email already exists"),
            Self::VersionConflict => formatter.write_str("customer version conflict"),
            Self::CorruptData(message) => write!(formatter, "corrupt stored data: {message}"),
            Self::Serialization(message) => write!(formatter, "serialization failed: {message}"),
            Self::Database(error) => write!(formatter, "database error: {error}"),
        }
    }
}

impl std::error::Error for RepositoryError {
    /// Expose the SQLx failure as the source so CLI error chains retain detail.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for RepositoryError {
    /// Classify unique violations as email conflicts; everything else stays a database error.
    fn from(error: sqlx::Error) -> Self {
        if error
            .as_database_error()
            .is_some_and(|database_error| database_error.is_unique_violation())
        {
            Self::DuplicateEmail
        } else {
            Self::Database(error)
        }
    }
}

/// Raw SQLite row. Status stays a string so corrupt data is detectable during conversion.
#[derive(Debug, FromRow)]
struct CustomerRow {
    /// Primary key.
    id: i64,
    /// Given name.
    first_name: String,
    /// Family name.
    last_name: String,
    /// Canonical email.
    email: String,
    /// Optional phone.
    phone: Option<String>,
    /// Optional company.
    company: Option<String>,
    /// Raw status string, validated by [`Customer::try_from`].
    status: String,
    /// Optional notes.
    notes: Option<String>,
    /// Creation timestamp.
    created_at: DateTime<Utc>,
    /// Last mutation timestamp.
    updated_at: DateTime<Utc>,
    /// Optimistic concurrency counter.
    version: i64,
    /// Soft-delete marker.
    deleted_at: Option<DateTime<Utc>>,
}

impl TryFrom<CustomerRow> for Customer {
    type Error = RepositoryError;

    /// Convert a row into the domain type, rejecting an unknown status.
    fn try_from(row: CustomerRow) -> Result<Self, Self::Error> {
        let status = CustomerStatus::parse(&row.status).map_err(|_| {
            RepositoryError::CorruptData(format!(
                "customer {} has an invalid status '{}'",
                row.id, row.status
            ))
        })?;

        Ok(Self {
            id: row.id,
            first_name: row.first_name,
            last_name: row.last_name,
            email: row.email,
            phone: row.phone,
            company: row.company,
            status,
            notes: row.notes,
            created_at: row.created_at,
            updated_at: row.updated_at,
            version: row.version,
            deleted_at: row.deleted_at,
        })
    }
}

/// Translate a validated filter into `WHERE` fragments and positional bind values.
///
/// Conditions and binds are kept parallel: each fragment contains exactly one `?` and the caller
/// binds the corresponding string in order. Active/trash scope is always the first condition.
fn filter_conditions(filter: &CustomerFilter) -> (Vec<String>, Vec<String>) {
    let mut conditions = vec![if filter.deleted {
        "deleted_at IS NOT NULL".to_owned()
    } else {
        "deleted_at IS NULL".to_owned()
    }];
    let mut binds = Vec::new();

    if let Some(search) = &filter.search {
        let search = search.trim();
        if let Some(query) = fts_query(search) {
            conditions.push(
                "id IN (SELECT rowid FROM customer_search WHERE customer_search MATCH ?)"
                    .to_owned(),
            );
            binds.push(query);
        } else {
            // Every term must match somewhere, even when one of them is shorter than the
            // trigram minimum. A single `LIKE '%whole query%'` would silently become a phrase
            // search and contradict the documented "all terms, any order" behaviour.
            for term in search.split_whitespace() {
                conditions.push("search_text LIKE ? ESCAPE '\\'".to_owned());
                binds.push(format!("%{}%", escape_like(&term.to_lowercase())));
            }
        }
    }

    if let Some(status) = filter.status {
        conditions.push("status = ?".to_owned());
        binds.push(status.as_str().to_owned());
    }

    (conditions, binds)
}

/// Join pre-built conditions into a `WHERE` clause, or an empty string.
fn where_clause(conditions: &[String]) -> String {
    if conditions.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conditions.join(" AND "))
    }
}

/// One page row plus the window-function total.
#[derive(Debug, FromRow)]
struct PageRow {
    /// Customer columns.
    #[sqlx(flatten)]
    customer: CustomerRow,
    /// Total rows matching the filter, independent of pagination.
    total: i64,
}

/// Count rows matching pre-built conditions.
async fn count_customers(
    pool: &SqlitePool,
    conditions: &[String],
    binds: &[String],
) -> Result<i64, RepositoryError> {
    let sql = format!("SELECT COUNT(*) FROM customers{}", where_clause(conditions));
    let mut query = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(&*sql));
    for value in binds {
        query = query.bind(value);
    }
    Ok(query.fetch_one(pool).await?)
}

/// List one page plus the filtered total and an optional next cursor.
///
/// Fetches `limit + 1` rows to detect `has_more` without a second query. A cursor adds the
/// `(created_at, id) < (?, ?)` boundary and is only produced for the default sort, because the
/// cursor cannot describe a different ordering.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure or [`RepositoryError::CorruptData`] if a
/// stored status is invalid.
pub async fn list(
    pool: &SqlitePool,
    filter: &CustomerFilter,
) -> Result<(Vec<Customer>, i64, Option<String>), RepositoryError> {
    let (conditions, binds) = filter_conditions(filter);
    let base_where = where_clause(&conditions);

    let mut list_conditions = conditions.clone();
    if filter.cursor.is_some() {
        list_conditions.push("(created_at, id) < (?, ?)".to_owned());
    }
    let list_where = where_clause(&list_conditions);
    // The count is a scalar subquery over the base filter so a cursor does not shrink
    // `total` to the remaining rows (a window count would).
    let list_sql = format!(
        "SELECT {COLUMNS}, (SELECT COUNT(*) FROM customers{base_where}) AS total
         FROM customers{list_where}
         ORDER BY {} LIMIT ? OFFSET ?",
        filter.sort.order_sql()
    );
    let mut list_query = sqlx::query_as::<_, PageRow>(sqlx::AssertSqlSafe(&*list_sql));
    for value in &binds {
        list_query = list_query.bind(value);
    }
    for value in &binds {
        list_query = list_query.bind(value);
    }
    if let Some(cursor) = filter.cursor {
        list_query = list_query
            .bind(
                cursor
                    .created_at
                    .to_rfc3339_opts(SecondsFormat::AutoSi, false),
            )
            .bind(cursor.id);
    }
    let rows = list_query
        .bind(filter.limit + 1)
        .bind(filter.offset)
        .fetch_all(pool)
        .await?;

    // The window count is unavailable when the page is empty (offset past the end), so
    // fall back to one count query in that rare case.
    let total = match rows.first() {
        Some(row) => row.total,
        None => count_customers(pool, &conditions, &binds).await?,
    };

    let has_more = rows.len() as i64 > filter.limit;
    let rows = if has_more {
        rows.into_iter().take(filter.limit as usize).collect()
    } else {
        rows
    };
    let next_cursor = if has_more && filter.sort == Sort::default() {
        rows.last().map(|row| {
            Cursor {
                created_at: row.customer.created_at,
                id: row.customer.id,
            }
            .encode_scoped(filter.cursor_scope())
        })
    } else {
        None
    };

    let customers = rows
        .into_iter()
        .map(|row| Customer::try_from(row.customer))
        .collect::<Result<Vec<_>, _>>()?;

    Ok((customers, total, next_cursor))
}

/// Count rows by status for a filter, or for all active rows when `filter` is `None`.
///
/// The SQL uses `COUNT(CASE ...)` so total and per-status counts come from one scan.
pub async fn stats(
    pool: &SqlitePool,
    filter: Option<&CustomerFilter>,
) -> Result<CustomerStats, RepositoryError> {
    let (conditions, binds) = match filter {
        Some(filter) => filter_conditions(filter),
        None => (vec!["deleted_at IS NULL".to_owned()], Vec::new()),
    };
    let sql = format!(
        "SELECT
            COUNT(*) AS total,
            COUNT(CASE WHEN status = 'active' THEN 1 END) AS active,
            COUNT(CASE WHEN status = 'lead' THEN 1 END) AS leads,
            COUNT(CASE WHEN status = 'inactive' THEN 1 END) AS inactive
         FROM customers{}",
        where_clause(&conditions)
    );
    let mut query = sqlx::query_as::<_, CustomerStats>(sqlx::AssertSqlSafe(&*sql));
    for value in binds {
        query = query.bind(value);
    }
    Ok(query.fetch_one(pool).await?)
}

/// Fetch an active customer by id; trashed rows are treated as absent.
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] when no active row matches.
pub async fn get(pool: &SqlitePool, id: i64) -> Result<Customer, RepositoryError> {
    let mut connection = pool.acquire().await?;
    get_on(&mut connection, id).await
}

/// Fetch an active customer using an existing connection or transaction.
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] when no active row matches.
pub async fn get_on(
    connection: &mut SqliteConnection,
    id: i64,
) -> Result<Customer, RepositoryError> {
    get_any_on(connection, id)
        .await?
        .filter(|customer| customer.deleted_at.is_none())
        .ok_or(RepositoryError::NotFound)
}

/// Fetch a customer regardless of trash state.
///
/// Used by restore and by endpoints that should still resolve a trashed record (history).
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure or [`RepositoryError::CorruptData`] if a
/// stored status is invalid.
pub async fn get_any(pool: &SqlitePool, id: i64) -> Result<Option<Customer>, RepositoryError> {
    let mut connection = pool.acquire().await?;
    get_any_on(&mut connection, id).await
}

/// Fetch a customer regardless of trash state using an existing connection or transaction.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure or [`RepositoryError::CorruptData`] if a
/// stored status is invalid.
pub async fn get_any_on(
    connection: &mut SqliteConnection,
    id: i64,
) -> Result<Option<Customer>, RepositoryError> {
    sqlx::query_as::<_, CustomerRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM customers WHERE id = ?"
    )))
    .bind(id)
    .fetch_optional(&mut *connection)
    .await?
    .map(Customer::try_from)
    .transpose()
}

/// Insert a validated customer and return the persisted row.
///
/// `created_at` and `updated_at` are generated together in Rust so callers get one consistent
/// timestamp. The FTS `customer_search` table is maintained by database triggers.
///
/// # Errors
///
/// Returns [`RepositoryError::DuplicateEmail`] when the partial unique index rejects the address.
pub async fn create(
    pool: &SqlitePool,
    customer: &NewCustomer,
) -> Result<Customer, RepositoryError> {
    let mut connection = pool.acquire().await?;
    create_on(&mut connection, customer).await
}

/// Insert a validated customer using an existing connection or transaction.
///
/// # Errors
///
/// Returns [`RepositoryError::DuplicateEmail`] when the partial unique index rejects the address.
pub async fn create_on(
    connection: &mut SqliteConnection,
    customer: &NewCustomer,
) -> Result<Customer, RepositoryError> {
    let now = Utc::now();
    let row = sqlx::query_as::<_, CustomerRow>(sqlx::AssertSqlSafe(format!(
        "INSERT INTO customers
            (first_name, last_name, email, phone, company, status, notes,
             search_text, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         RETURNING {COLUMNS}"
    )))
    .bind(&customer.first_name)
    .bind(&customer.last_name)
    .bind(customer.email.as_str())
    .bind(&customer.phone)
    .bind(&customer.company)
    .bind(customer.status.as_str())
    .bind(&customer.notes)
    .bind(customer.search_text())
    .bind(now)
    .bind(now)
    .fetch_one(&mut *connection)
    .await?;

    Customer::try_from(row)
}

/// Replace a customer's mutable fields and bump its version.
///
/// `expected_version` is `Some` for conditional requests (`If-Match` or an implicit PATCH check)
/// and `None` for unconditional PUT/DELETE. The UPDATE applies the version in its `WHERE` clause,
/// so a stale value changes zero rows and is reported as a conflict.
///
/// # Errors
///
/// Returns [`RepositoryError::VersionConflict`] when the row exists but the version is stale,
/// [`RepositoryError::NotFound`] when no active row exists, or `DuplicateEmail` on collision.
pub async fn update(
    pool: &SqlitePool,
    id: i64,
    customer: &NewCustomer,
    expected_version: Option<i64>,
) -> Result<Customer, RepositoryError> {
    let mut connection = pool.acquire().await?;
    update_on(&mut connection, id, customer, expected_version).await
}

/// Replace a customer's fields using an existing connection or transaction.
///
/// # Errors
///
/// Returns [`RepositoryError::VersionConflict`] when the row exists but the version is stale,
/// [`RepositoryError::NotFound`] when no active row exists, or `DuplicateEmail` on collision.
pub async fn update_on(
    connection: &mut SqliteConnection,
    id: i64,
    customer: &NewCustomer,
    expected_version: Option<i64>,
) -> Result<Customer, RepositoryError> {
    let now = Utc::now();
    let search_text = customer.search_text();

    let row = match expected_version {
        Some(expected_version) => {
            sqlx::query_as::<_, CustomerRow>(sqlx::AssertSqlSafe(format!(
                "UPDATE customers
                 SET first_name = ?, last_name = ?, email = ?, phone = ?, company = ?,
                     status = ?, notes = ?, search_text = ?, updated_at = ?,
                     version = version + 1
                 WHERE id = ? AND deleted_at IS NULL AND version = ?
                 RETURNING {COLUMNS}"
            )))
            .bind(&customer.first_name)
            .bind(&customer.last_name)
            .bind(customer.email.as_str())
            .bind(&customer.phone)
            .bind(&customer.company)
            .bind(customer.status.as_str())
            .bind(&customer.notes)
            .bind(&search_text)
            .bind(now)
            .bind(id)
            .bind(expected_version)
            .fetch_optional(&mut *connection)
            .await?
        }
        None => {
            sqlx::query_as::<_, CustomerRow>(sqlx::AssertSqlSafe(format!(
                "UPDATE customers
                 SET first_name = ?, last_name = ?, email = ?, phone = ?, company = ?,
                     status = ?, notes = ?, search_text = ?, updated_at = ?,
                     version = version + 1
                 WHERE id = ? AND deleted_at IS NULL
                 RETURNING {COLUMNS}"
            )))
            .bind(&customer.first_name)
            .bind(&customer.last_name)
            .bind(customer.email.as_str())
            .bind(&customer.phone)
            .bind(&customer.company)
            .bind(customer.status.as_str())
            .bind(&customer.notes)
            .bind(&search_text)
            .bind(now)
            .bind(id)
            .fetch_optional(&mut *connection)
            .await?
        }
    };

    let Some(row) = row else {
        return Err(if active_customer_exists_on(connection, id).await? {
            RepositoryError::VersionConflict
        } else {
            RepositoryError::NotFound
        });
    };

    Customer::try_from(row)
}

/// Move an active customer to the trash and bump its version.
///
/// The row is kept so it can be restored and audited. If the row is already trashed, the update
/// changes nothing and the result is [`RepositoryError::NotFound`].
///
/// # Errors
///
/// Returns `NotFound` for a missing or already-trashed row and `VersionConflict` for a stale
/// `If-Match`.
pub async fn soft_delete(
    pool: &SqlitePool,
    id: i64,
    expected_version: Option<i64>,
) -> Result<Customer, RepositoryError> {
    let mut connection = pool.acquire().await?;
    soft_delete_on(&mut connection, id, expected_version).await
}

/// Move an active customer to the trash using an existing connection or transaction.
///
/// # Errors
///
/// Returns `NotFound` for a missing or already-trashed row and `VersionConflict` for a stale
/// `If-Match`.
pub async fn soft_delete_on(
    connection: &mut SqliteConnection,
    id: i64,
    expected_version: Option<i64>,
) -> Result<Customer, RepositoryError> {
    let now = Utc::now();
    let row = match expected_version {
        Some(expected_version) => {
            sqlx::query_as::<_, CustomerRow>(sqlx::AssertSqlSafe(format!(
                "UPDATE customers
                 SET deleted_at = ?, updated_at = ?, version = version + 1
                 WHERE id = ? AND deleted_at IS NULL AND version = ?
                 RETURNING {COLUMNS}"
            )))
            .bind(now)
            .bind(now)
            .bind(id)
            .bind(expected_version)
            .fetch_optional(&mut *connection)
            .await?
        }
        None => {
            sqlx::query_as::<_, CustomerRow>(sqlx::AssertSqlSafe(format!(
                "UPDATE customers
                 SET deleted_at = ?, updated_at = ?, version = version + 1
                 WHERE id = ? AND deleted_at IS NULL
                 RETURNING {COLUMNS}"
            )))
            .bind(now)
            .bind(now)
            .bind(id)
            .fetch_optional(&mut *connection)
            .await?
        }
    };

    let Some(row) = row else {
        return Err(if active_customer_exists_on(connection, id).await? {
            RepositoryError::VersionConflict
        } else {
            RepositoryError::NotFound
        });
    };

    Customer::try_from(row)
}

/// Restore a trashed customer and bump its version.
///
/// # Errors
///
/// Returns `NotFound` if the row is not trashed, `VersionConflict` for a stale `If-Match`, and
/// `DuplicateEmail` if the address was reused by another active customer after deletion.
pub async fn restore(
    pool: &SqlitePool,
    id: i64,
    expected_version: Option<i64>,
) -> Result<Customer, RepositoryError> {
    let mut connection = pool.acquire().await?;
    restore_on(&mut connection, id, expected_version).await
}

/// Restore a trashed customer using an existing connection or transaction.
///
/// # Errors
///
/// Returns `NotFound` if the row is not trashed, `VersionConflict` for a stale `If-Match`, and
/// `DuplicateEmail` if the address was reused by another active customer after deletion.
pub async fn restore_on(
    connection: &mut SqliteConnection,
    id: i64,
    expected_version: Option<i64>,
) -> Result<Customer, RepositoryError> {
    let now = Utc::now();
    let row = match expected_version {
        Some(expected_version) => {
            sqlx::query_as::<_, CustomerRow>(sqlx::AssertSqlSafe(format!(
                "UPDATE customers
                 SET deleted_at = NULL, updated_at = ?, version = version + 1
                 WHERE id = ? AND deleted_at IS NOT NULL AND version = ?
                 RETURNING {COLUMNS}"
            )))
            .bind(now)
            .bind(id)
            .bind(expected_version)
            .fetch_optional(&mut *connection)
            .await?
        }
        None => {
            sqlx::query_as::<_, CustomerRow>(sqlx::AssertSqlSafe(format!(
                "UPDATE customers
                 SET deleted_at = NULL, updated_at = ?, version = version + 1
                 WHERE id = ? AND deleted_at IS NOT NULL
                 RETURNING {COLUMNS}"
            )))
            .bind(now)
            .bind(id)
            .fetch_optional(&mut *connection)
            .await?
        }
    };

    let Some(row) = row else {
        return Err(if deleted_customer_exists_on(connection, id).await? {
            RepositoryError::VersionConflict
        } else {
            RepositoryError::NotFound
        });
    };

    Customer::try_from(row)
}

/// Change only the status and bump the version.
///
/// Used by bulk status updates so they do not accidentally overwrite other fields.
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] when no active row matches.
pub async fn set_status(
    pool: &SqlitePool,
    id: i64,
    status: CustomerStatus,
) -> Result<Customer, RepositoryError> {
    let mut connection = pool.acquire().await?;
    set_status_on(&mut connection, id, status).await
}

/// Change only the status using an existing connection or transaction.
///
/// # Errors
///
/// Returns [`RepositoryError::NotFound`] when no active row matches.
pub async fn set_status_on(
    connection: &mut SqliteConnection,
    id: i64,
    status: CustomerStatus,
) -> Result<Customer, RepositoryError> {
    let now = Utc::now();
    let row = sqlx::query_as::<_, CustomerRow>(sqlx::AssertSqlSafe(format!(
        "UPDATE customers
         SET status = ?, updated_at = ?, version = version + 1
         WHERE id = ? AND deleted_at IS NULL
         RETURNING {COLUMNS}"
    )))
    .bind(status.as_str())
    .bind(now)
    .bind(id)
    .fetch_optional(&mut *connection)
    .await?;

    row.map(Customer::try_from)
        .transpose()?
        .ok_or(RepositoryError::NotFound)
}

/// Check whether an id belongs to an active row.
///
/// Used to distinguish `404` from `412` after a conditional update changes zero rows.
async fn active_customer_exists_on(
    connection: &mut SqliteConnection,
    id: i64,
) -> Result<bool, RepositoryError> {
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM customers WHERE id = ? AND deleted_at IS NULL")
            .bind(id)
            .fetch_optional(&mut *connection)
            .await?;
    Ok(exists.is_some())
}

/// Check whether an id belongs to a trashed row (restore conflict disambiguation).
async fn deleted_customer_exists_on(
    connection: &mut SqliteConnection,
    id: i64,
) -> Result<bool, RepositoryError> {
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM customers WHERE id = ? AND deleted_at IS NOT NULL")
            .bind(id)
            .fetch_optional(&mut *connection)
            .await?;
    Ok(exists.is_some())
}

/// A duplicate-key row: the shared key plus one matching customer.
#[derive(Debug, FromRow)]
struct DuplicateRow {
    /// `phone` or `name`.
    field: String,
    /// Normalized shared value.
    value: String,
    /// Matching customer columns.
    #[sqlx(flatten)]
    customer: CustomerRow,
}

/// Maximum number of duplicate groups returned in one response.
const MAX_DUPLICATE_GROUPS: usize = 200;

/// Maximum customers listed inside one duplicate group.
const MAX_DUPLICATE_MEMBERS: usize = 50;

/// Find active customers sharing a normalized phone or full name.
///
/// One grouped CTE drives a single join instead of one query per group, and both the group count
/// and the members per group are capped so a pathological directory cannot produce an unbounded
/// response.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure or [`RepositoryError::CorruptData`] if a
/// stored status is invalid.
pub async fn duplicates(pool: &SqlitePool) -> Result<(Vec<DuplicateGroup>, bool), RepositoryError> {
    let rows: Vec<DuplicateRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH keys AS (
             SELECT 'phone' AS field, lower(trim(phone)) AS value
             FROM customers
             WHERE deleted_at IS NULL AND phone IS NOT NULL AND trim(phone) <> ''
             GROUP BY lower(trim(phone)) HAVING COUNT(*) > 1
             UNION ALL
             SELECT 'name', lower(trim(first_name) || ' ' || trim(last_name))
             FROM customers
             WHERE deleted_at IS NULL
             GROUP BY lower(trim(first_name) || ' ' || trim(last_name)) HAVING COUNT(*) > 1
             LIMIT ?
         )
         SELECT k.field, k.value, {COLUMNS}
         FROM keys k
         JOIN customers c
           ON c.deleted_at IS NULL
          AND ((k.field = 'phone' AND lower(trim(c.phone)) = k.value)
            OR (k.field = 'name'
                AND lower(trim(c.first_name) || ' ' || trim(c.last_name)) = k.value))
         ORDER BY k.field, k.value, c.id"
    )))
    .bind(MAX_DUPLICATE_GROUPS as i64 + 1)
    .fetch_all(pool)
    .await?;

    let mut groups: Vec<DuplicateGroup> = Vec::new();
    let mut truncated = false;
    for row in rows {
        let DuplicateRow {
            field,
            value,
            customer: customer_row,
        } = row;
        let customer = Customer::try_from(customer_row)?;
        match groups.last_mut() {
            Some(group) if group.field == field && group.value == value => {
                if group.customers.len() < MAX_DUPLICATE_MEMBERS {
                    group.customers.push(customer);
                } else {
                    truncated = true;
                }
            }
            _ => groups.push(DuplicateGroup {
                field,
                value,
                customers: vec![customer],
            }),
        }
    }
    if groups.len() > MAX_DUPLICATE_GROUPS {
        groups.truncate(MAX_DUPLICATE_GROUPS);
        truncated = true;
    }
    Ok((groups, truncated))
}

/// Append an audit event with optional before/after snapshots.
///
/// Prefer [`record_event_on`] inside the same transaction as the mutation so a crash cannot keep
/// the change while losing its history.
///
/// # Errors
///
/// Returns [`RepositoryError::Serialization`] if a snapshot cannot be encoded and
/// [`RepositoryError::Database`] on SQL failure.
pub async fn record_event(
    pool: &SqlitePool,
    customer_id: i64,
    action: AuditAction,
    before: Option<&Customer>,
    after: Option<&Customer>,
    request_id: Option<&str>,
    actor: Option<&str>,
) -> Result<(), RepositoryError> {
    let mut connection = pool.acquire().await?;
    record_event_on(
        &mut connection,
        customer_id,
        action,
        before,
        after,
        request_id,
        actor,
    )
    .await
}

/// Append an audit event using an existing connection or transaction.
///
/// # Errors
///
/// Returns [`RepositoryError::Serialization`] if a snapshot cannot be encoded and
/// [`RepositoryError::Database`] on SQL failure.
pub async fn record_event_on(
    connection: &mut SqliteConnection,
    customer_id: i64,
    action: AuditAction,
    before: Option<&Customer>,
    after: Option<&Customer>,
    request_id: Option<&str>,
    actor: Option<&str>,
) -> Result<(), RepositoryError> {
    let before = before
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| RepositoryError::Serialization(error.to_string()))?;
    let after = after
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| RepositoryError::Serialization(error.to_string()))?;

    sqlx::query(
        "INSERT INTO customer_events
            (customer_id, action, before_json, after_json, request_id, actor, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(customer_id)
    .bind(action.as_str())
    .bind(before)
    .bind(after)
    .bind(request_id)
    .bind(actor)
    .bind(Utc::now())
    .execute(&mut *connection)
    .await?;

    Ok(())
}

/// Raw audit row; snapshots remain strings until conversion.
#[derive(Debug, FromRow)]
struct EventRow {
    /// Event id.
    id: i64,
    /// Customer id.
    customer_id: i64,
    /// Action name.
    action: String,
    /// Serialized before snapshot.
    before_json: Option<String>,
    /// Serialized after snapshot.
    after_json: Option<String>,
    /// Request correlation id.
    request_id: Option<String>,
    /// Actor name, when the deployment supplies one.
    actor: Option<String>,
    /// Event timestamp.
    created_at: DateTime<Utc>,
}

impl TryFrom<EventRow> for CustomerEvent {
    type Error = RepositoryError;

    /// Parse optional JSON snapshots, reporting malformed stored data explicitly.
    fn try_from(row: EventRow) -> Result<Self, Self::Error> {
        Ok(Self {
            id: row.id,
            customer_id: row.customer_id,
            action: row.action,
            before: row
                .before_json
                .map(|value| serde_json::from_str(&value))
                .transpose()
                .map_err(|error| RepositoryError::Serialization(error.to_string()))?,
            after: row
                .after_json
                .map(|value| serde_json::from_str(&value))
                .transpose()
                .map_err(|error| RepositoryError::Serialization(error.to_string()))?,
            request_id: row.request_id,
            actor: row.actor,
            created_at: row.created_at,
        })
    }
}

/// Return one page of audit events for a customer, newest first.
///
/// Pagination is keyset by event id (`WHERE id < ?`), which is cheaper and more stable than an
/// offset when events share a timestamp. A full page reports `next_before` for the next request.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure or [`RepositoryError::Serialization`] if a
/// stored snapshot is malformed.
pub async fn history(
    pool: &SqlitePool,
    customer_id: i64,
    query: HistoryQuery,
) -> Result<(Vec<CustomerEvent>, Option<i64>), RepositoryError> {
    let limit = query.limit + 1;
    let rows = match query.before {
        Some(before) => {
            sqlx::query_as::<_, EventRow>(
                "SELECT id, customer_id, action, before_json, after_json, request_id, actor,
                        created_at
                 FROM customer_events
                 WHERE customer_id = ? AND id < ?
                 ORDER BY id DESC LIMIT ?",
            )
            .bind(customer_id)
            .bind(before)
            .bind(limit)
            .fetch_all(pool)
            .await?
        }
        None => {
            sqlx::query_as::<_, EventRow>(
                "SELECT id, customer_id, action, before_json, after_json, request_id, actor,
                        created_at
                 FROM customer_events
                 WHERE customer_id = ?
                 ORDER BY id DESC LIMIT ?",
            )
            .bind(customer_id)
            .bind(limit)
            .fetch_all(pool)
            .await?
        }
    };

    let mut events = rows
        .into_iter()
        .map(CustomerEvent::try_from)
        .collect::<Result<Vec<_>, _>>()?;
    let has_more = events.len() as i64 > query.limit;
    if has_more {
        events.truncate(query.limit as usize);
    }
    let next_before = if has_more {
        events.last().map(|event| event.id)
    } else {
        None
    };
    Ok((events, next_before))
}

/// Cached idempotent create response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdempotentResponse {
    /// HTTP status recorded with the response.
    pub status: i64,
    /// Serialized response body.
    pub body: String,
    /// Hash of the request payload, when the key was stored by this version.
    pub request_hash: Option<String>,
}

/// Look up a non-expired cached response for `(key, method, path)`.
///
/// Scoping by method and path prevents a key reused for a different operation from replaying an
/// unrelated response. The payload hash lets the caller reject a key reused with a different body.
pub async fn idempotency_get(
    pool: &SqlitePool,
    key: &str,
    method: &str,
    path: &str,
) -> Result<Option<IdempotentResponse>, RepositoryError> {
    let row: Option<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT status, response_json, request_hash
         FROM idempotency_keys
         WHERE key = ? AND method = ? AND path = ? AND created_at >= ?",
    )
    .bind(key)
    .bind(method)
    .bind(path)
    .bind(idempotency_cutoff())
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(status, body, request_hash)| IdempotentResponse {
        status,
        body,
        request_hash,
    }))
}

/// Store a create response and prune expired idempotency rows.
///
/// `INSERT OR IGNORE` makes a concurrent retry a no-op rather than an error; the write lock in
/// the HTTP layer normally prevents that race anyway.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure.
pub async fn idempotency_put(
    pool: &SqlitePool,
    key: &str,
    method: &str,
    path: &str,
    status: i64,
    response_json: &str,
    request_hash: &str,
) -> Result<(), RepositoryError> {
    let mut connection = pool.acquire().await?;
    idempotency_put_on(
        &mut connection,
        key,
        method,
        path,
        status,
        response_json,
        request_hash,
    )
    .await
}

/// Store a create response using an existing connection or transaction.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure.
pub async fn idempotency_put_on(
    connection: &mut SqliteConnection,
    key: &str,
    method: &str,
    path: &str,
    status: i64,
    response_json: &str,
    request_hash: &str,
) -> Result<(), RepositoryError> {
    // Keep the table bounded; expired rows are never replayed.
    sqlx::query("DELETE FROM idempotency_keys WHERE created_at < ?")
        .bind(idempotency_cutoff())
        .execute(&mut *connection)
        .await?;

    sqlx::query(
        "INSERT OR IGNORE INTO idempotency_keys
            (key, method, path, status, response_json, request_hash, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(key)
    .bind(method)
    .bind(path)
    .bind(status)
    .bind(response_json)
    .bind(request_hash)
    .bind(Utc::now())
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Return up to `limit` customers matching a filter, ordered by id.
///
/// Ordered by id (not the UI sort) so an export is stable and easy to diff across runs.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure or [`RepositoryError::CorruptData`] if a
/// stored status is invalid.
pub async fn export_all(
    pool: &SqlitePool,
    filter: &CustomerFilter,
    limit: i64,
) -> Result<Vec<Customer>, RepositoryError> {
    let (conditions, binds) = filter_conditions(filter);
    let sql = format!(
        "SELECT {COLUMNS} FROM customers{} ORDER BY id ASC LIMIT ?",
        where_clause(&conditions)
    );
    let mut query = sqlx::query_as::<_, CustomerRow>(sqlx::AssertSqlSafe(&*sql));
    for value in binds {
        query = query.bind(value);
    }
    let rows = query.bind(limit).fetch_all(pool).await?;
    rows.into_iter()
        .map(Customer::try_from)
        .collect::<Result<Vec<_>, _>>()
}

/// Serialize a customer for an audit snapshot or ad-hoc tooling.
///
/// # Errors
///
/// Returns [`RepositoryError::Serialization`] if the value cannot be encoded.
pub fn event_value(customer: &Customer) -> Result<Value, RepositoryError> {
    serde_json::to_value(customer)
        .map_err(|error| RepositoryError::Serialization(error.to_string()))
}

/// Return audit events after `after_id`, oldest first, for the events feed.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure or [`RepositoryError::Serialization`] if a
/// stored snapshot is malformed.
pub async fn events_since(
    pool: &SqlitePool,
    after_id: i64,
    limit: i64,
) -> Result<Vec<CustomerEvent>, RepositoryError> {
    let rows = sqlx::query_as::<_, EventRow>(
        "SELECT id, customer_id, action, before_json, after_json, request_id, actor, created_at
         FROM customer_events
         WHERE id > ?
         ORDER BY id ASC LIMIT ?",
    )
    .bind(after_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(CustomerEvent::try_from)
        .collect::<Result<Vec<_>, _>>()
}

/// Counts of rows a purge would remove, for `--dry-run`.
#[derive(Debug, Default)]
pub struct PurgeCounts {
    /// Trashed customers older than the trash cutoff.
    pub trashed: u64,
    /// Audit events older than the events cutoff.
    pub events: u64,
    /// Idempotency records older than the idempotency cutoff.
    pub idempotency: u64,
}

/// Count the rows each purge target would delete.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure.
pub async fn purge_preview(
    pool: &SqlitePool,
    trash_cutoff: DateTime<Utc>,
    events_cutoff: DateTime<Utc>,
    idempotency_cutoff: DateTime<Utc>,
) -> Result<PurgeCounts, RepositoryError> {
    let trashed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customers WHERE deleted_at IS NOT NULL AND deleted_at < ?",
    )
    .bind(trash_cutoff)
    .fetch_one(pool)
    .await?;
    let events: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM customer_events WHERE created_at < ?")
            .bind(events_cutoff)
            .fetch_one(pool)
            .await?;
    let idempotency: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM idempotency_keys WHERE created_at < ?")
            .bind(idempotency_cutoff)
            .fetch_one(pool)
            .await?;
    Ok(PurgeCounts {
        trashed: trashed as u64,
        events: events as u64,
        idempotency: idempotency as u64,
    })
}

/// Rows removed per purge batch; keeps locks and WAL growth bounded.
const PURGE_BATCH: i64 = 500;

/// Permanently delete trashed customers (and their events) whose deletion predates `cutoff`.
///
/// Deletes in bounded batches inside a transaction per batch, returning
/// `(customers, events)` removed.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure.
pub async fn purge_trashed_before(
    pool: &SqlitePool,
    cutoff: DateTime<Utc>,
) -> Result<(u64, u64), RepositoryError> {
    let mut customers = 0_u64;
    let mut events = 0_u64;
    loop {
        let mut transaction = pool.begin().await?;
        let removed_events = sqlx::query(
            "DELETE FROM customer_events WHERE customer_id IN (
                 SELECT id FROM customers
                 WHERE deleted_at IS NOT NULL AND deleted_at < ?
                 ORDER BY id LIMIT ?)",
        )
        .bind(cutoff)
        .bind(PURGE_BATCH)
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        let removed_customers = sqlx::query(
            "DELETE FROM customers WHERE id IN (
                 SELECT id FROM customers
                 WHERE deleted_at IS NOT NULL AND deleted_at < ?
                 ORDER BY id LIMIT ?)",
        )
        .bind(cutoff)
        .bind(PURGE_BATCH)
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        transaction.commit().await?;
        events += removed_events;
        customers += removed_customers;
        if removed_customers == 0 {
            break;
        }
    }
    Ok((customers, events))
}

/// Delete audit events older than `cutoff` in bounded batches.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure.
pub async fn purge_events_before(
    pool: &SqlitePool,
    cutoff: DateTime<Utc>,
) -> Result<u64, RepositoryError> {
    let mut removed_total = 0_u64;
    loop {
        let removed = sqlx::query(
            "DELETE FROM customer_events WHERE id IN (
                 SELECT id FROM customer_events WHERE created_at < ? ORDER BY id LIMIT ?)",
        )
        .bind(cutoff)
        .bind(PURGE_BATCH)
        .execute(pool)
        .await?
        .rows_affected();
        removed_total += removed;
        if removed == 0 {
            break;
        }
    }
    Ok(removed_total)
}

/// Delete idempotency records older than `cutoff` in bounded batches.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure.
pub async fn purge_idempotency_before(
    pool: &SqlitePool,
    cutoff: DateTime<Utc>,
) -> Result<u64, RepositoryError> {
    let mut removed_total = 0_u64;
    loop {
        let removed = sqlx::query(
            "DELETE FROM idempotency_keys WHERE key IN (
                 SELECT key FROM idempotency_keys WHERE created_at < ? LIMIT ?)",
        )
        .bind(cutoff)
        .bind(PURGE_BATCH)
        .execute(pool)
        .await?
        .rows_affected();
        removed_total += removed;
        if removed == 0 {
            break;
        }
    }
    Ok(removed_total)
}

/// Record a destructive maintenance run for later audit.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure.
pub async fn record_maintenance(
    pool: &SqlitePool,
    action: &str,
    details_json: &str,
    actor: Option<&str>,
) -> Result<(), RepositoryError> {
    sqlx::query(
        "INSERT INTO maintenance_events (action, details_json, actor, created_at)
         VALUES (?, ?, ?, ?)",
    )
    .bind(action)
    .bind(details_json)
    .bind(actor)
    .bind(Utc::now())
    .execute(pool)
    .await?;
    Ok(())
}

/// Reclaim free pages after a purge. Must not run inside a transaction.
///
/// # Errors
///
/// Returns [`RepositoryError::Database`] on SQL failure.
pub async fn vacuum(pool: &SqlitePool) -> Result<(), RepositoryError> {
    sqlx::query("VACUUM").execute(pool).await?;
    Ok(())
}

/// Build an FTS5 query where every whitespace-separated term must match, in
/// any order. Returns `None` when any term is too short for the trigram index
/// so callers can use the substring fallback instead of silently matching
/// nothing.
fn fts_query(search: &str) -> Option<String> {
    let terms = search.split_whitespace().collect::<Vec<_>>();
    if terms.is_empty()
        || terms
            .iter()
            .any(|term| term.chars().count() < MIN_FTS_TERM_CHARS)
    {
        return None;
    }

    Some(
        terms
            .iter()
            .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" AND "),
    )
}

/// Escape `LIKE` metacharacters so user text is matched literally.
///
/// The query uses `ESCAPE '\\'`; backslash itself must therefore be doubled first.
fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

#[cfg(test)]
mod tests {
    //! Unit tests for SQL-fragment helpers, row conversion, FTS query building, and the
    //! idempotency TTL. Behavioural HTTP coverage lives in `tests/api.rs`.

    use super::*;
    use crate::customer::model::{Sort, SortColumn};

    #[test]
    fn escape_like_escapes_wildcards_and_backslashes() {
        assert_eq!(escape_like("100%_off\\"), "100\\%\\_off\\\\");
        assert_eq!(escape_like("plain"), "plain");
    }

    #[test]
    fn fts_queries_require_every_term_in_any_order() {
        assert_eq!(
            fts_query("Ada Lovelace").as_deref(),
            Some("\"Ada\" AND \"Lovelace\"")
        );
        assert_eq!(fts_query("  ada  ").as_deref(), Some("\"ada\""));
        assert_eq!(
            fts_query("say \"hi\"").as_deref(),
            Some("\"say\" AND \"\"\"hi\"\"\"")
        );
        assert_eq!(fts_query("ab"), None);
        assert_eq!(fts_query("ada b"), None);
        assert_eq!(fts_query("   "), None);
    }

    #[test]
    fn customer_rows_with_an_unknown_status_are_corrupt_data() {
        let row = CustomerRow {
            id: 7,
            first_name: "Ada".into(),
            last_name: "Lovelace".into(),
            email: "ada@example.com".into(),
            phone: None,
            company: None,
            status: "archived".into(),
            notes: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            version: 1,
            deleted_at: None,
        };
        match Customer::try_from(row) {
            Err(RepositoryError::CorruptData(message)) => assert!(message.contains("archived")),
            other => panic!("expected corrupt data, got {other:?}"),
        }
    }

    #[test]
    fn event_rows_with_invalid_json_are_reported() {
        let row = EventRow {
            id: 1,
            customer_id: 2,
            action: "patch".into(),
            before_json: Some("{not json".into()),
            after_json: None,
            request_id: None,
            actor: None,
            created_at: Utc::now(),
        };
        assert!(matches!(
            CustomerEvent::try_from(row),
            Err(RepositoryError::Serialization(_))
        ));
    }

    #[tokio::test]
    async fn idempotency_keys_expire_after_the_ttl_and_are_pruned() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory database");
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .expect("migrations");

        sqlx::query(
            "INSERT INTO idempotency_keys
                (key, method, path, status, response_json, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind("old-key")
        .bind("POST")
        .bind("/api/v1/customers")
        .bind(201)
        .bind("{\"id\":1}")
        .bind(Utc::now() - TimeDelta::hours(IDEMPOTENCY_TTL_HOURS + 1))
        .execute(&pool)
        .await
        .expect("seed expired key");

        assert!(
            idempotency_get(&pool, "old-key", "POST", "/api/v1/customers")
                .await
                .expect("lookup")
                .is_none()
        );

        idempotency_put(
            &pool,
            "new-key",
            "POST",
            "/api/v1/customers",
            201,
            "{\"id\":2}",
            "abc123",
        )
        .await
        .expect("store key");
        assert_eq!(
            idempotency_get(&pool, "new-key", "POST", "/api/v1/customers")
                .await
                .expect("lookup"),
            Some(IdempotentResponse {
                status: 201,
                body: "{\"id\":2}".to_owned(),
                request_hash: Some("abc123".to_owned()),
            })
        );

        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM idempotency_keys")
            .fetch_one(&pool)
            .await
            .expect("count keys");
        assert_eq!(remaining, 1, "expired rows are pruned on write");
    }

    #[test]
    fn filter_clause_uses_fts_for_long_queries_and_like_for_short_ones() {
        let filter = CustomerFilter {
            search: Some("lovelace".into()),
            status: Some(CustomerStatus::Active),
            limit: 10,
            offset: 0,
            cursor: None,
            sort: Sort {
                column: SortColumn::CreatedAt,
                descending: true,
            },
            deleted: false,
        };

        let (conditions, binds) = filter_conditions(&filter);
        assert!(
            conditions
                .iter()
                .any(|condition| condition.contains("MATCH ?"))
        );
        assert!(
            conditions
                .iter()
                .any(|condition| condition.contains("status = ?"))
        );
        assert_eq!(binds, vec!["\"lovelace\"", "active"]);

        let short = CustomerFilter {
            search: Some("ab".into()),
            status: None,
            limit: 10,
            offset: 0,
            cursor: None,
            sort: Sort::default(),
            deleted: false,
        };
        let (conditions, binds) = filter_conditions(&short);
        assert!(
            conditions
                .iter()
                .any(|condition| condition.contains("LIKE ?"))
        );
        assert_eq!(binds, vec!["%ab%"]);
    }
}
