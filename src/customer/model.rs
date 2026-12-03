//! Customer domain types, validation, query parsing, sorting, and cursors.
//!
//! Validation is centralized here so repository code can assume canonical values:
//!
//! - required names are trimmed and length-checked;
//! - emails are trimmed, lower-cased, and checked against a deliberately practical subset of
//!   RFC 5322;
//! - optional text is trimmed and empty strings become `None`;
//! - status is parsed case-insensitively into [`CustomerStatus`].
//!
//! `CustomerInput` is the wire shape; [`NewCustomer`] is the validated shape. Keeping them
//! separate prevents a handler from accidentally persisting an unvalidated value.
//!
//! # Pagination choices
//!
//! Offset pagination is used for arbitrary sorts. The default `-created_at` sort additionally
//! supports keyset pagination through [`Cursor`], which is cheaper for deep pages. A cursor and a
//! non-default sort are rejected because the cursor encodes only `(created_at, id)`.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use utoipa::{IntoParams, ToSchema};

use crate::error::AppError;

/// Default page size when `limit` is omitted.
pub const DEFAULT_LIMIT: u32 = 50;

/// Largest page a caller may request in one response.
pub const MAX_LIMIT: u32 = 200;

/// Largest offset accepted; protects the server from pathological OFFSET scans.
pub const MAX_OFFSET: i64 = 1_000_000;

/// Maximum search query length in Unicode characters.
pub const MAX_QUERY_CHARS: usize = 200;

/// Customer lifecycle status. Kept as an enum so invalid states cannot be constructed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CustomerStatus {
    /// A prospect who has not become a customer yet.
    Lead,
    /// A current customer.
    Active,
    /// A past or paused relationship.
    Inactive,
}

impl CustomerStatus {
    /// Every status, used by property tests and documentation generation.
    pub const ALL: [Self; 3] = [Self::Lead, Self::Active, Self::Inactive];

    /// Parse a case-insensitive status string.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Validation`] for anything other than lead/active/inactive.
    pub fn parse(value: &str) -> Result<Self, AppError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "lead" => Ok(Self::Lead),
            "active" => Ok(Self::Active),
            "inactive" => Ok(Self::Inactive),
            _ => Err(AppError::Validation(
                "Status must be one of: lead, active, or inactive.".into(),
            )),
        }
    }

    /// SQL/JSON representation. Kept lowercase so the database check constraint matches.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lead => "lead",
            Self::Active => "active",
            Self::Inactive => "inactive",
        }
    }
}

/// A validated, canonical email address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Email(String);

impl Email {
    /// Validate and canonicalize an address.
    ///
    /// Canonicalization is lower-casing plus trimming. The validator is intentionally stricter
    /// than "contains an @" and looser than full RFC 5322: it rejects whitespace, control
    /// characters, multiple `@`, empty labels, and labels that start/end with `-`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Validation`] with a user-facing message.
    pub fn parse(value: &str) -> Result<Self, AppError> {
        let value = value.trim();
        if value.is_empty() {
            return Err(AppError::Validation("Email is required.".into()));
        }

        let canonical = value.to_lowercase();
        if canonical.chars().count() > 254 {
            return Err(AppError::Validation(
                "Email must be 254 characters or fewer.".into(),
            ));
        }
        if !is_valid_email(&canonical) {
            return Err(AppError::Validation(
                "Enter a valid email address, for example name@company.com.".into(),
            ));
        }

        Ok(Self(canonical))
    }

    /// Borrow the canonical address.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The public customer representation returned by the API.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Customer {
    /// Database identifier; also used in URLs and audit events.
    pub id: i64,
    /// Given name, trimmed at write time.
    pub first_name: String,
    /// Family name, trimmed at write time.
    pub last_name: String,
    /// Canonical lower-case address.
    pub email: String,
    /// Optional phone number; `None` means absent, not an empty string.
    pub phone: Option<String>,
    /// Optional company/organization.
    pub company: Option<String>,
    /// Lifecycle state.
    pub status: CustomerStatus,
    /// Free-form notes, capped at 4,000 characters on write.
    pub notes: Option<String>,
    /// Creation timestamp in UTC.
    pub created_at: DateTime<Utc>,
    /// Last mutation timestamp in UTC.
    pub updated_at: DateTime<Utc>,
    /// Incremented on every successful update; useful for optimistic concurrency.
    pub version: i64,
    /// Set when the record is in the trash; `null` for active records.
    pub deleted_at: Option<DateTime<Utc>>,
}

/// Incoming create/replace payload. Validation turns this into a [`NewCustomer`].
#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CustomerInput {
    /// Required given name (1–100 characters after trimming).
    pub first_name: String,
    /// Required family name (1–100 characters after trimming).
    pub last_name: String,
    /// Required address; canonicalized during validation.
    pub email: String,
    /// Optional phone (maximum 40 characters).
    pub phone: Option<String>,
    /// Optional company (maximum 160 characters).
    pub company: Option<String>,
    /// Lifecycle status; omitted or empty defaults to `lead`.
    #[serde(default = "default_status")]
    pub status: String,
    /// Optional notes (maximum 4,000 characters).
    pub notes: Option<String>,
}

/// Serde default for a missing status.
fn default_status() -> String {
    "lead".into()
}

