//! Minimal in-process Prometheus metrics.
//!
//! The registry stays dependency-free: a few atomics, a fixed-bucket histogram per coarse route
//! class, and database gauges collected at scrape time. Labels are intentionally bounded to four
//! classes (`system`, `read`, `write`, `static`) rather than raw paths, so cardinality cannot grow
//! with traffic.
//!
//! Counters are process-local and reset on restart; Prometheus owns long-term history.

use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use axum::http::StatusCode;

/// Coarse request class used for metric labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteClass {
    /// Probes, version, docs, and metrics scrapes.
    System,
    /// Customer reads.
    Read,
    /// Customer mutations.
    Write,
    /// Static files.
    Static,
    /// Health and metrics probes.
    Probe,
}

impl RouteClass {
    /// Every class, in exposition order.
    const ALL: [Self; 5] = [
        Self::System,
        Self::Read,
        Self::Write,
        Self::Static,
        Self::Probe,
    ];

    /// Label value written into the exposition.
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Read => "read",
            Self::Write => "write",
            Self::Static => "static",
            Self::Probe => "probe",
        }
    }

    /// Index into the fixed arrays.
    fn index(self) -> usize {
        match self {
            Self::System => 0,
            Self::Read => 1,
            Self::Write => 2,
            Self::Static => 3,
            Self::Probe => 4,
        }
    }
}

/// Milliseconds boundaries for `customer_hub_request_duration_ms`.
const LATENCY_BUCKETS_MS: [u64; 11] = [1, 5, 10, 25, 50, 100, 250, 500, 1_000, 2_500, 5_000];

/// Number of histogram buckets (finite boundaries plus `+Inf`).
const BUCKET_COUNT: usize = LATENCY_BUCKETS_MS.len() + 1;

/// Database-backed values collected at scrape time.
#[derive(Debug, Default, Clone, Copy)]
pub struct Gauges {
    /// Active customers.
    pub customers: i64,
    /// Active customers with status `active`.
    pub customers_active: i64,
    /// Active customers with status `lead`.
    pub customers_leads: i64,
    /// Active customers with status `inactive`.
    pub customers_inactive: i64,
    /// Soft-deleted customers.
    pub customers_trashed: i64,
    /// Audit events retained.
    pub audit_events: i64,
    /// Applied schema version.
    pub schema_version: i64,
    /// Schema version compiled into this binary.
    pub expected_schema_version: i64,
    /// Database file size in bytes (pages × page size).
    pub db_size_bytes: u64,
}

/// Lock-free counters shared through [`crate::AppState`].
#[derive(Debug, Default)]
pub struct Metrics {
    /// Total requests observed by the outermost middleware.
    requests_total: AtomicU64,
    /// Requests whose final status was `5xx`.
    errors_total: AtomicU64,
    /// Cumulative request latency in whole milliseconds (truncated).
    latency_ms_total: AtomicU64,
    /// Failed bearer-token attempts.
    auth_failures_total: AtomicU64,
    /// Requests per route class.
    class_requests: [AtomicU64; 5],
    /// `5xx` responses per route class.
    class_errors: [AtomicU64; 5],
    /// Non-cumulative latency histogram buckets per class.
    buckets: [[AtomicU64; BUCKET_COUNT]; 5],
    /// Histogram observation count per class.
    histogram_count: [AtomicU64; 5],
    /// Histogram sum in milliseconds per class.
    histogram_sum_ms: [AtomicU64; 5],
}

