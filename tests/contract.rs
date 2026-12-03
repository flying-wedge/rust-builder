#![warn(clippy::missing_docs_in_private_items)]

//! Contract checks that keep the frontend, documentation, and OpenAPI document aligned with the
//! Rust API version.
//!
//! These are cheap, filesystem-level checks: they catch a frontend that hard-codes `/api/`, a
//! health link on the wrong version, a non-module script tag, and OpenAPI paths accidentally
//! declaring the `/api` prefix twice. Runtime route coverage lives in `tests/api.rs`; schema
//! snapshots live in `tests/openapi.rs`.

use std::{fs, path::Path};

use customer_hub::{API_PREFIX, openapi_document};

/// Resolve a repository-relative path from the crate manifest directory.
fn manifest_path(relative: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

/// The frontend must use the shared API prefix and load as ES modules.
#[test]
fn frontend_uses_the_rust_api_prefix() {
    let modules = [
        "static/app.js",
        "static/js/api.js",
        "static/js/format.js",
        "static/js/render.js",
        "static/js/store.js",
    ];
    let sources = modules
        .iter()
        .map(|path| fs::read_to_string(manifest_path(path)).unwrap_or_else(|_| panic!("{path}")))
        .collect::<Vec<_>>();

    let base = format!("const API_BASE = \"{API_PREFIX}\";");
    assert!(
        sources[1].contains(&base),
        "static/js/api.js must declare {base}"
    );
    assert_eq!(
        sources
            .iter()
            .map(|source| source.matches("/api/").count())
            .sum::<usize>(),
        1,
        "API paths must go through API_BASE instead of being hard-coded"
    );

    let html = fs::read_to_string(manifest_path("static/index.html")).expect("static/index.html");
    assert!(
        html.contains(&format!("{API_PREFIX}/health")),
        "the frontend health link must use the versioned API"
    );
    assert!(
        html.contains("type=\"module\""),
        "the frontend must load as ES modules"
    );
}

/// OpenAPI paths must be relative and the server URL must be the versioned prefix.
#[test]
fn every_openapi_path_is_served_by_the_versioned_server() {
    let document = openapi_document();
    assert!(!document.paths.paths.is_empty(), "OpenAPI has no paths");

    let servers = document.servers.unwrap_or_default();
    assert!(
        servers.iter().any(|server| server.url == API_PREFIX),
        "OpenAPI must declare the {API_PREFIX} server"
    );

    for path in document.paths.paths.keys() {
        assert!(
            path.starts_with('/') && !path.starts_with("/api/"),
            "OpenAPI paths should be relative to the server URL, got {path}"
        );
    }
}

#[test]
/// OpenAPI documents the bearer gate, scoped parameters, and protected responses.
fn openapi_documents_authentication_and_error_scopes() {
    let document =
        serde_json::to_value(customer_hub::openapi_document()).expect("serialize the document");

    assert_eq!(
        document["components"]["securitySchemes"]["bearer_auth"]["scheme"],
        "bearer"
    );
    assert_eq!(
        document["security"],
        serde_json::json!([{ "bearer_auth": [] }]),
        "operations inherit the bearer requirement"
    );

    let stats = document["paths"]["/customers/stats"]["get"]["parameters"]
        .as_array()
        .expect("stats parameters");
    let names = stats
        .iter()
        .map(|parameter| parameter["name"].as_str().expect("name"))
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        ["q", "status", "deleted"],
        "aggregate parameters must not advertise pagination"
    );

    for path in [
        "/customers",
        "/customers/{id}",
        "/customers/{id}/history",
        "/customers/bulk",
        "/customers/duplicates",
        "/customers/export",
        "/customers/import",
        "/customers/stats",
        "/events",
    ] {
        let operations = document["paths"][path]
            .as_object()
            .unwrap_or_else(|| panic!("missing path {path}"));
        for (method, operation) in operations {
            let responses = operation["responses"]
                .as_object()
                .unwrap_or_else(|| panic!("missing responses for {method} {path}"));
            assert!(
                responses.contains_key("401"),
                "{method} {path} must document 401 when AUTH_TOKEN is set"
            );
        }
    }

    for path in [
        "/health",
        "/health/live",
        "/health/ready",
        "/version",
        "/metrics",
        "/docs",
    ] {
        assert_eq!(
            document["paths"][path]["get"]["security"],
            serde_json::json!([{}]),
            "{path} must opt out of the bearer requirement"
        );
    }
}

#[test]
/// OpenAPI documents response headers, media types, examples, and typed readiness failures.
fn openapi_documents_headers_media_types_and_readiness() {
    let document =
        serde_json::to_value(customer_hub::openapi_document()).expect("serialize the document");

    let list = &document["paths"]["/customers"]["get"]["responses"]["200"]["headers"];
    assert!(list.get("Link").is_some(), "list pages must document Link");
    assert!(list.get("X-Request-Id").is_some());

    let created = &document["paths"]["/customers"]["post"]["responses"]["201"]["headers"];
    for header in ["Location", "ETag", "Idempotency-Replayed", "X-Request-Id"] {
        assert!(created.get(header).is_some(), "missing {header}");
    }

    let export = &document["paths"]["/customers/export"]["get"]["responses"]["200"];
    assert!(export["headers"].get("X-Total-Count").is_some());
    assert!(export["headers"].get("X-Export-Truncated").is_some());
    assert!(export["content"].get("text/csv").is_some());
    assert!(export["content"].get("application/json").is_some());

    let import = &document["paths"]["/customers/import"]["post"]["requestBody"]["content"];
    assert!(
        import.get("text/csv").is_some(),
        "CSV imports must be documented"
    );

    let duplicates =
        &document["paths"]["/customers/duplicates"]["get"]["responses"]["200"]["headers"];
    assert!(duplicates.get("X-Result-Truncated").is_some());

    assert!(document["components"]["schemas"]["ErrorBody"]["example"].is_object());
    assert!(document["components"]["schemas"]["CustomerInput"]["example"].is_object());

    assert_eq!(
        document["paths"]["/health"]["get"]["responses"]["503"]["content"]["application/json"]["schema"]
            ["$ref"],
        "#/components/schemas/ReadinessFailure"
    );
}