/// Partial update payload. Absent fields are unchanged; nullable fields can be explicitly
/// cleared by sending `null`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CustomerPatch {
    /// `None` = absent, `Some(None)` = explicit null (rejected), `Some(Some)` = replacement.
    #[serde(default, deserialize_with = "deserialize_some")]
    pub first_name: Option<Option<String>>,
    /// `None` = absent, `Some(None)` = explicit null (rejected), `Some(Some)` = replacement.
    #[serde(default, deserialize_with = "deserialize_some")]
    pub last_name: Option<Option<String>>,
    /// `None` = absent, `Some(None)` = explicit null (rejected), `Some(Some)` = replacement.
    #[serde(default, deserialize_with = "deserialize_some")]
    pub email: Option<Option<String>>,
    /// `Some(None)` clears the phone.
    #[serde(default, deserialize_with = "deserialize_some")]
    pub phone: Option<Option<String>>,
    /// `Some(None)` clears the company.
    #[serde(default, deserialize_with = "deserialize_some")]
    pub company: Option<Option<String>>,
    /// `None` = absent, `Some(None)` = explicit null (rejected), `Some(Some)` = replacement.
    #[serde(default, deserialize_with = "deserialize_some")]
    pub status: Option<Option<String>>,
    /// `Some(None)` clears notes.
    #[serde(default, deserialize_with = "deserialize_some")]
    pub notes: Option<Option<String>>,
}

/// Distinguish an absent field from an explicit JSON `null`.
///
/// Serde normally collapses both into `None`. Wrapping the deserialized value in `Some` lets the
/// merge step reject explicit nulls for required fields while still allowing nullable fields to
/// be cleared.
fn deserialize_some<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Fully validated customer data ready for persistence.
#[derive(Debug, Clone)]
pub struct NewCustomer {
    /// Canonical given name.
    pub first_name: String,
    /// Canonical family name.
    pub last_name: String,
    /// Strongly typed, canonical address.
    pub email: Email,
    /// Canonical optional phone.
    pub phone: Option<String>,
    /// Canonical optional company.
    pub company: Option<String>,
    /// Parsed lifecycle status.
    pub status: CustomerStatus,
    /// Canonical optional notes.
    pub notes: Option<String>,
}

impl NewCustomer {
    /// Lower-cased, space-separated search corpus. Computing it in Rust gives us Unicode
    /// case folding that SQLite's ASCII-only `lower()`/`LIKE` cannot provide.
    ///
    /// The FTS5 trigram index covers normal searches; `search_text` is the fallback for terms
    /// shorter than three characters. Keeping both in sync is the repository's responsibility.
    pub fn search_text(&self) -> String {
        [
            self.first_name.as_str(),
            self.last_name.as_str(),
            self.email.as_str(),
            self.company.as_deref().unwrap_or(""),
            self.phone.as_deref().unwrap_or(""),
        ]
        .join(" ")
        .to_lowercase()
    }
}

impl CustomerPatch {
    /// Merge a partial update onto the current record so the normal full validation rules apply.
    ///
    /// Required fields keep the existing value when absent and reject explicit `null`. Optional
    /// fields can be cleared with `null`. The returned input still needs [`CustomerInput::validate`].
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Validation`] when a required field is explicitly null.
    pub fn merge(self, existing: &Customer) -> Result<CustomerInput, AppError> {
        Ok(CustomerInput {
            first_name: required_override(self.first_name, &existing.first_name, "First name")?,
            last_name: required_override(self.last_name, &existing.last_name, "Last name")?,
            email: required_override(self.email, &existing.email, "Email")?,
            phone: optional_override(self.phone, existing.phone.as_ref()),
            company: optional_override(self.company, existing.company.as_ref()),
            status: required_override(self.status, existing.status.as_str(), "Status")?,
            notes: optional_override(self.notes, existing.notes.as_ref()),
        })
    }

    /// True when no field was mentioned; the handler uses this to reject empty `PATCH` bodies.
    pub fn is_empty(&self) -> bool {
        self.first_name.is_none()
            && self.last_name.is_none()
            && self.email.is_none()
            && self.phone.is_none()
            && self.company.is_none()
            && self.status.is_none()
            && self.notes.is_none()
    }
}

/// Resolve a required patch field: absent keeps the old value, `null` is an error.
fn required_override(
    value: Option<Option<String>>,
    existing: &str,
    label: &str,
) -> Result<String, AppError> {
    match value {
        None => Ok(existing.to_owned()),
        Some(None) => Err(AppError::Validation(format!("{label} cannot be null."))),
        Some(Some(value)) => Ok(value),
    }
}

/// Resolve an optional patch field: absent keeps the old value, `null` clears it.
fn optional_override(value: Option<Option<String>>, existing: Option<&String>) -> Option<String> {
    match value {
        None => existing.cloned(),
        Some(value) => value,
    }
}

impl CustomerInput {
    /// Validate and canonicalize a create/replace payload.
    ///
    /// This is the single source of truth for write rules; the frontend mirrors the important
    /// ones for fast feedback but the server remains authoritative.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Validation`] for missing/oversized fields or an invalid email/status.
    pub fn validate(self) -> Result<NewCustomer, AppError> {
        let status = if self.status.trim().is_empty() {
            CustomerStatus::Lead
        } else {
            CustomerStatus::parse(&self.status)?
        };

        Ok(NewCustomer {
            first_name: required_text("First name", self.first_name, 100)?,
            last_name: required_text("Last name", self.last_name, 100)?,
            email: Email::parse(&self.email)?,
            phone: optional_text("Phone", self.phone, 40)?,
            company: optional_text("Company", self.company, 160)?,
            status,
            notes: optional_text("Notes", self.notes, 4_000)?,
        })
    }
}

