# Project review — round 3

**Date:** 2026-11-02
**Scope:** the whole tree after two implementation rounds — backend, data model, frontend, operations,
security, and the verification pipeline.
**Method:** re-read every module, exercised the running binary and SQLite query plans, inspected the
CI/release configuration and documentation, and ran the full local gate set.

Prior reviews: [`project-review-2026-11.md`](project-review-2026-11.md) and
[`project-review-round2.md`](project-review-round2.md). This round focuses on what is still weak,
including defects introduced by the recent changes. It does not repeat findings that are already
fixed unless a regression risk remains.

> **Implementation status:** the P1/P2 items and the small P3 items in the roadmap were
> implemented: request-ID-bearing access logs with probe/static level separation; typed readiness
> bodies and `/version` schema metadata; probe-aware error metrics and auth-failure counters;
> OpenAPI response headers, CSV media types, examples, and contract tests; favicon/robots;
> history/duplicate expression indexes and query-plan tests; a single-query list total with a
> cursor-independent count; batched purge with `maintenance_events`; `RepositoryError` error
> traits; typed audit actions; `AUTH_TOKENS` roles and per-token audit actors; session-only token
> storage; CSV newline guard; migration-matrix, audit-rollback, draining, pagination-walk,
> axe-state, CSV-UI, and history-pagination tests; Playwright browser caching; a CI migration gate;
> deeper restore-drill checks; app-metric alerts; and the API changelog/retention docs.
>
> Deliberately deferred because they are large refactors, product decisions, or need external
> infrastructure: the `Mutation` service helper and module splits (ARCH-1/2/3/5/9), audit diff
> snapshots (PERF-5), keyset pagination for every sort (PERF-7), asset fingerprinting/precompression
> and modulepreload (PERF-8/9), short-term search redesign (PERF-3), in-app rate limiting (SEC-2),
> CSP reporting/Trusted Types (SEC-5), supply-chain signing/digest pins and blocking gitleaks/Trivy
> (SEC-6), cargo-fuzz targets (TEST-2), visual regression (TEST-7), the full CI split/load/Windows
> matrix (TEST-8/12/13), local/CI parity script (TEST-11), an automated log-capture assertion for
> the access-log fields (TEST-10; the fields are covered by the draining/probe integration test),
> and the product features listed in section 7.

## Current state

The project is in good shape: the modular monolith is coherent, errors are contracts, writes are
transactional, the schema is indexed for the common list sorts, and the pipeline is broad.

| Gate | Current result |
| --- | --- |
| `cargo fmt` / `clippy -D warnings` | pass |
| `cargo test --all-targets` | 143 passed |
| `cargo llvm-cov` | 89.33% lines / 84.27% regions / 91.41% functions |
| `cargo doc -D warnings`, `cargo machete` | pass |
| `npm run lint` (JS/HTML/docs links), `typecheck` | pass |
| `npm run test:unit` | 88 passed; 88.69 / 78.54 / 97.19 / 88.82 coverage |
| `npx playwright test` | 80 passed (desktop, iPhone 17, Pixel 10 Pro XL, WebKit) |
| Spectral / Postman | 0 errors; 19/19 operations; 27 requests, 57 assertions |
| `just verify` | pass |

| Dimension | Grade | Note |
| --- | --- | --- |
| Architecture | B+ | Honest layers; handler/service duplication and oversized modules remain. |
| Correctness | A− | Transactions, preconditions, and tests are strong. |
| Security | B | Excellent defaults; identity, rotation, and rate limiting are absent. |
| Performance | B− | Indexes cover common paths; history, duplicates, and short search are scans. |
| API contract | B | Rich but under-documented headers/media types; recent breaking changes. |
| Frontend | B− | Accessible and XSS-safe; 1,551-line monolith with no unit coverage. |
| Testing | B+ | Broad layers; fuzzing, fault injection, and state coverage are missing. |
| CI/CD | B | Comprehensive; several gates are advisory and browsers are reinstalled each run. |
| Operations | B+ | Strong runbook/hardening; backup verification and release supply chain are thin. |
| Documentation | A− | Excellent; an API changelog/deprecation policy is missing. |

---

## 1. Observability and API contract

### OBS-1 (P1, S) Access logs omit the request ID, and log noise remains

Observed from the live run:

```text
INFO customer_hub::api: request completed method=GET path=/js/bulk.js status=304 latency_ms=1
INFO customer_hub::api: request completed method=GET path=/favicon.ico status=404 latency_ms=0
```

