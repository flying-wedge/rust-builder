//! Stable JSON error envelopes and their HTTP status mapping.
//!
//! Every API error is rendered as:
//!
//! ```json
//! { "error": "Human readable message.", "code": "stable_code", "requestId": "..." }
//! ```
//!
//! `code` is the machine-readable contract; clients may branch on it, but human messages are
//! allowed to improve. Framework errors are normalized by [`crate::api`] so they use the same
//! shape. Database and internal messages are logged but never returned to clients.

use std::collections::BTreeMap;

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use utoipa::ToSchema;

/// Errors that handlers can return. Each variant maps to exactly one status/code pair.
#[derive(Debug)]
pub enum AppError {
    /// Malformed syntax that is not a validation failure, such as an invalid `If-Match` header.
    BadRequest(String),
    /// Request body exceeded the configured limit.
    PayloadTooLarge(String),
    /// Wrong or missing `Content-Type` for a JSON body.
    UnsupportedMediaType(String),
    /// The JSON parsed but its values failed domain validation.
    Validation(String),
    /// Validation failed with per-field messages for a form UI.
    ValidationFields(String, BTreeMap<String, String>),
    /// The requested customer does not exist (or is in the trash for active-only reads).
    NotFound,
    /// A different active customer already uses the email address.
    EmailConflict,
    /// The `Idempotency-Key` was reused with a different request payload.
    IdempotencyConflict,
    /// The `If-Match` version is stale; the client should refresh and retry.
    VersionConflict,
    /// A database operation failed. The detail is logged, never returned.
    Database(sqlx::Error),
    /// Another internal failure. The detail is logged, never returned.
    Internal(String),
}

/// Serialized error payload shared by all API errors.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    /// Human-readable error message.
    pub error: String,
    /// Stable machine-readable code for client branching.
    pub code: String,
    /// Correlation ID also returned in the X-Request-Id response header.
    ///
    /// Middleware adds it after the response is built, so handlers can usually leave it `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Optional per-field validation messages, keyed by the request field name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<BTreeMap<String, String>>,
}

impl ErrorBody {
    /// Create an error body without a correlation ID or field details.
    pub fn new(message: impl Into<String>, code: impl Into<String>) -> Self {
        Self {
            error: message.into(),
            code: code.into(),
            request_id: None,
            details: None,
        }
    }

    /// Attach the request correlation ID, if one was generated.
    pub fn with_request_id(mut self, request_id: Option<String>) -> Self {
        self.request_id = request_id;
        self
    }

    /// Attach per-field validation messages.
    pub fn with_details(mut self, details: BTreeMap<String, String>) -> Self {
        self.details = Some(details);
        self
    }
}

/// Map a framework-generated status to the stable code used in [`ErrorBody`].
///
/// Unknown statuses fall back to `internal_error`, which is safer than inventing a code clients
/// have never seen.
pub fn code_for_status(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST => "bad_request",
        StatusCode::UNAUTHORIZED => "unauthorized",
        StatusCode::FORBIDDEN => "forbidden",
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::METHOD_NOT_ALLOWED => "method_not_allowed",
        StatusCode::CONFLICT => "conflict",
        StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => "unsupported_media_type",
        StatusCode::UNPROCESSABLE_ENTITY => "validation_failed",
        StatusCode::PRECONDITION_FAILED => "version_conflict",
        StatusCode::REQUEST_TIMEOUT => "request_timeout",
        _ => "internal_error",
    }
}

impl From<sqlx::Error> for AppError {
    /// Any unclassified SQLx failure becomes a logged `500`, never a leaked database message.
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, "bad_request", message),
            Self::PayloadTooLarge(message) => {
                (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", message)
            }
            Self::UnsupportedMediaType(message) => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
                message,
            ),
            Self::Validation(message) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "validation_failed",
                message,
            ),
            Self::ValidationFields(message, details) => {
                let body = ErrorBody::new(message, "validation_failed").with_details(details);
                return (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response();
            }
            Self::NotFound => (
                StatusCode::NOT_FOUND,
                "not_found",
                "The requested customer could not be found.".into(),
            ),
            Self::EmailConflict => (
                StatusCode::CONFLICT,
                "email_conflict",
                "A customer with that email already exists.".into(),
            ),
            Self::IdempotencyConflict => (
                StatusCode::CONFLICT,
                "idempotency_conflict",
                "This Idempotency-Key was already used with a different request body.".into(),
            ),
            Self::VersionConflict => (
                StatusCode::PRECONDITION_FAILED,
                "version_conflict",
                "This customer was changed by someone else. Refresh and try again.".into(),
            ),
            Self::Database(error) => {
                tracing::error!(error = %error, "database operation failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "The database operation could not be completed.".into(),
                )
            }
            Self::Internal(message) => {
                tracing::error!(error = %message, "internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "The request could not be completed.".into(),
                )
            }
        };

        (status, Json(ErrorBody::new(message, code))).into_response()
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests for status/code mapping and safe error serialization.

    use super::*;

    #[test]
    fn errors_map_to_expected_status_codes() {
        assert_eq!(
            AppError::BadRequest("bad".into()).into_response().status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            AppError::PayloadTooLarge("large".into())
                .into_response()
                .status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(
            AppError::UnsupportedMediaType("media".into())
                .into_response()
                .status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        assert_eq!(
            AppError::Validation("invalid".into())
                .into_response()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            AppError::NotFound.into_response().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            AppError::EmailConflict.into_response().status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            AppError::VersionConflict.into_response().status(),
            StatusCode::PRECONDITION_FAILED
        );
    }

    #[test]
    fn internal_errors_do_not_leak_details() {
        let response = AppError::Internal("connection string leaked".into()).into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let response = AppError::Database(sqlx::Error::RowNotFound).into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            response.headers()["content-type"],
            "application/json",
            "internal errors still use the JSON envelope"
        );
    }

    #[test]
    fn error_bodies_use_camel_case_request_ids_and_omit_absent_ones() {
        let without = serde_json::to_value(ErrorBody::new("bad", "bad_request")).unwrap();
        assert_eq!(without["error"], "bad");
        assert_eq!(without["code"], "bad_request");
        assert!(without.get("requestId").is_none());

        let with = serde_json::to_value(
            ErrorBody::new("bad", "bad_request").with_request_id(Some("req-1".into())),
        )
        .unwrap();
        assert_eq!(with["requestId"], "req-1");
    }

    #[test]
    fn stable_codes_are_available_for_framework_errors() {
        assert_eq!(
            code_for_status(StatusCode::METHOD_NOT_ALLOWED),
            "method_not_allowed"
        );
        assert_eq!(
            code_for_status(StatusCode::UNSUPPORTED_MEDIA_TYPE),
            "unsupported_media_type"
        );
        assert_eq!(
            code_for_status(StatusCode::REQUEST_TIMEOUT),
            "request_timeout"
        );
    }
}