/// Raw `GET /customers` query parameters.
///
/// Serde fills defaults before [`ListParams::validate`] turns this into a [`CustomerFilter`].
/// Keeping the wire type separate makes query validation easy to unit-test.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    /// Case-insensitive substring search across name, email, company, and phone.
    q: Option<String>,
    /// Filter by status: `all`, `lead`, `active`, or `inactive`.
    status: Option<String>,
    /// Maximum number of records to return (1-200).
    #[serde(default = "default_limit")]
    limit: i64,
    /// Number of records to skip. Ignored when `cursor` is supplied.
    #[serde(default)]
    offset: i64,
    /// Opaque cursor from the previous response's `nextCursor`.
    cursor: Option<String>,
    /// Sort field, optionally prefixed with `-` for descending.
    sort: Option<String>,
    /// `true` returns only trashed records.
    deleted: Option<bool>,
}

/// Serde default for a missing `limit`.
fn default_limit() -> i64 {
    i64::from(DEFAULT_LIMIT)
}

/// Columns a caller may sort by. This allowlist is the SQL-injection boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortColumn {
    /// Creation time (default, descending).
    CreatedAt,
    /// Last update time.
    UpdatedAt,
    /// Family name.
    LastName,
    /// Given name.
    FirstName,
    /// Email address.
    Email,
    /// Company name.
    Company,
    /// Lifecycle status.
    Status,
}

impl SortColumn {
    /// Trusted SQL column name. Never interpolate caller input directly.
    pub fn as_sql(self) -> &'static str {
        match self {
            Self::CreatedAt => "created_at",
            Self::UpdatedAt => "updated_at",
            Self::LastName => "last_name",
            Self::FirstName => "first_name",
            Self::Email => "email",
            Self::Company => "company",
            Self::Status => "status",
        }
    }
}

/// Validated sort order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    /// Allowlisted column.
    pub column: SortColumn,
    /// `true` for `DESC`, `false` for `ASC`.
    pub descending: bool,
}

impl Default for Sort {
    /// Default is newest first, matching the UI and the cursor format.
    fn default() -> Self {
        Self {
            column: SortColumn::CreatedAt,
            descending: true,
        }
    }
}

impl Sort {
    /// Parse the `sort` query value.
    ///
    /// Accepts snake_case and camelCase aliases; a leading `-` means descending.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Validation`] for an unknown column.
    fn parse(value: &str) -> Result<Self, AppError> {
        let (descending, name) = match value.strip_prefix('-') {
            Some(name) => (true, name),
            None => (false, value),
        };
        let column = match name {
            "created_at" | "createdAt" => SortColumn::CreatedAt,
            "updated_at" | "updatedAt" => SortColumn::UpdatedAt,
            "last_name" | "lastName" => SortColumn::LastName,
            "first_name" | "firstName" => SortColumn::FirstName,
            "email" => SortColumn::Email,
            "company" => SortColumn::Company,
            "status" => SortColumn::Status,
            other => {
                return Err(AppError::Validation(format!(
                    "sort must be one of created_at, updated_at, last_name, first_name, email, company, or status; got '{other}'."
                )));
            }
        };
        Ok(Self { column, descending })
    }

    /// Build the trusted `ORDER BY` fragment, including `id` as a deterministic tiebreaker.
    ///
    /// The tiebreaker is what makes keyset pagination stable when timestamps collide.
    pub fn order_sql(&self) -> String {
        let direction = if self.descending { "DESC" } else { "ASC" };
        format!("{} {direction}, id {direction}", self.column.as_sql())
    }
}

/// Keyset position for the default `-created_at` sort.
///
/// The cursor is opaque to clients: URL-safe base64 of `<RFC 3339>|<id>`. It is not signed, so a
/// caller can forge a position, but it can only select an existing row boundary; all values are
/// bound as SQL parameters and the sort column is fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    /// Creation timestamp of the last row on the previous page.
    pub created_at: DateTime<Utc>,
    /// Tiebreaker id of the last row on the previous page.
    pub id: i64,
}

impl Cursor {
    /// Encode to the opaque URL-safe string returned as `nextCursor`.
    pub fn encode(self) -> String {
        URL_SAFE_NO_PAD.encode(format!("{}|{}", self.created_at.to_rfc3339(), self.id))
    }

    /// Encode with the filter scope so the cursor cannot be replayed against another view.
    pub fn encode_scoped(self, scope: u64) -> String {
        URL_SAFE_NO_PAD.encode(format!(
            "{}|{}|{}",
            self.created_at.to_rfc3339(),
            self.id,
            scope
        ))
    }

    /// Decode and validate a cursor supplied by a client.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Validation`] for invalid base64/UTF-8, missing separators, a malformed
    /// timestamp, or a non-numeric id. Messages are intentionally generic.
    pub fn decode(value: &str) -> Result<Self, AppError> {
        let decoded = URL_SAFE_NO_PAD
            .decode(value)
            .map_err(|_| invalid_cursor())?;
        let decoded = String::from_utf8(decoded).map_err(|_| invalid_cursor())?;
        let (created_at, id) = decoded.split_once('|').ok_or_else(invalid_cursor)?;
        let created_at = DateTime::parse_from_rfc3339(created_at)
            .map_err(|_| invalid_cursor())?
            .with_timezone(&Utc);
        let id = id.parse().map_err(|_| invalid_cursor())?;
        Ok(Self { created_at, id })
    }