Two problems:

1. `access_log` (`src/api/mod.rs:366`) runs **outside** the request-ID layers, so it cannot read the
   generated ID. Only mutation logs inside the tracing span carry it. Correlation between access
   logs and audit/error logs is therefore broken for reads.
2. Static revalidations (`304`) are not `is_success()` and are logged at INFO; static 404s
   (`/favicon.ico`, `/apple-touch-icon.png`) are logged at INFO too. A page load in the captured
   session produced ~20 INFO lines.

**Recommendation:** after `next.run`, read `x-request-id` from the response (propagation already
sets it) and log it as a field. Treat static `2xx/3xx/4xx` as DEBUG and reserve INFO for API and
navigations; log probe failures (`/health*`, `/metrics`) at WARN so a failing readiness probe is
visible. Add a log-capture test asserting method/path/status/latency/request_id.

### OBS-2 (P1, S) Readiness 503 bodies contradict the documented schema

`ready()` (`src/api/mod.rs:501`) returns:

```json
{ "status": "draining", "apiVersion": "v1" }
{ "status": "unready", "reason": "schema", "schemaVersion": 5, "expectedSchemaVersion": 6, "apiVersion": "v1" }
```

but the OpenAPI document declares both `503`s as `ErrorBody` (`{error, code, requestId, details}`)
and `Health` is only used for `200`. A generated client cannot parse the failure.

**Recommendation:** add typed `Readiness`/`Draining`/`SchemaMismatch` bodies (or one enum-shaped
schema) and reference them from the `503` responses; include `schemaVersion` in `/version` as well.
Add a contract test comparing variants.

### OBS-3 (P2, S) Probe traffic and draining 503s pollute request/error metrics

`record_metrics` counts every request, including health probes, and `customer_hub_errors_total`
includes the intentional `503 draining` responses returned during every deploy. The 5xx alert can
therefore fire on routine drains, and request-rate dashboards include probe noise.

**Recommendation:** classify probes as `RouteClass::System` (already) and either exclude them from
the error counter or add a `probe="true"` label; compute alerting on the `read`/`write` classes.
Document the drain behaviour next to the alert.

### OBS-4 (P2, M) OpenAPI omits headers, media types, and examples

Verified against `tests/snapshots/openapi.json`:

- `GET /customers` documents no `Link`, `X-Request-Id`, or cache headers.
- `POST /customers/import` only advertises `application/json`; the endpoint also accepts `text/csv`.
- `GET /customers/export` documents no response content at all (no `text/csv`/`application/json`).
- `Idempotency-Replayed`, `X-Total-Count`, and `X-Export-Truncated` are absent.
- No request/response examples, so Swagger "Try it out" needs hand-written bodies.

**Recommendation:** add response `headers` and media types (a small `Modify` hook can patch the
generated document where utoipa cannot express two request media types), add examples for create,
patch, import, error envelopes, and add a contract test for each header. Extend Spectral to fail on
missing operation tags/IDs and invalid examples.

### OBS-5 (P2, M) Breaking v1 changes shipped without a deprecation/changelog policy

Within `/api/v1`, the last rounds changed:

- `GET /customers/{id}/history`: array → `{events, nextBefore}`.
- Unknown JSON fields: `400` → `422` with `details`.
- `statusCounts`: now ignore the status filter.
- `If-Match` failure on a missing row: `404` → `412`.
- Idempotency reuse with a different body: replay → `409`.
- CSS cache policy and metric names also changed.

These are improvements, but consumers had no migration path and there is no API changelog or
deprecation policy.

**Recommendation:** add `docs/api-changelog.md` (version, date, change, action) and a policy:
additive changes within a version, breaking changes behind `/api/v2` or an opt-in header. Add an
OpenAPI diff check to CI (`oasdiff breaking`) so accidental breaks fail the build; for intentional
ones, require a changelog entry.

### OBS-6 (P3, S) The readiness schema check is effectively unreachable

Startup always runs `sqlx::migrate!`; a mismatched or future schema aborts startup, so `503 unready`
only fires for a DB that was migrated out-of-band while the process was running. That is a narrow
defence-in-depth case, not a normal probe path.

**Recommendation:** either keep it and document the exact scenario, or replace it with a startup
check + `/version` schema field (readiness then only checks connectivity and drain). Do not leave
it as an undocumented third state.

