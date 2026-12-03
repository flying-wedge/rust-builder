# Changelog

All notable changes are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Fixed

- Dependency review now uses the current action release and is advisory at the
  step level (job-level `continue-on-error` is ignored), with the repository
  dependency graph enabled so the check can run.
- The production image now rebuilds from the real sources; Docker restored older
  file mtimes, so Cargo reused the `fn main() {}` dependency-cache stub and the
  container exited immediately.
- The theme is applied by a synchronous `<head>` bootstrap before first paint,
  avoiding a light-theme flash and stale colour measurements, and the browser
  suite recognises Firefox's `NS_ERROR_OFFLINE` during offline tests.
- Dependency advisories: SQLx 0.9 (audited dynamic SQL wrapped in
  `AssertSqlSafe`), `libsqlite3-sys` 0.39.1 for CVE-2026-119375, and updated
  `url`, `pin-project-lite`, and vulnerable npm transitive dependencies. The
  unmaintained `chrono` advisory is documented in `deny.toml` pending a move to
  `time`.
- Access logs now include the request ID; static assets log at DEBUG and
  failed probes log at WARN, and readiness `503`s no longer count as
  application errors in metrics.
- Draining actually serves requests during the drain window (previously the
  server future stopped being polled, so probes saw no 503).
- History pagination uses a `(customer_id, id)` index; duplicate detection scans
  expression indexes instead of the table.
- The selected customer row now meets the 4.5:1 contrast threshold.
- Purge deletes in bounded batches, removes events for purged customers, and
  records a maintenance event.

- Framework error responses now keep `Content-Type: application/json` and are
  safe when the client accepts gzip.
- `PATCH` rejects explicit `null` for required fields and unknown JSON fields.
- `DELETE` supports `If-Match`; stale versions return `412`.
- `ETag`, `If-Match` lists, strong-tag validation, and `If-None-Match` are
  supported.
- Database, WAL/SHM, and backup files are created with mode `0600`.
- Non-loopback binding requires `ALLOW_PUBLIC_BIND=1`; `Host` and `Origin` are
  validated.
- All static assets are served with `Cache-Control: no-cache`; the manual
  `?v=` stylesheet token (and the year-long immutable cache behind it) is gone.
- Panics are logged with their payload instead of being swallowed.
- Unicode-aware search via a normalized `search_text` column.
- Browser exports use `fetch` so they include the configured bearer token
  instead of navigating an unauthenticated anchor.
- Reloading a first page with more results no longer jumps to the cursor's
  next page; the URL records the loaded offset instead.
- CSV exports prefix formula-leading values so spreadsheet software cannot
  execute customer-controlled text.
- Bulk actions process duplicate ids once, keeping counts and audit events
  truthful.
- Bearer authentication accepts any scheme casing, and `Origin` matching is
  case-insensitive for the scheme.
- IPv6 `Host` headers without brackets are parsed correctly.
- Exports report completeness: `X-Total-Count` and `X-Export-Truncated` replace
  silent truncation at 10,000 rows.
- JSON exports can be re-imported; server-owned fields are accepted and ignored
  instead of being rejected as unknown.
- `customer-hub backup` refuses a missing database and no longer applies
  migrations to the source file.
- Search terms shorter than three characters now AND with the other terms
  instead of degrading to a phrase match.
- `statusCounts` ignore the selected status, so facets stay useful and the UI no
  longer issues a second `/stats` request.
- A failing `If-Match` returns `412` even when the row is missing, matching RFC
  9110 and `PUT` behaviour.
- Unknown or missing JSON fields return `422` with per-field `details` instead
  of a misleading `400 not valid JSON`.
- Idempotency keys are bound to a SHA-256 of the request body; reuse with a
  different payload returns `409 idempotency_conflict` and replays carry
  `Idempotency-Replayed: true`.
- Mutations, version bumps, and audit events commit in one transaction; bulk and
  import batches use a single transaction rather than one autocommit per row.
- Client-supplied `X-Request-Id` values are sanitised, and an invalid value is
  replaced with a generated UUID.
- Access logs are emitted at INFO with method, path, status, latency, and the
  request ID; probe paths are skipped.
- The error-enrichment middleware no longer consumes and drops an oversized
  error body.
- A missing `Host` header is rejected for every protocol version, not only
  HTTP/1.1.
- `customer-hub purge` refuses a missing database instead of creating an empty
  one.
- CSV import removes the spreadsheet-injection guard added by CSV export, so an
  export/import round trip preserves `=cmd` and `+1 555 0100` exactly.
- `AUTH_ACTOR` is validated (64 characters, no control characters) and the
  configuration/`AppSettings` debug output redacts the bearer token.
- Successful static-asset requests log at DEBUG; API and navigation requests
  stay at INFO and server errors at ERROR.
- The restore drill forces an unencrypted scratch backup, so it works on hosts
  with production encryption enabled.

### Added

- Typed `ReadinessFailure` bodies (draining/schema mismatch) and applied/expected
  schema versions in `/version` and `/metrics`.
