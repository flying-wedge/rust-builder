//! Import/export wire formats.
//!
//! JSON export deliberately returns the full [`Customer`] shape (ids, timestamps, versions) so it
//! can be archived or diffed. Import therefore accepts a **superset**: the fields
//! `POST /customers` needs plus the server-owned fields an export contains, which are read and
//! ignored. This makes `export → import` a real round trip without weakening the strict
//! `deny_unknown_fields` rule on the create/update payloads.
//!
//! CSV import accepts the header produced by the CSV export (`snake_case`) and is intentionally
//! forgiving about header case and `_`/`-` separators. Values are parsed in-process with a small
//! RFC 4180 reader so the service keeps its dependency-free build.

use serde::Deserialize;
use utoipa::ToSchema;

use super::model::{Customer, CustomerInput};
use crate::error::AppError;

/// One import row.
///
/// Server-owned fields (`id`, timestamps, `version`, `deletedAt`) are accepted for round-tripping
/// an export and are never persisted as supplied.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportRow {
    /// Given name (1–100 characters).
    pub first_name: String,
    /// Family name (1–100 characters).
    pub last_name: String,
    /// Email address; canonicalized during validation.
    pub email: String,
    /// Optional phone (maximum 40 characters).
    #[serde(default)]
    pub phone: Option<String>,
    /// Optional company (maximum 160 characters).
    #[serde(default)]
    pub company: Option<String>,
    /// Lifecycle status; empty or omitted defaults to `lead`.
    #[serde(default)]
    pub status: String,
    /// Optional notes (maximum 4,000 characters).
    #[serde(default)]
    pub notes: Option<String>,
    /// Accepted from a JSON export and ignored.
    #[serde(default)]
    pub id: Option<i64>,
    /// Accepted from a JSON export and ignored.
    #[serde(default)]
    pub created_at: Option<String>,
    /// Accepted from a JSON export and ignored.
    #[serde(default)]
    pub updated_at: Option<String>,
    /// Accepted from a JSON export and ignored.
    #[serde(default)]
    pub version: Option<i64>,
    /// Accepted from a JSON export and ignored.
    #[serde(default)]
    pub deleted_at: Option<String>,
}

impl ImportRow {
    /// Drop server-owned fields and return the payload the domain validates.
    pub fn into_input(self) -> CustomerInput {
        let _ = (
            self.id,
            self.created_at,
            self.updated_at,
            self.version,
            self.deleted_at,
        );
        CustomerInput {
            first_name: self.first_name,
            last_name: self.last_name,
            email: self.email,
            phone: self.phone,
            company: self.company,
            status: self.status,
            notes: self.notes,
        }
    }
}

/// Column header written by [`customers_to_csv`].
pub const CSV_HEADER: &str = "id,first_name,last_name,email,phone,company,status,notes,\
                              created_at,updated_at,version,deleted_at";

/// Render customers as CSV with a stable header and RFC 4180 quoting.
///
/// Timestamps are RFC 3339 so the output is unambiguous and round-trippable by scripts. The
/// header names are snake_case to match the database and the CSV importer.
pub fn customers_to_csv(customers: &[Customer]) -> String {
    let mut output = String::with_capacity(CSV_HEADER.len() + 1 + customers.len() * 160);
    output.push_str(CSV_HEADER);
    output.push('\n');
    for customer in customers {
        let fields = [
            customer.id.to_string(),
            customer.first_name.clone(),
            customer.last_name.clone(),
            customer.email.clone(),
            customer.phone.clone().unwrap_or_default(),
            customer.company.clone().unwrap_or_default(),
            customer.status.as_str().to_owned(),
            customer.notes.clone().unwrap_or_default(),
            customer.created_at.to_rfc3339(),
            customer.updated_at.to_rfc3339(),
            customer.version.to_string(),
            customer
                .deleted_at
                .map(|value| value.to_rfc3339())
                .unwrap_or_default(),
        ];
        output.push_str(
            &fields
                .iter()
                .map(|field| csv_escape(field))
                .collect::<Vec<_>>()
                .join(","),
        );
        output.push('\n');
    }
    output
}

/// Quote a CSV field and neutralise spreadsheet formula injection.
///
/// The apostrophe prefix is visible in the cell but prevents Excel/Sheets from evaluating a
/// customer-controlled value. Quoting/escaping then follows RFC 4180.
pub fn csv_escape(value: &str) -> String {
    // Spreadsheet formula injection: a value starting with =, +, -, @, tab, or
    // carriage return can be interpreted as a formula by Excel/Sheets. Prefix
    // it with an apostrophe so exported customer notes are inert.
    let dangerous = value.starts_with(['=', '+', '-', '@', '\t', '\r', '\n']);
    let value = if dangerous {
        format!("'{value}")
    } else {
        value.to_owned()
    };

    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value
    }
}

