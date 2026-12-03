# Customer Hub

A self-contained customer directory built with **Rust**, **Axum**, **SQLite**, and a
responsive vanilla JavaScript frontend. The Rust server hosts both the JSON REST API and the
browser UI, so there is no separate frontend build step.

## Features

- Create, read, update, soft-delete, restore, and audit customer records
- Search by name, email, company, or phone with SQLite FTS5 trigram search
- Filter by customer status, sort, and page with offset or keyset cursors
- Trash view, per-row undo/restore, persisted audit history, and idempotent creates
- Bulk status/delete/restore, JSON/CSV import with dry-run preview, CSV/JSON export with
  completeness headers, and duplicate detection
- Paginated audit history and an incremental `/api/v1/events` feed for integrations
- Transactional mutations: rows, version bumps, and audit events commit together
- Cursor pagination bound to its search/status/trash scope, with faceted status counts
- Drain-aware readiness, schema-version checks, and structured INFO access logs
- Opt-in CORS, named bearer tokens with read/write roles, per-token audit actors, and a
  session-only token option
- `purge`/`migrate --dry-run`, a maintenance audit trail, and retention guidance
- Optimistic concurrency using versions, `ETag`, `If-Match`, and conditional deletes
- Dashboard counts scoped to the active search/trash view
- Case-insensitive unique emails for active records; soft-deleted emails can be reused
- Server-side validation with stable JSON error codes and request IDs
- SQLite migrations applied automatically at startup
- Responsive, accessible frontend with URL-synced filters, detail drawer, dark mode, and bulk actions
- Versioned REST API under `/api/v1` with OpenAPI + offline Swagger UI
- Separate liveness and readiness probes, build-version endpoint, and Prometheus metrics
- Request IDs, timeouts, panic logging/recovery, security headers, compression, and cache policy
- Optional bearer-token gate (`AUTH_TOKEN`), Host/Origin validation, fail-closed public bind, and `0600` files
- Structured text or JSON logs
- Unit, integration, contract, database, smoke, startup, JavaScript DOM/API, and browser E2E tests
- CI with coverage, lint/typecheck, accessibility checks, dependency policy, container smoke, and mutation testing
- Dockerfile, Docker Compose, systemd unit, multi-platform release packaging, and online-backup tooling

## Quick start

Requires Rust 1.99.1, pinned in `rust-toolchain.toml`; `rustup` installs it automatically.
Node.js 22+ is only needed for the browser tests.

```bash
cargo run
```

Open <http://localhost:3000>. The database is created automatically at
`data/customer-hub.db`.

On first launch the directory is empty. Use **New customer** to add a record.

### Configuration

Copy `.env.example` to `.env` if you want to change the defaults:

```dotenv
HOST=127.0.0.1
PORT=3000
STATIC_DIR=static
LOG_FORMAT=text
ALLOW_PUBLIC_BIND=false
ALLOWED_HOSTS=localhost,127.0.0.1,::1
# AUTH_TOKEN=replace-with-16-or-more-characters
# AUTH_TOKENS=alice:read:replace-with-16-or-more-characters,bob:write:another-16-or-more-chars
# AUTH_ACTOR=api
# CORS_ALLOWED_ORIGINS=https://app.example.com
DATABASE_URL=sqlite://data/customer-hub.db
DB_MAX_CONNECTIONS=5
DB_BUSY_TIMEOUT_MS=5000
DB_SYNCHRONOUS=normal
REQUEST_TIMEOUT_SECS=15
SHUTDOWN_TIMEOUT_SECS=10
SHUTDOWN_DRAIN_SECS=2
MAX_BODY_BYTES=2097152
RUST_LOG=customer_hub=info,tower_http=info
```

`HOST` defaults to `127.0.0.1`, so the app is only reachable from this machine. Binding a
non-loopback address requires `ALLOW_PUBLIC_BIND=1`, and `ALLOWED_HOSTS` must list the
hostnames/IPs clients use in the `Host` header (use `*` only behind a proxy that enforces
them). Requests with a foreign `Origin` on state-changing methods are rejected.
Set `AUTH_TOKEN` (16+ characters) to require `Authorization: Bearer <token>` on API requests;
health, version, OpenAPI, metrics, docs, and the static UI stay public. `AUTH_TOKENS` offers named
tokens with `read`/`write` roles and per-token audit actors, so a token can be rotated by adding a
new entry and removing the old one after clients move. If neither is set, the app remains a
local-first, unauthenticated service and should stay behind a trusted proxy.
`DATABASE_URL` parent directories are created automatically. `STATIC_DIR` defaults to `static/`
in the working directory, then falls back to `static/` next to the executable. Set
`LOG_FORMAT=json` for structured production logs. Migration files are embedded into the binary
at compile time.