impl Metrics {
    /// Record one completed request.
    ///
    /// Latency is truncated to milliseconds; sub-millisecond local requests contribute zero to the
    /// sum but still land in the first bucket. `Relaxed` ordering is sufficient because the
    /// counters are independent.
    pub fn record(&self, class: RouteClass, status: StatusCode, duration: Duration) {
        let index = class.index();
        let millis = duration.as_millis() as u64;

        self.requests_total.fetch_add(1, Ordering::Relaxed);
        self.latency_ms_total.fetch_add(millis, Ordering::Relaxed);
        self.class_requests[index].fetch_add(1, Ordering::Relaxed);
        self.histogram_count[index].fetch_add(1, Ordering::Relaxed);
        self.histogram_sum_ms[index].fetch_add(millis, Ordering::Relaxed);

        let bucket = LATENCY_BUCKETS_MS
            .iter()
            .position(|boundary| millis <= *boundary)
            .unwrap_or(LATENCY_BUCKETS_MS.len());
        self.buckets[index][bucket].fetch_add(1, Ordering::Relaxed);

        if status.is_server_error() {
            // Intentional 503s from draining probes are not application errors.
            if class != RouteClass::Probe {
                self.errors_total.fetch_add(1, Ordering::Relaxed);
            }
            self.class_errors[index].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Record a rejected bearer token.
    pub fn record_auth_failure(&self) {
        self.auth_failures_total.fetch_add(1, Ordering::Relaxed);
    }

    /// Render the Prometheus text exposition format without database gauges.
    pub fn render(&self) -> String {
        self.render_with(None)
    }

    /// Render counters, the latency histogram, and optional database gauges.
    ///
    /// The output is safe to call concurrently with [`Self::record`].
    pub fn render_with(&self, gauges: Option<&Gauges>) -> String {
        let mut output = String::with_capacity(2_048);
        let requests = self.requests_total.load(Ordering::Relaxed);
        let errors = self.errors_total.load(Ordering::Relaxed);
        let latency = self.latency_ms_total.load(Ordering::Relaxed);

        output.push_str(
            "# HELP customer_hub_requests_total Total HTTP requests.\n\
             # TYPE customer_hub_requests_total counter\n",
        );
        output.push_str(&format!("customer_hub_requests_total {requests}\n"));
        output.push_str(
            "# HELP customer_hub_errors_total Total 5xx responses.\n\
             # TYPE customer_hub_errors_total counter\n",
        );
        output.push_str(&format!("customer_hub_errors_total {errors}\n"));
        output.push_str(
            "# HELP customer_hub_auth_failures_total Rejected bearer-token attempts.\n\
             # TYPE customer_hub_auth_failures_total counter\n",
        );
        output.push_str(&format!(
            "customer_hub_auth_failures_total {}\n",
            self.auth_failures_total.load(Ordering::Relaxed)
        ));
        output.push_str(
            "# HELP customer_hub_request_latency_ms_total Cumulative request latency in milliseconds.\n\
             # TYPE customer_hub_request_latency_ms_total counter\n",
        );
        output.push_str(&format!(
            "customer_hub_request_latency_ms_total {latency}\n"
        ));

        output.push_str(
            "# HELP customer_hub_route_requests_total Requests by route class.\n\
             # TYPE customer_hub_route_requests_total counter\n",
        );
        for class in RouteClass::ALL {
            let index = class.index();
            output.push_str(&format!(
                "customer_hub_route_requests_total{{route_class=\"{}\"}} {}\n",
                class.label(),
                self.class_requests[index].load(Ordering::Relaxed)
            ));
            output.push_str(&format!(
                "customer_hub_route_errors_total{{route_class=\"{}\"}} {}\n",
                class.label(),
                self.class_errors[index].load(Ordering::Relaxed)
            ));
        }

        output.push_str(
            "# HELP customer_hub_request_duration_ms Request duration in milliseconds.\n\
             # TYPE customer_hub_request_duration_ms histogram\n",
        );
        for class in RouteClass::ALL {
            let index = class.index();
            let mut cumulative = 0_u64;
            for (position, boundary) in LATENCY_BUCKETS_MS.iter().enumerate() {
                cumulative += self.buckets[index][position].load(Ordering::Relaxed);
                output.push_str(&format!(
                    "customer_hub_request_duration_ms_bucket{{route_class=\"{}\",le=\"{boundary}\"}} {cumulative}\n",
                    class.label()
                ));
            }
            cumulative += self.buckets[index][BUCKET_COUNT - 1].load(Ordering::Relaxed);
            output.push_str(&format!(
                "customer_hub_request_duration_ms_bucket{{route_class=\"{}\",le=\"+Inf\"}} {cumulative}\n",
                class.label()
            ));
            output.push_str(&format!(
                "customer_hub_request_duration_ms_count{{route_class=\"{}\"}} {}\n",
                class.label(),
                self.histogram_count[index].load(Ordering::Relaxed)
            ));
            output.push_str(&format!(
                "customer_hub_request_duration_ms_sum{{route_class=\"{}\"}} {}\n",
                class.label(),
                self.histogram_sum_ms[index].load(Ordering::Relaxed)
            ));
        }

        if let Some(gauges) = gauges {
            output.push_str(
                "# HELP customer_hub_customers Active customers.\n\
                 # TYPE customer_hub_customers gauge\n",
            );
            output.push_str(&format!("customer_hub_customers {}\n", gauges.customers));
            output.push_str(
                "# HELP customer_hub_customers_by_status Active customers by status.\n\
                 # TYPE customer_hub_customers_by_status gauge\n",
            );
            for (status, value) in [
                ("active", gauges.customers_active),
                ("lead", gauges.customers_leads),
                ("inactive", gauges.customers_inactive),
            ] {
                output.push_str(&format!(
                    "customer_hub_customers_by_status{{status=\"{status}\"}} {value}\n"
                ));
            }
            output.push_str(
                "# HELP customer_hub_customers_trashed Soft-deleted customers.\n\
                 # TYPE customer_hub_customers_trashed gauge\n",
            );
            output.push_str(&format!(
                "customer_hub_customers_trashed {}\n",
                gauges.customers_trashed
            ));
            output.push_str(
                "# HELP customer_hub_audit_events_total Retained audit events.\n\
                 # TYPE customer_hub_audit_events_total gauge\n",
            );
            output.push_str(&format!(
                "customer_hub_audit_events_total {}\n",
                gauges.audit_events
            ));
            output.push_str(
                "# HELP customer_hub_schema_version Applied migration version.\n\
                 # TYPE customer_hub_schema_version gauge\n",
            );
            output.push_str(&format!(
                "customer_hub_schema_version {}\n",
                gauges.schema_version
            ));
            output.push_str(
                "# HELP customer_hub_expected_schema_version Schema version compiled into the binary.\n\
                 # TYPE customer_hub_expected_schema_version gauge\n",
            );
            output.push_str(&format!(
                "customer_hub_expected_schema_version {}\n",
                gauges.expected_schema_version
            ));
            output.push_str(
                "# HELP customer_hub_database_size_bytes Database file size in bytes.\n\
                 # TYPE customer_hub_database_size_bytes gauge\n",
            );
            output.push_str(&format!(
                "customer_hub_database_size_bytes {}\n",
                gauges.db_size_bytes
            ));
        }

        output
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests for counter updates, histograms, and text exposition.

    use super::*;

    #[test]
    fn counts_requests_errors_and_latency() {
        let metrics = Metrics::default();
        metrics.record(RouteClass::Read, StatusCode::OK, Duration::from_millis(12));
        metrics.record(
            RouteClass::Read,
            StatusCode::NOT_FOUND,
            Duration::from_millis(3),
        );
        metrics.record(
            RouteClass::Write,
            StatusCode::INTERNAL_SERVER_ERROR,
            Duration::from_millis(5),
        );

        let rendered = metrics.render();
        assert!(rendered.contains("customer_hub_requests_total 3"));
        assert!(rendered.contains("customer_hub_errors_total 1"));
        assert!(rendered.contains("customer_hub_request_latency_ms_total 20"));
        assert!(rendered.contains("customer_hub_route_requests_total{route_class=\"read\"} 2"));
        assert!(rendered.contains("customer_hub_route_errors_total{route_class=\"write\"} 1"));
        assert!(
            rendered.contains("customer_hub_request_duration_ms_count{route_class=\"read\"} 2")
        );
        assert!(rendered.contains("customer_hub_request_duration_ms_sum{route_class=\"read\"} 15"));
    }

    #[test]
    fn draining_probe_errors_are_not_counted_as_application_errors() {
        let metrics = Metrics::default();
        metrics.record(
            RouteClass::Probe,
            StatusCode::SERVICE_UNAVAILABLE,
            Duration::ZERO,
        );
        let rendered = metrics.render();
        assert!(rendered.contains("customer_hub_errors_total 0"));
        assert!(rendered.contains("customer_hub_route_errors_total{route_class=\"probe\"} 1"));
    }

    #[test]
    fn auth_failures_are_counted() {
        let metrics = Metrics::default();
        metrics.record_auth_failure();
        metrics.record_auth_failure();
        assert!(
            metrics
                .render()
                .contains("customer_hub_auth_failures_total 2")
        );
    }

    #[test]
    fn histogram_buckets_are_cumulative() {
        let metrics = Metrics::default();
        metrics.record(RouteClass::Read, StatusCode::OK, Duration::from_millis(2));
        metrics.record(RouteClass::Read, StatusCode::OK, Duration::from_millis(30));
        let rendered = metrics.render();
        assert!(
            rendered.contains(
                "customer_hub_request_duration_ms_bucket{route_class=\"read\",le=\"5\"} 1"
            )
        );
        assert!(
            rendered.contains(
                "customer_hub_request_duration_ms_bucket{route_class=\"read\",le=\"50\"} 2"
            )
        );
        assert!(rendered.contains(
            "customer_hub_request_duration_ms_bucket{route_class=\"read\",le=\"+Inf\"} 2"
        ));
    }

    #[test]
    fn an_empty_registry_renders_zeroes() {
        let rendered = Metrics::default().render();
        assert!(rendered.contains("customer_hub_requests_total 0"));
        assert!(rendered.contains("customer_hub_errors_total 0"));
        assert!(rendered.contains("customer_hub_request_latency_ms_total 0"));
        assert!(
            rendered.contains("customer_hub_request_duration_ms_count{route_class=\"static\"} 0")
        );
    }

    #[test]
    fn gauges_are_rendered_when_supplied() {
        let metrics = Metrics::default();
        let gauges = Gauges {
            customers: 4,
            customers_active: 2,
            customers_leads: 1,
            customers_inactive: 1,
            customers_trashed: 3,
            audit_events: 9,
            schema_version: 7,
            expected_schema_version: 7,
            db_size_bytes: 4096,
        };
        let rendered = metrics.render_with(Some(&gauges));
        assert!(rendered.contains("customer_hub_customers 4"));
        assert!(rendered.contains("customer_hub_customers_by_status{status=\"active\"} 2"));
        assert!(rendered.contains("customer_hub_customers_trashed 3"));
        assert!(rendered.contains("customer_hub_audit_events_total 9"));
        assert!(rendered.contains("customer_hub_schema_version 7"));
        assert!(rendered.contains("customer_hub_expected_schema_version 7"));
        assert!(rendered.contains("customer_hub_database_size_bytes 4096"));
        assert!(
            !Metrics::default()
                .render()
                .contains("customer_hub_customers ")
        );
    }
}