### OBS-7 (P3, S) Missing favicon/robots assets produce log and 404 noise

The HTML uses an inline SVG data-URI icon, but browsers still request `/favicon.ico`; the live run
showed 404s for `favicon.ico`, `apple-touch-icon.png`, and `apple-touch-icon-precomposed.png`.
There is no `robots.txt`.

**Recommendation:** add a tiny `favicon.ico`/PNG set and a `robots.txt` (`User-agent: * \
Disallow: /`) served by `ServeDir`, or return `204` for the legacy paths.

---

## 2. Data model and performance

### PERF-1 (P1, S) History keyset pagination scans the whole event table for sparse customers

`history()` (`src/customer/repository.rs:906`) uses `WHERE customer_id = ? AND id < ? ORDER BY id DESC`.
The planner chooses:

```text
SEARCH customer_events USING INTEGER PRIMARY KEY (rowid<?)
```

The existing `idx_customer_events_customer_created` is `(customer_id, created_at DESC)` and cannot
serve an `id` ordering, so for a customer with few events SQLite walks ids backwards across the
whole table until it finds `limit + 1` rows. At 10⁵–10⁶ events this is an O(table) page.

**Recommendation:** add `CREATE INDEX idx_customer_events_customer_id ON customer_events(customer_id, id DESC)`
in a new migration (or keyset on `(created_at, id)` and order by both). Add an `EXPLAIN QUERY PLAN`
regression test like the list-sort test.

### PERF-2 (P2, M) Duplicate detection is a full scan with a temporary B-tree

```text
SCAN customers USING INDEX idx_customers_active_status
USE TEMP B-TREE FOR GROUP BY
```

Both branch keys (`lower(trim(phone))`, `lower(trim(first_name || ' ' || last_name))`) are
expressions with no index. The endpoint also returns up to 200 groups × 50 full customers, which
can be several MB.

**Recommendation:** add generated/stored normalization columns (`phone_key`, `name_key`) maintained
by triggers (or a migration backfill), index them `WHERE deleted_at IS NULL`, and return a compact
group summary (`count`, `ids`) with a separate paginated member endpoint. Add a `limit`/`offset`
or total-group count and an `X-Result-Truncated` header.

### PERF-3 (P2, M) Short-term search is a full scan of the active scope

Queries with any term shorter than three characters use `search_text LIKE '%term%'`; the plan shows
a scan of `idx_customers_active_created` with a filter. This is acceptable at 10³ rows and
unacceptable at 10⁵.

**Recommendation:** either document and enforce a minimum query length (e.g. 2–3 characters) with a
clear API error, or add a prefix-friendly normalized column for short terms (`search_text` already
exists; an index on it supports prefix only, which is a product decision), or move search to an
external index when the directory grows. At minimum, add a query-plan/benchmark note and a load-test
case with short terms.

### PERF-4 (P2, M) The list endpoint still uses three queries; exports scan twice

`list_customers` runs rows, `COUNT(*)`, and the facet `stats` query; an export additionally calls
`stats` for `X-Total-Count` and then scans again. The count and facets are separate snapshots.

**Recommendation:** use `COUNT(*) OVER ()` on the page query for `total` (fallback count for an
empty page past the end), compute facets in one grouped query over the same scope, and use
`COUNT(*)` rather than the four-column stats query for export totals. This also removes the
`total`/facets/rows drift noted earlier.

### PERF-5 (P2, M) Write amplification from FTS triggers and audit snapshots

Every customer update performs a FTS delete+insert (external-content triggers) and an audit insert
with full before/after JSON; imports do the same per row. That roughly doubles write volume and
event storage.

**Recommendation:** store audit diffs (`{field: [old, new]}`) with a schema version and keep full
snapshots only for create/delete; or archive full snapshots to a cold table. Measure write
throughput with a 1k-row import benchmark in CI/nightly.

### PERF-6 (P2, M) Retention is manual, unbounded, and not audited

`purge` deletes everything in one statement and runs `VACUUM` (exclusive, potentially minutes on a
large DB). It does not delete orphaned events for purged customers, does not record what it removed,
and there is no timer or verification.

**Recommendation:** delete in batches (`LIMIT 1000` + checkpoint loop), remove events for purged
customers in the same run, write a `maintenance_events` row (actor, counts, cutoffs), and expose
gauges (`purged_*`). Add an opt-in systemd/cron example. Consider `PRAGMA auto_vacuum=INCREMENTAL`
for new databases.