Requests time out after `REQUEST_TIMEOUT_SECS`, bodies are capped at `MAX_BODY_BYTES`, and
graceful shutdown drains connections for at most `SHUTDOWN_TIMEOUT_SECS`. On `SIGTERM` readiness
starts returning `503 draining` for `SHUTDOWN_DRAIN_SECS` before the listener closes, so a load
balancer can stop routing. `DB_SYNCHRONOUS=full` flushes every commit instead of relying on WAL's
normal mode, trading write throughput for durability across an OS crash.

`AUTH_ACTOR` labels audit events for the legacy single token (at most 64 characters, no control
characters); named `AUTH_TOKENS` use their own names instead. `CORS_ALLOWED_ORIGINS` is a comma-separated list of absolute origins (for
example `https://app.example.com`); it is empty by default, which keeps cross-origin browser
access closed. Access logs are emitted at INFO for API and navigation requests with method, path,
status, latency, and the request ID; successful static assets are logged at DEBUG so a page load
does not flood the log.

To reset the local database:

```bash
rm data/customer-hub.db
cargo run
```

## REST API

All request and response bodies use JSON. Customer fields are camelCase. The API is versioned:
every endpoint lives under `/api/v1`. Unversioned `/api/...` paths return a JSON `404` that
points at the versioned routes.

| Method | Endpoint | Description |
| --- | --- | --- |
| `GET` | `/api/v1/health` | Readiness check (alias of `/health/ready`) |
| `GET` | `/api/v1/health/live` | Liveness check; does not touch the database |
| `GET` | `/api/v1/health/ready` | Readiness check: database connectivity, schema version, and drain state |
| `GET` | `/api/v1/version` | Build version, API version, and applied/expected schema version |
| `GET` | `/api/v1/openapi.json` | OpenAPI 3.1 contract for every endpoint |
| `GET` | `/api/v1/metrics` | Prometheus text metrics |
| `GET` | `/api/v1/docs` | Redirect to `/swagger.html` |
| `GET` | `/api/v1/customers` | List customers; `q`, `status`, `limit`, `offset`, `cursor`, `sort`, `deleted` |
| `GET` | `/api/v1/customers/stats` | Counts by status, optionally filtered |
| `GET` | `/api/v1/customers/duplicates` | Likely duplicates by phone or name; `X-Result-Truncated` reports caps |
| `GET` | `/api/v1/customers/{id}` | Fetch one active customer |
| `POST` | `/api/v1/customers` | Create a customer; supports `Idempotency-Key`; returns `Location` |
| `PUT` | `/api/v1/customers/{id}` | Replace a customer; supports `If-Match` |
| `PATCH` | `/api/v1/customers/{id}` | Update only supplied fields; supports `If-Match` |
| `DELETE` | `/api/v1/customers/{id}` | Move a customer to the trash |
| `POST` | `/api/v1/customers/{id}/restore` | Restore a trashed customer |
| `GET` | `/api/v1/customers/{id}/history` | Paginated audit timeline (`limit`, `before`) |
| `POST` | `/api/v1/customers/bulk` | Bulk delete, restore, or status change |
| `GET` | `/api/v1/customers/export` | CSV or JSON export with `X-Total-Count` and `X-Export-Truncated` |
| `POST` | `/api/v1/customers/import` | JSON or CSV import with per-row results and a validation preview (`?dryRun=true`) |
| `GET` | `/api/v1/events` | Incremental audit feed (`after`, `limit`) for integrations |

Root aliases: `/healthz`, `/readyz`, `/metrics`, `/docs`.

Readiness responses include the current version:

```json
{ "status": "ok", "database": "connected", "apiVersion": "v1" }
```

The OpenAPI document declares `servers: [{ "url": "/api/v1" }]`, so the path entries stay
relative and the version lives in one place.

### Pagination

`GET /api/v1/customers` accepts `limit` (default `50`, maximum `200`), `offset`
(maximum `1,000,000`), `q` (maximum 200 characters), `sort` (for example `last_name` or
`-created_at`), `deleted=true` for the trash, and an opaque `cursor` from `nextCursor`. The
response contains the page, total matches, per-status counts, and the next cursor:

```json
{
  "customers": [],
  "total": 0,
  "limit": 50,
  "offset": 0,
  "hasMore": false,
  "nextCursor": null,
  "statusCounts": { "total": 0, "active": 0, "leads": 0, "inactive": 0 }
}
```

Cursor pagination is available with the default `-created_at` sort; other sorts use offset
pagination. A cursor is bound to the search/status/trash scope and sort that produced it, so
pasting one into a different view returns `422` instead of silently skipping rows. Pages with
more results carry an RFC 8288 `Link: <...>; rel="next"` header that preserves the filters and
sort, using a cursor for the default sort and `offset` for every other sort. `statusCounts`
always describe the search/trash scope and ignore the selected status, which keeps the facet
numbers useful while a filter is active. Create and update payloads reject unknown JSON fields
with `422` and per-field `details`.