/// Parse a customer CSV document into import rows.
///
/// The header must contain `first_name`, `last_name`, and `email`; other known columns are
/// optional and unknown columns are ignored so a spreadsheet export with extra columns still
/// imports. Values are trimmed; empty strings become absent optional fields.
///
/// # Errors
///
/// Returns [`AppError::Validation`] when the document is empty, the header is missing required
/// columns, a quoted field is unterminated, or a row has more fields than the header.
pub fn parse_csv_rows(text: &str) -> Result<Vec<ImportRow>, AppError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut records = parse_csv(text)?;
    if records.is_empty() {
        return Err(AppError::Validation("The CSV file is empty.".into()));
    }

    let header = records
        .remove(0)
        .iter()
        .map(|name| normalize_header(name))
        .collect::<Vec<_>>();
    for required in ["firstname", "lastname", "email"] {
        if !header.iter().any(|name| name == required) {
            return Err(AppError::Validation(format!(
                "The CSV header must include first_name, last_name, and email; missing '{required}'."
            )));
        }
    }

    let mut rows = Vec::with_capacity(records.len());
    for (index, record) in records.into_iter().enumerate() {
        if record.len() > header.len() {
            return Err(AppError::Validation(format!(
                "CSV row {} has more fields than the header.",
                index + 2
            )));
        }
        let value = |name: &str| -> Option<String> {
            header
                .iter()
                .position(|candidate| candidate == name)
                .and_then(|position| record.get(position))
                .map(|value| strip_export_guard(value.trim()).to_owned())
                .filter(|value| !value.is_empty())
        };

        rows.push(ImportRow {
            first_name: value("firstname").unwrap_or_default(),
            last_name: value("lastname").unwrap_or_default(),
            email: value("email").unwrap_or_default(),
            phone: value("phone"),
            company: value("company"),
            status: value("status").unwrap_or_default(),
            notes: value("notes"),
            id: value("id").and_then(|value| value.parse().ok()),
            created_at: value("createdat"),
            updated_at: value("updatedat"),
            version: value("version").and_then(|value| value.parse().ok()),
            deleted_at: value("deletedat"),
        });
    }
    Ok(rows)
}

/// Remove the spreadsheet-injection guard that [`csv_escape`] adds.
///
/// A value exported as `'=cmd` (or `'+1 555…`, `'-5`, `'@handle`) imports as the original
/// `=cmd`, `+1 555…`, `-5`, or `@handle`. Only an apostrophe immediately followed by one of the
/// guarded characters is removed, so an ordinary value such as `'quoted` is preserved.
fn strip_export_guard(value: &str) -> &str {
    let mut characters = value.char_indices();
    if matches!(characters.next(), Some((_, '\'')))
        && let Some((_, next)) = characters.next()
        && matches!(next, '=' | '+' | '-' | '@' | '\t' | '\r' | '\n')
    {
        return &value[1..];
    }
    value
}

/// Lower-case a header and remove separators so `firstName`, `first_name`, and `first-name` match.
fn normalize_header(name: &str) -> String {
    name.trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|character| *character != '_' && *character != '-' && !character.is_whitespace())
        .collect()
}

/// Split an RFC 4180 document into records, supporting quoted fields and embedded newlines.
fn parse_csv(text: &str) -> Result<Vec<Vec<String>>, AppError> {
    let mut records = Vec::new();
    let mut record = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut started = false;
    let mut characters = text.chars().peekable();

    while let Some(character) = characters.next() {
        if in_quotes {
            match character {
                '"' if characters.peek() == Some(&'"') => {
                    characters.next();
                    field.push('"');
                }
                '"' => in_quotes = false,
                other => field.push(other),
            }
            continue;
        }

        match character {
            '"' if field.is_empty() => {
                in_quotes = true;
                started = true;
            }
            ',' => {
                record.push(std::mem::take(&mut field));
                started = true;
            }
            '\r' => {
                if characters.peek() == Some(&'\n') {
                    characters.next();
                }
                record.push(std::mem::take(&mut field));
                records.push(std::mem::take(&mut record));
                started = false;
            }
            '\n' => {
                record.push(std::mem::take(&mut field));
                records.push(std::mem::take(&mut record));
                started = false;
            }
            other => {
                field.push(other);
                started = true;
            }
        }
    }

    if in_quotes {
        return Err(AppError::Validation(
            "The CSV file has an unterminated quoted field.".into(),
        ));
    }
    if started || !field.is_empty() || !record.is_empty() {
        record.push(field);
        records.push(record);
    }
    records.retain(|record| !(record.len() == 1 && record[0].trim().is_empty()));
    Ok(records)
}