    /// Decode a scoped cursor and reject one issued for different filters or sorting.
    ///
    /// A cursor pasted into a different search/status/trash view would otherwise page through a
    /// result set it was never computed for, silently skipping or duplicating rows.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Validation`] when the cursor is malformed or its scope differs.
    pub fn decode_scoped(value: &str, scope: u64) -> Result<Self, AppError> {
        let decoded = URL_SAFE_NO_PAD
            .decode(value)
            .map_err(|_| invalid_cursor())?;
        let decoded = String::from_utf8(decoded).map_err(|_| invalid_cursor())?;
        let mut parts = decoded.split('|');
        let created_at = parts.next().ok_or_else(invalid_cursor)?;
        let id = parts.next().ok_or_else(invalid_cursor)?;
        let encoded_scope = parts.next().ok_or_else(invalid_cursor)?;
        if parts.next().is_some() {
            return Err(invalid_cursor());
        }
        let encoded_scope: u64 = encoded_scope.parse().map_err(|_| invalid_cursor())?;
        if encoded_scope != scope {
            return Err(AppError::Validation(
                "cursor does not belong to the current search, status, or sort.".into(),
            ));
        }
        let created_at = DateTime::parse_from_rfc3339(created_at)
            .map_err(|_| invalid_cursor())?
            .with_timezone(&Utc);
        let id = id.parse().map_err(|_| invalid_cursor())?;
        Ok(Self { created_at, id })
    }
}

/// Invalid-cursor error shared by both decoders.
fn invalid_cursor() -> AppError {
    AppError::Validation("cursor is invalid.".into())
}

/// FNV-1a hash of the filter fields a cursor is valid for.
///
/// The hash is not a signature: it prevents accidental cross-view reuse, not deliberate forgery.
/// Deliberate forgery is already harmless because every value is bound as a SQL parameter.
pub fn cursor_scope(
    search: Option<&str>,
    status: Option<CustomerStatus>,
    deleted: bool,
    sort: Sort,
) -> u64 {
    let material = format!(
        "{:?}|{:?}|{deleted}|{:?}|{}",
        search, status, sort.column, sort.descending
    );
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in material.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Validated list query used by the repository.
#[derive(Debug, Clone)]
pub struct CustomerFilter {
    /// Trimmed, non-empty search text.
    pub search: Option<String>,
    /// Optional status constraint.
    pub status: Option<CustomerStatus>,
    /// Page size after clamping/validation.
    pub limit: i64,
    /// Offset for non-cursor pagination; forced to zero when a cursor is present.
    pub offset: i64,
    /// Keyset position, only valid with the default sort.
    pub cursor: Option<Cursor>,
    /// Validated sort order.
    pub sort: Sort,
    /// Select trashed rows instead of active rows.
    pub deleted: bool,
}

impl CustomerFilter {
    /// Scope hash used to bind cursors to the filter that produced them.
    pub fn cursor_scope(&self) -> u64 {
        cursor_scope(self.search.as_deref(), self.status, self.deleted, self.sort)
    }

    /// Copy of this filter with the status constraint removed, for facet counts.
    pub fn without_status(&self) -> Self {
        Self {
            status: None,
            ..self.clone()
        }
    }
}

impl ListParams {
    /// Validate raw query parameters and build a repository filter.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Validation`] for an out-of-range limit/offset, an overlong search,
    /// an unknown status/sort, an invalid cursor, or a cursor combined with a non-default sort.
    pub fn validate(self) -> Result<CustomerFilter, AppError> {
        if self.limit < 1 || self.limit > i64::from(MAX_LIMIT) {
            return Err(AppError::Validation(format!(
                "limit must be between 1 and {MAX_LIMIT}."
            )));
        }
        if self.offset < 0 {
            return Err(AppError::Validation(
                "offset must be zero or greater.".into(),
            ));
        }
        if self.offset > MAX_OFFSET {
            return Err(AppError::Validation(format!(
                "offset must be {MAX_OFFSET} or less."
            )));
        }
        if self
            .q
            .as_deref()
            .is_some_and(|query| query.chars().count() > MAX_QUERY_CHARS)
        {
            return Err(AppError::Validation(format!(
                "q must be {MAX_QUERY_CHARS} characters or fewer."
            )));
        }

        let status = self
            .status
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("all"))
            .map(CustomerStatus::parse)
            .transpose()?;

        let sort = self
            .sort
            .as_deref()
            .map(Sort::parse)
            .transpose()?
            .unwrap_or_default();
        if self.cursor.is_some() && sort != Sort::default() {
            return Err(AppError::Validation(
                "cursor pagination is only available with the default sort.".into(),
            ));
        }

        let search = self
            .q
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let deleted = self.deleted.unwrap_or(false);
        let cursor = self
            .cursor
            .as_deref()
            .map(|value| {
                Cursor::decode_scoped(
                    value,
                    cursor_scope(search.as_deref(), status, deleted, sort),
                )
            })
            .transpose()?;

        Ok(CustomerFilter {
            search,
            status,
            limit: self.limit,
            offset: if cursor.is_some() { 0 } else { self.offset },
            cursor,
            sort,
            deleted,
        })
    }
}

/// Query parameters for `GET /customers/stats`.
///
/// Counts deliberately accept only the scope-defining filters; pagination and sorting are
/// meaningless for an aggregate and would mislead generated clients if advertised.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct StatsParams {
    /// Case-insensitive substring search across name, email, company, and phone.
    q: Option<String>,
    /// Filter by status: `all`, `lead`, `active`, or `inactive`.
    status: Option<String>,
    /// `true` counts trashed records instead of active ones.
    deleted: Option<bool>,
}