### PERF-7 (P3, L) Keyset pagination only for the default sort

Custom sorts still use offset (up to 1,000,000) and the UI caps deep restores. A versioned cursor
carrying `(column, direction, value, id)` would remove this and let the frontend drop
`fetchPagesUpTo`.

### PERF-8 (P3, S) Static assets revalidate on every load and compress on the fly

All static assets are `Cache-Control: no-cache`; each navigation issues ~13 conditional requests,
and `CompressionLayer` gzips JS/CSS per request. This is safe but wasteful.

**Recommendation:** add a small build step (or startup hashing) that emits fingerprinted assets with
`immutable` caching, and precompress them (`ServeDir::precompressed_gzip`) so the server serves
ready-made `.gz`/`.br` files. Keep the no-build source tree; make the step optional for production.

### PERF-9 (P3, S) Many ES-module requests

`app.js` plus 12 modules means a deep request graph behind an HTTP/1.1 backend. Modulepreloads or an
optional bundling step for production would reduce latency; HTTP/2 on the backend would also help if
TLS ever terminates in-process.

---

## 3. Architecture and code quality

### ARCH-1 (P2, M) Transaction/audit boilerplate is duplicated across seven handlers

`src/customer/routes.rs` opens `state.db.begin()` seven times and repeats the pattern
lock → fetch → precondition → write → audit → commit. A helper (e.g. `Mutation::run`) would remove
~150 lines, keep audit atomic by construction, and give one place for metrics/outbox hooks.

### ARCH-2 (P2, L) Oversized modules

`routes.rs` (1,434 lines), `repository.rs` (1,446), `model.rs` (1,542), `app.js` (1,551), and
`tests/api.rs` (2,637) are single files. Splitting by responsibility (queries, mutations, transfer,
preconditions; model/params/cursor; API test fixtures per capability) would make review and
navigation much easier. The existing module docs are good, so this is a mechanical refactor, not a
rewrite.

### ARCH-3 (P2, M) One type serves storage, HTTP, and audit

`Customer` is the SQL row projection, the API response, the audit snapshot, and a test fixture.
Adding an internal field or changing a storage detail leaks into the public contract.

**Recommendation:** introduce an API read model (`CustomerView`) and keep `Customer` internal; the
conversion also becomes the place to enforce field visibility for v2.

### ARCH-4 (P2, S) `RepositoryError` has no `Display`/`Error` implementation

`main` converts it with `anyhow!("{error:?}")` (`repository_error`), losing source chains and
human-readable messages. Implement `Display` + `std::error::Error` (and `#[source]` for SQLx), then
use `?`/`context` in the CLI. This improves operator output for purge/backup failures.

### ARCH-5 (P2, L) `app.js` remains an integration monolith with no unit coverage

Loading, dialogs, toasts, import preview, bulk actions, and cross-tab sync live in one module and
are validated only through browser tests. Extract `data.js`, `dialogs.js`, `toasts.js`, `import.js`,
and `bulk.js` with jsdom tests; keep `app.js` as wiring. This is the prerequisite for meaningful JS
coverage and for offline support.

### ARCH-6 (P3, S) Idempotency covers creates only

`Idempotency-Key` is accepted on `POST /customers` only; imports and bulk actions are not guarded.
Import is naturally protected by email uniqueness, but a client retry can still produce a mix of
`created` and `email_conflict` rows.

**Recommendation:** support `Idempotency-Key` on import (hash the whole payload, replay the result)
and document that bulk is intentionally not idempotent.

### ARCH-7 (P3, S) Audit actions are unconstrained strings

`record_event` accepts any `&str`; a typo becomes a permanent event. Define an enum (`Create`,
`Replace`, `Patch`, `Status`, `Delete`, `Restore`, `Import`, `Purge`) and a CHECK constraint, or at
least constants used by all call sites.

### ARCH-8 (P3, S) Public-path routing is duplicated

`is_public_api_path` lists health/version/openapi/docs/metrics while the router defines them
separately. A route-table-driven check (or a single `PUBLIC_PATHS` constant next to the routes)
prevents drift, especially when adding a v2.

### ARCH-9 (P3, L) No storage port for a future server database

Keep SQLite, but when multi-instance becomes a requirement, the trait boundary is a
`CustomerStore` (list/get/create/update/delete/restore/history/events), not the handlers. Writing
the interface now (without a second implementation) makes the transaction/outbox work portable.

---

## 4. Security