#[cfg(test)]
mod tests {
    //! CSV rendering/parsing and the import/export round-trip rules.

    use chrono::Utc;

    use super::*;
    use crate::customer::model::CustomerStatus;

    fn customer() -> Customer {
        Customer {
            id: 7,
            first_name: "Ada".into(),
            last_name: "Lovelace".into(),
            email: "ada@example.com".into(),
            phone: Some("+1 555 0100".into()),
            company: Some("Analytical Engines, Ltd".into()),
            status: CustomerStatus::Active,
            notes: Some("=HYPERLINK(\"http://evil\")".into()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            version: 3,
            deleted_at: None,
        }
    }

    #[test]
    fn csv_export_round_trips_through_the_importer() {
        let csv = customers_to_csv(&[customer()]);
        let rows = parse_csv_rows(&csv).expect("csv parses");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].first_name, "Ada");
        assert_eq!(rows[0].last_name, "Lovelace");
        assert_eq!(rows[0].email, "ada@example.com");
        assert_eq!(rows[0].company.as_deref(), Some("Analytical Engines, Ltd"));
        // The spreadsheet guard is removed on import, so the round trip is exact.
        assert_eq!(
            rows[0].notes.as_deref(),
            Some("=HYPERLINK(\"http://evil\")")
        );
        assert_eq!(rows[0].phone.as_deref(), Some("+1 555 0100"));
        assert_eq!(rows[0].id, Some(7));
    }

    #[test]
    fn csv_parser_handles_quotes_newlines_and_bom() {
        let csv = "\u{feff}first_name,last_name,email,notes\r\n\"Ada\",\"Love, lace\",ada@example.com,\"line1\nline2\"\r\n";
        let rows = parse_csv_rows(csv).expect("csv parses");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].last_name, "Love, lace");
        assert_eq!(rows[0].notes.as_deref(), Some("line1\nline2"));
    }

    #[test]
    fn csv_parser_requires_the_mandatory_headers() {
        let error = parse_csv_rows("first_name,email\nAda,ada@example.com\n").unwrap_err();
        assert!(matches!(error, AppError::Validation(_)));

        let error = parse_csv_rows("first_name,last_name,email\n\"Ada\n").unwrap_err();
        assert!(matches!(error, AppError::Validation(_)));
    }

    #[test]
    fn csv_import_strips_only_the_export_guard() {
        let rows = parse_csv_rows(
            "first_name,last_name,email,phone,notes\nA,B,a@b.co,+1 555 0100,'=cmd\n",
        )
        .expect("csv parses");
        assert_eq!(rows[0].phone.as_deref(), Some("+1 555 0100"));
        assert_eq!(rows[0].notes.as_deref(), Some("=cmd"));

        let rows = parse_csv_rows("first_name,last_name,email,notes\nA,B,a@b.co,'quoted\n")
            .expect("csv parses");
        assert_eq!(rows[0].notes.as_deref(), Some("'quoted"));

        // A leading newline is also guarded, and stripped on import.
        assert_eq!(csv_escape("\n=cmd"), "\"'\n=cmd\"");
        let rows = parse_csv_rows("first_name,last_name,email,notes\nA,B,a@b.co,\"'\n=cmd\"\n")
            .expect("csv parses");
        assert_eq!(rows[0].notes.as_deref(), Some("\n=cmd"));
    }

    #[test]
    fn csv_header_aliases_are_normalized() {
        let rows =
            parse_csv_rows("FirstName,LastName,Email,Phone\nAda,Lovelace,ada@example.com,\n")
                .expect("alias headers");
        assert_eq!(rows[0].last_name, "Lovelace");
        assert_eq!(rows[0].phone, None);
    }

    #[test]
    fn csv_escape_neutralizes_formulas_and_quotes() {
        assert_eq!(csv_escape("=cmd"), "'=cmd");
        assert_eq!(csv_escape("a,b"), "\"a,b\"");
        assert_eq!(csv_escape("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn import_rows_accept_export_only_fields() {
        let row: ImportRow = serde_json::from_str(
            r#"{"id":1,"firstName":"Ada","lastName":"Lovelace","email":"ada@example.com",
                "createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z",
                "version":2,"deletedAt":null}"#,
        )
        .expect("export row deserializes");
        let input = row.into_input();
        assert_eq!(input.email, "ada@example.com");
    }
}
