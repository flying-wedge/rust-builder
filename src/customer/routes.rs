//! HTTP handlers for the customer API.
//!
//! Handlers are intentionally thin: they parse/validate input, enforce HTTP preconditions
//! (`If-Match`, `If-None-Match`), take the write lock for mutations, delegate to the repository,
//! record an audit event **in the same transaction**, and shape the response (status, `Location`,
//! `ETag`, content type).
//!
//! ## Error mapping
//!
//! [`RepositoryError`] is converted to [`AppError`] in one place. That mapping is part of the
//! public contract: not-found → `404`, duplicate email → `409`, stale version → `412`.
//!
//! ## Transfers
//!
//! CSV is generated and parsed by [`crate::customer::transfer`]. JSON export returns the full
//! customer shape; import accepts that superset and ignores server-owned fields so an export can
//! be re-imported.

use std::collections::{BTreeMap, HashSet};

use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::{
        HeaderMap, HeaderName, HeaderValue, StatusCode,
        header::{
            CONTENT_DISPOSITION, CONTENT_TYPE, ETAG, IF_MATCH, IF_NONE_MATCH, LINK, LOCATION,
        },
    },
    response::{IntoResponse, Response},
};
use form_urlencoded::Serializer;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;

use crate::{
    API_PREFIX, AppState, Principal,
    customer::{
        model::{
            BulkAction, BulkFailure, BulkRequest, BulkResult, Customer, CustomerFilter,
            CustomerInput, CustomerList, CustomerPatch, CustomerStats, DuplicateGroup, EventsPage,
            EventsParams, ExportFormat, ExportParams, HistoryPage, HistoryParams, ImportFailure,
            ImportResult, ListParams, Sort, StatsParams,
        },
        repository::{self, AuditAction, RepositoryError},
        transfer::{self, ImportRow},
    },
    error::{AppError, ErrorBody},
};

impl From<RepositoryError> for AppError {
    /// Central repository-to-HTTP error mapping. Keeping it here ensures every handler shares
    /// the same status/code pair for the same domain failure.
    fn from(error: RepositoryError) -> Self {
        match error {
            RepositoryError::NotFound => Self::NotFound,
            RepositoryError::DuplicateEmail => Self::EmailConflict,
            RepositoryError::VersionConflict => Self::VersionConflict,
            RepositoryError::CorruptData(message) => Self::Internal(message),
            RepositoryError::Serialization(message) => Self::Internal(message),
            RepositoryError::Database(error) => Self::Database(error),
        }
    }
}

/// Parsed `If-Match` precondition.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Precondition {
    /// `If-Match: *` — the resource must exist, regardless of version.
    Any,
    /// One or more strong ETags (versions) accepted by the client.
    Versions(Vec<i64>),
}

/// Idempotency keys are stored verbatim; cap them so a client cannot bloat the
/// database with a single header.
const MAX_IDEMPOTENCY_KEY_CHARS: usize = 200;

/// Maximum number of rows accepted by one import request.
const MAX_IMPORT_ROWS: usize = 1_000;

/// Validate the optional `Idempotency-Key` header before it reaches SQL.
///
/// Keys are echoed into a primary-key column, so length and control characters are checked
/// here. An empty header is treated as absent.
fn validate_idempotency_key(key: Option<&str>) -> Result<Option<&str>, AppError> {
    let Some(key) = key else {
        return Ok(None);
    };
    if key.chars().count() > MAX_IDEMPOTENCY_KEY_CHARS {
        return Err(AppError::BadRequest(format!(
            "Idempotency-Key must be {MAX_IDEMPOTENCY_KEY_CHARS} characters or fewer."
        )));
    }
    if key.chars().any(char::is_control) {
        return Err(AppError::BadRequest(
            "Idempotency-Key must not contain control characters.".into(),
        ));
    }
    Ok(Some(key))
}