### SEC-1 (P2, M) One shared bearer token, no rotation, no roles, no attribution

`AUTH_TOKEN` is a single secret; `AUTH_ACTOR` is one global label. There is no overlap window for
rotation, no read-only scope, and no per-request identity.

**Recommendation:** accept `AUTH_TOKENS="name:role:token,..."` (constant-time compare per entry),
carry a `Principal { name, role }` in request extensions, enforce `read` vs `write` on mutations,
record the principal in audit events, and document a rotation procedure (add new, deploy, remove
old). Keep `AUTH_TOKEN` as a one-token compatibility path.

### SEC-2 (P2, S) No in-app rate limiting or quotas

Rate limiting is a proxy responsibility and documented as such, but the loopback-only deployment
has no protection against a runaway script, and the metrics/import endpoints are cheap to hammer.

**Recommendation:** add an optional `RATE_LIMIT_PER_SEC` token-bucket layer (loopback traffic
included) with `429` + `Retry-After`, or at minimum add a `just load` threshold and document that
unauthenticated loopback is trusted. Do not implement a distributed limiter for a single instance.

### SEC-3 (P2, S) Authentication failures are not logged or counted

A 401 is visible only in the access log line (which lacks the request ID today, see OBS-1). There is
no counter for failed auth, so credential stuffing against the shared token is invisible.

**Recommendation:** log `WARN` with request ID and path (never the token), add
`customer_hub_auth_failures_total`, and include it in the security dashboard.

### SEC-4 (P2, S) Token storage is persistent by default

`localStorage` is appropriate for a local-first tool but risky on shared machines. The review has
deferred a session-only option twice; it is now a small, well-scoped change: a checkbox in the token
dialog that stores in `sessionStorage` (or memory) and a JS test for both paths.

### SEC-5 (P2, M) No HSTS in-app, no CSP reporting, no Trusted Types

HSTS belongs to the proxy and is documented; CSP reporting and Trusted Types are app-level.
`style-src 'self'` is strict (good), but violations are invisible in production. Trusted Types would
add defence in depth for the DOM-building frontend.

**Recommendation:** add `report-to`/`report-uri` (pointing at a collector or the proxy) in
report-only mode first, then enforce; add `require-trusted-types-for 'script'` once all DOM sinks
are reviewed (the code uses `textContent`/`createElement`, so this is mostly a test-and-enable
change).

### SEC-6 (P2, M) Supply-chain gates are advisory and images are tag-pinned

- `.github/workflows/ci.yml`: Trivy (`continue-on-error`), gitleaks (advisory), dependency review
  (advisory).
- `Dockerfile` uses `rust:1.99.1-slim-bookworm` and `debian:bookworm-slim` by tag, not digest.
- Release artifacts are unsigned; the SBOM is produced only on tags.

**Recommendation:** pin both base images by digest (Dependabot can update), fail the container job
on HIGH/CRITICAL after a triage pass with an ignore file, make gitleaks blocking with an allowlist
for test fixtures, add `cosign sign` + SLSA provenance and a GitHub Release upload, and generate the
SBOM on every build (not only tags). Consider `cargo vet` for the direct dependency set.

### SEC-7 (P3, S) CSV formula guard misses a leading newline

`csv_escape` guards `= + - @ \t \r` but not `\n`. A value beginning with a quoted newline followed
by `=` may still be interpreted by some spreadsheet importers. Add `\n` to the guard set and the
import-time strip; keep the unit test matrix in sync.

---

## 5. Testing and verification

### TEST-1 (P2, S) `app.js` contributes zero measured coverage

The Vitest suite imports the small modules; the orchestration module is excluded because it is not
importable without a DOM boot. After ARCH-5, add tests for `loadCustomers` (abort/race), dialogs
(focus restore, discard), import preview confirm/cancel, toasts, and cross-tab messages. Until then,
add a baseline test that boots `app.js` in jsdom with mocked `fetch` and asserts the first render.

### TEST-2 (P2, M) No fuzzing for newly exposed parsers

The service now parses untrusted CSV, cursors, `If-Match` lists, `Link`-equivalent query input, and
FTS queries. `cargo-fuzz` targets for `Cursor::decode_scoped`, `parse_csv_rows`, `fts_query`,
`escape_like`, and `is_valid_email` would find panics/quadratic behaviour cheaply. Run 60 s nightly
and keep the corpus.

### TEST-3 (P2, M) Pagination invariants are not property-tested

