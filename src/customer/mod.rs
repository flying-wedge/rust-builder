//! Customer domain: model, SQL repository, HTTP handlers, and import/export formats.
//!
//! The layers are deliberately separate:
//!
//! - [`model`] owns value objects, validation, query parsing, sorting, and cursor encoding.
//! - [`repository`] owns SQL, row mapping, audit events, and idempotency records.
//! - [`routes`] owns HTTP concerns: extractors, preconditions, status codes, and headers.
//! - [`transfer`] owns CSV/JSON import rows and CSV rendering.
//!
//! Handlers never construct SQL directly and the repository never returns HTTP types, so the
//! domain can be tested without a router and HTTP behaviour can be tested without duplicating
//! SQL. Re-exports below are the stable surface used by [`crate::api`] and integration tests.

pub mod model;
pub mod repository;
pub mod routes;
pub mod transfer;

pub use model::{
    BulkAction, BulkFailure, BulkRequest, BulkResult, Customer, CustomerEvent, CustomerInput,
    CustomerList, CustomerPatch, CustomerStats, CustomerStatus, DuplicateGroup, EventsPage,
    EventsParams, ExportFormat, ExportParams, HistoryPage, HistoryParams, ImportFailure,
    ImportResult, ListParams, StatsParams,
};
pub use routes::{
    bulk_customers, create_customer, customer_history, customer_stats, delete_customer,
    duplicate_customers, events_feed, export_customers, get_customer, import_customers,
    list_customers, patch_customer, restore_customer, update_customer,
};
pub use transfer::ImportRow;
