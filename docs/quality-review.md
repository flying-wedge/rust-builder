# Quality review and improvement plan

This review covered the Rust API, SQLite schema and migrations, frontend modules, browser
behaviour, tests, CI, containers, systemd units, backups, and documentation. The changes in
this pass are listed first; the remaining ideas are intentionally deferred because they change
the product or need external infrastructure.

## What changed in this pass

### Correctness and security

- Browser exports now use `fetch` and a Blob download. The previous anchor navigation skipped
  the optional `Authorization` header, so CSV/JSON export failed with `401` when `AUTH_TOKEN`
  was enabled.
- CSV exports neutralise spreadsheet formula injection by prefixing values that start with
  `=`, `+`, `-`, `@`, tab, or carriage return.
- Bulk actions deduplicate ids, so repeated ids no longer produce double version bumps, double
  audit events, or phantom `missing` entries.
- Bearer authentication is case-insensitive and rejects extra token parts. `Origin` scheme
  matching is also case-insensitive, and bare IPv6 `Host` values parse correctly.
- Idempotency keys are capped at 200 characters, reject control characters, replay only for
  24 hours, and expired rows are pruned on write.
- Only the versioned application stylesheet is served as immutable. Vendored Swagger CSS now
  revalidates, so a Swagger UI upgrade is not masked by a year-long browser cache.
- The Swagger page has the minimal extra CSP it needs for its injected style element; the
  application page keeps the strict policy.

### Search and pagination

- Multi-word search requires every term, in any order (`lovelace ada`), instead of matching
  only an exact phrase. Terms shorter than the trigram minimum fall back to substring search.
- Reloading or sharing a partially paginated view records the loaded offset instead of the
  next cursor, so a refresh restores the rows already on screen rather than jumping ahead.

### Documentation

- The library now has crate-level architecture docs plus module/type/field/function rustdocs that
  explain contracts, status mapping, SQL safety boundaries, and design trade-offs.
- `#![deny(missing_docs)]` enforces public documentation; `clippy::missing_docs_in_private_items`
  enforces private helpers, and CI builds docs with `--document-private-items` and
  `-D warnings` so links and private docs are checked too.
- Integration-test files and inline test modules now document their harness, fixtures, and each
  scenario.

### Tests

- Added Rust unit tests for auth parsing/timing helpers, Host/Origin parsing, error envelopes,
  cursor and sort parsing, patch merging, export parameters, idempotency expiry, corrupt rows,
  CSV escaping, metrics, configuration bounds, and error mapping.
- Added integration/API tests for idempotency TTL and key bounds, multi-term search, bulk/
  import/export/pagination validation, CSV injection, metrics counters, case-insensitive
  bearer auth, bulk id deduplication, Swagger CSP, and vendor cache policy.
- Added smoke tests that boot the real TCP server for root health aliases, metrics, version,
  docs, static assets, JSON 404s, and the optional bearer gate.
- Added JavaScript tests for bulk chunking/summaries, the token validator, authenticated
  download/error mapping, and detail-drawer/history rendering.
- Added browser tests for authenticated export, recoverable list errors, history retry, short
  token validation, invalid import JSON, CSP violations on Swagger, and first-page reload.

## Remaining recommendations

### API and data

1. **Large exports** currently cap at 10,000 rows without telling the caller. Add an
   `X-Export-Truncated` header or stream a cursor-based export.
2. **Idempotency payload binding**: the same key with a different body replays the original
   response. Store a request hash and return `409` on mismatch.
3. **Duplicate detection** normalises only case and outer whitespace. Normalise phone digits
   and collapse internal name whitespace, and cap group sizes.
4. **Audit retention**: `customer_events` grows forever. Add a documented retention job and an
   export/archive format.
5. **Hard purge**: soft delete is recoverable, but there is no owner-approved purge command.
   Add a CLI subcommand with an explicit confirmation flag rather than an HTTP endpoint.
6. **Postgres/multi-instance**: SQLite remains the right default for a single-user app. A
   repository trait would be the prerequisite for a server database.

### Frontend

1. `app.js` is still the integration point and is covered mainly by browser tests. Extracting
   load/error orchestration and dialog state into small modules would make it unit-testable.