There is no test that walks every page of a randomized dataset (cursor and offset, with/without
filters, following the `Link` header) and asserts no duplicates, no gaps, and a stable total. This
is the highest-value property test for the API; `proptest` is already a dependency.

### TEST-4 (P2, M) No fault-injection or lifecycle tests

Missing coverage for: audit write failure rolling back the mutation, disk-full/short-write
behaviour, `SQLITE_BUSY` under an external writer, draining readiness (`SIGTERM` → `503` → exit),
probe metric classification, and access-log fields. The transaction and drain code paths are
exactly where silent regressions are most costly.

### TEST-5 (P2, M) No migration fixture matrix

`tests/db.rs` covers a fresh migrate and one upgrade path, but not “database at each released
schema version upgrades to current and stays queryable”. Check in tiny v1…v5 fixtures, upgrade each
in a loop, and run a smoke query plus `PRAGMA integrity_check`/FTS integrity. Combine with a
nightly job that builds the previous tag's binary, creates data, and opens it with the new binary.

### TEST-6 (P2, S) Accessibility coverage is three page states

Axe runs on the light page, the dark page, and the Swagger page. Dialogs (create/edit, delete,
token), the detail drawer, history timeline, bulk bar, error/empty states, and the import preview
toast are not checked.

**Recommendation:** one axe assertion per state/project (or a shared `expectNoA11yViolations`
helper), including 200% zoom and both themes. Keep `prefers-reduced-motion` enabled for
deterministic contrast, as the current theme test does.

### TEST-7 (P2, M) No visual regression coverage

Layout regressions at 402/448/desktop widths are exactly the kind of change unit tests miss. Add
Playwright screenshots for the table, detail drawer, bulk bar, dialogs, empty/error states, and dark
theme, with a small baseline set per project (Chromium only to avoid cross-engine noise).

### TEST-8 (P2, M) CI: advisory gates, duplicated work, uncached browsers, unpinned Newman

- Mutation floor is 60 with `advisory: true`; the full run is weekly.
- Load test is advisory, runs against an empty database, and does not gate.
- Trivy, gitleaks, and dependency review are advisory.
- Playwright browsers are installed on every run (no cache), and `npx --yes newman@6.2.3` downloads
  at runtime instead of being locked in `package.json`.
- `check` runs debug tests and then a full release rebuild; the e2e job runs unit tests twice.

**Recommendation:** cache `~/.cache/ms-playwright` keyed by the Playwright version; add newman as a
devDependency and run it via the lockfile; run `cargo test --release` only on `main`/nightly; split
the check job into `lint`/`test` parallel jobs; raise the mutation floor to 70+ and enforce after a
stable week; seed 50k rows for k6 and parse `summary.json` against p95/error thresholds; add
`osv-scanner`/`trivy fs` for lockfiles and CodeQL/Semgrep for Rust+JS; make gitleaks blocking with an
allowlist.

### TEST-9 (P3, S) Browser coverage gaps

No E2E for CSV import through the UI (API tests cover CSV), import preview cancel, history
“Load older”, following a `Link` header, or the offline queue (not implemented). Firefox is opt-in
only. Add the missing paths and run the mobile projects on main only if runtime matters.

### TEST-10 (P3, S) No access-log/metrics/readiness contract tests

Add a test subscriber that captures logs, assert the access line fields (including request ID) and
that probes fail loudly; assert `customer_hub_errors_total` does not increase for a draining 503;
and snapshot the readiness 503 bodies after OBS-2.

### TEST-11 (P3, S) Local/CI parity

`just verify` is close to CI but not identical (CI runs release tests, e2e, container). Add a
`scripts/check-ci-parity.mjs` that compares the `just` recipes referenced by CI with the workflow
steps, or make CI invoke `just` with a tool-install preamble.

### TEST-12 (P3, M) Load testing does not model the real workload

`scripts/load.js` runs 10 readers + 2 writers against an empty DB for 30 s, with no search, export,
or import, and no failure gate. Seed 50k rows, add FTS search and export, record p95 by endpoint,
and fail on regression against a checked-in baseline. Use the app histogram rather than proxy-only
p95.

### TEST-13 (P3, S) No Windows test matrix

Release artifacts are built for Windows but tests are skipped there. The startup tests use Unix
signals; add a Windows job that runs the library/unit tests and the `version`/`check-config` CLI
paths, or drop the Windows artifact.

---

## 6. Operations, deployment, and release