### Optimistic concurrency

Each customer has a `version` that starts at `1` and increments on every successful update.
Responses carry `ETag: "<version>"`. Send the version you read back in `If-Match` to prevent
lost updates:

```bash
curl -X PUT http://localhost:3000/api/v1/customers/1 \
  -H 'Content-Type: application/json' \
  -H 'If-Match: "2"' \
  -d '{
    "firstName": "Ada",
    "lastName": "King",
    "email": "ada@example.com",
    "status": "inactive"
  }'
```

A stale version returns `412 Precondition Failed` with `"code": "version_conflict"`. `If-Match`
accepts one or more strong ETags (for example `"1", "2"`) or `*` to require that the resource
exists. Omitting `If-Match` keeps the unconditional replacement behavior for `PUT`; `DELETE`
also supports `If-Match`.

`PATCH` accepts any subset of fields and always guards the read-modify-write with the current
version. Sending `null` for `phone`, `company`, or `notes` clears it; sending `null` for a
required field, an empty patch, or an unknown field is rejected. `GET` supports
`If-None-Match` and returns `304 Not Modified` when the ETag is current.

### Customer shape

```json
{
  "id": 1,
  "firstName": "Ada",
  "lastName": "Lovelace",
  "email": "ada@example.com",
  "phone": "+1 555 0100",
  "company": "Analytical Engines Ltd",
  "status": "active",
  "notes": "Prefers email.",
  "createdAt": "2026-10-31T14:32:08.411Z",
  "updatedAt": "2026-10-31T14:32:08.411Z",
  "version": 1,
  "deletedAt": null
}
```

`phone`, `company`, and `notes` may be `null`. `deletedAt` is set while the record is in the
trash. `status` is required on write and must be `lead`, `active`, or `inactive` (it defaults to
`lead` when omitted).

### Create a customer

```bash
curl -X POST http://localhost:3000/api/v1/customers \
  -H 'Content-Type: application/json' \
  -d '{
    "firstName": "Ada",
    "lastName": "Lovelace",
    "email": "ada@example.com",
    "phone": "+1 555 0100",
    "company": "Analytical Engines Ltd",
    "status": "active",
    "notes": "Prefers email."
  }'
```

### List, search, and filter

```bash
curl 'http://localhost:3000/api/v1/customers'
curl 'http://localhost:3000/api/v1/customers?q=lovelace'
curl 'http://localhost:3000/api/v1/customers?status=active'
```

```json
{
  "customers": [],
  "total": 0
}
```

Search is case-insensitive and splits on whitespace: every term must match somewhere in the
name, email, company, or phone, in any order (`?q=lovelace ada`). When any term is shorter than
three characters the whole query uses a substring `LIKE` per term, still requiring every term,
because the trigram index needs at least three.

### Update and delete

```bash
curl -X PUT http://localhost:3000/api/v1/customers/1 \
  -H 'Content-Type: application/json' \
  -d '{
    "firstName": "Ada",
    "lastName": "King",
    "email": "ada@example.com",
    "status": "inactive"
  }'

curl -X DELETE http://localhost:3000/api/v1/customers/1

# Trash view and restore
curl 'http://localhost:3000/api/v1/customers?deleted=true'
curl -X POST http://localhost:3000/api/v1/customers/1/restore

# Audit timeline (newest first, with a keyset cursor)
curl 'http://localhost:3000/api/v1/customers/1/history?limit=25'
curl 'http://localhost:3000/api/v1/customers/1/history?limit=25&before=41'

# Incremental events feed for scripts and webhook senders
curl 'http://localhost:3000/api/v1/events?after=0&limit=100'
```

`DELETE` soft-deletes: the row moves to the trash, its email can be reused, and it can be
restored. A hard purge is intentionally not exposed over HTTP.

Errors use a consistent response shape with a stable machine-readable code and the same request
ID as the `X-Request-Id` header:

```json
{
  "error": "Enter a valid email address, for example name@company.com.",
  "code": "validation_failed",
  "requestId": "2f0f1c3e-..."
}
```

| Status | Code | Meaning |
| --- | --- | --- |
| `400` | `bad_request` | Malformed JSON syntax, path parameter, or header |
| `401` | `unauthorized` | `AUTH_TOKEN` is set and the bearer token is missing/wrong |
| `403` | `origin_not_allowed` / `forbidden` | Cross-origin state-changing request, or a read-only token attempted a mutation |
| `404` | `not_found` | Customer not found |
| `405` | `method_not_allowed` | HTTP method not supported by the endpoint |
| `408` | `request_timeout` | The request exceeded `REQUEST_TIMEOUT_SECS` |
| `409` | `email_conflict` | Email already exists |
| `409` | `idempotency_conflict` | `Idempotency-Key` reused with a different body |
| `412` | `version_conflict` | Customer changed since `If-Match` was read |
| `413` | `payload_too_large` | Request body exceeds the 2 MB limit |
| `415` | `unsupported_media_type` | Content type is not `application/json` |
| `421` | `host_not_allowed` | `Host` is not in `ALLOWED_HOSTS` |
| `422` | `validation_failed` | Validation failed; `details` maps fields to messages |
| `500` | `internal_error` | Database or server failure |
| `503` | `draining` / `unready` | Shutdown drain or schema-version mismatch |