impl StatsParams {
    /// Validate the scope and build a repository filter.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Validation`] for an overlong search or unknown status.
    pub fn validate(self) -> Result<CustomerFilter, AppError> {
        ListParams {
            q: self.q,
            status: self.status,
            limit: i64::from(DEFAULT_LIMIT),
            offset: 0,
            cursor: None,
            sort: None,
            deleted: self.deleted,
        }
        .validate()
    }
}

/// Page envelope returned by `GET /customers`.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CustomerList {
    /// Rows on this page.
    pub customers: Vec<Customer>,
    /// Total customers matching the filters, independent of pagination.
    pub total: i64,
    /// Effective page size.
    pub limit: i64,
    /// Offset used for this page; zero for cursor pages.
    pub offset: i64,
    /// True when another page exists.
    pub has_more: bool,
    /// Opaque cursor for the next page; null when there is no next page or the sort is custom.
    pub next_cursor: Option<String>,
    /// Status counts for the same search/deleted scope as this page.
    pub status_counts: CustomerStats,
}

/// Export serialization selected by `format=csv|json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// RFC 4180-style CSV with formula-injection protection.
    Csv,
    /// JSON array of full customer objects.
    Json,
}

/// Query parameters for `GET /customers/export`.
///
/// Export reuses the list filters but ignores pagination: the endpoint is for a whole filtered
/// scope (currently capped by the repository).
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ExportParams {
    /// Case-insensitive substring search across name, email, company, and phone.
    q: Option<String>,
    /// Filter by status: `all`, `lead`, `active`, or `inactive`.
    status: Option<String>,
    /// `true` exports only trashed records.
    deleted: Option<bool>,
    /// `csv` or `json`; defaults to `csv`.
    format: Option<String>,
}

impl ExportParams {
    /// Validate the format and reuse the normal list-filter validation.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Validation`] for an unknown format or an invalid filter.
    pub fn validate(self) -> Result<(CustomerFilter, ExportFormat), AppError> {
        let format = match self.format.as_deref().unwrap_or("csv") {
            "csv" => ExportFormat::Csv,
            "json" => ExportFormat::Json,
            other => {
                return Err(AppError::Validation(format!(
                    "format must be csv or json, got '{other}'."
                )));
            }
        };
        let list = ListParams {
            q: self.q,
            status: self.status,
            limit: i64::from(MAX_LIMIT),
            offset: 0,
            cursor: None,
            sort: None,
            deleted: self.deleted,
        };
        Ok((list.validate()?, format))
    }
}

/// Counts for the active search/trash scope.
#[derive(Debug, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CustomerStats {
    /// All rows in scope.
    pub total: i64,
    /// Rows with status `active`.
    pub active: i64,
    /// Rows with status `lead`.
    pub leads: i64,
    /// Rows with status `inactive`.
    pub inactive: i64,
}

/// One operation applied by `POST /customers/bulk`.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum BulkAction {
    /// Soft-delete each id.
    Delete,
    /// Restore each trashed id.
    Restore,
    /// Set `status` on each active id.
    Status,
}

/// Request body for a bulk operation.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BulkRequest {
    /// Operation to apply.
    pub action: BulkAction,
    /// Customer ids; deduplicated and capped at 200 by the handler.
    pub ids: Vec<i64>,
    /// Required when `action` is `status`.
    pub status: Option<String>,
}

/// A group of active customers sharing a normalized phone or full name.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    /// `phone` or `name`.
    pub field: String,
    /// Normalized shared value.
    pub value: String,
    /// Matching active customers, ordered by id.
    pub customers: Vec<Customer>,
}

/// One id that failed during a bulk operation.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BulkFailure {
    /// Customer id.
    pub id: i64,
    /// Human-readable reason.
    pub error: String,
}

/// Per-record bulk result. The endpoint succeeds even when individual ids fail.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BulkResult {
    /// Number of records changed.
    pub updated: i64,
    /// Ids that no longer existed (or were not in the expected trash state).
    pub missing: Vec<i64>,
    /// Ids that failed for another reason.
    pub errors: Vec<BulkFailure>,
}

/// One import row that failed validation or persistence.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportFailure {
    /// Zero-based index in the submitted array.
    pub index: usize,
    /// Human-readable reason.
    pub error: String,
}

/// Per-row import result. Import is intentionally partial-success.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    /// Number of rows created (zero for a dry run).
    pub created: usize,
    /// Rows that passed input validation (created or ready to create).
    pub valid: usize,
    /// Rows that failed.
    pub failed: Vec<ImportFailure>,
    /// True when the request only validated rows and wrote nothing.
    pub dry_run: bool,
}

/// One persisted audit event for a customer.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CustomerEvent {
    /// Event id, increasing within the table.
    pub id: i64,
    /// Customer the event belongs to.
    pub customer_id: i64,
    /// `create`, `replace`, `patch`, `status`, `delete`, `restore`, or `import`.
    pub action: String,
    /// Snapshot before the mutation; absent for creates.
    pub before: Option<Value>,
    /// Snapshot after the mutation; absent for hard deletes (not exposed).
    pub after: Option<Value>,
    /// Correlation id from the request that produced the event, when available.
    pub request_id: Option<String>,
    /// Actor name supplied by the deployment (token name or proxy identity), when known.
    pub actor: Option<String>,
    /// Event timestamp in UTC.
    pub created_at: DateTime<Utc>,
}