### OPS-1 (P2, M) Backup verification is checksum/integrity only

`scripts/verify-backup.sh` checks the sha256 and `PRAGMA integrity_check`, and the drill compares row
counts. It does not verify:

- the applied migration version (`_sqlx_migrations`),
- FTS index integrity (`INSERT INTO customer_search(customer_search) VALUES('integrity-check')`),
- a sample row's field values,
- that the binary can actually open the restored copy and serve readiness.

**Recommendation:** extend the drill to run the FTS integrity command, compare
`_sqlx_migrations` max version, compare a sample row, and (optionally) start the release binary
against the restored file on an ephemeral port and hit `/health/ready` + one API read. Add the drill
to the nightly schedule, not only the manually triggered check.

### OPS-2 (P2, S) Alerts do not use the application metrics

`docs/monitoring.md` and `deploy/prometheus-alerts.yml` measure p95/5xx from Traefik. The app now
exports a histogram, schema version, and table gauges, but no alerts use them.

**Recommendation:** add:
- `histogram_quantile(0.95, sum by (le, route_class) (rate(customer_hub_request_duration_ms_bucket[5m]))) > 1`
- `customer_hub_schema_version != <expected>` (or `absent`)
- `increase(customer_hub_auth_failures_total[5m]) > 10`
- backup verify failure (textfile or systemd `OnFailure`)
and a short SLO section (availability, p95, error budget) in `docs/monitoring.md`.

### OPS-3 (P2, M) Migrations run only at startup, with no pre-deploy gate

A bad migration takes the service down at deploy time; there is no CI step that runs migrations
against a copy of a realistic database, and no maintenance-window procedure beyond the runbook.

**Recommendation:** add a CI/nightly job that runs `customer-hub migrate --dry-run` and then
`migrate` against a vN fixture, asserts the schema version, and runs the API smoke suite. Document a
deploy checklist: backup → `migrate --dry-run` → apply → readiness → smoke. Keep forward-only.

### OPS-4 (P2, M) Release artifacts are not signed or published; images are tag-pinned

The release workflow builds tarballs, a checksum, and an SBOM artifact, but does not create a GitHub
Release, sign artifacts, attest provenance, or pin base images by digest.

**Recommendation:** create a GitHub Release, upload artifacts + SBOM, sign with `cosign`
(keyless OIDC), generate SLSA provenance, and pin both base images by digest with Dependabot updates.
Add an image digest to the release notes.

### OPS-5 (P3, S) No systemd watchdog or readiness-aware restart

`customer-hub.service` has `Restart=on-failure` but no `WatchdogSec` (the app does not implement
sd_notify) and no `ExecStartPost` readiness check. A process that is alive but wedged keeps running.

**Recommendation:** either add sd_notify + `WatchdogSec` (small app change) or add an
`ExecStartPost=/opt/customer-hub/customer-hub healthcheck` with `Restart=on-failure` (it will still
only trigger on exit). Document the choice.

### OPS-6 (P3, S) Log/PII retention is policy-only

Logs contain paths and status but not bodies; headers are not logged. Backup and log retention are
documented but not enforced by configuration in the repository.

**Recommendation:** add a `docs/retention.md` matrix (data type, location, retention, deletion
mechanism) and a scheduled purge example. Consider a log-scrubbing test that asserts customer
fields never appear in a captured access log.

---

## 7. Product gaps (prioritized)

These were deferred in earlier rounds and remain the largest functional gaps:

1. **Duplicate merge** — detection exists; no merge action with field conflict resolution and audit.
2. **CSV/JSON import job status + async import** — 1,000 rows is synchronous; larger imports need a
   job endpoint (`202 + Location`) and progress.
3. **Webhooks/outbox** — `customer_events` is an append-only feed; a signed webhook with replay and
   `GET /events` polling are low-effort extensions.
4. **Tags/segments and bulk field edits** — the most common CRM-shaped request; needs a schema and
   filter support.
5. **Select-all-matching** — the UI can only select loaded rows; a server-side bulk-by-filter mode
   avoids loading every page.
6. **Offline queue / PWA** — the server already supports idempotent creates; an IndexedDB queue
   makes flaky connections safe.
7. **Session-only token** (SEC-4) and **saved views** — small UX wins.
8. **GDPR export/erase by customer** — per-customer export and a purge-with-audit path.
9. **Streaming export** and **request-body decompression** — scale/ops items.
10. **RBAC/API keys** — see SEC-1.