Framework-generated errors (bad path parameters, unsupported methods, and media types) are
normalized into the same JSON shape, with `Content-Type: application/json`, even when the
client accepts gzip. Malformed JSON syntax returns `400`; a well-formed body with an unknown or
missing field, or a value that fails domain validation, returns `422` with a `details` object
such as `{"email": "Enter a valid email address..."}`.

## Development

Install [`just`](https://github.com/casey/just) for the one-command gate, or run the equivalent
`cargo` commands directly:

```bash
just check          # fast feedback: fmt, clippy, and tests
just verify         # fmt, clippy, machete, docs, tests, lint, typecheck, OpenAPI/Postman checks
just coverage       # Rust line/region/function coverage gate (80% each)
just test-unit-coverage # JS coverage gate (85/85/90/75)
just e2e            # JS unit/typecheck + Playwright desktop, iPhone, Pixel, WebKit + axe (Firefox opt-in)
just postman        # start a temp server and run the Postman collection
just lint-frontend  # ESLint and HTML validation
just security       # cargo-deny and ShellCheck
just pipeline-lint  # actionlint, hadolint, Compose config
just audit          # npm audit (high severity)
```

```bash
cargo fmt --all --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo machete
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --document-private-items
cargo test --locked --all-targets
cargo test --locked --doc
```

### Rust documentation

The crate is documented for both consumers and maintainers. Public items are enforced with
`#![deny(missing_docs)]`; private helpers and test harnesses are enforced with
`clippy::missing_docs_in_private_items`. Build the full documentation, including private items,
with:

```bash
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --document-private-items --open
```

Module-level docs explain the layering and trade-offs, while type/function docs describe
preconditions, status mapping, SQL safety boundaries, and the reason for each design choice.

### Static analysis

| Tool | Scope | Command |
| --- | --- | --- |
| rustfmt | Rust formatting | `cargo fmt --all --check` |
| Clippy | Rust lints, all targets/features | `cargo clippy --locked --all-targets --all-features -- -D warnings` |
| cargo-machete | Unused Rust dependencies | `cargo machete` |
| rustdoc | Public and private docs, links, and doc tests | `RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --document-private-items` |
| Documentation lint | Missing public/private docs | `#![deny(missing_docs)]` + `clippy::missing_docs_in_private_items` |
| cargo-deny | Advisories, licenses, bans, sources | `cargo deny check` |
| ESLint | Frontend JavaScript safety and correctness | `npm run lint:js` |
| html-validate | HTML structure and accessibility basics | `npm run lint:html` |
| tsc | JSDoc/API type checking of frontend modules | `npm run typecheck` |
| Spectral | OpenAPI schema lint | `npm run lint:openapi` |
| Postman coverage | Every OpenAPI operation has a collection request | `npm run check:postman-openapi` |
| Newman | Executes the full Postman collection | `just postman` |
| npm audit | JavaScript dependency vulnerabilities | `npm audit --audit-level=high` |
| ShellCheck | Shell scripts | `shellcheck scripts/*.sh` |
| actionlint | GitHub Actions workflows | `actionlint` |
| hadolint | Dockerfile | `hadolint Dockerfile` |

The verification suite has these layers:

| Layer | Command | Location | Covers |
| --- | --- | --- | --- |
| Unit | `cargo test --lib` | `#[cfg(test)]` modules in `src/` | Config/auth/public-bind rules, validation, property tests, email/status rules, cursors, ETags |
| Integration | `cargo test --test api` | `tests/api.rs` | CRUD, FTS search, scoped cursors, soft delete/restore, paginated history, events feed, bulk, JSON/CSV import with dry run, export truncation and round trip, duplicates, idempotency, auth, metrics, request-ID sanitisation, preconditions, gzip errors, Host/Origin, concurrency |
| Contract | `cargo test --test contract --test openapi` | `tests/contract.rs`, `tests/openapi.rs` | Frontend/module drift, relative OpenAPI servers, checked-in schema snapshot |
| Database | `cargo test --test db` | `tests/db.rs` | Parent-directory creation, private file modes, migrations/upgrade path, schema-version agreement, query-plan regression, online backups, integrity/overwrite checks |
| Smoke | `cargo test --test smoke` | `tests/smoke.rs` | Real TCP server, on-disk SQLite, migrations, static frontend, system routes, bearer gate, restart persistence |
| Startup | `cargo test --test startup` | `tests/startup.rs` | Invalid `PORT`/`HOST`/`LOG_FORMAT`, public-bind refusal, busy port, CLI healthcheck, graceful `SIGTERM` |
| JavaScript unit | `npm run test:unit` | `tests/js/` | Formatting, DOM-safe rendering/XSS, API errors/PATCH/restore/bulk/import/export, detail/history, URL state, validation, theme, selection, chunking |
| JavaScript coverage | `npm run test:unit:coverage:enforce` | `test-results/js-coverage/` | Statements/lines 85%, functions 90%, branches 75% |
| Type check | `npm run typecheck` | `tsconfig.json` | JSDoc types against generated OpenAPI types |
| Documentation links | `npm run lint:docs` | `scripts/check-doc-links.mjs` | Every relative Markdown link and image resolves |
| OpenAPI/Postman | `npm run lint:openapi` + `npm run check:postman-openapi` + `just postman` | `spectral.yaml`, `postman/` | Schema lint, endpoint coverage, 27 live requests |
| Browser E2E | `npx playwright test` | `tests/e2e/` | CRUD, search/sort, trash/restore/undo, detail/history retry, bulk, import/export, authenticated download, errors/retry, dark mode, URL state, axe; desktop Chromium/WebKit, iPhone 17 (WebKit), Pixel 10 Pro XL (Chromium) |
| Container smoke | `just docker-smoke` | `Dockerfile`, `compose.yaml` | Image build, non-root runtime, readiness healthcheck |

`cargo test` runs the Rust layers (158 tests at the time of writing, plus 92 JavaScript unit
tests and 88 browser tests). They bind ephemeral ports and use temporary databases, so they need
no fixed port and leave no state behind.

The browser suite needs Node.js 22+, Chromium, and WebKit. It runs four projects by default:
desktop Chromium, desktop WebKit, `mobile-ios` (iPhone 17, WebKit, 402pt), and `mobile-android`
(Pixel 10 Pro XL, Chromium, 448pt). The two mobile widths sit on opposite sides of the app's
430px layout breakpoint. Firefox is opt-in with `PLAYWRIGHT_FIREFOX=1` (CI enables it):

```bash
npm ci --ignore-scripts
npx playwright install chromium webkit
# optional: npx playwright install firefox
cargo build
npm run lint
npm run typecheck
npm run test:unit
npx playwright test
# mobile projects only:
npm run test:e2e:mobile
# optional: PLAYWRIGHT_FIREFOX=1 npx playwright test
```

### API documentation

OpenAPI documentation is built in:

- Interactive Swagger UI: <http://localhost:3000/swagger.html>
- OpenAPI 3.1 document: <http://localhost:3000/api/v1/openapi.json>
- Checked-in snapshot: `tests/snapshots/openapi.json`

The Swagger UI assets are vendored into `static/swagger/` so the docs work offline and under the
strict CSP. Refresh them after upgrading `swagger-ui-dist`:

```bash
npm run generate:docs
```

Generated TypeScript types for the API live in `static/js/api-types.d.ts`. Regenerate them after
changing the OpenAPI snapshot:

```bash
npm run generate:api
```

### Postman collection

Import both files from `postman/`:

- `CustomerHub.postman_collection.json`
- `CustomerHub.postman_environment.json`

Select the **Customer Hub Local** environment and run the collection in order with the
Collection Runner. The create request stores `customerId`, `customerVersion`, `customerEmail`,
and `customerStatus`; later requests use them for paths and `If-Match`. The collection uses
Bearer auth with the `bearerToken` environment variable: leave it empty for the default local
mode, or set it to the server's `AUTH_TOKEN`. Keep `baseUrl`/`rootUrl` on `127.0.0.1` or
`localhost` so the `Host` check passes, and do not add an `Origin` header.

Optional load testing uses [k6](https://k6.io/):

```bash
k6 run scripts/load.js
```

Update the OpenAPI snapshot intentionally after changing the contract:

```bash
just openapi
```

CI (`.github/workflows/ci.yml`) runs formatting, Rust/JavaScript/HTML/shell/workflow/Dockerfile
linting, OpenAPI lint, Postman/OpenAPI coverage, Newman, JSDoc type checking, documentation
checks, Rust and JavaScript tests, coverage, browser E2E (desktop Chromium/WebKit, iPhone 17,
Pixel 10 Pro XL, and opt-in Firefox), container smoke,
`cargo-deny`, `npm audit`, secret scanning, and dependency review on every push and pull request.
`.github/workflows/mutation.yml` mutates changed lines on pull requests and runs the sharded full
suite weekly with an advisory score report. `.github/workflows/security.yml` re-checks advisories
weekly, `.github/workflows/load.yml` runs a nightly k6 profile, and the release workflow emits a
CycloneDX SBOM. Dependabot keeps Cargo, npm, Docker, and pinned actions current.

Project layout:

```text
src/
  main.rs          CLI subcommands, logging, graceful shutdown deadline
  lib.rs           public modules, API constants, AppState
  config.rs        typed environment configuration and validation
  db.rs            pool, migrations, pragmas, backups, shutdown
  error.rs         JSON error responses, stable codes, request IDs, unit tests
  metrics.rs       Prometheus request/error/latency counters
  api/
    mod.rs         router, health probes, OpenAPI, auth, middleware
  customer/
    mod.rs         module re-exports
    model.rs       domain types, validation, pagination filters, tests
    repository.rs  SQL and row mapping
    routes.rs      thin Axum handlers and If-Match parsing
static/
  index.html       frontend shell
  swagger.html     offline Swagger UI page
  styles.css       responsive UI
  app.js           application wiring
  js/api.js        API client, auth header, idempotency helpers
  js/constants.js  shared defaults
  js/detail.js     detail drawer + history timeline
  js/format.js     display helpers
  js/icons.js      inline SVG helpers
  js/render.js     DOM-safe table/empty-state rendering
  js/selection.js  bulk selection state
  js/store.js      UI state
  js/theme.js      dark/light/system theme
  js/url-state.js  URL filter/page sync
  js/validation.js field validation + dirty-form helpers
  js/api-types.d.ts generated OpenAPI types
  swagger/         vendored Swagger UI CSS/JS assets
postman/
  CustomerHub.postman_collection.json
  CustomerHub.postman_environment.json
migrations/
  0001_init.sql
  0002_version_and_pagination_indexes.sql
  0003_search_text.sql
  0004_soft_delete_audit_idempotency.sql
  0005_customer_fts.sql
tests/
  api.rs           integration tests through the router
  contract.rs      frontend/OpenAPI drift checks
  openapi.rs       OpenAPI snapshot test
  db.rs            database lifecycle and backup tests
  smoke.rs         real-server smoke test over TCP
  startup.rs       process configuration and shutdown tests
  snapshots/       checked-in OpenAPI contract
  e2e/             Playwright browser and accessibility tests
  js/              Vitest frontend unit tests
deploy/
  customer-hub.service               hardened systemd unit
  customer-hub.env.example           runtime environment template
  customer-hub-backup.service        daily backup unit
  customer-hub-backup.timer
  customer-hub-backup-verify.service restore-drill unit
  customer-hub-backup-verify.timer
  backup.env.example                 encryption/retention overrides
  traefik/                           optional TLS/auth/rate-limit proxy
  prometheus-alerts.yml              readiness/5xx/backup/disk alerts
scripts/
  backup.sh                          consistent online backup, encryption, retention
  verify-backup.sh                   checksum + SQLite integrity of a backup
  prometheus-textfile.sh             DB/backup metrics for node_exporter
  copy-swagger.mjs                   refresh vendored Swagger UI assets
  check-postman-openapi.mjs          Postman/OpenAPI coverage check
  load.js                            k6 read/write load profile
docs/
  architecture.md                    layers, deployment topology, security boundaries
  runbook.md                         operations, TLS/proxy, backup/restore, upgrade
  monitoring.md                      Prometheus scrape config and alerts
  operations-checklist.md            go-live checklist
  quality-review.md                  review findings and remaining roadmap
  api-changelog.md                   consumer-visible API changes and compatibility policy
  retention.md                       data-retention matrix and deletion mechanisms
  project-review-2026-11.md          first full-stack review and implementation status
  project-review-round2.md           post-implementation follow-up review
  project-review-round3.md           third review: observability, performance, security, CI
  final-quality-assessment.md        final scored assessment, evidence, and residual risks
.github/
  workflows/       CI, mutation testing, security, release packaging
  dependabot.yml
Dockerfile         multi-stage image
compose.yaml       hardened local deployment with proxy/backup profiles
justfile           local verification recipes
deny.toml          dependency policy
rust-toolchain.toml pinned compiler and components
playwright.config.ts browser test configuration
vitest.config.mjs  JavaScript unit test configuration
eslint.config.mjs  JavaScript static analysis
.htmlvalidate.json HTML static analysis
tsconfig.json      JSDoc/API type checking
SECURITY.md        threat model and disclosure policy
```

Build a release binary with:

```bash
cargo build --release
./target/release/customer-hub serve
./target/release/customer-hub healthcheck
./target/release/customer-hub --help
```

The binary serves `STATIC_DIR` (default `static/`, relative to the working directory). Run it
from the project root, set `STATIC_DIR` to an absolute path, or ship the `static/` directory
alongside it. All static assets are served `no-cache`, so a deploy is visible after a normal
revalidation instead of depending on a manually bumped cache-busting token.

## Security model

Customer Hub is a single-user, local-first application. `HOST` defaults to `127.0.0.1`, and no
authentication is required unless `AUTH_TOKEN` is set. Treat every caller that can reach the port
as trusted in the default mode. The full threat model, disclosure process, and PII guidance are in
[`SECURITY.md`](SECURITY.md); deployment boundaries are in
[`docs/architecture.md`](docs/architecture.md).

- A non-loopback `HOST` requires `ALLOW_PUBLIC_BIND=1`. `ALLOWED_HOSTS` limits the `Host`
  header (DNS rebinding), and foreign `Origin` headers are rejected on state-changing requests.
  These checks are defense in depth, not authentication.
- If the service must be exposed, terminate TLS and require authentication at a reverse proxy.
  Add rate limiting there as well, since the application does not implement it. The optional
  Traefik `proxy` profile in `compose.yaml` demonstrates TLS, bcrypt basic auth, rate limiting,
  HSTS, and security headers; see [`deploy/traefik/README.md`](deploy/traefik/README.md).
- Set `AUTH_TOKEN` for a simple bearer-token gate when exposing the API; it is not a multi-user
  authorization system. `AUTH_ACTOR` labels the audit trail for that shared token and is bounded
  to 64 printable characters. The API uses no
  cookies, so classic CSRF is not possible; Host/Origin checks cover rebinding and cross-site
  writes. Add session/CSRF handling if cookie auth is added.
- Client-supplied `X-Request-Id` values are accepted only when they are short and URL-safe;
  anything else is replaced with a generated UUID so audit and log correlation cannot be forged.
- CORS is closed unless `CORS_ALLOWED_ORIGINS` lists explicit origins. Wildcards are rejected so
  a token-protected deployment cannot accidentally expose the API to every site.
- API responses carry `Cache-Control: no-store`; static assets use `no-cache` so upgrades are not
  masked by long-lived browser caches.
- Security headers include a strict CSP (`object-src 'none'`, `frame-src 'none'`), `nosniff`,
  `frame-ancestors 'none'`, COOP/CORP, and a restrictive permissions policy.
- Request bodies are limited, requests time out, and panics are logged and converted to JSON 500.
- The SQLite file, WAL/SHM, and backups contain personal data. They are created with mode `0600`;
  the systemd unit also uses `UMask=0077`. Use disk encryption for sensitive data. Backups can be
  encrypted with age or GPG, and retention is configurable.
- Run one application instance per database file. SQLite has a single writer; there is no
  horizontal-scaling mode. Full-disk encryption and an encrypted/immutable offsite backup copy
  are recommended.
- Base images are tagged but not digest-pinned yet. Production releases should pin digests, scan,
  and sign the image in the release pipeline; those steps need external registry/signing secrets.

## Deployment

### Docker

```bash
docker build -t customer-hub .
docker run --rm -p 127.0.0.1:3000:3000 -v customer-hub-data:/data customer-hub
```

Prefer the hardened Compose definition:

```bash
docker compose up --build
```

The image runs as UID/GID `10001`, stores SQLite in the `/data` volume, uses the binary's
`healthcheck` subcommand, and enables `LOG_FORMAT=json`. The port is bound to loopback by
default. The root filesystem is read-only, all capabilities are dropped, and
`no-new-privileges` is set. Set `AUTH_TOKEN` via `-e` or the Compose environment when you need
the shared bearer gate. If you must expose it on a network, add the real hostname/IP to
`ALLOWED_HOSTS` and put an authenticated TLS proxy in front.

### Reverse proxy, TLS, and authentication

The optional `proxy` profile runs Traefik with ACME TLS, HTTP-to-HTTPS redirect, bcrypt basic
auth, rate limiting, HSTS, and security headers:

```bash
cp deploy/traefik/users.example deploy/traefik/users
htpasswd -nB admin > deploy/traefik/users   # prompts; avoids shell history
chmod 600 deploy/traefik/users
# set the public hostname in deploy/traefik/dynamic.yml
ACME_EMAIL=you@example.com docker compose --profile proxy up --build -d
```

Add the public hostname to `ALLOWED_HOSTS` in `compose.yaml`, keeping `127.0.0.1` for the
image healthcheck and `customer-hub` for Traefik's backend healthcheck (for example
`customer-hub.example.com,localhost,127.0.0.1,customer-hub`). The proxy publishes 80/443 and
reaches the app over the Compose network; the app port stays loopback-only. The proxy uses
Traefik's file provider and does not mount the Docker socket. Proxy metrics are exposed on
`127.0.0.1:8080` for Prometheus. See [`deploy/traefik/README.md`](deploy/traefik/README.md) and
[`docs/runbook.md`](docs/runbook.md) for TLS/auth/rate-limit details and alternatives.

### systemd

```bash
sudo useradd --system --user-group --home /opt/customer-hub customer-hub
sudo mkdir -p /opt/customer-hub /var/lib/customer-hub /etc/customer-hub
sudo chown customer-hub:customer-hub /var/lib/customer-hub
sudo cp target/release/customer-hub /opt/customer-hub/
sudo cp -r static /opt/customer-hub/
sudo cp -r scripts /opt/customer-hub/
sudo cp deploy/customer-hub.env.example /etc/customer-hub/customer-hub.env
sudo cp deploy/customer-hub.service /etc/systemd/system/
sudo cp deploy/customer-hub-backup.service deploy/customer-hub-backup.timer \
  deploy/customer-hub-backup-verify.service deploy/customer-hub-backup-verify.timer \
  /etc/systemd/system/
sudo install -m 0600 deploy/backup.env.example /etc/customer-hub/backup.env
sudo systemctl daemon-reload
sudo systemctl enable --now customer-hub
sudo systemctl enable --now customer-hub-backup.timer customer-hub-backup-verify.timer
```

The unit runs with `ProtectSystem=strict`, `NoNewPrivileges`, a private `/proc`, an empty
capability set, and write access limited to `/var/lib/customer-hub`. The backup timer runs the
backup script daily; the verify timer checks the newest backup weekly. The host needs `sqlite3`;
`age` or `gpg` is needed only when backup encryption is enabled.

### Backups

SQLite runs in WAL mode, so copy the database with a consistent online backup rather than
copying the file while it is active:

```bash
./scripts/backup.sh
# or specify a destination
./scripts/backup.sh /var/backups/customer-hub-$(date -u +%Y%m%dT%H%M%SZ).db
```

The script uses `VACUUM INTO`, verifies `PRAGMA integrity_check`, writes a sha256 checksum, and
sets mode `0600`. It derives the database path from `DATABASE_PATH` or `DATABASE_URL`; the
default destination is `<database directory>/backups/`. The Rust helper `db::backup_to` provides
the same operation for programmatic use, and `customer-hub backup <path>` exposes it from the
CLI. The CLI refuses to run when the configured database file does not exist and never applies
migrations, so a mistyped `DATABASE_URL` cannot produce a "successful" empty backup.

Optional encryption and retention:

```bash
BACKUP_ENCRYPTION=age BACKUP_AGE_RECIPIENT=age1... ./scripts/backup.sh
BACKUP_ENCRYPTION=gpg BACKUP_GPG_RECIPIENT=backup@example.com ./scripts/backup.sh --retention=14
./scripts/verify-backup.sh   # checksum + SQLite integrity of the newest backup
```

Encrypted output is `<destination>.age` or `<destination>.gpg`; the plaintext is removed after
encryption succeeds and the checksum covers the final file. Retention defaults to keeping
everything; set `BACKUP_RETENTION` or `--retention N` to prune older sets. Copy backups off the
host and keep keys separate from the backups. Docker can create an unencrypted backup with
`docker compose --profile backup run --rm backup`; use the script on the host for encryption,
retention, and offsite copies. Restore by stopping the service, replacing the database file,
and starting it again; migrations are idempotent. `just restore-drill` backs up the live
database, verifies the copy, and compares row counts; the full procedure is in
[`docs/runbook.md`](docs/runbook.md).

Retention is explicitly operator-driven. `purge` refuses a missing database (it never creates
one) and `customer-hub purge --dry-run` previews how many trashed
customers, audit events, and idempotency records would be removed, and the same command with
`--yes` deletes them and runs `VACUUM`:

```bash
customer-hub purge --dry-run
customer-hub purge --yes --trash-older-than-days 90 --events-older-than-days 365 --idempotency
```

Use `customer-hub migrate --dry-run` to list pending migrations without touching the schema.

### Health probes

Use `/api/v1/health/live` for liveness and `/api/v1/health/ready` for readiness. The readiness
probe checks the database connection, compares the applied migration version with the one compiled
into the binary, and reports `503` while the process is draining; the liveness probe only confirms
the process is serving.

### Monitoring and go-live

[`docs/monitoring.md`](docs/monitoring.md) covers Prometheus scrape examples, the textfile
collector, and alerts for readiness, 5xx rate, p95 latency, database size, backup age, disk
free, and TLS expiry. [`deploy/prometheus-alerts.yml`](deploy/prometheus-alerts.yml) contains
ready-to-load rules. Use [`docs/operations-checklist.md`](docs/operations-checklist.md) before
exposing the service.

> This project has no multi-user authentication or authorization by default. Set `AUTH_TOKEN`
> for a shared bearer-token gate and/or put it behind an authenticated reverse proxy before
> exposing it to the public internet. Binding a non-loopback address requires
> `ALLOW_PUBLIC_BIND=1`, and `ALLOWED_HOSTS` must list the hostnames clients use.

## License

MIT. See [LICENSE](LICENSE).
