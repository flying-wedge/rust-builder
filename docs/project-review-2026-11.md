# Project review — Customer Hub

**Date:** 2026-11-02
**Scope:** Rust/Axum service, SQLite schema and migrations, vanilla-JS frontend, tests, CI,
containers, systemd units, backup tooling, and documentation.
**Method:** full read of every source file, then black-box probing of a locally built binary
(HTTP semantics, headers, SQLite query plans, export/import behaviour, log output) and execution
of the repository's own verification gates.

This review is a follow-up to [`quality-review.md`](quality-review.md). Where a finding is already
listed there it is marked **known**; the rest are new. The emphasis is on things that are
observable in the running system rather than style preferences.

> A second pass after this one is in [`project-review-round2.md`](project-review-round2.md).
>
> **Implementation status (2026-11-02):** the P1 findings, the P2 findings, and the targeted P3
> items called out in the roadmap were implemented along with the regression tests they need.
> Deliberately deferred: collection ETags/`Link` headers (A-2), request-body decompression (A-6),
> keyset cursors for every sort (P-6), streaming exports (P-8), multi-user identity/RBAC (S-2,
> beyond the `AUTH_ACTOR` label), session-only tokens (S-6), splitting `app.js` (W-1),
> select-all-matching and offline queues (W-4/W-5), strict JS type checking (W-6), image
> signing/digest pinning (V-7/O-6), fuzzing (V-9), and Markdown/link linting (V-10). The
> bundled `cargo-llvm-cov` 0.9 has no branch threshold, so the Rust gate remains
> lines/regions/functions. Product
> features such as webhooks, tags, merge-duplicates, and async jobs remain product decisions. See
> the status section in [`quality-review.md`](quality-review.md) for the complete list.

---

## TL;DR

Customer Hub is in unusually good shape: strict Rust lints, a real error contract, ETags and
optimistic concurrency, embedded migrations, an offline frontend with no build step, 108 Rust
tests plus 87 JS tests, and a deployment story that most projects at this size never reach. The
recommendations below are therefore mostly **sharp edges and scaling work, not foundations**.

The three things I would fix before the next deploy:

1. **`customer-hub backup` silently creates and migrates a missing database, then reports
   success.** A typo in `DATABASE_URL` produces a "successful" empty backup forever, and the
   backup-age alert stays green. This is the highest-risk operational bug I found.
2. **CSV/JSON export silently truncates at 10,000 rows.** With 11,104 customers the export
   returned exactly 10,000 rows and no signal. Users will believe they have a full copy.
3. **A JSON export cannot be re-imported.** Every row fails with `400 The request body is not
   valid JSON`, even though the endpoint documentation says JSON is "for re-import".

The five highest-leverage improvements:

1. Make export/import a real round trip with streaming, truncation signalling, and a CSV import
   path (D-1, D-2, W-3).
2. Fix the SQLite index/statistics story: the default list sort scans and sorts in a temp B-tree
   until `ANALYZE` runs, and `updated_at`/`company`/`first_name`/`email` have no dedicated
   ordering index (P-1).
3. Add INFO-level access logs with status/latency and a validated request ID; add a draining
   state for readiness (O-1, O-3, S-1).
4. Put the write path in explicit transactions and batch bulk/import, which also makes audit
   atomic and cuts fsyncs (P-3, D-9).
5. Turn the advisory CI gates into enforced ones and add the regression tests that would have
   caught D-1, D-2, D-3, O-1, and S-1 (V-1…V-4).

### Findings index (P1–P2)

| ID | Sev | Finding |
| --- | --- | --- |
| D-1 | P1 | CSV/JSON export silently truncates at 10,000 rows |
| D-2 | P1 | JSON export cannot be re-imported |
| D-3 | P1 | `backup` creates and migrates a missing database, then reports success |
| O-1 | P1 | No access logs at the default INFO level |
| S-1 | P1/P2 | Client-supplied `X-Request-Id` is trusted verbatim |
| P-1 | P1 | Default sort misses its index; four sort columns have none |
| D-4 | P2 | Mixed-length search terms fall back to phrase matching |
| D-5 | P2 | `statusCounts` collapse under a status filter |
| D-6 | P2 | `If-Match: *` on DELETE returns 404 instead of 412 |
| D-7 | P2 | Unknown JSON fields are reported as invalid JSON |
| D-8 | P2 | Idempotency replay ignores a changed payload *(known)* |
| S-2 | P2 | No actor identity, token rotation, or roles |
| S-3 | P2 | `Config`/`AppSettings` can leak the token via `Debug` |
| P-2 | P2 | Three queries per list, plus a redundant frontend `/stats` call |
| P-3 | P2 | Bulk/import run as N autocommits under one lock |
| P-4 | P2 | Duplicate detection is N+1 and unbounded |
| A-1 | P2 | OpenAPI lacks auth, real params, and error responses |
| W-1 | P2 | `app.js` is a 1,466-line module covered only by E2E |
| W-2 | P2 | Cache busting is a manual `?v=` bump |
| V-1 | P2 | Advisory CI gates and local/CI drift |
| V-2 | P2 | Coverage floors are weak; `app.js` is unmeasured |
| V-3 | P2 | Mutation score is advisory at 50% |
| V-4 | P2 | No regression tests for the P1 findings |
| O-2 | P2 | Readiness ignores the schema version |
| O-3 | P2 | No draining state on SIGTERM |
| O-4 | P2 | No retention/purge for trash, audit, or idempotency |

P3 findings (D-9…D-11, S-4…S-8, P-5…P-8, A-2…A-6, W-3…W-6, V-5…V-10, O-5…O-7) are in the
sections below.

---

## 1. Verification performed

Environment: macOS (darwin arm64), Rust 1.99.1, Node 26.13.0, `just` 1.59.0, SQLite 3.x CLI.

| Gate | Command | Result |
| --- | --- | --- |
| Formatting | `cargo fmt --all --check` | pass |
| Lints | `cargo clippy --locked --all-targets --all-features -- -D warnings` | pass, 0 warnings |
| Rust tests | `cargo test --locked --all-targets` | 143 passed (see round 2) |
| Docs | `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items` | pass |
| Dependency hygiene | `cargo machete` | pass (no unused crates) |
| Dependency policy | `cargo deny check` | not run — local advisory DB is on a read-only path (environment issue, not a repo failure) |
| JS lint / HTML | `npm run lint` | pass |
| JS typecheck | `npm run typecheck` | pass |
| JS unit | `npm run test:unit` | 88 passed / 10 files |
| OpenAPI lint | `npm run lint:openapi` | pass (Spectral, 0 errors) |
| Postman coverage | `npm run check:postman-openapi --strict` | 18/18 operations covered |
| Browser E2E | `npx playwright test` | 80 passed in 1.5 m (desktop Chromium/WebKit, iPhone 17, Pixel 10 Pro XL) |

Not executed here because the host lacks the prerequisites: the container build/smoke job, the
systemd unit verification, `docker compose` config, k6 load tests, and mutation testing. The
findings that depend on those are marked as review-only.

The gates are genuinely good. The problems below are things the gates do not currently assert,
not things the gates miss by accident.

---

## 2. Scorecard

| Dimension | Grade | Notes |
| --- | --- | --- |
| Architecture | A− | Clear modular monolith, boundaries are honest, one-writer model is documented. |
| Correctness | B+ | Strong validation and concurrency; export/import and a few HTTP semantics leak. |
| Security | B+ | Excellent defaults for a local-first tool; auth is single-token and un-attributed. |
| Performance | B | Fine at 10⁴ rows; index/statistics issues and N-query write paths will bite at 10⁵–10⁶. |
| API design | B+ | Consistent envelopes, ETags, cursors; OpenAPI is under-specified (auth, errors). |
| Frontend | B | Accessible and XSS-safe; `app.js` is a 1,466-line integration module. |
| Testing | B+ | Broad layering; missing round-trip, header, and plan-regression assertions. |
| CI/CD | B | Comprehensive, but several gates are advisory and local/CI drift exists. |
| Docs | A− | Exceptional; a handful of claims no longer match behaviour. |
| Operations | B | Excellent runbook and hardening; backup semantics and retention need work. |

---