/// One page of a customer's audit history.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPage {
    /// Events in this page, newest first.
    pub events: Vec<CustomerEvent>,
    /// Pass as `before` to fetch the next (older) page; `null` when exhausted.
    pub next_before: Option<i64>,
}

/// Default number of events returned by the events feed.
pub const DEFAULT_EVENTS_LIMIT: i64 = 100;

/// Largest events-feed page a caller may request.
pub const MAX_EVENTS_LIMIT: i64 = 500;

/// Query parameters for the audit events feed.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct EventsParams {
    /// Return events with an id greater than this value (incremental sync cursor).
    after: Option<i64>,
    /// Maximum events to return (1-500).
    limit: Option<i64>,
}

/// Validated events-feed request.
#[derive(Debug, Clone, Copy)]
pub struct EventsQuery {
    /// Exclusive lower bound on event id.
    pub after: i64,
    /// Maximum events to return.
    pub limit: i64,
}

impl EventsParams {
    /// Validate the feed cursor and page size.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Validation`] for a negative `after` or an out-of-range limit.
    pub fn validate(self) -> Result<EventsQuery, AppError> {
        let after = self.after.unwrap_or(0);
        if after < 0 {
            return Err(AppError::Validation(
                "after must be zero or greater.".into(),
            ));
        }
        let limit = self.limit.unwrap_or(DEFAULT_EVENTS_LIMIT);
        if !(1..=MAX_EVENTS_LIMIT).contains(&limit) {
            return Err(AppError::Validation(format!(
                "limit must be between 1 and {MAX_EVENTS_LIMIT}."
            )));
        }
        Ok(EventsQuery { after, limit })
    }
}

/// One page of the audit events feed.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventsPage {
    /// Events in ascending id order.
    pub events: Vec<CustomerEvent>,
    /// Pass as `after` to continue; `null` when the caller is caught up.
    pub next_after: Option<i64>,
}

/// Default number of audit events returned by the history endpoint.
pub const DEFAULT_HISTORY_LIMIT: i64 = 50;

/// Largest audit-history page a caller may request.
pub const MAX_HISTORY_LIMIT: i64 = 200;

/// Query parameters for `GET /customers/{id}/history`.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct HistoryParams {
    /// Maximum events to return (1-200).
    #[serde(default = "default_history_limit")]
    limit: i64,
    /// Return events with a lower event id (the `nextBefore` value from the previous page).
    before: Option<i64>,
}

/// Serde default for a missing history limit.
fn default_history_limit() -> i64 {
    DEFAULT_HISTORY_LIMIT
}

/// Validated audit-history page request.
#[derive(Debug, Clone, Copy)]
pub struct HistoryQuery {
    /// Maximum events to return.
    pub limit: i64,
    /// Exclusive upper bound on event id.
    pub before: Option<i64>,
}

impl HistoryParams {
    /// Validate the page size and keyset bound.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Validation`] for an out-of-range limit or a non-positive `before`.
    pub fn validate(self) -> Result<HistoryQuery, AppError> {
        if !(1..=MAX_HISTORY_LIMIT).contains(&self.limit) {
            return Err(AppError::Validation(format!(
                "limit must be between 1 and {MAX_HISTORY_LIMIT}."
            )));
        }
        if self.before.is_some_and(|before| before < 1) {
            return Err(AppError::Validation(
                "before must be a positive event id.".into(),
            ));
        }
        Ok(HistoryQuery {
            limit: self.limit,
            before: self.before,
        })
    }
}

/// Trim and validate required text, counting Unicode code points rather than bytes.
///
/// # Errors
///
/// Returns [`AppError::Validation`] when the trimmed value is empty or exceeds `max_chars`.
pub(crate) fn required_text(
    label: &str,
    value: String,
    max_chars: usize,
) -> Result<String, AppError> {
    let value = value.trim().to_owned();
    if value.is_empty() {
        return Err(AppError::Validation(format!("{label} is required.")));
    }
    if value.chars().count() > max_chars {
        return Err(AppError::Validation(format!(
            "{label} must be {max_chars} characters or fewer."
        )));
    }
    Ok(value)
}

/// Trim optional text, converting empty values to `None`, and enforce a code-point limit.
///
/// # Errors
///
/// Returns [`AppError::Validation`] when the non-empty trimmed value exceeds `max_chars`.
pub(crate) fn optional_text(
    label: &str,
    value: Option<String>,
    max_chars: usize,
) -> Result<Option<String>, AppError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.trim().to_owned();
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > max_chars {
        return Err(AppError::Validation(format!(
            "{label} must be {max_chars} characters or fewer."
        )));
    }
    Ok(Some(value))
}

/// Practical email validation.
///
/// The rules are deliberately explicit and dependency-free: one `@`, a non-empty local part of at
/// most 64 bytes, and a dotted domain whose labels are 1–63 bytes and do not start/end with `-`.
/// Whitespace and control characters are rejected outright.
pub(crate) fn is_valid_email(email: &str) -> bool {
    if email.len() > 254 || email.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }

    let mut parts = email.split('@');
    let Some(local) = parts.next() else {
        return false;
    };
    let Some(domain) = parts.next() else {
        return false;
    };

    let domain_labels = domain.split('.').collect::<Vec<_>>();

    parts.next().is_none()
        && !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
        && domain_labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

