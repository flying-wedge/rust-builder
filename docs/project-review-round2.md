# Project review — round 2

**Date:** 2026-11-02
**Scope:** a second pass over the post-implementation tree: backend, transfers, operations, frontend,
deployment, and the verification pipeline.
**Method:** re-read every changed module, exercised the CLI and API against temporary databases,
reproduced the CSV round trip, and ran the full gate set.

The first review is in [`project-review-2026-11.md`](project-review-2026-11.md); its status is
recorded in [`quality-review.md`](quality-review.md). This round focuses on defects and gaps that
appeared *after* that work, plus the remaining production-readiness items that were explicitly
deferred.

---

## Findings at a glance

| ID | Sev | Finding | Status |
| --- | --- | --- | --- |
| R2-1 | P1 | `customer-hub purge` created a missing database (same footgun as `backup` had) | **fixed** |
| R2-2 | P1 | CSV export → import mutated formula-guarded values (`'=cmd` stayed quoted) | **fixed** |
| R2-3 | P2 | Import UI wrote immediately; no way to preview validation failures | **fixed** |
| R2-4 | P2 | `AUTH_ACTOR` accepted unbounded/control-character values | **fixed** |
| R2-5 | P2 | `AppSettings` derived `Debug` and could leak the bearer token | **fixed** |
| R2-6 | P2 | Successful static-asset requests logged at INFO, flooding access logs | **fixed** |
| R2-7 | P2 | Planner statistics were only refreshed at startup/shutdown | **fixed** |
| R2-8 | P2 | `scripts/restore-drill.sh` broke when backup encryption was enabled | **fixed** |
| R2-9 | P2 | No `Link` header, so pagination required clients to rebuild filters | **fixed** |
| R2-10 | P2 | Documentation links were unchecked; dead links could ship | **fixed** |
| R2-11 | P2 | Restore drill was not exercised in CI | **fixed** |
| R2-12 | P2 | No CORS or audit-actor tests | **fixed** |
| R2-13 | P3 | `POST /customers/import` advertises only JSON, not CSV | deferred |
| R2-14 | P3 | List still uses three queries (rows, total, facets) | deferred |
| R2-15 | P3 | No collection ETag/`If-None-Match` | deferred |
| R2-16 | P3 | No request-body decompression | deferred |
| R2-17 | P3 | No session-only token option | deferred |
| R2-18 | P3 | No keyset pagination for non-default sorts | deferred |
| R2-19 | P3 | Export is still capped at 10,000 rows (now advertised) | deferred |
| R2-20 | P3 | `app.js` remains a large integration module | deferred |
| R2-21 | P3 | No strict JS type checking | deferred |
| R2-22 | P3 | No offline queue / select-all-matching | deferred |
| R2-23 | P3 | No multi-user identity or per-user RBAC | deferred |
| R2-24 | P3 | Migration fixture matrix, fuzzing, image signing, load-test gate, blocking gitleaks | deferred |
| R2-25 | P3 | Readiness schema check is defensive only (startup migrates or aborts) | documented |
| R2-26 | P3 | Public metrics scrape runs four small queries | accepted |

---

## Implemented in this round

### R2-1 — `purge` no longer creates a database

`purge` opened the database through the migrating connect path, so a mistyped `DATABASE_URL`
produced a new empty database and reported `would delete: 0 ...`. It now uses
`db::open_existing`, which fails with `database does not exist` and never applies migrations.
A startup test covers the failure and asserts the file was not created.

### R2-2 — CSV guard is removed on import

`csv_escape` prefixes `=`, `+`, `-`, `@`, tab, and carriage-return values with an apostrophe to
defuse spreadsheet formulas. The importer previously kept that apostrophe, so
`export → import` changed `=cmd` to `'=cmd` and `+1 555 0100` to `'+1 555 0100`. `parse_csv_rows`
now strips exactly one guard apostrophe when it is followed by a guarded character; ordinary
values such as `'quoted` are preserved. Unit tests cover both directions.

### R2-3 — Import previews before writing