## 3. Findings

Severity: **P1** = fix before next release, **P2** = next quarter, **P3** = opportunistic.
Effort: **S** < 1 day, **M** 1–3 days, **L** 1–2 weeks.

### 3.1 Data correctness and export/import

#### D-1 (P1, S) Export silently drops rows above 10,000

`EXPORT_LIMIT` is a hard `LIMIT 10_000` in `src/customer/repository.rs:35` and `:795`, and the
handler in `src/customer/routes.rs:677-712` returns the result with no indication that anything
was dropped. The code comment even says a future change "should signal truncation or stream
instead of silently stopping".

Reproduced on a database with 11,104 customers:

```text
$ curl -s .../customers/export?format=csv | wc -l
10001                      # 10,000 data rows
$ curl -s .../customers?limit=1 | jq .total
11104
```

**Impact:** a backup/analysis export looks complete but is missing 10% of the data. There is no
way for a client to detect it.

**Fix:** add `X-Total-Count` and `X-Export-Truncated: true` (plus `Link: rel="next"` when a
cursor is available), and prefer streaming with a keyset cursor so the limit is only a safety
valve. Minimum viable change:

```rust
let rows = repository::export_all(&state.db, &filter, EXPORT_LIMIT + 1).await?;
let truncated = rows.len() as i64 > EXPORT_LIMIT;
// ... set X-Export-Truncated and X-Total-Count headers
```

Add an integration test that seeds 10,001 rows and asserts the header, not just the row count.

#### D-2 (P1, S) JSON export cannot be re-imported, contrary to the documented contract

`export_customers` serialises full `Customer` values (`src/customer/routes.rs:684-697`), which
include `id`, `createdAt`, `updatedAt`, `version`, and `deletedAt`. `import_customers` accepts
`Vec<CustomerInput>` (`:731-735`), and `CustomerInput` is `deny_unknown_fields`
(`src/customer/model.rs:156`). The handler's own doc comment (`routes.rs:676`) says JSON is
"the full customer array for re-import", and the README markets import/export as a pair.

Reproduced:

```text
$ curl -s .../customers/export?format=json > export.json
$ curl -s -X POST .../customers/import --data-binary @export.json
{"code":"bad_request","error":"The request body is not valid JSON.", ...}
```

**Impact:** the documented backup-and-restore-by-export workflow is broken, and the error message
blames the user's JSON syntax when the real problem is the schema mismatch.

**Fix (recommended):** export an importable DTO, not the internal `Customer`. Keep full fidelity
behind `?shape=full` (or a separate `/export?format=archive`) for tools that need ids and
timestamps.

```rust
/// Importable projection: exactly the fields `POST /customers` accepts.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CustomerExportRow {
    pub first_name: String,
    pub last_name: String,
    pub email: String,
    pub phone: Option<String>,
    pub company: Option<String>,
    pub status: CustomerStatus,
    pub notes: Option<String>,
}
```

Then add `export_import_round_trip` to `tests/api.rs`: create three customers (one with null
phone, one unicode, one 4,000-char note), export, delete, import, compare field-by-field.

#### D-3 (P1, S) `customer-hub backup` creates and migrates a missing database

`Command::Backup` calls `db::connect_with` (`src/main.rs:102-114`), which sets
`create_if_missing(true)` and runs `sqlx::migrate!` (`src/db.rs:61-95`). A mistyped path therefore
produces a brand-new, fully migrated, empty database and then backs it up successfully.

Reproduced:

```text
$ DATABASE_URL=sqlite:///tmp/typo.db customer-hub backup /tmp/out.db
backup written to /tmp/out.db
$ sqlite3 /tmp/out.db 'select count(*) from customers;'
0
$ sqlite3 /tmp/typo.db 'select count(*) from _sqlx_migrations;'
5
```

**Impact:** a cron/systemd backup pointed at the wrong volume reports success forever; the
backup-age alert never fires; the first restore attempt discovers there is nothing to restore.
It also means `backup` mutates the source database (applies migrations) as a side effect.

**Fix:** give operational commands an open path that (a) requires the file to exist and (b) does
not migrate:

```rust
// db.rs
pub async fn open_existing(database_url: &str, max: u32, busy: Duration)
    -> anyhow::Result<SqlitePool> { /* create_if_missing(false), no migrate!() */ }
```

Use it for `backup`; keep `migrate` as the only command that changes schema. Add
`customer-hub migrate --dry-run` that prints pending versions. Test: point `backup` at a missing
path and assert a non-zero exit with a clear message.

#### D-4 (P2, S) Mixed-length search terms silently change semantics

`filter_conditions` (`src/customer/repository.rs:143-171`) uses FTS5 with one `MATCH` per query
when every term is ≥ 3 characters, but falls back to a **single `LIKE '%whole query%'`** when any
term is shorter. The second path is a substring search of the phrase, not an AND of terms, which
contradicts the documented behaviour ("every multi-word term, in any order").

Reproduced with a customer `Ada Lovelace <ada@example.com>`:

| Query | Result |
| --- | --- |
| `q=ada` | 1 |
| `q=lovelace e` | 0 (the term `e` is short, so the whole query becomes `%lovelace e%`) |
| `q=ada lovelace` | 1 (FTS path) |

**Impact:** users get zero results for plausible queries, and the behaviour flips based on the
length of an unrelated term. This is very hard to explain in a UI.

**Fix:** build one `LIKE` condition per term and `AND` them (bind one parameter per term), so both
paths mean "all terms must match somewhere". Keep the phrase fallback only for explicitly quoted
input if you want it.

#### D-5 (P2, S) `statusCounts` collapse under a status filter

`list_customers` computes facets from the same filter that includes `status`
(`src/customer/routes.rs:112-119`). With `?status=active`, `statusCounts.active` equals the total
and `leads`/`inactive` are zero. The frontend works around this with a second `/customers/stats`
request (`static/app.js:447-462`), doubling round trips on every filtered view.

**Fix:** always compute status facets for the `q` + `deleted` scope, ignoring the `status`
constraint (that is what a facet is); document it in the OpenAPI description; delete the
frontend workaround. If some clients need the constrained counts, add `facets=scoped`.

#### D-6 (P2, S) `If-Match: *` on DELETE returns 404 where PUT returns 412

`update_customer` fetches optionally and lets `check_precondition` decide
(`src/customer/routes.rs:314-315`, `:834-852`). `delete_customer` instead uses
`repository::get(...)?` (`:430`), so a missing row short-circuits to `404` before the precondition
is evaluated. RFC 9110 §13.1.1 says a failed `If-Match` (including "no current representation")
must be `412`.

**Impact:** clients that branch on status codes see inconsistent behaviour for the same header.
Low real-world impact, but it is exactly the kind of thing an API consumer files a bug about.

**Fix:** use `fetch_optional` in delete/restore/delete-bulk, then `check_precondition`, then map
absence to 404 only when no precondition was supplied. Add a table-driven test for every
method × (`*`, version, absent) × (exists, trashed, missing).

#### D-7 (P2, S) Unknown JSON fields are reported as "not valid JSON"

`invalid_json` (`src/customer/routes.rs:943-953`) maps every non-413/415 `JsonRejection` to
`400 bad_request` with "The request body is not valid JSON". A well-formed body with an extra
field is a schema error, not a syntax error, and the client is told the wrong thing.

Reproduced:

```json
{"firstName":"A","lastName":"B","email":"a@b.co","bogus":1}
→ 400 {"code":"bad_request","error":"The request body is not valid JSON."}
```

**Fix:** match on `JsonRejection::JsonDataError` and return `422 validation_failed` with a
sanitised message (e.g. `unknown field "bogus"`), and keep `400` for `JsonSyntaxError`. Serde's
message is client-derived, so it is safe to include after stripping byte offsets. This is also the
prerequisite for D-2's error to be actionable.

#### D-8 (P2, M) Idempotency key reuse ignores the payload **known**

The quality review already lists this. Confirmed: the same `Idempotency-Key` with a completely
different body replays the original 201 and the original customer. That is correct HTTP
idempotency semantics only if the key is bound to the request; otherwise a client that reuses a
key by accident silently loses a write.