#[cfg(test)]
mod tests {
    //! Unit tests for validation, cursors, sorting, patch merging, and export parameters.

    use super::*;

    fn valid_input() -> CustomerInput {
        CustomerInput {
            first_name: " Ada ".into(),
            last_name: "Lovelace".into(),
            email: "Ada@Example.COM".into(),
            phone: Some(" +1 555 0100 ".into()),
            company: Some("   ".into()),
            status: String::new(),
            notes: None,
        }
    }

    fn assert_validation<T: std::fmt::Debug>(result: Result<T, AppError>) {
        match result {
            Err(AppError::Validation(message)) => assert!(!message.is_empty()),
            other => panic!("expected a validation error, got {other:?}"),
        }
    }

    #[test]
    fn validation_trims_text_lowercases_email_and_defaults_status() {
        let input = valid_input().validate().expect("valid customer");

        assert_eq!(input.first_name, "Ada");
        assert_eq!(input.last_name, "Lovelace");
        assert_eq!(input.email.as_str(), "ada@example.com");
        assert_eq!(input.phone.as_deref(), Some("+1 555 0100"));
        assert_eq!(input.company, None);
        assert_eq!(input.notes, None);
        assert_eq!(input.status, CustomerStatus::Lead);
    }

    #[test]
    fn validation_accepts_known_statuses_case_insensitively() {
        for (raw, expected) in [
            ("active", CustomerStatus::Active),
            ("INACTIVE", CustomerStatus::Inactive),
            (" Lead ", CustomerStatus::Lead),
        ] {
            let mut input = valid_input();
            input.status = raw.into();
            assert_eq!(input.validate().expect("valid status").status, expected);
        }
    }

    #[test]
    fn validation_rejects_unknown_status() {
        let mut input = valid_input();
        input.status = "archived".into();
        assert_validation(input.validate());
    }

    #[test]
    fn validation_requires_name_and_email() {
        let mut input = valid_input();
        input.first_name = "   ".into();
        assert_validation(input.validate());

        let mut input = valid_input();
        input.last_name = "".into();
        assert_validation(input.validate());

        let mut input = valid_input();
        input.email = "\t".into();
        assert_validation(input.validate());
    }

    #[test]
    fn validation_rejects_invalid_email_addresses() {
        for email in [
            "name",
            "@example.com",
            "name@",
            "name@example",
            "name@.com",
            "name@example.",
            "na me@example.com",
            "a@b@c.com",
        ] {
            let mut input = valid_input();
            input.email = email.into();
            assert_validation(input.validate());
        }
    }

    #[test]
    fn validation_enforces_length_limits() {
        let mut input = valid_input();
        input.first_name = "x".repeat(101);
        assert_validation(input.validate());

        let mut input = valid_input();
        input.notes = Some("x".repeat(4_001));
        assert_validation(input.validate());
    }

    #[test]
    fn list_params_validate_pagination_and_status() {
        let filter = ListParams {
            q: Some("  ada  ".into()),
            status: Some("ACTIVE".into()),
            limit: 25,
            offset: 10,
            cursor: None,
            sort: None,
            deleted: None,
        }
        .validate()
        .expect("valid filters");

        assert_eq!(filter.search.as_deref(), Some("ada"));
        assert_eq!(filter.status, Some(CustomerStatus::Active));
        assert_eq!(filter.limit, 25);
        assert_eq!(filter.offset, 10);

        for limit in [0, i64::from(MAX_LIMIT) + 1] {
            let params = ListParams {
                q: None,
                status: None,
                limit,
                offset: 0,
                cursor: None,
                sort: None,
                deleted: None,
            };
            assert_validation(params.validate());
        }

        for offset in [-1, MAX_OFFSET + 1] {
            let params = ListParams {
                q: None,
                status: None,
                limit: i64::from(DEFAULT_LIMIT),
                offset,
                cursor: None,
                sort: None,
                deleted: None,
            };
            assert_validation(params.validate());
        }

        let params = ListParams {
            q: None,
            status: Some("bogus".into()),
            limit: i64::from(DEFAULT_LIMIT),
            offset: 0,
            cursor: None,
            sort: None,
            deleted: None,
        };
        assert_validation(params.validate());
    }

