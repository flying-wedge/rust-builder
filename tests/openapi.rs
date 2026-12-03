#![warn(clippy::missing_docs_in_private_items)]

//! Snapshot test for the public API contract.
//!
//! Update the checked-in document intentionally with:
//! `UPDATE_OPENAPI=1 cargo test --test openapi`

use std::{fs, path::PathBuf};

use customer_hub::openapi_document;

/// Compare the generated document byte-for-byte with the checked-in snapshot.
///
/// A failure means the public contract changed. Review the diff, then regenerate intentionally
/// with `UPDATE_OPENAPI=1` and commit the snapshot alongside the code.
#[test]
fn openapi_document_matches_the_checked_in_snapshot() {
    let document = serde_json::to_string_pretty(&openapi_document())
        .expect("serialize the OpenAPI document")
        + "\n";
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/openapi.json");

    if std::env::var_os("UPDATE_OPENAPI").is_some() {
        fs::create_dir_all(path.parent().expect("snapshot directory"))
            .expect("create snapshot directory");
        fs::write(&path, &document).expect("write OpenAPI snapshot");
    }

    let expected = fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "missing {}; run UPDATE_OPENAPI=1 cargo test --test openapi",
            path.display()
        )
    });

    assert_eq!(
        document, expected,
        "the OpenAPI contract changed; review it, then run \
         UPDATE_OPENAPI=1 cargo test --test openapi"
    );
}