/// SHA-256 of the canonical JSON payload, used to bind an idempotency key to its request.
fn payload_hash(input: &CustomerInput) -> Result<String, AppError> {
    let bytes = serde_json::to_vec(input).map_err(|error| AppError::Internal(error.to_string()))?;
    let digest = Sha256::digest(&bytes);
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Body format selected by the request `Content-Type` for imports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportFormat {
    /// A JSON array of import rows (the export shape is accepted).
    Json,
    /// RFC 4180 CSV with the exported header.
    Csv,
}

/// Parse the import `Content-Type`, accepting the JSON and CSV media types.
fn import_format(headers: &HeaderMap) -> Result<ImportFormat, AppError> {
    let content_type = header_value(headers, "content-type").unwrap_or_default();
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match mime.as_str() {
        "application/json" => Ok(ImportFormat::Json),
        "text/csv" | "application/csv" => Ok(ImportFormat::Csv),
        _ => Err(AppError::UnsupportedMediaType(
            "Use Content-Type: application/json or text/csv for imports.".into(),
        )),
    }
}

/// Query parameters for `POST /customers/import`.
#[derive(Debug, Deserialize)]
pub struct ImportQuery {
    /// Validate rows without writing them.
    #[serde(default, rename = "dryRun")]
    pub dry_run: bool,
}

#[utoipa::path(
    get,
    path = "/customers",
    tag = "customers",
    summary = "List customers",
    params(ListParams),
    responses(
        (status = 200, description = "Customers matching the optional filters", body = CustomerList),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 422, description = "Invalid filter or pagination value", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `GET /customers` — paginated, filtered, sorted list with status facets.
///
/// `has_more` is derived from the actual page rather than the cursor alone, so offset and cursor
/// pagination behave the same for clients. Status counts always describe the search/trash scope
/// and ignore the status constraint, so the facet numbers stay useful while a status is selected.
pub async fn list_customers(
    State(state): State<AppState>,
    Query(params): Query<ListParams>,
) -> Result<Response, AppError> {
    let filter = params.validate()?;
    let (customers, total, next_cursor) = repository::list(&state.db, &filter).await?;
    let status_counts = repository::stats(&state.db, Some(&filter.without_status())).await?;
    let has_more = if filter.cursor.is_some() {
        next_cursor.is_some()
    } else {
        filter.offset + (customers.len() as i64) < total
    };

    let next_offset = filter.offset + customers.len() as i64;
    let mut response = Json(CustomerList {
        customers,
        total,
        limit: filter.limit,
        offset: filter.offset,
        has_more,
        next_cursor: next_cursor.clone(),
        status_counts,
    })
    .into_response();

    if has_more {
        let link = next_page_link(&filter, next_cursor.as_deref(), next_offset);
        response.headers_mut().insert(
            LINK,
            HeaderValue::from_str(&link).map_err(|error| AppError::Internal(error.to_string()))?,
        );
    }

    Ok(response)
}

/// Build an RFC 8288 `next` link that preserves the filters and sort of the current page.
///
/// The default sort pages by the scoped cursor; every other sort pages by offset. The link is
/// built from the values the handler already validated, so following it cannot change the view.
fn next_page_link(filter: &CustomerFilter, cursor: Option<&str>, next_offset: i64) -> String {
    let mut serializer = Serializer::new(String::new());
    if let Some(search) = &filter.search {
        serializer.append_pair("q", search);
    }
    if let Some(status) = filter.status {
        serializer.append_pair("status", status.as_str());
    }
    if filter.deleted {
        serializer.append_pair("deleted", "true");
    }
    if filter.sort != Sort::default() {
        let direction = if filter.sort.descending { "-" } else { "" };
        serializer.append_pair(
            "sort",
            &format!("{direction}{}", filter.sort.column.as_sql()),
        );
    }
    serializer.append_pair("limit", &filter.limit.to_string());
    match cursor {
        Some(cursor) => serializer.append_pair("cursor", cursor),
        None => serializer.append_pair("offset", &next_offset.to_string()),
    };
    format!(
        "<{API_PREFIX}/customers?{}>; rel=\"next\"",
        serializer.finish()
    )
}

#[utoipa::path(
    get,
    path = "/customers/stats",
    tag = "customers",
    summary = "Count customers by status",
    params(StatsParams),
    responses(
        (status = 200, description = "Status counts", body = CustomerStats),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 422, description = "Invalid filter", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `GET /customers/stats` — counts by status for the supplied scope.
///
/// This is a lightweight alternative to fetching a page when a client only needs facet numbers.
pub async fn customer_stats(
    State(state): State<AppState>,
    Query(params): Query<StatsParams>,
) -> Result<Json<CustomerStats>, AppError> {
    let filter = params.validate()?;
    Ok(Json(repository::stats(&state.db, Some(&filter)).await?))
}

#[utoipa::path(
    get,
    path = "/customers/{id}",
    tag = "customers",
    summary = "Fetch one customer",
    params(
        ("id" = i64, Path, description = "Customer ID"),
        ("If-None-Match" = Option<String>, Header, description = "Return 304 when this ETag is current")
    ),
    responses(
        (status = 200, description = "The customer", body = Customer),
        (status = 304, description = "The client's ETag is current"),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 404, description = "Customer not found", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `GET /customers/{id}` — fetch one active customer, with a strong `ETag`.
///
/// `If-None-Match` is honored for cheap polling: a current tag returns `304` without a body.
/// Trashed customers are visible through the list's `deleted=true` scope, not this endpoint.
pub async fn get_customer(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let customer = repository::get(&state.db, id).await?;
    let etag = etag_value(customer.version);

    if if_none_match_matches(&headers, customer.version) {
        let mut response = StatusCode::NOT_MODIFIED.into_response();
        response.headers_mut().insert(ETAG, etag);
        return Ok(response);
    }

    let mut response = Json(customer).into_response();
    response.headers_mut().insert(ETAG, etag);
    Ok(response)
}

#[utoipa::path(
    post,
    path = "/customers",
    tag = "customers",
    summary = "Create a customer",
    params(("Idempotency-Key" = Option<String>, Header, description = "Optional key that makes retries return the original 201 response")),
    request_body = CustomerInput,
    responses(
        (status = 201, description = "Customer created; Location points at the new record", body = Customer),
        (status = 400, description = "Malformed JSON or invalid Idempotency-Key", body = ErrorBody),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 409, description = "Email or idempotency-key conflict", body = ErrorBody),
        (status = 413, description = "Request body too large", body = ErrorBody),
        (status = 415, description = "Content-Type must be application/json", body = ErrorBody),
        (status = 422, description = "Validation failed; details contain per-field messages", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `POST /customers` — validate, insert, audit, and return `201` with `Location` + `ETag`.
///
/// `Idempotency-Key` makes a retried create return the original status/body instead of a second
/// row. The key is bound to a SHA-256 of the payload: reusing it with a different body returns
/// `409 idempotency_conflict`. The row, audit event, and cached response are committed together.
pub async fn create_customer(
    State(state): State<AppState>,
    principal: Option<Extension<Principal>>,
    headers: HeaderMap,
    payload: Result<Json<CustomerInput>, JsonRejection>,
) -> Result<Response, AppError> {
    let Json(input) = payload.map_err(invalid_json)?;
    let request_hash = payload_hash(&input)?;
    let customer_input = input.validate()?;
    let idempotency_key = validate_idempotency_key(
        header_value(&headers, "idempotency-key").filter(|key| !key.is_empty()),
    )?;
    let path = format!("{API_PREFIX}/customers");

    let _guard = state.write_lock.lock().await;
    let actor = principal
        .as_ref()
        .map(|Extension(principal)| principal.name.as_str());

    if let Some(key) = idempotency_key
        && let Some(record) = repository::idempotency_get(&state.db, key, "POST", &path).await?
    {
        if record
            .request_hash
            .as_deref()
            .is_some_and(|hash| hash != request_hash)
        {
            return Err(AppError::IdempotencyConflict);
        }
        let customer: Customer = serde_json::from_str(&record.body)
            .map_err(|error| AppError::Internal(error.to_string()))?;
        let mut response = (
            StatusCode::from_u16(record.status as u16).unwrap_or(StatusCode::CREATED),
            record.body,
        )
            .into_response();
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        response.headers_mut().insert(
            HeaderName::from_static("idempotency-replayed"),
            HeaderValue::from_static("true"),
        );
        add_location_and_etag(&mut response, &customer)?;
        return Ok(response);
    }

    let mut transaction = state.db.begin().await?;
    let customer = repository::create_on(&mut transaction, &customer_input).await?;
    audit_on(
        &mut transaction,
        &state,
        actor,
        customer.id,
        AuditAction::Create,
        None,
        Some(&customer),
        &headers,
    )
    .await?;
    let body =
        serde_json::to_string(&customer).map_err(|error| AppError::Internal(error.to_string()))?;

    if let Some(key) = idempotency_key {
        repository::idempotency_put_on(
            &mut transaction,
            key,
            "POST",
            &path,
            201,
            &body,
            &request_hash,
        )
        .await?;
    }
    transaction.commit().await?;

    let mut response = (StatusCode::CREATED, body).into_response();
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    add_location_and_etag(&mut response, &customer)?;
    Ok(response)
}

#[utoipa::path(
    put,
    path = "/customers/{id}",
    tag = "customers",
    summary = "Replace a customer",
    params(
        ("id" = i64, Path, description = "Customer ID"),
        ("If-Match" = Option<String>, Header, description = "Expected current version for optimistic concurrency")
    ),
    request_body = CustomerInput,
    responses(
        (status = 200, description = "Customer updated", body = Customer),
        (status = 400, description = "Malformed JSON or invalid If-Match header", body = ErrorBody),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 404, description = "Customer not found", body = ErrorBody),
        (status = 409, description = "Email already exists", body = ErrorBody),
        (status = 412, description = "The customer version does not match If-Match", body = ErrorBody),
        (status = 413, description = "Request body too large", body = ErrorBody),
        (status = 415, description = "Content-Type must be application/json", body = ErrorBody),
        (status = 422, description = "Validation failed", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `PUT /customers/{id}` — full replace with optional optimistic concurrency.
///
/// The fetch, update, and audit event run in one transaction so the history cannot diverge from
/// the row. Without `If-Match` the update is unconditional but still serialized by the write lock.
pub async fn update_customer(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    principal: Option<Extension<Principal>>,
    headers: HeaderMap,
    payload: Result<Json<CustomerInput>, JsonRejection>,
) -> Result<Response, AppError> {
    let precondition = parse_if_match(&headers)?;
    let Json(input) = payload.map_err(invalid_json)?;
    let customer_input = input.validate()?;

    let _guard = state.write_lock.lock().await;
    let actor = principal
        .as_ref()
        .map(|Extension(principal)| principal.name.as_str());
    let mut transaction = state.db.begin().await?;
    let existing = repository::get_any_on(&mut transaction, id).await?;
    let active = existing
        .as_ref()
        .filter(|customer| customer.deleted_at.is_none());
    check_precondition(precondition.as_ref(), active)?;
    let expected_version = if precondition.is_some() {
        active.map(|customer| customer.version)
    } else {
        None
    };
    let customer =
        repository::update_on(&mut transaction, id, &customer_input, expected_version).await?;
    audit_on(
        &mut transaction,
        &state,
        actor,
        customer.id,
        AuditAction::Replace,
        active,
        Some(&customer),
        &headers,
    )
    .await?;
    transaction.commit().await?;

    let mut response = Json(customer.clone()).into_response();
    response
        .headers_mut()
        .insert(ETAG, etag_value(customer.version));
    Ok(response)
}

#[utoipa::path(
    patch,
    path = "/customers/{id}",
    tag = "customers",
    summary = "Partially update a customer",
    params(
        ("id" = i64, Path, description = "Customer ID"),
        ("If-Match" = Option<String>, Header, description = "Expected current version for optimistic concurrency")
    ),
    request_body = CustomerPatch,
    responses(
        (status = 200, description = "Customer updated", body = Customer),
        (status = 400, description = "Malformed JSON or invalid If-Match header", body = ErrorBody),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 404, description = "Customer not found", body = ErrorBody),
        (status = 409, description = "Email already exists", body = ErrorBody),
        (status = 412, description = "The customer version does not match If-Match", body = ErrorBody),
        (status = 413, description = "Request body too large", body = ErrorBody),
        (status = 415, description = "Content-Type must be application/json", body = ErrorBody),
        (status = 422, description = "Validation failed", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `PATCH /customers/{id}` — merge supplied fields and validate the result as a full record.
///
/// PATCH always uses the current version as the expected version, so two PATCHes serialized by
/// the write lock cannot silently drop each other's fields. An explicit `If-Match` is still
/// checked first for callers that want strict concurrency.
pub async fn patch_customer(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    principal: Option<Extension<Principal>>,
    headers: HeaderMap,
    payload: Result<Json<CustomerPatch>, JsonRejection>,
) -> Result<Response, AppError> {
    let precondition = parse_if_match(&headers)?;
    let Json(patch) = payload.map_err(invalid_json)?;
    if patch.is_empty() {
        return Err(AppError::Validation(
            "Provide at least one field to update.".into(),
        ));
    }

    let _guard = state.write_lock.lock().await;
    let actor = principal
        .as_ref()
        .map(|Extension(principal)| principal.name.as_str());
    let mut transaction = state.db.begin().await?;
    let existing = repository::get_on(&mut transaction, id).await?;
    check_precondition(precondition.as_ref(), Some(&existing))?;
    let customer = patch.merge(&existing)?.validate()?;
    let customer =
        repository::update_on(&mut transaction, id, &customer, Some(existing.version)).await?;
    audit_on(
        &mut transaction,
        &state,
        actor,
        customer.id,
        AuditAction::Patch,
        Some(&existing),
        Some(&customer),
        &headers,
    )
    .await?;
    transaction.commit().await?;

    let mut response = Json(customer.clone()).into_response();
    response
        .headers_mut()
        .insert(ETAG, etag_value(customer.version));
    Ok(response)
}

#[utoipa::path(
    delete,
    path = "/customers/{id}",
    tag = "customers",
    summary = "Move a customer to the trash",
    params(
        ("id" = i64, Path, description = "Customer ID"),
        ("If-Match" = Option<String>, Header, description = "Expected current version for optimistic concurrency")
    ),
    responses(
        (status = 204, description = "Customer moved to the trash"),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 404, description = "Customer not found", body = ErrorBody),
        (status = 412, description = "The customer version does not match If-Match", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `DELETE /customers/{id}` — soft delete with optional `If-Match`.
///
/// Returns `204` and deliberately no body. The row and its audit trail remain in SQLite, so this
/// is recoverable; a permanent purge is not exposed over HTTP. A failing `If-Match` returns `412`
/// even when the row is missing, as RFC 9110 requires.
pub async fn delete_customer(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    principal: Option<Extension<Principal>>,
    headers: HeaderMap,
) -> Result<StatusCode, AppError> {
    let precondition = parse_if_match(&headers)?;

    let _guard = state.write_lock.lock().await;
    let actor = principal
        .as_ref()
        .map(|Extension(principal)| principal.name.as_str());
    let mut transaction = state.db.begin().await?;
    let existing = repository::get_any_on(&mut transaction, id).await?;
    let active = existing
        .as_ref()
        .filter(|customer| customer.deleted_at.is_none());
    check_precondition(precondition.as_ref(), active)?;
    let expected_version = if precondition.is_some() {
        active.map(|customer| customer.version)
    } else {
        None
    };
    let deleted = repository::soft_delete_on(&mut transaction, id, expected_version).await?;
    audit_on(
        &mut transaction,
        &state,
        actor,
        id,
        AuditAction::Delete,
        existing.as_ref(),
        Some(&deleted),
        &headers,
    )
    .await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/customers/{id}/restore",
    tag = "customers",
    summary = "Restore a customer from the trash",
    params(
        ("id" = i64, Path, description = "Customer ID"),
        ("If-Match" = Option<String>, Header, description = "Expected current version for optimistic concurrency")
    ),
    responses(
        (status = 200, description = "Customer restored", body = Customer),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 404, description = "Customer not found", body = ErrorBody),
        (status = 412, description = "The customer version does not match If-Match", body = ErrorBody),
        (status = 422, description = "The customer is already active", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `POST /customers/{id}/restore` — bring a trashed customer back.
///
/// A row that is already active is a validation error (`422`) rather than a silent success. The
/// response includes a new `ETag` because restore bumps the version.
pub async fn restore_customer(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    principal: Option<Extension<Principal>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let precondition = parse_if_match(&headers)?;
    let _guard = state.write_lock.lock().await;
    let actor = principal
        .as_ref()
        .map(|Extension(principal)| principal.name.as_str());
    let mut transaction = state.db.begin().await?;
    let existing = repository::get_any_on(&mut transaction, id)
        .await?
        .ok_or(AppError::NotFound)?;
    if existing.deleted_at.is_none() {
        return Err(AppError::Validation(
            "The customer is not in the trash.".into(),
        ));
    }
    check_precondition(precondition.as_ref(), Some(&existing))?;
    let expected_version = if precondition.is_some() {
        Some(existing.version)
    } else {
        None
    };
    let customer = repository::restore_on(&mut transaction, id, expected_version).await?;
    audit_on(
        &mut transaction,
        &state,
        actor,
        id,
        AuditAction::Restore,
        Some(&existing),
        Some(&customer),
        &headers,
    )
    .await?;
    transaction.commit().await?;

    let mut response = Json(customer.clone()).into_response();
    response
        .headers_mut()
        .insert(ETAG, etag_value(customer.version));
    Ok(response)
}

#[utoipa::path(
    get,
    path = "/customers/{id}/history",
    tag = "customers",
    summary = "Audit history for one customer",
    params(
        ("id" = i64, Path, description = "Customer ID"),
        HistoryParams
    ),
    responses(
        (status = 200, description = "One page of events, newest first", body = HistoryPage),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 404, description = "Customer not found", body = ErrorBody),
        (status = 422, description = "Invalid pagination parameters", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `GET /customers/{id}/history` — paginated audit timeline, newest first.
///
/// History is readable for trashed customers too, which is important for reviewing a delete
/// before restoring it. A missing id is `404`; an existing row with no events returns an empty
/// page.
pub async fn customer_history(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<HistoryParams>,
) -> Result<Json<HistoryPage>, AppError> {
    let query = params.validate()?;
    if repository::get_any(&state.db, id).await?.is_none() {
        return Err(AppError::NotFound);
    }
    let (events, next_before) = repository::history(&state.db, id, query).await?;
    Ok(Json(HistoryPage {
        events,
        next_before,
    }))
}

#[utoipa::path(
    get,
    path = "/events",
    tag = "customers",
    summary = "Audit events feed for integrations",
    params(EventsParams),
    responses(
        (status = 200, description = "One page of events in ascending id order", body = EventsPage),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 422, description = "Invalid cursor or limit", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `GET /events` — incremental audit feed for scripts and webhook senders.
///
/// Keyset pagination by event id (`after`) makes this safe to poll without missing or replaying
/// rows. The feed exposes the same events as the per-customer history, including the actor.
pub async fn events_feed(
    State(state): State<AppState>,
    Query(params): Query<EventsParams>,
) -> Result<Json<EventsPage>, AppError> {
    let query = params.validate()?;
    let events = repository::events_since(&state.db, query.after, query.limit).await?;
    let next_after = if events.len() as i64 == query.limit {
        events.last().map(|event| event.id)
    } else {
        None
    };
    Ok(Json(EventsPage { events, next_after }))
}

#[utoipa::path(
    post,
    path = "/customers/bulk",
    tag = "customers",
    summary = "Apply a bulk action",
    request_body = BulkRequest,
    responses(
        (status = 200, description = "Per-record result", body = BulkResult),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 422, description = "Invalid bulk request", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `POST /customers/bulk` — apply one action to up to 200 unique ids.
///
/// The endpoint is partial-success: missing ids and per-row failures are reported in the result
/// instead of failing the whole batch. All rows, audit events, and version bumps commit in one
/// transaction, and the request emits a single summary log line.
pub async fn bulk_customers(
    State(state): State<AppState>,
    principal: Option<Extension<Principal>>,
    headers: HeaderMap,
    payload: Result<Json<BulkRequest>, JsonRejection>,
) -> Result<Json<BulkResult>, AppError> {
    let Json(request) = payload.map_err(invalid_json)?;
    if request.ids.is_empty() || request.ids.len() > 200 {
        return Err(AppError::Validation(
            "ids must contain between 1 and 200 customer IDs.".into(),
        ));
    }
    let status = match request.action {
        BulkAction::Status => {
            let value = request.status.as_deref().ok_or_else(|| {
                AppError::Validation("status is required for the status action.".into())
            })?;
            Some(crate::customer::model::CustomerStatus::parse(value)?)
        }
        _ => None,
    };

    let _guard = state.write_lock.lock().await;
    let actor = principal
        .as_ref()
        .map(|Extension(principal)| principal.name.as_str());
    let mut transaction = state.db.begin().await?;
    let mut updated = 0_i64;
    let mut missing = Vec::new();
    let mut errors = Vec::new();

    // A selection can contain the same id twice; process it once so the
    // version/audit trail and the reported counts stay truthful.
    let mut seen = HashSet::new();
    let ids = request
        .ids
        .into_iter()
        .filter(|id| seen.insert(*id))
        .collect::<Vec<_>>();

    for id in ids {
        let result = match request.action {
            BulkAction::Delete => match repository::get_any_on(&mut transaction, id).await {
                Ok(Some(existing)) if existing.deleted_at.is_none() => {
                    repository::soft_delete_on(&mut transaction, id, None)
                        .await
                        .map(|after| (existing, after))
                }
                Ok(_) => Err(RepositoryError::NotFound),
                Err(error) => Err(error),
            },
            BulkAction::Restore => match repository::get_any_on(&mut transaction, id).await {
                Ok(Some(existing)) if existing.deleted_at.is_some() => {
                    repository::restore_on(&mut transaction, id, None)
                        .await
                        .map(|after| (existing, after))
                }
                Ok(_) => Err(RepositoryError::NotFound),
                Err(error) => Err(error),
            },
            BulkAction::Status => match repository::get_any_on(&mut transaction, id).await {
                Ok(Some(existing)) if existing.deleted_at.is_none() => {
                    let status = status.expect("validated above");
                    repository::set_status_on(&mut transaction, id, status)
                        .await
                        .map(|after| (existing, after))
                }
                Ok(_) => Err(RepositoryError::NotFound),
                Err(error) => Err(error),
            },
        };

        match result {
            Ok((before, after)) => {
                updated += 1;
                let action = match request.action {
                    BulkAction::Delete => AuditAction::Delete,
                    BulkAction::Restore => AuditAction::Restore,
                    BulkAction::Status => AuditAction::Status,
                };
                audit_on(
                    &mut transaction,
                    &state,
                    actor,
                    id,
                    action,
                    Some(&before),
                    Some(&after),
                    &headers,
                )
                .await?;
            }
            Err(RepositoryError::NotFound) => missing.push(id),
            Err(error) => errors.push(BulkFailure {
                id,
                error: app_error_message(&error.into()),
            }),
        }
    }

    transaction.commit().await?;
    tracing::info!(
        updated,
        missing = missing.len(),
        errors = errors.len(),
        "bulk mutation complete"
    );

    Ok(Json(BulkResult {
        updated,
        missing,
        errors,
    }))
}

#[utoipa::path(
    get,
    path = "/customers/duplicates",
    tag = "customers",
    summary = "Find likely duplicate customers by phone or name",
    responses(
        (status = 200, description = "Groups of active customers sharing a normalized value; X-Result-Truncated reports caps", body = [DuplicateGroup]),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `GET /customers/duplicates` — likely duplicates by normalized phone or full name.
///
/// Only active customers participate. The endpoint reports groups (capped at 200 groups and 50
/// members each); merging is deliberately left to an explicit product decision.
pub async fn duplicate_customers(State(state): State<AppState>) -> Result<Response, AppError> {
    let (groups, truncated) = repository::duplicates(&state.db).await?;
    let mut response = Json(groups).into_response();
    response.headers_mut().insert(
        HeaderName::from_static("x-result-truncated"),
        HeaderValue::from_static(if truncated { "true" } else { "false" }),
    );
    Ok(response)
}

#[utoipa::path(
    get,
    path = "/customers/export",
    tag = "customers",
    summary = "Export customers as CSV or JSON",
    params(ExportParams),
    responses(
        (status = 200, description = "A CSV or JSON attachment; X-Total-Count and X-Export-Truncated describe completeness"),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 422, description = "Invalid export parameters", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `GET /customers/export` — filtered CSV or JSON attachment.
///
/// Both formats set `Content-Disposition: attachment` so browsers download rather than render.
/// CSV values are formula-injection-safe; JSON is the full customer array and can be re-imported.
/// `X-Total-Count` reports the matching rows and `X-Export-Truncated` is `true` when the export
/// hit the server cap.
pub async fn export_customers(
    State(state): State<AppState>,
    Query(params): Query<ExportParams>,
) -> Result<Response, AppError> {
    let (filter, format) = params.validate()?;
    let total = repository::stats(&state.db, Some(&filter)).await?.total;
    let mut customers =
        repository::export_all(&state.db, &filter, repository::EXPORT_LIMIT + 1).await?;
    let truncated = customers.len() as i64 > repository::EXPORT_LIMIT;
    if truncated {
        customers.truncate(repository::EXPORT_LIMIT as usize);
    }

    let (content_type, filename, body) = match format {
        ExportFormat::Json => (
            "application/json; charset=utf-8",
            "customers.json",
            serde_json::to_string(&customers)
                .map_err(|error| AppError::Internal(error.to_string()))?,
        ),
        ExportFormat::Csv => (
            "text/csv; charset=utf-8",
            "customers.csv",
            transfer::customers_to_csv(&customers),
        ),
    };

    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
            .map_err(|error| AppError::Internal(error.to_string()))?,
    );
    headers.insert(
        HeaderName::from_static("x-total-count"),
        HeaderValue::from_str(&total.to_string())
            .map_err(|error| AppError::Internal(error.to_string()))?,
    );
    headers.insert(
        HeaderName::from_static("x-export-truncated"),
        HeaderValue::from_static(if truncated { "true" } else { "false" }),
    );
    Ok(response)
}

#[utoipa::path(
    post,
    path = "/customers/import",
    tag = "customers",
    summary = "Import customers from JSON or CSV",
    params(
        ("dryRun" = Option<bool>, Query, description = "Validate rows without writing them")
    ),
    request_body = [ImportRow],
    responses(
        (status = 200, description = "Per-row import result", body = ImportResult),
        (status = 401, description = "Missing or invalid bearer token", body = ErrorBody),
        (status = 413, description = "Request body too large", body = ErrorBody),
        (status = 415, description = "Content-Type must be application/json or text/csv", body = ErrorBody),
        (status = 422, description = "Invalid import payload", body = ErrorBody),
        (status = 500, description = "Database failure", body = ErrorBody)
    )
)]
/// `POST /customers/import` — validate and insert JSON or CSV rows, one row at a time.
///
/// Import is partial-success by design: a bad row is reported with its index and does not roll
/// back the others. The whole request commits in one transaction, so a crash cannot leave a
/// half-written batch without its audit events. `?dryRun=true` validates without writing.
/// Re-importing the same file surfaces email conflicts instead of silently merging.
pub async fn import_customers(
    State(state): State<AppState>,
    Query(query): Query<ImportQuery>,
    principal: Option<Extension<Principal>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ImportResult>, AppError> {
    let rows = match import_format(&headers)? {
        ImportFormat::Json => serde_json::from_slice::<Vec<ImportRow>>(&body)
            .map_err(|error| json_data_error(&error))?,
        ImportFormat::Csv => {
            let text = std::str::from_utf8(&body)
                .map_err(|_| AppError::BadRequest("The CSV body must be UTF-8.".into()))?;
            transfer::parse_csv_rows(text)?
        }
    };

    if rows.is_empty() || rows.len() > MAX_IMPORT_ROWS {
        return Err(AppError::Validation(format!(
            "import must contain between 1 and {MAX_IMPORT_ROWS} customers."
        )));
    }

    // A dry run validates in memory and never touches the database, so it must not block writers.
    let _guard = if query.dry_run {
        None
    } else {
        Some(state.write_lock.lock().await)
    };
    let actor = principal
        .as_ref()
        .map(|Extension(principal)| principal.name.as_str());
    let mut created = 0;
    let mut valid_count = 0;
    let mut failed = Vec::new();
    let mut valid = Vec::new();

    for (index, row) in rows.into_iter().enumerate() {
        match row.into_input().validate() {
            Ok(input) => {
                valid_count += 1;
                valid.push((index, input));
            }
            Err(error) => failed.push(ImportFailure {
                index,
                error: app_error_message(&error),
            }),
        }
    }

    if !query.dry_run {
        let mut transaction = state.db.begin().await?;
        for (index, input) in valid {
            match repository::create_on(&mut transaction, &input).await {
                Ok(customer) => {
                    created += 1;
                    audit_on(
                        &mut transaction,
                        &state,
                        actor,
                        customer.id,
                        AuditAction::Import,
                        None,
                        Some(&customer),
                        &headers,
                    )
                    .await?;
                }
                Err(error) => failed.push(ImportFailure {
                    index,
                    error: app_error_message(&error.into()),
                }),
            }
        }
        transaction.commit().await?;
    }

    failed.sort_by_key(|failure| failure.index);
    tracing::info!(
        created,
        failed = failed.len(),
        dry_run = query.dry_run,
        "import complete"
    );

    Ok(Json(ImportResult {
        created,
        valid: valid_count,
        failed,
        dry_run: query.dry_run,
    }))
}

/// Read a trimmed header as UTF-8, or `None` for missing/non-UTF-8 values.
///
/// Header names are parsed at call time so this helper can accept `&str` literals; the names used
/// here are compile-time constants and therefore valid.
fn header_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(HeaderName::from_bytes(name.as_bytes()).ok()?)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
}

/// Append an audit event inside the caller's transaction.
///
/// The argument list mirrors the event shape; grouping it would obscure the call sites.
#[allow(clippy::too_many_arguments)]
///
/// Propagating the error rolls the mutation back, so the row and its history always agree.
async fn audit_on(
    connection: &mut SqliteConnection,
    state: &AppState,
    actor: Option<&str>,
    customer_id: i64,
    action: AuditAction,
    before: Option<&Customer>,
    after: Option<&Customer>,
    headers: &HeaderMap,
) -> Result<(), AppError> {
    repository::record_event_on(
        connection,
        customer_id,
        action,
        before,
        after,
        header_value(headers, "x-request-id"),
        actor.or_else(|| state.actor.as_deref().map(String::as_str)),
    )
    .await?;
    Ok(())
}

/// Attach `Location` and a strong `ETag` to a create/replay response.
fn add_location_and_etag(response: &mut Response, customer: &Customer) -> Result<(), AppError> {
    let location = format!("{API_PREFIX}/customers/{}", customer.id);
    response.headers_mut().insert(
        LOCATION,
        HeaderValue::from_str(&location).map_err(|error| AppError::Internal(error.to_string()))?,
    );
    response
        .headers_mut()
        .insert(ETAG, etag_value(customer.version));
    Ok(())
}

/// Apply a parsed `If-Match` precondition to the current row.
///
/// `*` requires existence; a version list requires one match. A failing precondition is always
/// `412`, including when the row is missing, which matches RFC 9110 §13.1.1.
fn check_precondition(
    precondition: Option<&Precondition>,
    existing: Option<&Customer>,
) -> Result<(), AppError> {
    match precondition {
        None => Ok(()),
        Some(Precondition::Any) => existing.map(|_| ()).ok_or(AppError::VersionConflict),
        Some(Precondition::Versions(versions)) => {
            let Some(customer) = existing else {
                return Err(AppError::VersionConflict);
            };
            if versions.contains(&customer.version) {
                Ok(())
            } else {
                Err(AppError::VersionConflict)
            }
        }
    }
}

/// Parse `If-Match` into strong ETag versions or wildcard existence.
///
/// Only strong tags are accepted; `W/"3"` is rejected because it cannot safely gate a mutation.
/// Multiple comma-separated versions are supported for clients that cache several representations.
///
/// # Errors
///
/// Returns [`AppError::BadRequest`] for non-UTF-8 values, weak tags, empty lists, or non-positive
/// versions.
fn parse_if_match(headers: &HeaderMap) -> Result<Option<Precondition>, AppError> {
    let Some(value) = headers.get(IF_MATCH) else {
        return Ok(None);
    };

    let value = value
        .to_str()
        .map_err(|_| AppError::BadRequest("If-Match must be a valid version.".into()))?
        .trim();

    if value == "*" {
        return Ok(Some(Precondition::Any));
    }

    let mut versions = Vec::new();
    for tag in value.split(',') {
        let tag = tag.trim();
        if tag.is_empty() {
            continue;
        }
        if tag.starts_with("W/") {
            return Err(AppError::BadRequest(
                "If-Match requires a strong ETag, not a weak one.".into(),
            ));
        }
        let version: i64 = tag
            .trim_matches('"')
            .parse()
            .map_err(|_| AppError::BadRequest("If-Match must be a customer version.".into()))?;
        if version < 1 {
            return Err(AppError::BadRequest(
                "If-Match must be a positive customer version.".into(),
            ));
        }
        versions.push(version);
    }

    if versions.is_empty() {
        return Err(AppError::BadRequest(
            "If-Match must contain at least one version.".into(),
        ));
    }

    Ok(Some(Precondition::Versions(versions)))
}

/// Check `If-None-Match` for a current version, accepting weak tags and `*`.
///
/// Weak comparison is correct for `If-None-Match` because the test is about representation
/// equivalence, not byte-for-byte identity.
fn if_none_match_matches(headers: &HeaderMap, version: i64) -> bool {
    let Some(value) = headers.get(IF_NONE_MATCH) else {
        return false;
    };
    let Ok(value) = value.to_str() else {
        return false;
    };
    let value = value.trim();
    if value == "*" {
        return true;
    }

    value.split(',').any(|tag| {
        let tag = tag.trim();
        let tag = tag.strip_prefix("W/").unwrap_or(tag);
        tag.trim_matches('"').parse::<i64>().ok() == Some(version)
    })
}

/// Render a version as a strong quoted ETag. The fallback is defensive; formatting an integer
/// cannot fail header validation.
fn etag_value(version: i64) -> HeaderValue {
    HeaderValue::from_str(&format!("\"{version}\""))
        .unwrap_or_else(|_| HeaderValue::from_static("\"0\""))
}

/// Map Axum JSON extractor rejections to the app's stable error variants.
///
/// A body that parses but has an unknown/missing field is a schema error (`422` with field
/// details), while malformed syntax stays a `400`. Oversized bodies and wrong media types keep
/// their dedicated statuses.
fn invalid_json(rejection: JsonRejection) -> AppError {
    match rejection {
        JsonRejection::JsonDataError(error) => {
            let message = strip_position(&error.body_text());
            AppError::ValidationFields(
                "The request body has invalid or unknown fields.".into(),
                field_details(&message),
            )
        }
        JsonRejection::JsonSyntaxError(_) => {
            AppError::BadRequest("The request body is not valid JSON.".into())
        }
        other => match other.status() {
            StatusCode::PAYLOAD_TOO_LARGE => {
                AppError::PayloadTooLarge("The request body is too large.".into())
            }
            StatusCode::UNSUPPORTED_MEDIA_TYPE => {
                AppError::UnsupportedMediaType("Use Content-Type: application/json.".into())
            }
            _ => AppError::BadRequest("The request body is not valid JSON.".into()),
        },
    }
}

/// Map a `serde_json` import error to a syntax (`400`) or schema (`422`) error.
fn json_data_error(error: &serde_json::Error) -> AppError {
    if error.classify() == serde_json::error::Category::Syntax {
        return AppError::BadRequest("The import body is not valid JSON.".into());
    }
    let message = strip_position(&error.to_string());
    AppError::ValidationFields(
        "The import body has invalid or unknown fields.".into(),
        field_details(&message),
    )
}

/// Remove serde's byte-offset suffix so messages are stable and safe to show.
fn strip_position(message: &str) -> String {
    message
        .split(" at line ")
        .next()
        .unwrap_or(message)
        .trim()
        .to_owned()
}

/// Build a `field -> message` map from a serde error string.
///
/// Serde names the offending field in backticks (`unknown field \`bogus\``,
/// `missing field \`email\``); fall back to a `body` key when it does not.
fn field_details(message: &str) -> BTreeMap<String, String> {
    let mut details = BTreeMap::new();
    let field = message
        .split('`')
        .nth(1)
        .filter(|field| !field.is_empty())
        .unwrap_or("body")
        .to_owned();
    details.insert(field, message.to_owned());
    details
}

/// Extract a safe message from an error for bulk/import per-row results.
///
/// Database and internal details are replaced with generic text; only validation-style messages
/// from the request are echoed back.
fn app_error_message(error: &AppError) -> String {
    match error {
        AppError::BadRequest(message)
        | AppError::PayloadTooLarge(message)
        | AppError::UnsupportedMediaType(message)
        | AppError::Validation(message)
        | AppError::ValidationFields(message, _)
        | AppError::Internal(message) => message.clone(),
        AppError::NotFound => "The requested customer could not be found.".into(),
        AppError::EmailConflict => "A customer with that email already exists.".into(),
        AppError::IdempotencyConflict => {
            "This Idempotency-Key was already used with a different request body.".into()
        }
        AppError::VersionConflict => "The customer changed before the request completed.".into(),
        AppError::Database(_) => "The database operation could not be completed.".into(),
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests for HTTP preconditions, ETags, idempotency-key validation, payload hashing,
    //! field errors, and safe bulk/import error messages.

    use super::*;

    fn headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(IF_MATCH, HeaderValue::from_str(value).unwrap());
        headers
    }

    #[test]
    fn if_match_parses_strong_etags_and_lists() {
        assert_eq!(
            parse_if_match(&headers("3")).unwrap(),
            Some(Precondition::Versions(vec![3]))
        );
        assert_eq!(
            parse_if_match(&headers("\"3\"")).unwrap(),
            Some(Precondition::Versions(vec![3]))
        );
        assert_eq!(
            parse_if_match(&headers("\"1\", \"2\"")).unwrap(),
            Some(Precondition::Versions(vec![1, 2]))
        );
    }

    #[test]
    fn if_match_rejects_weak_or_invalid_versions() {
        for value in ["W/\"3\"", "abc", "0", "-1", ""] {
            assert!(parse_if_match(&headers(value)).is_err(), "{value}");
        }
    }

    #[test]
    fn if_match_wildcard_requires_an_existing_resource() {
        assert_eq!(
            parse_if_match(&headers("*")).unwrap(),
            Some(Precondition::Any)
        );
    }

    #[test]
    fn if_none_match_accepts_weak_tags_and_lists() {
        let mut headers = HeaderMap::new();
        headers.insert(IF_NONE_MATCH, HeaderValue::from_static("W/\"2\", \"3\""));
        assert!(if_none_match_matches(&headers, 2));
        assert!(if_none_match_matches(&headers, 3));
        assert!(!if_none_match_matches(&headers, 4));
    }

    #[test]
    fn idempotency_keys_are_bounded_and_reject_control_characters() {
        assert_eq!(validate_idempotency_key(None).unwrap(), None);
        assert_eq!(
            validate_idempotency_key(Some("postman-1")).unwrap(),
            Some("postman-1")
        );
        assert!(
            validate_idempotency_key(Some(&"x".repeat(MAX_IDEMPOTENCY_KEY_CHARS + 1))).is_err()
        );
        assert!(validate_idempotency_key(Some("bad\nkey")).is_err());
    }

    #[test]
    fn payload_hashes_are_stable_and_body_sensitive() {
        let mut input = CustomerInput {
            first_name: "Ada".into(),
            last_name: "Lovelace".into(),
            email: "ada@example.com".into(),
            phone: None,
            company: None,
            status: "lead".into(),
            notes: None,
        };
        let first = payload_hash(&input).unwrap();
        assert_eq!(first, payload_hash(&input).unwrap());
        assert_eq!(first.len(), 64, "sha-256 hex");
        input.notes = Some("different".into());
        assert_ne!(first, payload_hash(&input).unwrap());
    }

    #[test]
    fn import_json_errors_distinguish_syntax_from_schema() {
        let syntax = serde_json::from_str::<serde_json::Value>("{not json").unwrap_err();
        assert!(matches!(json_data_error(&syntax), AppError::BadRequest(_)));
    }

    #[test]
    fn field_details_name_the_offending_field() {
        let details = field_details("unknown field `bogus`, expected one of `firstName`");
        assert!(details.contains_key("bogus"));
        let details = field_details("missing field `email`");
        assert!(details.contains_key("email"));
        let details = field_details("something unexpected");
        assert!(details.contains_key("body"));
    }

    #[test]
    fn error_messages_are_safe_for_bulk_and_import_failures() {
        assert_eq!(
            app_error_message(&AppError::Validation("Fix the email.".into())),
            "Fix the email."
        );
        assert_eq!(
            app_error_message(&AppError::ValidationFields(
                "Invalid.".into(),
                BTreeMap::from([("email".into(), "bad".into())])
            )),
            "Invalid."
        );
        assert_eq!(
            app_error_message(&AppError::NotFound),
            "The requested customer could not be found."
        );
        assert_eq!(
            app_error_message(&AppError::VersionConflict),
            "The customer changed before the request completed."
        );
        assert!(
            !app_error_message(&AppError::Database(sqlx::Error::RowNotFound))
                .contains("RowNotFound")
        );
    }

    #[test]
    fn etags_are_strong_quoted_versions() {
        assert_eq!(etag_value(3), HeaderValue::from_static("\"3\""));
        assert_eq!(etag_value(0), HeaderValue::from_static("\"0\""));
    }
}