    #[test]
    fn unknown_json_fields_are_rejected() {
        let result = serde_json::from_str::<CustomerInput>(
            r#"{"firstName":"Ada","lastName":"Lovelace","email":"ada@example.com","unexpected":true}"#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn email_validation_accepts_common_addresses() {
        for email in [
            "ada@example.com",
            "ada.king+notes@sub.example.co.uk",
            "a@b.co",
        ] {
            assert!(is_valid_email(email), "{email} should be valid");
        }
    }

    #[test]
    fn cursors_round_trip_and_reject_tampering() {
        let cursor = Cursor {
            created_at: "2026-11-01T10:00:00Z".parse().unwrap(),
            id: 42,
        };
        assert_eq!(Cursor::decode(&cursor.encode()).unwrap(), cursor);

        for value in [
            "",
            "not-base64!",
            "bm8tcGlwZQ",
            "MjAyNi0xMS0wMXxub3QtYW4taWQ",
        ] {
            assert!(Cursor::decode(value).is_err(), "{value}");
        }
    }

    #[test]
    fn scoped_cursors_reject_a_different_view() {
        let scope = cursor_scope(
            Some("ada"),
            Some(CustomerStatus::Active),
            false,
            Sort::default(),
        );
        let other = cursor_scope(
            Some("grace"),
            Some(CustomerStatus::Active),
            false,
            Sort::default(),
        );
        let encoder = Cursor {
            created_at: Utc::now(),
            id: 1,
        };
        let encoded = encoder.encode_scoped(scope);
        assert_eq!(Cursor::decode_scoped(&encoded, scope).unwrap(), encoder);
        assert!(Cursor::decode_scoped(&encoded, other).is_err());
    }

    #[test]
    fn history_params_validate_limits_and_before() {
        let query = HistoryParams {
            limit: 25,
            before: Some(10),
        }
        .validate()
        .unwrap();
        assert_eq!(query.limit, 25);
        assert_eq!(query.before, Some(10));

        for (limit, before) in [(0, None), (MAX_HISTORY_LIMIT + 1, None), (10, Some(0))] {
            let params = HistoryParams { limit, before };
            assert_validation(params.validate());
        }
    }

    #[test]
    fn sort_parses_aliases_directions_and_rejects_unknown_columns() {
        assert_eq!(
            Sort::parse("-createdAt").unwrap(),
            Sort {
                column: SortColumn::CreatedAt,
                descending: true
            }
        );
        assert_eq!(
            Sort::parse("last_name").unwrap(),
            Sort {
                column: SortColumn::LastName,
                descending: false
            }
        );
        assert!(Sort::parse("password").is_err());
        assert_eq!(Sort::default().order_sql(), "created_at DESC, id DESC");
        assert_eq!(
            Sort {
                column: SortColumn::Email,
                descending: false
            }
            .order_sql(),
            "email ASC, id ASC"
        );
    }

    #[test]
    fn cursor_pagination_requires_the_default_sort() {
        let cursor = Cursor {
            created_at: Utc::now(),
            id: 1,
        }
        .encode_scoped(cursor_scope(None, None, false, Sort::default()));

        let params = ListParams {
            q: None,
            status: None,
            limit: 10,
            offset: 50,
            cursor: Some(cursor),
            sort: None,
            deleted: None,
        };
        let filter = params.validate().unwrap();
        assert_eq!(filter.offset, 0, "cursor pagination ignores offset");

        let params = ListParams {
            q: None,
            status: None,
            limit: 10,
            offset: 0,
            cursor: Some("not-a-cursor".into()),
            sort: None,
            deleted: None,
        };
        assert_validation(params.validate());

        let params = ListParams {
            q: None,
            status: None,
            limit: 10,
            offset: 0,
            cursor: Some(
                Cursor {
                    created_at: Utc::now(),
                    id: 1,
                }
                .encode_scoped(cursor_scope(None, None, false, Sort::default())),
            ),
            sort: Some("last_name".into()),
            deleted: None,
        };
        assert_validation(params.validate());
    }

    #[test]
    fn patch_merge_rejects_null_required_fields_and_detects_empty_patches() {
        let existing = Customer {
            id: 1,
            first_name: "Ada".into(),
            last_name: "Lovelace".into(),
            email: "ada@example.com".into(),
            phone: None,
            company: None,
            status: CustomerStatus::Lead,
            notes: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            version: 1,
            deleted_at: None,
        };
        let empty = CustomerPatch {
            first_name: None,
            last_name: None,
            email: None,
            phone: None,
            company: None,
            status: None,
            notes: None,
        };
        assert!(empty.is_empty());
        assert!(empty.merge(&existing).is_ok());

        let null_required = CustomerPatch {
            first_name: Some(None),
            last_name: None,
            email: None,
            phone: None,
            company: None,
            status: None,
            notes: None,
        };
        assert_validation(null_required.merge(&existing));

        let patch = CustomerPatch {
            first_name: Some(Some("Grace".into())),
            last_name: None,
            email: None,
            phone: Some(None),
            company: None,
            status: None,
            notes: None,
        };
        let merged = patch.merge(&existing).unwrap().validate().unwrap();
        assert_eq!(merged.first_name, "Grace");
        assert_eq!(merged.last_name, "Lovelace");
        assert_eq!(merged.phone, None);
    }

    #[test]
    fn export_params_validate_format_and_scope() {
        let (filter, format) = ExportParams {
            q: Some("ada".into()),
            status: Some("active".into()),
            deleted: Some(true),
            format: Some("json".into()),
        }
        .validate()
        .unwrap();
        assert!(matches!(format, ExportFormat::Json));
        assert_eq!(filter.search.as_deref(), Some("ada"));
        assert!(filter.deleted);

        let error = ExportParams {
            q: None,
            status: None,
            deleted: None,
            format: Some("xml".into()),
        }
        .validate();
        assert_validation(error);
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;

        proptest! {
            #[test]
            fn email_canonicalization_preserves_simple_addresses(
                local in "[a-zA-Z0-9]{1,20}",
                domain in "[a-zA-Z]{1,12}\\.[a-z]{2,5}",
            ) {
                let raw = format!("{local}@{domain}");
                let email = Email::parse(&raw).expect("valid address");
                prop_assert_eq!(email.as_str(), raw.to_lowercase());
            }

            #[test]
            fn addresses_with_whitespace_are_rejected(value in ".{0,40}") {
                let candidate = format!("{value} @example.com");
                prop_assert!(!is_valid_email(&candidate));
            }

            #[test]
            fn every_status_round_trips(status in prop::sample::select(CustomerStatus::ALL.to_vec())) {
                prop_assert_eq!(CustomerStatus::parse(status.as_str()).unwrap(), status);
            }
        }
    }
}
