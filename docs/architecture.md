# Architecture

## Shape

Customer Hub is a modular monolith. One Rust binary serves the JSON API and the
static frontend; SQLite stores all state.

```text
browser
  │  static/ + /api/v1
  ▼
axum router
  │  Host/Origin check → request id → error normalization → compression
  │  timeout → panic recovery → body limit → tracing
  ▼
handlers (src/customer/routes.rs)
  │  validation + ETag / If-Match / If-None-Match
  ▼
repository (src/customer/repository.rs)
  │  parameterised SQL and version-guarded writes
  ▼
SQLite (WAL, busy_timeout, trusted_schema=OFF, secure_delete=ON)
```

## Deployment topology

```text
                    internet
                       │ 443/TLS
                       ▼
          Traefik "proxy" profile (optional)
          │  ACME TLS, basic auth, rate limit,
          │  HSTS/security headers, 5xx/p95 metrics
          │  private Compose network
          ▼
          customer-hub (one process)
          │  127.0.0.1:3000 or container:3000
          ▼
          /data/customer-hub.db (WAL)
          │
          ├── /data/backups (local backup sets)
          └── offsite copy (operator-managed)

  systemd alternative: customer-hub.service → /var/lib/customer-hub
  @ 127.0.0.1:3000, reached by a host-local proxy or SSH tunnel.
```

The default Compose service publishes only `127.0.0.1:3000`. The `proxy`
profile publishes 80/443 and reaches the app over the Compose network; it does
not mount the Docker socket and uses Traefik's file provider. The application
image is a non-root, read-only-rootfs container with a single writable `/data`
volume. The systemd unit uses the same shape with `StateDirectory` and
`ProtectSystem=strict`.

Metrics are not part of the application. Traefik exposes proxy metrics on
loopback (`127.0.0.1:8080`), node_exporter supplies disk metrics, and
`scripts/prometheus-textfile.sh` exports database/backup file metadata. See
`docs/monitoring.md`.

## Security boundaries

- **Network edge.** The application has no multi-user authentication by
  default. The trust boundary is the proxy or the loopback interface. Set
  `AUTH_TOKEN` for a shared bearer-token gate; use the proxy for per-user
  identity, TLS, and rate limiting before any public exposure.
- **Host header and Origin.** `ALLOWED_HOSTS` rejects unexpected `Host` values
  (DNS rebinding), and state-changing requests with a foreign `Origin` are
  rejected. These checks are defense in depth, not authentication.
- **CORS and request IDs.** CORS is closed unless `CORS_ALLOWED_ORIGINS` lists
  exact origins. Client-supplied `X-Request-Id` values are accepted only when
  short and URL-safe; otherwise the server generates one, so audit correlation
  cannot be forged.
- **Process and filesystem.** The container runs as UID/GID `10001` with
  `read_only`, `cap_drop: ALL`, and `no-new-privileges`. systemd uses
  `ProtectSystem=strict`, `NoNewPrivileges`, an empty capability set, and a
  private `/proc` view. The database, WAL/SHM, and backups are `0600`; the
  service user is the only reader.
- **Tokens and roles.** `AUTH_TOKENS` maps named secrets to `read`/`write` roles;
  the middleware resolves a `Principal` and records its name on audit events.
  `AUTH_TOKEN` remains a single write token for compatibility. Rotation is
  additive: add a token, let clients move, remove the old entry.
- **Secrets.** Runtime configuration comes from an env file with mode `0600`.
  Proxy credentials live in a read-only bcrypt file. TLS account keys live in
  the Traefik volume. Backup encryption keys/identities must be stored separately
  from the backups.
- **Supply chain.** Base images are tagged and should be digest-pinned by the
  release pipeline; `cargo deny`, `npm audit`, Dependabot, and pinned GitHub
  Actions cover dependencies. The runtime image contains no compiler, package
  manager, or `curl`.

## Layers