**Fix:** add `request_hash TEXT NOT NULL` to `idempotency_keys`, store
`sha256(method|path|body)`, and return `409 idempotency_conflict` on mismatch. Also add an
`Idempotency-Replayed: true` header so clients can tell a replay from a fresh create.

#### D-9 (P3, M) Audit writes are not atomic with mutations

`audit()` is best-effort by design (`src/customer/routes.rs:791-806`) and runs after the
mutation commits. A crash between the two loses the audit row while keeping the change; a failed
audit insert is only logged. The module docs acknowledge this trade-off, but it is worth
revisiting now that `customer_events` is the only history.

**Fix:** wrap mutation + event in one `sqlx::Transaction` (see P-3). SQLite gives this for free
and it removes a whole class of "why is the history empty" incidents. If you want to keep
best-effort behaviour, make the audit failure a metric and an ERROR log with a distinct code.

#### D-10 (P3, S) `attach_error_request_id` can discard an error body

`src/api/mod.rs:686` does `to_bytes(body, 64 * 1024).await.unwrap_or_default()`. If the body
exceeds 64 KiB, the body is consumed, replaced with an empty one, and the original
`Content-Length` is left in place (`:696-700` only run on the success path). Hyper will then send
a truncated/invalid response. In practice API error bodies are tiny, so this is latent, but it is
a fragile pattern in the one middleware that must never fail.

**Fix:** check `Content-Length` first and pass the response through untouched when it exceeds the
cap; or raise the cap to `max_body_bytes` and handle the error branch explicitly.

#### D-11 (P3, S) `total` and `statusCounts` are separate snapshots from the rows

`list` runs `COUNT(*)`, then the page query (`src/customer/repository.rs:199-232`), then
`stats()` runs a third query (`src/customer/routes.rs:114`). Under concurrent writes the three
answers can disagree. Not a correctness bug for a single-user tool, but `total` and the page can
drift in the same response.