2. Cursor pagination over very deep views is capped at 40 sequential pages. A server endpoint
   that returns a page around an offset, or a cursor that encodes the accumulated window,
   would remove that cap.
3. The API token lives in `localStorage`, which is appropriate for this local-first tool but
   not for a shared kiosk. Offer a session-only option if that deployment appears.
4. Add a visual regression suite for the drawer, bulk bar, and dark theme once screenshots are
   stable in CI.

### Security and operations

1. Authentication is one shared bearer token. Multi-user identity, RBAC, and per-user audit
   attribution require OIDC or proxy identity and a schema change.
2. Application-level rate limiting and request quotas remain proxy responsibilities. Document
   the expected proxy limits alongside `ALLOW_PUBLIC_BIND`.
3. Image digests, image scanning, signed releases/provenance, and immutable offsite backups
   need registry/signing credentials; the SBOM and release matrix are already present.
4. Run `docker build`/container smoke and `systemd-analyze verify` in an environment that has
   Docker and systemd; both are unavailable in the current macOS workspace.
5. Exercise age/GPG backup encryption and a restore drill on a host where those tools exist.

### Testing and CI

1. Add fuzz/property targets for cursor decoding, email parsing, and the FTS query builder.
2. Add contract assertions that every mutation documents `401`, `409`, `412`, `422`, and the
   error envelope, not only that paths exist.
3. Run the browser suite in Firefox (already enabled in CI) and add a WebKit mobile project if
   Safari-specific layout regressions matter. *(Done: the `mobile-ios` (iPhone 17, WebKit) and
   `mobile-android` (Pixel 10 Pro XL, Chromium) projects are in `playwright.config.ts`. A
   compact-phone project at 360–375pt remains a gap if small-screen layout regressions appear.)*
4. Add a load-test threshold (p95/error rate) to the nightly k6 workflow rather than only
   uploading the summary.

## Status after the 2026-11 implementation pass

A follow-up pass is documented in [`project-review-round2.md`](project-review-round2.md); it fixed
the CSV export/import guard asymmetry, made `purge` refuse a missing database, added an import
preview, `Link` headers, actor validation, periodic statistics refresh, documentation-link
checking, and the missing CORS/actor/restore-drill tests.

The final scored assessment is in [`final-quality-assessment.md`](final-quality-assessment.md).
A third review is in [`project-review-round3.md`](project-review-round3.md); its implementation
covered access-log correlation, typed readiness bodies, history/duplicate indexes, single-query
list totals, batched purge with maintenance history, OpenAPI headers/media types, token roles,
session-only tokens, migration/draining/audit-rollback/pagination/axe tests, CI browser caching and
a migration gate, deeper restore drills, app-metric alerts, and the API changelog/retention docs.
The remaining large items (module splits, fuzzing, visual regression, signing/digest pins,
short-search redesign, in-app rate limiting, CSP reporting) are documented there.

The [2026-11 project review](project-review-2026-11.md) drove a follow-up pass. Implemented:

- Export truncation headers and a JSON export that re-imports cleanly; CSV import with a dry run.
- Idempotency keys bound to the request body; audit events committed with mutations.
- Trash/event/idempotency retention through `customer-hub purge`, plus `migrate --dry-run`.
- Active/trash partial indexes, a startup `PRAGMA optimize`, and a query-plan regression test.
- Scoped cursors, facet counts that ignore the status filter, and paginated history.
- INFO access logs, request-ID sanitisation, drain-aware and schema-aware readiness.
- Opt-in CORS, an audit actor label, and redacted configuration `Debug` output.
- Route-class metrics, a latency histogram, and database gauges.
- Enforced Postman coverage and systemd verification, a Rust branch-coverage floor, and a
  `just check` fast gate.

Still deferred: Postgres/repository trait, multi-user identity and RBAC, webhook delivery/outbox,
tags, merge-duplicates, an offline mutation queue, splitting `app.js` into modules, keyset cursors
for every sort, collection ETags/`Link` headers, request-body decompression, session-only tokens,
strict JavaScript type checking, streaming exports, a migration fixture matrix, a seeded
load-test regression gate, image digest pinning/signing, fuzzing, Markdown/link linting, and
making gitleaks blocking (it currently needs an allowlist tuned for the repository's test
credentials).