- `src/api/mod.rs` — router, CORS, auth, Host/Origin checks, access logs, metrics, health/version/OpenAPI, static files.
- `src/customer/model.rs` — domain types, validation, scoped cursors, query parameters.
- `src/customer/repository.rs` — SQL, FTS, soft delete, audit, idempotency, purge, row mapping.
- `src/customer/routes.rs` — thin handlers, HTTP preconditions, transactions, bulk/import/export.
- `src/customer/transfer.rs` — import rows, CSV parsing/rendering, formula-injection escaping and import-time guard removal.
- `src/error.rs` — stable error codes, field details, request IDs, JSON envelopes.
- `src/db.rs` — pool, pragmas, migrations, schema version, backups, permissions.
- `src/config.rs` — typed environment configuration and fail-closed checks.
- `src/metrics.rs` — Prometheus counters, histograms, and database gauges.

A background maintenance task refreshes planner statistics every six hours while the server runs;
startup and graceful shutdown also run `PRAGMA optimize`, so short-lived processes are covered.
Customer pages carry an RFC 8288 `Link` header for the next page, built from the validated filter
so a client never has to reconstruct the scope.

Keep handlers thin. Each mutation opens one `sqlx::Transaction` under
`AppState.write_lock`, performs the version-checked write, appends the audit
event through the same connection, and commits once. A failed audit write rolls
the mutation back, so the row and its history cannot diverge; import and bulk
batches share one transaction instead of one autocommit per row. Add a service
layer only when a rule spans multiple repositories or needs a second outbox
consumer.

## Concurrency

SQLite has one writer. `AppState.write_lock` serializes creates, updates,
patches, deletes, bulk actions, and imports in-process; reads remain concurrent.
`PATCH` is a read-modify-write guarded by the row version, so concurrent patches
return `412` rather than silently dropping fields. Writes use `BEGIN IMMEDIATE`
semantics (a transaction started while holding the lock), which keeps version
checks, the row change, and the audit event in one commit. Run a single application instance
per database file; horizontal scaling would need an external database or a
shared write coordinator.

The `version` column is exposed as an `ETag`. Clients may send `If-Match` with
one or more strong ETags, or `*` to require existence. `GET` supports
`If-None-Match` and returns `304` when the ETag is current. Mutations append a
`customer_events` row with the request ID; reads never take the write lock.

## Data model

`customers` stores the public fields plus:

- `version` — optimistic concurrency counter.
- `deleted_at` — soft-delete marker; active emails use a partial unique index,
  so a deleted record's address can be reused.
- `search_text` — lower-cased concatenation of name, email, company, and phone,
  used as a fallback when any term is shorter than three characters (one substring
  condition per term, still requiring every term).
- `customer_search` — FTS5 trigram index maintained by triggers, giving
  substring search with Unicode case folding.
- `customer_events` — append-only audit events with before/after JSON, the
  request ID, and the token actor. Indexed by `(customer_id, id DESC)` for pages.
- `maintenance_events` — append-only record of destructive maintenance (purge)
  with counts, cutoffs, and actor.
- `idempotency_keys` — cached create responses keyed by `Idempotency-Key`, with a
  SHA-256 of the request body so a key reused with a different payload is `409`.
- Partial indexes scoped to `deleted_at IS NULL` back the active list sorts; a
  separate partial index serves the trash. Expression indexes on normalized phone
  and full-name keys keep duplicate grouping off the table scan. `PRAGMA optimize` runs at startup and
  periodically so the planner has statistics without waiting for a clean stop.

List queries support offset or keyset cursor pagination (default
`-created_at`), an allowlisted `sort`, filtered `statusCounts`, and a
`deleted=true` trash mode. Migrations are forward-only and embedded at compile
time. Never edit an applied migration.

## Failure modes

- Database unavailable: readiness returns `500`; liveness still returns `200`.
- Schema version differs from the binary: readiness returns `503 unready` with a
  typed `ReadinessFailure` body (`status`, `reason`, `schemaVersion`,
  `expectedSchemaVersion`, `apiVersion`).
- Process is draining after `SIGTERM`: readiness returns `503 draining` for the
  configured drain window before the listener closes.
- Stale version: `412 version_conflict`.
- Duplicate active email: `409 email_conflict`.
- Missing/wrong bearer token when `AUTH_TOKEN` is set: `401 unauthorized`.
- Invalid JSON or unknown field: `400`; invalid values: `422`.
- Request body over the limit: `413`.
- Timeout: `408`.
- Panic: `500`, logged with the panic payload.
- Soft-deleted record: `GET` returns `404`; list with `deleted=true` and
  `POST /{id}/restore` recover it.