- OpenAPI response headers (`Link`, `ETag`, `Location`, `X-Total-Count`,
  `X-Export-Truncated`, `X-Result-Truncated`, `Idempotency-Replayed`), CSV media
  types for import/export, and schema examples.
- `AUTH_TOKENS` named tokens with read/write roles, per-token audit actors, and
  auth-failure metrics/logging.
- Session-only token storage in the UI, plus a "Remember" checkbox.
- `maintenance_events` audit table, batched purge, and deeper restore-drill
  checks (schema version, sample row, FTS integrity).
- Migration-matrix, audit-rollback, draining, pagination-walk, axe-state, CSV
  import UI, and history load-more tests.
- `docs/api-changelog.md` and `docs/retention.md`.
- Application p95, schema-mismatch, and auth-failure Prometheus alerts.

- `customer-hub` subcommands: `serve`, `healthcheck`, `check-config`,
  `migrate`, `backup`, `version`.
- Playwright mobile projects for the latest iPhone (iPhone 17, WebKit, 402pt) and
  Pixel (Pixel 10 Pro XL, Chromium, 448pt) releases, covering both sides of the
  430px layout breakpoint in addition to desktop Chromium and WebKit.
- `GET /api/v1/events`: a keyset audit feed (`after`, `limit`) for scripts and
  webhook senders.
- Paginated audit history (`limit`, `before`, `nextBefore`).
- CSV import with header mapping, plus `?dryRun=true` for both CSV and JSON.
- `customer-hub purge` with `--dry-run`, retention windows, and `--yes`, plus
  `customer-hub migrate --dry-run`.
- `DB_SYNCHRONOUS=normal|full`, `SHUTDOWN_DRAIN_SECS`, `AUTH_ACTOR`, and
  `CORS_ALLOWED_ORIGINS` configuration.
- Drain-aware readiness and a schema-version check (`503` when they fail).
- Partial indexes scoped to active/trash rows, a startup `PRAGMA optimize`, and
  an idempotency `created_at` index.
- Prometheus route-class counters, a latency histogram, and database gauges
  (customers by status, trash, audit events, schema version, database size).
- `just restore-drill` and `scripts/restore-drill.sh`; the drill now runs in CI.
- Import previews: the UI validates a file with a dry run and requires an
  explicit confirmation before writing; `ImportResult` reports a `valid` count.
- RFC 8288 `Link: rel="next"` headers on customer pages, preserving filters and
  sort (cursor for the default sort, offset otherwise).
- A six-hourly `PRAGMA optimize` maintenance task while the server runs.
- `scripts/check-doc-links.mjs` and a `lint:docs` gate for every relative
  Markdown link.
- API tests for CORS allowlisting and audit actor attribution.
- `/api/v1/version` with optional git SHA/build time.
- Offline Swagger UI at `/swagger.html`, backed by `/api/v1/openapi.json`.
- Postman 2.1 collection and environment covering every endpoint.
- Request ID and panic logging, COOP/CORP headers, SQLite hardening pragmas.
- Soft delete, trash, restore, per-customer audit history, bulk actions,
  CSV/JSON export, JSON import, duplicate detection, and idempotent creates.
- Cursor pagination, allowlisted sorting, filtered status counts, and FTS5
  trigram search that requires every multi-word term in any order.
- Idempotency keys are bounded and expire after 24 hours.
- Optional `AUTH_TOKEN` bearer gate, Prometheus metrics, and root health aliases.
- Docker Compose with loopback-only app, hardened proxy and backup profiles.
- Scheduled security workflow, load workflow, OpenAPI/Postman checks, SBOM,
  mutation testing on changed lines, and a multi-platform release matrix.
- JavaScript DOM/API/store/URL/theme/validation tests and `tsc --checkJs`.
- Rustdocs for the library, binary, every public/private item, and the integration-test
  harnesses, with `missing_docs` and `clippy::missing_docs_in_private_items` enforcement.
- LICENSE, SECURITY.md, CONTRIBUTING.md, architecture, monitoring, runbook, and
  operations docs.

### Changed

- OpenAPI documents the bearer scheme, per-operation `401`s, schema-validated
  import rows, `StatsParams` (no irrelevant pagination parameters), and the real
  restore response.
- The API client now requests paginated history, sends CSV imports, and syncs
  tabs through `BroadcastChannel`.
- `just check` provides a fast gate; JavaScript coverage floors are higher; CI
  enforces Postman coverage and systemd verification instead of treating them as
  advisory.
- Importing a file in the UI now previews validation results and waits for
  confirmation instead of writing immediately.

- Edit requests use `PATCH` instead of `PUT`.
- Statistics are refreshed only on load and mutations, and list failures no
  longer depend on the stats request.
- The frontend syncs filters/sort/trash state to the URL, adds a detail drawer,
  dark mode, bulk actions, import/export, inline validation, and undo/restore.
- `just verify` now includes frontend lint, type checking, OpenAPI lint, and
  Postman coverage.