---

## 8. Roadmap

### Now (1–2 weeks; correctness and risk)

| Item | Effort | Done when |
| --- | --- | --- |
| OBS-1 access-log request ID + levels | S | A log-capture test asserts all fields and probe behavior |
| OBS-2 typed readiness bodies + OpenAPI | S | Contract test covers 200/503 variants |
| PERF-1 history index | S | `EXPLAIN QUERY PLAN` test shows the customer/id index |
| SEC-1 token rotation minimum (`AUTH_TOKENS` + principal) | M | Two tokens can overlap; audit records the name |
| TEST-2 fuzz CSV/cursor/FTS | M | Nightly 60 s targets in CI, no crashes |
| TEST-4 fault injection + drain test | M | Audit failure rolls back; SIGTERM yields 503 before exit |
| TEST-5 migration fixtures | M | v1…v5 upgrade loop passes |
| TEST-6 a11y per state | S | Axe runs on every dialog/drawer/state |
| OPS-1 drill verification depth | S | FTS/migrations/sample row checked in CI |
| OPS-2 alerts from app metrics | S | New rules committed and linted |

### Next (this quarter; maintainability and scale)

- ARCH-1/ARCH-2 mutation helper + split `routes.rs`/`repository.rs`/`tests/api.rs`.
- ARCH-5/ TEST-1 split `app.js` and add jsdom tests; enable `strictNullChecks` incrementally.
- PERF-2/PERF-3/PERF-4 normalized duplicate keys, short-search plan, single-query list.
- OBS-4/ OBS-5 OpenAPI headers/media types + API changelog + `oasdiff`.
- TEST-7 visual regression; TEST-8 CI caching, pinned Newman, sharded jobs, enforced mutation/load.
- SEC-2/3/5/6 rate limiting, auth-failure metrics, CSP reporting, supply-chain enforcement.
- OPS-3/4 migration gate, signed release, digest pins.
- Product: duplicate merge, async import, outbox/webhooks.

### Later (next two quarters)

- Postgres/storage port, multi-instance design, outbox consumer.
- Tags/segments, bulk field edit, select-all matching, saved views, audit revert.
- Offline queue/PWA, streaming exports, request decompression.
- SLOs, error budgets, on-call runbooks, chaos drills.

---

## 9. What not to change

- The modular monolith and the “one process, one SQLite file” boundary are right for this product.
- The error envelope, request IDs, ETags/`If-Match`, scoped cursors, transactional audit writes, and
  idempotency binding are strong foundations; extend them rather than replacing them.
- The offline, no-build frontend and vendored Swagger UI are deliberate and valuable.
- The deployment hardening (systemd, Compose, Traefik) is better than most projects at this size.

---

## Appendix — evidence collected

```text
# access log (live run)
INFO customer_hub::api: request completed method=GET path=/js/bulk.js status=304 latency_ms=1
INFO customer_hub::api: request completed method=GET path=/favicon.ico status=404 latency_ms=0
# no request_id field; static 304/404 at INFO

# history page plan
EXPLAIN QUERY PLAN SELECT id FROM customer_events
  WHERE customer_id = 1 AND id < 999 ORDER BY id DESC LIMIT 51;
SEARCH customer_events USING INTEGER PRIMARY KEY (rowid<?)

# duplicate detection plan
EXPLAIN QUERY PLAN SELECT 'phone', lower(trim(phone)) FROM customers
  WHERE deleted_at IS NULL AND phone IS NOT NULL AND trim(phone) <> ''
  GROUP BY lower(trim(phone)) HAVING COUNT(*) > 1;
SCAN customers USING INDEX idx_customers_active_status
USE TEMP B-TREE FOR GROUP BY

# short-term search plan
EXPLAIN QUERY PLAN SELECT id FROM customers
  WHERE deleted_at IS NULL AND search_text LIKE '%ad%'
  ORDER BY created_at DESC, id DESC LIMIT 51;
SCAN customers USING INDEX idx_customers_active_created
```

Additional facts: `src/customer/routes.rs` = 1,434 lines with 7 transaction blocks and 8 audit
calls; `static/app.js` = 1,551 lines; `tests/api.rs` = 2,637 lines; axe runs in 2 customer states +
1 Swagger state; Playwright browsers are not cached; Newman is not pinned in `package.json`;
Trivy, gitleaks, dependency review, load, and mutation scoring are advisory; base images are
tag-pinned.