**Fix:** use `COUNT(*) OVER ()` in the page query for `total`, and compute facets in the same
statement (or accept one snapshot's worth of drift and document it). This is also P-2.

### 3.2 Security and observability

#### S-1 (P1/P2, S) Client-supplied `X-Request-Id` is trusted verbatim

`SetRequestIdLayer` only generates an ID when the header is absent (`src/api/mod.rs:225-226`),
and the value is then used in the tracing span (`:176-188`) and persisted into
`customer_events.request_id` (`src/customer/routes.rs:799`).

Reproduced: sending `X-Request-Id: attacker-controlled-request-id` returns that value in the
response and stores it in the audit table.

**Impact:** a client can forge correlation IDs, making log/audit joins unreliable; the value is
also unbounded (up to the header limit) and persists into the database. It is not an injection
into SQL or logs (tracing escapes), but it is audit-integrity erosion.

**Fix:** accept a client ID only if it matches `^[A-Za-z0-9._-]{1,64}$`; otherwise replace it with
a fresh UUID and expose the client's value as a separate field if you need it. Validate once in
the middleware and store the sanitised value on the request extensions so handlers do not
re-parse headers.

#### S-2 (P2, L) No actor identity, no token rotation, no roles

Every audit event has a request ID but no actor. Authentication is one shared token
(`src/lib.rs:99-104`, `src/api/mod.rs:464-502`). That is fine for the stated local-first scope,
but the moment two people use one deployment the audit trail cannot answer "who".

**Fix (incremental):**
1. `AUTH_TOKENS=token1:admin,token2:viewer` parsed into a map; constant-time comparison per key.
2. `AppState` carries the resolved `Principal { name, role }`; read-only role rejects mutations.
3. Add `actor TEXT` to `customer_events` (migration 0006) and populate it from the principal.
4. If a proxy authenticates users, accept `X-Auth-User` **only** when a shared
   `TRUSTED_PROXY_SECRET` header matches; never trust it by default.

#### S-3 (P2, S) `Config` and `AppSettings` can leak the token through `Debug`

Both derive `Debug` and contain `auth_token` (`src/config.rs:37-68`,
`src/api/mod.rs:73-86`). Nothing logs them today, and the docs explicitly say the token is not
printed — but a future `tracing::debug!(?config)` would leak it.

**Fix:** hand-write `Debug` for both with `auth_token: "[redacted]"`, or wrap the token in a
`Secret<String>` newtype whose `Debug` is redacted. Add a unit test that asserts
`format!("{config:?}")` does not contain the token.

#### S-4 (P3, S) Host validation is HTTP/1.1-specific and HTTP/2 is disabled

`validate_host_and_origin` only rejects a missing `Host` when
`request.version() == HTTP/1.1` (`src/api/mod.rs:416`). The server currently speaks HTTP/1.1 only
(axum's `http2` feature is off; verified: `--http2-prior-knowledge` fails), so this is latent.
If `http2` is enabled later, a `:authority`-only request would skip the allowlist.

**Fix:** reject a missing host for every version (or read `:authority`), and add a comment tying
the behaviour to the axum feature set. If you ever terminate TLS in-process, enable `http2`.

#### S-5 (P3, M) No CORS and no preflight support

Verified: `OPTIONS /api/v1/customers` with `Origin`/`Access-Control-Request-Method` returns
`405`, and no `Access-Control-Allow-*` header is ever emitted. That is correct for the
same-origin UI, but it blocks any separate frontend, browser extension, or local tool that calls
the API from another origin.

**Fix (opt-in, default off):** `CORS_ALLOWED_ORIGINS` → `tower_http::cors::CorsLayer` with an
explicit origin allowlist, `allow_headers([CONTENT_TYPE, AUTHORIZATION, IF_MATCH,
IDEMPOTENCY_KEY])`, `expose_headers([ETAG, LOCATION, X_REQUEST_ID])`, and `max_age(600)`. Never
combine `allow_origin(Any)` with credentials. Document that the default remains closed.

#### S-6 (P3, S) Token storage is persistent by default

`localStorage` is the right call for a local-first tool and the quality review notes the kiosk
risk. A "session only" checkbox (use `sessionStorage`, or keep in memory and drop on close) is a
small change that removes the main objection for shared machines.

#### S-7 (P3, S) Metrics and health are unauthenticated

Deliberate and documented. Worth keeping, but if the service is ever exposed, the metrics endpoint
reveals traffic volume and `/version` reveals the build. Consider a `METRICS_TOKEN` or
loopback-only binding behind the proxy; at minimum document it in `SECURITY.md` next to the
"public paths" list.

#### S-8 (P3, S) Durability trade-offs are implicit

`journal_mode=WAL` + `synchronous=NORMAL` (`src/db.rs:65-66`) can lose the most recent
transactions on an OS crash/power loss (not database corruption). `secure_delete=ON` costs extra
I/O on every delete and does not help soft-deleted rows. Both are reasonable choices; neither is
explained to an operator deciding whether to run on a UPS-less box.

**Fix:** document both in `docs/architecture.md` with the failure model; offer
`DB_SYNCHRONOUS=full` for deployments that prefer durability over throughput.

### 3.3 Performance and scalability

#### P-1 (P1, M) The default sort does not use its index, and four sortable columns have none

The `deleted_at` index from migration 0004 is almost completely non-selective (every active row
has `NULL`), and the planner prefers it over the sort index. Before `ANALYZE` has ever run — which
is the normal state for a long-running process, because `PRAGMA optimize` only runs at shutdown
(`src/db.rs:162-168`) — the default list query is a scan plus a temp B-tree:

```text
sqlite> EXPLAIN QUERY PLAN
   ...> SELECT id FROM customers WHERE deleted_at IS NULL
   ...> ORDER BY created_at DESC, id DESC LIMIT 50;
QUERY PLAN
|--SEARCH customers USING INDEX idx_customers_deleted_at (deleted_at=?)
`--USE TEMP B-TREE FOR ORDER BY

# after ANALYZE
`--SCAN customers USING INDEX idx_customers_created_at_id
```

`updated_at`, `email`, `company`, and `first_name` have no dedicated ordering index
(`last_name` and `status` have non-partial indexes that the planner may still choose to ignore):

```text
== sort=updated_at ==   USE TEMP B-TREE FOR ORDER BY
== sort=email ==        USE TEMP B-TREE FOR ORDER BY
== sort=company ==      USE TEMP B-TREE FOR ORDER BY
== sort=first_name ==   USE TEMP B-TREE FOR ORDER BY
```

All of these columns are exposed by the UI (`static/index.html:303-331`), so this is the normal
path, not an edge case. At 10⁴ rows it is milliseconds; at 10⁶ rows every page load sorts the
table.

**Fix (migration 0006):**

```sql
DROP INDEX IF EXISTS idx_customers_deleted_at;
CREATE INDEX idx_customers_trashed ON customers (deleted_at) WHERE deleted_at IS NOT NULL;

CREATE INDEX idx_customers_active_created
    ON customers (created_at DESC, id DESC) WHERE deleted_at IS NULL;
CREATE INDEX idx_customers_active_updated
    ON customers (updated_at DESC, id DESC) WHERE deleted_at IS NULL;
CREATE INDEX idx_customers_active_name
    ON customers (last_name, first_name, id) WHERE deleted_at IS NULL;
CREATE INDEX idx_customers_active_status_created
    ON customers (status, created_at DESC, id DESC) WHERE deleted_at IS NULL;
CREATE INDEX idx_idempotency_created_at ON idempotency_keys (created_at);
```

Verified on a copy: with the non-selective index removed, the default sort uses
`idx_customers_created_at_id` **without** `ANALYZE`, and the `updated_at` sort then needs its own
partial index (covered above).

Also run `PRAGMA optimize` at startup and on a timer (e.g. every 6 h) so statistics exist during
uptime, not just after a graceful stop. Add a regression test that opens a migrated DB, inserts
> 1,000 rows, runs `EXPLAIN QUERY PLAN` through sqlx, and asserts the chosen index name and the
absence of `TEMP B-TREE`. That test is cheap and prevents silent regressions.

#### P-2 (P2, M) Three queries per list, plus a fourth from the UI

`list` = count + rows (`repository.rs:199-232`), `list_customers` = + `stats`
(`routes.rs:114`), and the UI refetches `/stats` whenever a status filter is active
(`static/app.js:451-462`). A single filtered page view is two HTTP requests and four scans of the
same scope.

**Fix:** `COUNT(*) OVER ()` for `total` in the page query, facets always for the `q`/trash scope
(D-5), and drop the frontend workaround. Then `/customers/stats` remains for dashboards only.

#### P-3 (P2, M) Bulk and import run as N independent transactions under one lock

`bulk_customers` loops over up to 200 ids doing `get` + `update` + `record_event`
(`src/customer/routes.rs:587-632`); `import_customers` loops over up to 1,000 rows doing
`insert` + `record_event` (`:743-771`). Each statement autocommits, and the write lock is held for
the entire batch, so every other writer waits for up to 1,000 commits.

Measured locally (warm, 1,000 rows): 0.09 s. That is fine on an SSD with WAL, but the shape is
wrong for durability and for larger imports: no atomicity, no batching, and 1,000 INFO log lines
(P-7).

**Fix:** open one `sqlx::Transaction` inside the lock, run all statements on it, commit once.
Keep partial-success semantics by catching per-row errors inside the transaction (SQLite
statement-level rollback makes this safe), or offer `?atomic=true|false` for import. This also
makes D-9 trivial: pass the transaction to `record_event`.

#### P-4 (P2, S) Duplicate detection is N+1 and unbounded

`duplicates()` runs a group query and then one query per group (`repository.rs:577-622`), with no
cap on the number of groups or group size. A directory where 5,000 rows share a company-typical
name produces 5,000-row responses.

**Fix:** one query with `GROUP_CONCAT(id)` (or a join on a grouped subquery) and then a single
`WHERE id IN (...)` fetch; cap groups at ~200 and members at ~50, or return counts plus a
paginated detail endpoint.

#### P-5 (P3, S) History is unbounded

`history()` returns every event for a customer, newest first, with full before/after JSON
(`repository.rs:710-726`). A long-lived record edited daily for three years returns ~1,000 rows
with two snapshots each.

**Fix:** `?limit`/`?cursor` (default 50), and consider storing diffs rather than full snapshots
(see architecture section).

#### P-6 (P3, L) Pagination is strong but only keyset for the default sort

Deep offset pages are capped at 1,000,000 and the UI caps restore at 40 sequential pages
(`static/app.js:351`). The cursor encodes only `(created_at, id)`, so every other sort falls back
to offset and cannot be restored deeply.

**Fix:** extend the cursor to `(column, direction, value, id)` with a version byte, validate that
it matches the requested sort/filter (see A-4), and emit it for every allowlisted sort. Then the
UI can drop `fetchPagesUpTo` entirely.

#### P-7 (P3, S) One INFO line per mutated row

`audit()` logs `customer mutated` per row (`routes.rs:805`). A 1,000-row import writes 1,000
lines; a 200-id bulk writes 200. Combined with JSON logs this is real volume and it buries the
request summary.

**Fix:** log once per request with `{action, requested, updated, missing, errors}`; keep the
per-row audit rows but not the per-row log event.

#### P-8 (P3, S) Exports buffer the whole result

`export_all` returns `Vec<Customer>`, then `customers_to_csv` builds one `String`
(`repository.rs:789-806`, `routes.rs:959-991`). 10,000 rows is ~1.2 MB; at 100k it is tens of MB
of transient allocation per request.

**Fix:** stream with `axum::body::Body::from_stream` over a cursor-chunked query, or write to a
temp file and serve it with `ServeFile`.

### 3.4 API and contract

#### A-1 (P2, M) OpenAPI is under-specified

Verified against `tests/snapshots/openapi.json`:

* no `components.securitySchemes` and no `security` on any operation, despite `AUTH_TOKEN`;
* `/customers/stats` advertises `limit`, `offset`, `cursor`, and `sort`, which it ignores
  (`ListParams` is reused);
* `POST /customers/{id}/restore` documents `404` but returns `422` when the row is already active
  (`routes.rs:461` vs `:480-484`);
* several mutations omit `401` (reachable whenever `AUTH_TOKEN` is set);
* no request/response examples, so Swagger "Try it out" requires hand-written bodies.

**Fix:** a `modify` hook registering `bearer_auth`, per-operation `security`, a dedicated
`StatsParams`, the real restore response, `401` on every protected operation, and `examples` for
create/patch/error envelopes. Extend `tests/contract.rs` to assert all of this — it currently
only checks that paths are relative and that a server URL exists.

#### A-2 (P3, S) No collection validators or pagination links

`GET /customers` has no `ETag`/`Last-Modified`, and `Cache-Control: no-store` on every API
response (`api/mod.rs:713-714`) means the ETags on `GET /customers/{id}` are effectively unused by
browsers. Either drop the conditional-GET story for API responses or change the cache policy to
`private, max-age=0, must-revalidate` and add a weak collection ETag
(`W/"<count>-<max(updated_at)>"`). Add `Link: <...>; rel="next"` for offset/cursor pages — it is
cheap and makes scripted pagination much easier.

#### A-3 (P3, S) `API_PREFIX` is not the single source of truth it claims to be

`src/lib.rs:74-78` says handlers build URLs from `API_PREFIX` so a version bump changes one
value. The idempotency scope hardcodes `"/api/v1/customers"` in two places
(`routes.rs:231`, `:262`), and `is_public_api_path` has its own path list. A future `/api/v2`
would silently share/redirect idempotency records across versions.

**Fix:** `const CUSTOMERS_PATH: &str = const_format::concatcp!(API_PREFIX, "/customers");` (or a
small `api_path()` helper), and add a grep-style contract test asserting no `"/api/v1"` literal
outside `lib.rs` and tests.

#### A-4 (P3, S) Cursors are not bound to the filter

A cursor from `?q=ada&status=active` can be pasted into `?q=grace&status=lead` and will paginate
the new result set from a position that only makes sense in the old one — silently skipping or
duplicating rows. The cursor is also unsigned, so positions are forgeable (harmless today, but it
constrains the keyset extension in P-6).

**Fix:** include a short hash of `(q, status, deleted, sort)` in the cursor payload and reject a
mismatch with `422 invalid_cursor`. Optionally HMAC it with a per-process key (which also makes
cursors expire on restart — usually desirable).

#### A-5 (P3, M) Validation errors have no field-level detail

`ErrorBody` is `{error, code, requestId}` (`src/error.rs:45-57`). The frontend cannot map a server
validation failure back to a specific input; it only shows one message. The client-side validator
mirrors the rules, so this mostly shows up for new server-side rules.

**Fix:** add `details: Option<BTreeMap<String, String>>` (skipped when empty), populate it for
`validation_failed`, and teach the form to set `aria-invalid` per field. This is backward
compatible.

#### A-6 (P3, S) No request-body decompression

`CompressionLayer` handles responses; request bodies must be uncompressed. A 1,000-row import
compresses well and is capped by `MAX_BODY_BYTES`, so enabling `tower-http`'s `decompression-gzip`
(and raising the cap for authenticated requests) would make bulk import cheaper on slow links.

### 3.5 Frontend

#### W-1 (P2, L) `app.js` is a 1,466-line integration module

Only `tests/e2e` exercise the orchestration (loading, error handling, dialogs, toasts, theme,
URL sync); `tests/js` covers the small extracted modules. The result is that a change to
`loadCustomers` or the dialog state machine is validated only by a browser suite that takes
minutes.

**Fix:** extract in this order, each with unit tests:
1. `data.js` — `loadCustomers`, `fetchPagesUpTo`, `mergeCustomers`, request-id/abort handling.
2. `dialogs.js` — open/close/focus-restore/discard-confirm state machine.
3. `toasts.js` — creation, auto-dismiss, action handling.
4. `bulk.js` — `runBulk` (already partly extracted) + selection transitions.
Leave `app.js` as wiring (`elements`, `bindEvents`, boot). Target: `app.js` under ~300 lines and
each module testable in jsdom with a fake `fetch`.

#### W-2 (P2, S) Cache busting is manual and easy to get wrong

`static/index.html:16` references `/styles.css?v=4`, and `response_headers` serves *any*
`/styles.css` as `public, max-age=31536000, immutable` (`api/mod.rs:713-721`). Forgetting to bump
`v=` ships a year of stale CSS. `app.js?v=3` is decorative because JS is `no-cache`.

**Fix (no build step required):** compute a content hash at startup and rewrite the token in
`index.html` when serving it, or serve CSS with `no-cache` + `Last-Modified`/`ETag` and drop the
`immutable` claim. If you keep the manual token, add a test that fails when `styles.css` changes
without a token change (hash the file into a checked-in constant) — or simply use the file's
mtime.

#### W-3 (P3, M) Import has no preview and CSV is one-way

The UI parses a JSON array, posts it, and shows a one-line summary
(`static/app.js:1117-1162`). Users cannot see which rows will fail before committing, cannot
download the failures, and cannot import the CSV they exported.

**Fix:** `?dryRun=true` on import returning the same per-row result without writing; a
`failures.csv` download; and a CSV import path with explicit column mapping (see features).

#### W-4 (P3, M) Bulk selection is limited to loaded rows

`select-all` only selects `state.customers` (`app.js:1264-1270`). A filtered view with 10,000
matches requires loading all pages before "select all" is truthful. Add a server-side
"apply to all matching" bulk mode (with an explicit confirm showing the count) once the backend
supports filter-based bulk.

#### W-5 (P3, M) No cross-tab consistency and no offline queue

Two tabs can show different data, and an offline edit is lost. The server already supports
idempotent creates, which is exactly what an offline queue needs.

**Fix:** `BroadcastChannel` to notify other tabs to refresh; then an IndexedDB queue for
create/patch/delete with the existing `Idempotency-Key`, replayed on `online`, with a "N changes
pending" indicator. Cache the shell with a service worker if you want a true offline read mode.

#### W-6 (P3, M) `tsconfig` is not strict

`strict: false`, `noImplicitAny: false`, `strictNullChecks: false` (`tsconfig.json:12-13`), so
`npm run typecheck` catches very little, and `api.js` is typed as `Record<string, any>`
throughout. The OpenAPI types are generated but not actually used to constrain the client.

**Fix:** enable `strictNullChecks` first (highest value), type `api()` as generic, and replace
`Record<string, any>` in `app.js`'s `elements` map with a typed interface. Incremental adoption is
realistic; a big-bang strict mode is not.

### 3.6 Verification pipeline

#### V-1 (P2, S) Advisory gates and local/CI drift

* `.github/workflows/ci.yml:122` runs the Postman coverage check with `continue-on-error: true`,
  and `:137` runs the Postman collection itself the same way, while
  `npm run check:postman-openapi --strict` passes locally. The strict check is effectively never
  enforced.
* `:224-242` systemd verification and `:243-249` gitleaks are advisory.
* CI re-implements the command list instead of calling `just verify` / `just ci`, so the two
  drift (e.g. `just verify` includes `machete`, `docs`, `doc-test`; CI does too today, but nothing
  enforces that this stays true).
* `package.json:13` defines a `test` script that runs lint → openapi → postman → typecheck →
  unit → e2e; CI never calls it.

**Fix:** make `just ci` the single entry point (CI installs tools, then runs `just ci` or a
subset), delete the strict/advisory duplication, and add a `just --dry-run` or a
`scripts/check-ci-parity.mjs` that fails when a recipe listed in CI is missing locally. Flip
gitleaks and systemd verify to blocking with allowlists (they are deterministic enough).

#### V-2 (P2, M) Coverage gates are weak and blind to the integration module

Rust: 80% lines/regions/functions, no branch gate. JS: 70/70/70/55 (`package.json:16`), and
`static/app.js` is not imported by any unit test, so the largest file in the frontend contributes
zero measured coverage. There is no diff-coverage gate, so a PR can lower the project total as
long as it stays above the floor.

**Fix:** add `--fail-under-branches 70` for Rust; after W-1, add `app.js` tests and raise JS to
85/80/85/70; add `diff-cover`/`llvm-cov` diff coverage (e.g. 80% of changed lines) on PRs. Upload
the HTML report as an artifact so reviewers can see uncovered hunks.

#### V-3 (P2, S) Mutation testing is advisory at a 50% floor

`.github/mutants-threshold.json` sets `minimumMutationScore: 50` with `advisory: true`, and the
report job is `continue-on-error: true` (`mutation.yml:53`). A 50% score is low enough to pass
with entire error-mapping branches unexercised.

**Fix:** establish a baseline from a few runs, then set `advisory: false` and raise the floor in
steps (60 → 70 → 80). Scope the first full run to `src/customer/**` and `src/error.rs`, where the
mutants are meaningful; exclude `main.rs` wiring. Keep `--in-diff` on PRs (it is already enforced)
and make it fail only on *new* survivors.

#### V-4 (P2, M) Regression tests missing for the P1 findings

Each of these would have caught a finding above and is cheap:

| Test | Catches |
| --- | --- |
| `export_import_round_trip` | D-2 |
| `export_signals_truncation` (seed 10,001 via SQL) | D-1 |
| `backup_refuses_a_missing_database` + `backup_does_not_migrate` | D-3 |
| `mixed_length_search_terms_require_all_terms` | D-4 |
| `status_counts_ignore_the_status_filter` (after D-5) | D-5 |
| `delete_with_if_match_wildcard_on_missing_is_412` + table-driven preconditions | D-6 |
| `unknown_field_is_422_with_field_name` | D-7 |
| `request_id_is_sanitised` | S-1 |
| `debug_output_redacts_the_token` | S-3 |
| `options_preflight_matches_cors_configuration` (after S-5) | S-5 |
| `default_list_sort_uses_the_active_index` (`EXPLAIN QUERY PLAN`) | P-1 |
| `import_is_a_single_transaction` (count `sqlite3_total_changes` or use a trigger) | P-3 |
| `openapi_declares_bearer_auth_and_401s` | A-1 |

#### V-5 (P3, S) Contract tests only check paths

`tests/contract.rs` verifies relative paths and the server URL. It does not assert that every
mutation documents `401/409/412/422`, that every response references the shared `ErrorBody`, or
that schemas have descriptions/examples. Spectral is configured with `--fail-severity=error`
only, so warnings are ignored.

**Fix:** add a `JSON Schema`-style assertion over `openapi_document()` for the above invariants,
and tune `spectral.yaml` to promote `operation-operationId`, `operation-tags`, and
`oas3-valid-schema-example` to errors.

#### V-6 (P3, S) Load testing is unenforced, unseeded, and narrow

`load.yml:21` is `continue-on-error: true`; the database is empty when the test starts, so every
read hits an empty table and pages are unrealistic; the script exercises list/stats/create/patch/
delete but not search, export, or import (`scripts/load.js`). Thresholds exist but nothing fails
the build.

**Fix:** seed 50k rows before the run, include FTS search and export, parse `summary.json` and
fail on p95/error-rate regressions, and publish the trend. Keep it nightly, not per-PR.

#### V-7 (P3, M) Release/supply-chain gaps

The `Dockerfile:9` TODO is still open (base images pinned by tag, not digest). The SBOM runs only
on tags, and there is no image vulnerability scan, signature, or provenance attestation.

**Fix:** `trivy image` (or `docker scout cves`) on the built image in CI, digest-pinned base
images via Dependabot, `cosign sign` + SLSA provenance in `release.yml`, and `syft` SBOM on every
build (not just tags). Add `cargo auditable` metadata to the binary for embedded dependency
scanning.

#### V-8 (P3, M) No migration upgrade matrix and no automated restore drill

`tests/db.rs` has one "upgrading an existing database backfills search_text" test. There is no
fixture per schema version, no test that a v4 DB upgrades to v5 and stays queryable, and
`verify-backup.sh` only checks a checksum and `integrity_check` — it does not prove the backup
contains the expected rows.

**Fix:** check in small fixture databases for each released schema version and test
`vN → current` in a loop. Add `just restore-drill`: create data, back up, mutate, restore into a
temp path, start the binary on it, and compare counts + a sample row via the API. That converts a
quarterly manual procedure into a CI job (nightly).

#### V-9 (P3, M) No fuzzing, limited property tests

There are good proptests for emails and statuses (`model.rs:1218-1245`) but none for cursor
decoding, the FTS query builder, `csv_escape`, or pagination invariants.

**Fix:** add `cargo-fuzz` targets for `Cursor::decode`, `fts_query`, and `csv_escape` (all pure
and fast), and a proptest that walks every page of a randomized dataset and asserts no duplicates,
no gaps, and `len == total`.

#### V-10 (P3, S) Documentation checks are thin

`typos` covers spelling, but there is no Markdown lint, no link checker, and no check that the
README's endpoint table matches the OpenAPI document (only the frontend prefix is checked).

**Fix:** `markdownlint-cli2`, `lychee` for links, and a small script/test that generates the
README endpoint table from `openapi_document()` (or fails when they differ).

### 3.7 Operations and documentation

#### O-1 (P1, S) There are no access logs at the default log level

`TraceLayer::new_for_http()` is configured only with `make_span_with` (`api/mod.rs:176-189`);
the default `on_response` logs at DEBUG. With `RUST_LOG=customer_hub=info,tower_http=info` (the
documented production setting), a `GET /api/v1/customers` produces **no log line at all** —
verified by running the binary and tailing its output. Only mutations log, via `audit()`.

`docs/runbook.md:45-46` says "Logs contain request IDs, paths, status codes, and timing". That is
not true today.

**Impact:** no request rate, status, or latency signal in logs; incident triage relies entirely on
proxy logs and the three in-process counters. The metrics endpoint can tell you *that* 5xx
happened, not *which* request.

**Fix:** add an explicit `on_response`/`on_failure` that logs at INFO with
`status`, `latency_ms`, `method`, `path` (matched route, not raw path, to bound cardinality), and
`request_id`. Suppress health/metrics paths or log them at DEBUG. Then correct the runbook.

#### O-2 (P2, S) Readiness does not include the schema

`ready()` runs `SELECT 1` (`api/mod.rs:299-313`). A database migrated to an older/newer schema, or
one missing a table, is reported ready until the first customer query fails.

**Fix:** compare `MAX(version)` from `_sqlx_migrations` with the compiled-in expected version (and
`sqlx::migrate!` already knows it), and return `503` with
`{"status":"unready","reason":"schema"}` on mismatch. Keep `SELECT 1` as the connectivity check.

#### O-3 (P2, S) No draining state on shutdown

On SIGTERM the listener stops accepting immediately (`main.rs:234-266`). Load balancers need a
window where readiness fails *before* connections are refused, otherwise in-flight requests are
reset during deploys.

**Fix:** set an `AtomicBool` drain flag on SIGTERM, have `/health/ready` return `503 draining`,
sleep `SHUTDOWN_DELAY_SECS` (2–5 s), then stop the listener. This is the standard pattern and
composes with the existing graceful-shutdown timeout.

#### O-4 (P2, M) No retention or purge for trash, audit, or idempotency

Soft-deleted customers, `customer_events`, and expired idempotency rows accumulate forever.
`idempotency_keys` is pruned opportunistically on write (`repository.rs:765-768`); the other two
are unbounded. The quality review lists this as a recommendation; it remains the main storage
growth vector.

**Fix:** a `customer-hub purge` subcommand (not an HTTP endpoint) with
`--trash-older-than 90d`, `--events-older-than 365d`, `--idempotency`, `--dry-run`, and an
explicit `--yes`. Record each purge in a `system_events` table (or a special action) and run
`VACUUM` afterwards. Add the retention knobs to `docs/runbook.md` and a Prometheus gauge for
table counts.

#### O-5 (P3, M) Restore drill is manual

The runbook's drill is good, but nothing automates it (V-8). Automating it is the single best
protection against D-3-style failures.

#### O-6 (P3, S) Base images are not digest-pinned

`Dockerfile:9` says so explicitly. The rest of the supply chain is pinned by SHA, so this is the
odd one out. Dependabot can update digest pins.

#### O-7 (P3, S) Backup encryption is untested in CI

`backup.sh` supports age/GPG, but CI only smoke-tests the unencrypted path (`.github/workflows/
ci.yml:54-61`). A broken `--encrypt` flag would be found during an incident.

**Fix:** a CI step with a generated age keypair (or a throwaway GPG key) that runs
`backup.sh --encrypt=age`, decrypts, and runs `PRAGMA integrity_check`. This is a few lines and
needs no external service.

---

## 4. Additional functionality

Ranked by value-to-effort for a customer directory. Each item names the smallest useful slice.

| # | Feature | Why it matters | Effort |
| --- | --- | --- | --- |
| 1 | **CSV import + dry run + error report** | Closes the export/import loop; CSV is how customer data actually arrives. `?dryRun=true`, column mapping in the UI, `failures.csv`. | M |
| 2 | **Streaming export with cursors and truncation headers** | Makes D-1 safe and supports large datasets without memory spikes. | S–M |
| 3 | **Events feed / webhook outbox** | `customer_events` is already an append-only log. `GET /api/v1/events?since=<id>` (keyset) plus an optional HMAC-signed webhook gives integrations and incremental sync for free. | M |
| 4 | **Actor identity and roles** | `actor` on audit events + multi-token auth (admin/reader) turns single-user tooling into a team tool. Prerequisite for any shared deployment. | M–L |
| 5 | **Merge duplicates** | The duplicate *report* exists; the action does not. `POST /customers/merge {primaryId, duplicateIds}` with field-level conflict resolution, audit, and trash of losers. | M |
| 6 | **Retention/purge CLI + GDPR export** | `purge` (O-4) plus `GET /customers/{id}/export` (all data for one person) and a documented retention policy. | M |
| 7 | **Tags/segments** | `tags` + `customer_tags` (or a JSON column) with `?tag=` filtering and bulk tagging. The most common next request in a CRM-shaped tool. | M |
| 8 | **Offline queue / lightweight PWA** | The app is local-first; an IndexedDB mutation queue with the existing `Idempotency-Key` makes flaky connections safe. | M–L |
| 9 | **Saved views + cross-tab sync** | Persist `{q,status,sort,deleted}` per user (localStorage or server); `BroadcastChannel` keeps tabs consistent. | S–M |
| 10 | **Audit revert** | "Restore this version" from the history drawer, implemented as a PATCH to the snapshot with a new audit event. High perceived value; needs a clear conflict story. | M |
| 11 | **Business metrics** | Gauges for `customers{status}`, trash size, DB size, migration version. Trivial to add and far more useful on a dashboard than raw request counts. | S |
| 12 | **Scoped API keys** | Beyond one shared token: named keys, read/write scopes, `last_used_at`, revoke. Useful for the events feed and scripts. | M |
| 13 | **Server-side filter bulk** | "Select all 10,000 matching" executed as one transaction server-side, with a dry-run count. | M |
| 14 | **Search operators and highlighting** | `status:active company:acme`, quoted phrases, and highlighted snippets via FTS5 `snippet()`. | M |
| 15 | **Async import jobs** | For >1,000 rows, accept a job, return `202 + Location`, and expose `GET /imports/{id}`. Only needed if imports grow. | L |

Two things I would **not** add now: a plugin system and a second datastore. The modular monolith is
the right shape for this product.

---

## 5. Code improvements

### 5.1 Put the write path in one transaction (P-3, D-9)

Today every handler repeats: lock → fetch → precondition → write → audit → respond. A small
helper removes the repetition and makes the transaction boundary explicit:

```rust
// src/customer/service.rs
pub struct Mutation<'a> {
    state: &'a AppState,
    request_id: Option<String>,
}

impl<'a> Mutation<'a> {
    /// Run `f` with the write lock and an open transaction, then audit in the same commit.
    pub async fn run<T, F>(self, event: (&str, i64), f: F) -> Result<T, AppError>
    where
        F: for<'c> FnOnce(&'c mut SqliteConnection) -> BoxFuture<'c, Result<T, AppError>>,
    { /* ... */ }
}
```

The exact signature can be simpler with `async fn` + `&mut Transaction`. The point is that
`record_event` receives the same transaction, so a failed audit rolls back the mutation (or, if
you prefer best-effort, is logged *and* counted).

### 5.2 Distinguish transport errors from domain errors

`AppError` currently mixes both and `app_error_message` re-implements the mapping
(`routes.rs:1019-1031`). Introduce:

```rust
#[derive(Debug, thiserror::Error)]
pub enum DomainError {
    #[error("customer not found")] NotFound,
    #[error("email already exists")] DuplicateEmail,
    #[error("version conflict")] VersionConflict,
    #[error("corrupt row: {0}")] Corrupt(String),
}
```

and keep `AppError` as the HTTP adapter with `details` (A-5). This also removes the
`RepositoryError -> AppError` `From` impl from the routes module, which is a layering smell.

### 5.3 Split `routes.rs` (1,140 lines)

Proposed modules, all under `src/customer/`:

* `preconditions.rs` — `If-Match`/`If-None-Match` parsing and checks (already mostly isolated).
* `transfer.rs` — CSV/JSON serialisation, import/export handlers, DTOs.
* `mutations.rs` — create/update/patch/delete/restore/bulk/import.
* `queries.rs` — list/stats/get/history/duplicates.
* `routes.rs` — router, shared types, `AppError` mapping.

Each module keeps its unit tests next to the code it tests.

### 5.4 Make the OpenAPI document the contract (A-1, V-5)

Add a `SecurityAddon` and separate parameter structs:

```rust
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct StatsParams {
    q: Option<String>,
    status: Option<String>,
    deleted: Option<bool>,
}
```

Then assert in `tests/contract.rs`:

```rust
let doc = customer_hub::openapi_document();
let scheme = doc.components.unwrap().security_schemes.unwrap();
assert!(scheme.contains_key("bearer_auth"));
for (path, item) in &doc.paths.paths {
    if path.starts_with("/customers") && path != "/customers" {
        // mutations must document 401 and the shared error schema
    }
}
```

### 5.5 Redact secrets in `Debug` (S-3)

```rust
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("host", &self.host)
            // ...
            .field("auth_token", &self.auth_token.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}
```

### 5.6 Replace the remaining `expect` in a request path (P3)

`src/customer/routes.rs:607` uses `status.expect("validated above")`. Today it is unreachable;
tomorrow someone reorders the `match` and a user gets a 500. Carry the parsed status in the
matched arm instead:

```rust
let parsed_status = match request.action {
    BulkAction::Status => Some(parse_required_status(request.status.as_deref())?),
    _ => None,
};
// later: if let Some(status) = parsed_status { ... }
```

### 5.7 Typed frontend client (W-6)

`static/js/api.js` returns `Promise<CustomerList>` via typedefs but every caller uses
`Record<string, any>`. Type the client and the element map, then turn on `strictNullChecks`; the
compiler will find the `elements.x?.` assumptions that are currently only guarded by optional
chaining.

### 5.8 Metrics with labels and a latency histogram

The three atomics (`src/metrics.rs`) cannot answer "which route is slow" or "what is p95". Either
adopt `metrics` + `metrics-exporter-prometheus`, or extend the current struct with a fixed
`[AtomicU64; N]` per route class and a small histogram. Keep cardinality bounded: route templates
(`/customers/{id}`), not raw paths.

---

## 6. Architecture improvements

### 6.1 Target layering

The current shape is honest and should stay a modular monolith. The one missing layer is a
transactional application service:

```text
HTTP (axum)          routes/*.rs        parsing, preconditions, status codes, DTOs
    │
Application          service/*.rs       write lock, transaction, audit, idempotency, rules
    │
Persistence          repository/*.rs    SQL, row mapping, filters, cursors
    │
SQLite               migrations/        schema, indexes, FTS triggers
```

Rules of thumb:
* Handlers never call `repository::record_event` directly; the service owns the transaction.
* Repositories never build `AppError`; they return `DomainError`/`RepositoryError`.
* The service is the only place that knows about the write lock.

This unlocks a later `Postgres` implementation without rewriting handlers: the trait boundary is
`CustomerStore` (list/get/create/update/delete/restore/history), not the whole app.

### 6.2 Transactions and the single-writer lock

The in-process `tokio::Mutex` plus SQLite's single writer is correct but implicit. Make it
explicit in the service layer: acquire the lock, `BEGIN IMMEDIATE`, do the work, audit, commit,
release. Benefits: audit atomicity, one fsync per request (rather than per statement), and a
natural place to add an outbox row later.

Keep the lock even with `BEGIN IMMEDIATE`: it gives fairness and prevents a thundering herd of
`SQLITE_BUSY` retries inside one process.

### 6.3 Outbox for events/webhooks

If you add the events feed (feature 3), do not bolt it onto request handlers. Write an
`outbox(id, topic, payload, created_at, published_at)` row in the same transaction as the
mutation, and have a small background task (or the webhook worker) read unpublished rows in id
order. This is the same table you can expose at `GET /events?since=`. It makes webhook delivery
at-least-once and replayable, which is what integrations expect.

### 6.4 Background maintenance task

A single `tokio::spawn` with a `MissedTickStrategy`:
* `PRAGMA optimize` every 6 h (P-1);
* prune expired idempotency rows (already write-triggered);
* emit gauges for table counts and DB size;
* optionally run retention once a day (O-4).

Guard it with the same graceful-shutdown signal so it never runs during drain.

### 6.5 Storage growth

`customer_events` stores full before/after snapshots, so every patch writes roughly 2× the row.
At 10⁴ customers and 10 edits/month that is manageable, but it is the fastest-growing table.
Consider storing only changed fields (`{field: [old, new]}`) with a schema version, and keep full
snapshots for create/delete only. That halves the growth and makes the history UI cheaper (it
already computes a diff client-side, `static/js/detail.js:244-259`).

### 6.6 Frontend data layer

The `state` object (`static/js/store.js`) mixes view state, selection, detail drawer, and request
controllers. Split it into `viewState` (URL-synced) and `uiState` (ephemeral), and give
`data.js` a request-generation counter so stale responses are dropped in one place. This is the
prerequisite for W-1 and W-5.

---

## 7. Verification pipeline improvements

### 7.1 Proposed CI structure

```text
pr:
  lint       fmt, clippy, machete, doc, typos, eslint, html-validate, tsc
  test       cargo nextest (all targets) + doc-tests + property tests
  contract   openapi snapshot, spectral (errors+warnings), postman parity, type drift
  frontend   vitest (+coverage, incl. app.js after refactor), axe in jsdom where possible
  e2e        build debug binary, playwright chromium/webkit/mobile (+firefox on main)
  security   cargo-deny, npm audit, gitleaks, actionlint, hadolint, semgrep/CodeQL
  container  buildx, trivy image, readiness smoke
main / nightly:
  release-tests (--release), coverage diff, mutation (full), k6 with seeded 50k rows,
  restore drill, migration upgrade matrix, SBOM + signature
```

### 7.2 Make the gates real

| Gate | Today | Change |
| --- | --- | --- |
| Postman parity | advisory in CI, strict locally | run `--strict`, blocking |
| gitleaks | advisory | blocking + `.gitleaks.toml` allowlist |
| systemd verify | advisory | blocking on Linux runners |
| Mutation score | 50%, advisory | 70% floor, enforced; PR diff mode enforced (already is) |
| JS coverage | 70/70/70/55, app.js excluded | 85/80/85/70 after W-1, diff coverage |
| Rust coverage | 80/80/80, no branches | add `--fail-under-branches 70`, diff coverage |
| Load test | advisory, unseeded | seeded, parse summary, fail on regression |
| Image scan | none | trivy, fail on high/critical |
| Base images | tag-pinned | digest-pinned |

### 7.3 Test additions worth more than their cost

1. **Round-trip and property tests** (V-9): page through a randomized dataset; export→import→
   compare; a proptest for `Cursor::decode` that asserts any accepted cursor re-encodes to the
   same position.
2. **Query-plan assertions** (P-1): one test per sort column asserting the expected index.
3. **Header/semantics matrix** (D-6): table-driven over method × precondition × row state,
   asserting status + `ETag`/`Location`/`Allow`.
4. **Transaction test** (P-3): a `BEFORE INSERT ON customer_events` trigger that raises, then
   assert the customer mutation rolled back (or that the response is an error).
5. **Migration matrix** (V-8): fixtures for v1…v5; upgrade each and run a smoke query.
6. **Restore drill** (O-5): backup → mutate → restore → start binary → compare counts via API.
7. **CLI tests** (D-3): `assert_cmd` for `backup` against a missing DB, `migrate --dry-run`, and
   `check-config` failures.
8. **Fuzz targets** (V-9) for the three pure parsers; run 60 s nightly.

### 7.4 Local developer experience

* `just check` (fast: fmt, clippy, unit) vs `just verify` (full) vs `just ci` (everything).
* Remove the duplicate `test-unit-coverage` / `test-unit-coverage-enforce` recipes
  (`justfile:51-55`).
* Add a `just openapi-check` that fails if the snapshot is stale (currently
  `UPDATE_OPENAPI=1` is the only way to know).
* Make the pre-commit hook run `cargo test --lib` for touched modules (fast feedback before
  clippy), and add `npm run typecheck` to the JS hook (currently only lint/unit).

---

## 8. Documentation fixes

These are small but they are the difference between docs people trust and docs people ignore.

| File | Claim | Reality |
| --- | --- | --- |
| `docs/runbook.md:45-46` | Logs include status codes and timing | No access log at INFO; only mutations log (O-1) |
| `src/customer/routes.rs:676` | JSON export is "for re-import" | Import rejects exported rows (D-2) |
| OpenAPI (`routes.rs:461`) | Restore returns 404 when not in trash | Returns 422 (A-1) |
| `README.md` feature list | "JSON import, CSV/JSON export" implies symmetry | CSV is export-only; JSON export is not the import shape (D-2, W-3) |
| `src/lib.rs:74-78` | `API_PREFIX` is the single source of URLs | Two hardcoded paths in idempotency (A-3) |
| `README.md:548-549` | CSS is immutable behind `?v=` | Manual bump, easy to forget (W-2) |
| `docs/architecture.md` | Failure modes list | Missing: schema mismatch readiness, draining, export truncation |

Add to `SECURITY.md`: the exact public-path list, the `X-Request-Id` trust rule (after S-1), and
the `synchronous=NORMAL` durability note (S-8).

---

## 9. Roadmap

### Now (this week)

1. D-3 backup semantics (+ test).
2. D-1 export truncation headers (+ test).
3. D-2 importable export DTO (+ round-trip test).
4. O-1 access logs at INFO; fix the runbook.
5. S-1 request-ID sanitisation (+ test).
6. D-7 unknown-field 422 mapping.
7. A-3 replace the hardcoded idempotency paths.

### Next (this quarter)

1. P-1 migration 0006: partial indexes, `PRAGMA optimize` at startup/interval, plan tests.
2. P-3/D-9 transactions for create/update/delete/bulk/import.
3. D-5 facets and P-2 single-query list; delete the frontend's second `/stats` call.
4. A-1 OpenAPI security, params, error responses, examples; promote Spectral warnings.
5. O-2/O-3 schema-aware readiness and draining.
6. V-1/V-2/V-3 enforce the advisory gates; raise coverage and mutation floors.
7. D-8 idempotency request hash; D-6 precondition consistency; D-4 search terms.
8. W-1 extract `data.js`/`dialogs.js`/`toasts.js`; add jsdom tests; enable
   `strictNullChecks`.
9. O-4 `purge` CLI with dry run; business gauges.

### Later (next two quarters)

1. Feature 1 (CSV import + dry run), 3 (events/outbox), 4 (actors/roles), 5 (merge).
2. P-6 keyset cursors for all sorts + A-4 cursor binding; drop `fetchPagesUpTo`.
3. W-5 offline queue and cross-tab sync.
4. V-7 supply-chain hardening (digest pins, image scan, signing, SBOM everywhere).
5. V-8 migration matrix + automated restore drill.
6. Only if needed: repository trait + Postgres; async import jobs; background worker.

---

## Appendix A — Reproductions

All commands assume a debug build (`cargo build`) and a temporary database.

```bash
# 1. Export truncation
tmp=$(mktemp -d)
STATIC_DIR=static HOST=127.0.0.1 PORT=3210 DATABASE_URL="sqlite://$tmp/t.db" \
  ./target/debug/customer-hub &
# seed > 10,000 rows (loop the import endpoint or insert via sqlite3), then:
curl -s "http://127.0.0.1:3210/api/v1/customers/export?format=csv" | wc -l   # 10001
curl -s "http://127.0.0.1:3210/api/v1/customers?limit=1" | jq .total        # >10000

# 2. Export cannot be imported
curl -s "http://127.0.0.1:3210/api/v1/customers/export?format=json" > export.json
curl -s -X POST "http://127.0.0.1:3210/api/v1/customers/import" \
  -H 'Content-Type: application/json' --data-binary @export.json

# 3. Backup creates a missing database
DATABASE_URL=sqlite:///tmp/does-not-exist.db ./target/debug/customer-hub backup /tmp/out.db
sqlite3 /tmp/out.db 'select count(*) from customers;'   # 0

# 4. No access log at INFO
curl -s -o /dev/null http://127.0.0.1:3210/api/v1/customers
# server log contains no line for the GET

# 5. Request-ID trust
curl -si -X POST http://127.0.0.1:3210/api/v1/customers \
  -H 'Content-Type: application/json' \
  -H 'X-Request-Id: attacker-controlled' \
  -d '{"firstName":"A","lastName":"B","email":"a@b.co"}' | grep -i x-request-id

# 6. Sort plan
sqlite3 "$tmp/t.db" "EXPLAIN QUERY PLAN SELECT id FROM customers
  WHERE deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 50;"
```

## Appendix B — Files reviewed

`Cargo.toml`, `rust-toolchain.toml`, `justfile`, `package.json`, `tsconfig.json`,
`eslint.config.mjs`, `vitest.config.mjs`, `playwright.config.ts`, `deny.toml`,
`.pre-commit-config.yaml`, `.htmlvalidate.json`, `Dockerfile`, `compose.yaml`, `.env.example`,
`README.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `docs/{architecture,runbook,
monitoring,operations-checklist,quality-review}.md`, `src/**`, `migrations/**`, `tests/**`,
`static/**` (excluding vendored Swagger), `scripts/**`, `deploy/**`, `.github/**`, `postman/**`.