The UI now calls `POST /customers/import?dryRun=true` first and shows a toast such as
"3 customers ready to import" with an explicit **Import** action, or "2 ready, 1 invalid: …" with
an **Import 2** action. A file with zero valid rows never triggers a write. The API now returns a
`valid` count in `ImportResult` so the preview can describe both sides. The browser test covers
confirming the import.

### R2-4 — `AUTH_ACTOR` validation

Actors are trimmed at read time and validated to 64 characters with no control characters, so a
single environment variable cannot bloat or corrupt audit rows.

### R2-5 — `AppSettings` token redaction

`AppSettings` no longer derives `Debug`; a manual implementation prints
`auth_token: Some("[redacted]")`. A unit test asserts the secret is absent.

### R2-6 — Log levels for static assets

Successful static-file requests are logged at DEBUG; API traffic, navigations, 4xx, and 5xx stay
at INFO/ERROR. This keeps one line per API request without one line per asset in a page load.

### R2-7 — Periodic `PRAGMA optimize`

A background task refreshes planner statistics every six hours and is aborted during shutdown.
Startup and shutdown still run it, so short-lived processes are covered too.

### R2-8 — Restore drill and encryption

The drill forces `BACKUP_ENCRYPTION=none` for its scratch copy, so it also works on hosts whose
production backups are encrypted. CI now runs the drill against a tiny SQLite fixture.

### R2-9 — RFC 8288 `Link` headers

`GET /customers` now sends a `next` link whenever another page exists. It preserves `q`, `status`,
`deleted`, `sort`, and `limit`, and uses `cursor` for the default sort or `offset` for every other
sort. `Link` is also exposed through CORS. Tests follow the cursor link and assert the offset form.

### R2-10 — Documentation link checking

`scripts/check-doc-links.mjs` validates every relative Markdown link/image in the repository
(ignoring external URLs, anchors, fenced code, and vendored Swagger). It runs in `npm run lint`,
`just verify`, and CI.

### R2-11/R2-12 — CI and tests

CI now smoke-tests the restore drill. API tests cover CORS preflight/allowlist behaviour and the
configured audit actor.

---

## Deferred, with reasons

- **R2-13 (OpenAPI CSV media type):** `utoipa` 6 cannot express an alternative request media type
  for one operation without hand-patching the generated document. The endpoint description states
  CSV support; adding a post-generation modifier is possible but lower value than the remaining
  work.
- **R2-14 (single-query list):** would need a window-function row plus a fallback for pages past
  the end; the current three statements are inside one read connection and are fast at realistic
  sizes.
- **R2-15/R2-18 (collection ETags, keyset for all sorts):** both require a stable total/ordering
  token per sort; the cursor format would need a schema and migration path for clients.
- **R2-16 (request decompression):** adds a tower-http feature and changes body-limit semantics;
  a deliberate follow-up with a compressed-body test.
- **R2-17 (session-only token):** UI/product choice about shared kiosks.
- **R2-19 (streaming export):** the truncation headers make the cap safe; streaming needs a
  cursor-chunked writer and content-length/compression decisions.
- **R2-20/R2-21 (`app.js` split, strict JS):** large refactors with browser-test churn; planned as
  a standalone change.
- **R2-22/R2-23/R2-24:** product features and infrastructure that need operator decisions
  (identity provider, durable queues, signing keys) or a nightly budget (fuzzing, migration
  fixtures, load gates, gitleaks allowlist).

---

## Verification

| Gate | Result |
| --- | --- |
| `cargo fmt --check`, `cargo clippy -D warnings` | pass |
| `cargo test --all-targets` | 143 passed |
| `cargo doc` (`-D warnings`) | pass |
| `cargo llvm-cov` | above the 80/80/80 floors |
| `cargo machete` | pass |
| `npm run lint` (JS, HTML, docs links) | pass |
| `npm run typecheck` | pass |
| `npm run test:unit` | 88 passed |
| JS coverage | above the 85/75/90/85 floors |
| `npx playwright test` | 80 passed |
| Spectral / Postman | 0 errors; 19/19 operations, 27 requests |
| `shellcheck scripts/*.sh` | pass |
| `just restore-drill`, purge dry-run/apply | verified manually |
