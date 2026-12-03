# Final quality assessment

**Date:** 2026-11-02
**Scope:** the entire current working tree — Rust service, SQLite schema, frontend, tests, CI, deployment, operations, and documentation.
**Method:** re-ran every gate, measured the release build against a 20,000-row database, exercised auth/roles, headers, readiness, exports, and metrics over HTTP, and audited the repository for drift, dead code, and stale documentation.

This assessment supersedes the interim reviews in [`project-review-2026-11.md`](project-review-2026-11.md),
[`project-review-round2.md`](project-review-round2.md), and [`project-review-round3.md`](project-review-round3.md).
It also records two defects found *during* this audit and fixed immediately (see "Final-audit fixes").

---

## Verdict

**Overall: A− (8.7 / 10).**

Customer Hub is a genuinely well-engineered single-instance application. It is production-ready for
its documented niche — a local-first, single-user or small-team customer directory behind a trusted
proxy — and it is *not* yet ready for hostile-internet multi-tenant use or horizontal scaling, by
design. The gaps that remain are explicit product/infrastructure decisions rather than sloppy code.

| Dimension | Grade | Weight | Basis |
| --- | --- | --- | --- |
| Correctness & data integrity | 9.0 | 20% | Transactional writes + audit, idempotency binding, preconditions, migration matrix, fault-injection test. |
| Security | 8.0 | 15% | Strong defaults, strict CSP, sanitised request IDs, read/write token roles; no per-user identity, no app rate limiting, advisory supply-chain gates. |
| Performance & scalability | 8.0 | 10% | p95 4.8 ms list / 0.5 ms get at 20k rows; history and duplicate scans fixed; short-term search, custom-sort offsets, and 10k exports remain linear. |
| Architecture & maintainability | 8.5 | 10% | Coherent modular monolith, documented layers, typed errors/audit; oversized `routes.rs`/`repository.rs`/`app.js`, no service helper. |
| API & contract | 8.5 | 10% | OpenAPI headers/media types/examples, contract tests, scoped cursors, API changelog; one breaking `v1` change already shipped pre-1.0. |
| Frontend & accessibility | 8.0 | 10% | XSS-safe DOM APIs, axe across dialogs/drawer/bulk, mobile projects, session token; 1,551-line `app.js`, excluded from unit coverage, no offline queue. |
| Testing & verification | 9.0 | 10% | 158 Rust + 92 JS + 88 browser tests; 89.4% Rust lines, 92.8% JS lines; migration/fault/drain/plan/axe coverage; no fuzz, visual regression, or Windows tests. |
| CI/CD & supply chain | 8.5 | 5% | Pinned actions, browser cache, migration gate, SBOM-on-tag; Trivy/gitleaks/dependency review/mutation/load are advisory, images are tag-pinned. |
| Operations & resilience | 8.5 | 5% | Runbook, restore drill, backup encryption/retention, backups/service units, app-metric alerts; no PITR, no zero-downtime migration, retention is manual. |
| Documentation | 9.5 | 5% | README, architecture, runbook, monitoring, security, retention, API changelog, four reviews; link-checked in CI. |

Weighted score: **8.66 / 10 → A−**.

---

## Evidence

### Gates (all run locally against this tree)

| Gate | Result |
| --- | --- |
| `cargo fmt --all --check` | pass |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | pass, 0 warnings |
| `cargo test --locked --all-targets` | **158 passed** (70 lib, 52 API, 4 contract, 13 DB, 1 OpenAPI, 4 smoke, 14 startup) |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items` | pass |
| `cargo machete` | pass (no unused crates) |
| `cargo llvm-cov` | **89.40% lines / 84.97% regions / 91.99% functions** (floors 80/80/80) |
| `npm run lint` (ESLint, html-validate, docs links) | pass; 16 Markdown files link-checked |
| `npm run typecheck` (`tsc --noEmit`) | pass |
| `npm run test:unit` | **92 passed** in 11 files |
| JS coverage | **92.75% statements / 82.91% branches / 98.14% functions / 92.65% lines** (floors 85/75/90/85) |
| `npx playwright test` | **88 passed** (desktop Chromium, iPhone 17 WebKit, Pixel 10 Pro XL Chromium, desktop WebKit) |
| Spectral | 0 errors, 19/19 operations covered by Postman |
| Newman | **27 requests, 57 assertions, 0 failed** |
| `shellcheck`, `actionlint`, `hadolint`, `typos` | pass |
| `docker compose config --quiet` | pass |
| `cargo deny check licenses bans sources` | pass (`advisories` needs a writable advisory DB locally; CI runs the full check) |
| `just verify` | pass |

Not runnable in this environment: container build/smoke, k6 load test (k6 absent), cargo-mutants,
full advisory scan (local advisory DB is on a read-only path), gitleaks. CI owns those.

### Release-build runtime (20,000 customers, 2,000 events, warm cache)

| Measurement | Result |
| --- | --- |
| Startup to first readiness 200 | **405 ms** |
| `GET /customers?limit=50` | p50 3.6 ms, p95 4.8 ms |
| FTS search (`q=user123`) | p50 1.2 ms, p95 1.3 ms |
| 2-character search (`q=us`, LIKE fallback) | p50 8.9 ms, p95 9.1 ms |
| `GET /customers/stats` | p50 3.2 ms, p95 6.4 ms |
| `GET /customers/1` | p50 0.4 ms, p95 0.5 ms |
| `GET /customers/1/history?limit=50` | p50 0.6 ms, p95 0.7 ms |
| CSV export (10,000 rows, 1.4 MB) | 57 ms |
| Release binary | 5.9 MB (stripped, LTO) |
| Database after seeding | 16.2 MB for 20k customers + 2k events |

These are local loopback numbers; they demonstrate that the index work landed, not production
capacity under a network or a slow disk. The 2-character search result is the known O(n) fallback.

### Security posture verified live

| Check | Observed |
| --- | --- |
| No token | `401` + `WWW-Authenticate: Bearer realm="customer-hub"` |
| Read token on `GET` | `200` |
| Read token on `POST` | `403 forbidden` |
| Write token on `POST` | `201 Created` |
| Forged `X-Request-Id` | replaced with a generated UUID |
| CORS preflight with no allowlist | `405`, no `Access-Control-Allow-*` |
| Security headers | CSP, nosniff, COOP/CORP, frame denial, no-store for API |
| Compressed response | `content-encoding: gzip` |
| `Link` header | scoped cursor link emitted on a partial page |
| Export headers | `X-Total-Count`, `X-Export-Truncated` present |
| `/version` | `schemaVersion: 7`, `expectedSchemaVersion: 7` |
| `/metrics` | `customer_hub_schema_version`, `expected_schema_version`, `auth_failures_total` |
| Database file | mode `0600` |
| Local data DB | still at schema **6**; the next app start applies migration 0007 (upgrade path covered by the matrix test) |

---

## Final-audit fixes

Two small defects were found during this audit and fixed (with tests/configuration):

1. **Legacy icon routes were nested under `/api/v1`**, so `/favicon.ico` and the Apple touch icons
   still returned 404 from the root. They now mount on the root router and return `204`; an API test
   covers all three plus `robots.txt`.
2. **Local `typos` scanned `target/` and the vendored Swagger CSS** while CI passed explicit
   excludes, so local and CI spelling checks disagreed. Exclusions now live in `.typos.toml`, CI
   invokes plain `typos`, and `just security` runs it too.

Documentation was also aligned with the new auth model (`SECURITY.md`, operations checklist, Compose
environment passthrough for `AUTH_TOKENS`/`CORS_ALLOWED_ORIGINS`).

---

## Strengths

- **Discipline at the compiler level:** `forbid(unsafe_code)`, `deny(missing_docs)`, Clippy and
  rustdoc warnings-as-errors, rustfmt, machete, and `--locked` builds.
- **Real contracts:** stable error envelopes with field details, OpenAPI snapshot + contract tests,
  response-header/media-type documentation, API changelog and compatibility policy.
- **Data integrity:** every mutation is transactional with its audit event, versioned writes,
  idempotency-key body binding, soft delete/restore, batched purge with maintenance audit.
- **Defence in depth:** Host/Origin checks, closed-by-default CORS, strict CSP, sanitised request
  IDs, `0600` files, non-root read-only container, hardened systemd unit, backup encryption.
- **Test depth where it matters:** migration matrix v1→v7, audit-write rollback, draining lifecycle,
  query-plan regressions, pagination invariants, axe across dialogs/drawer/bulk, CSV/JSON round trip,
  and a four-device browser matrix.
- **Operability:** liveness/readiness with drain + schema state, access logs with request IDs,
  Prometheus histogram/gauges + alerts, runbook, restore drill, retention matrix.
- **Documentation:** unusually complete and now link-checked; the review trail (three rounds + final
  assessment) is preserved.

---

## Residual risks

| # | Risk | Severity | Why it matters | Mitigation path |
| --- | --- | --- | --- | --- |
| 1 | No per-user identity or RBAC | High if internet-facing | Named read/write tokens attribute actions, but humans share tokens; no revocation per person, no audit of *who* beyond a label. | Put OIDC/mTLS in front, or add principal mapping + roles in a future schema. |
| 2 | No application rate limiting | High if exposed | A runaway client can hammer imports/exports; proxy rate limits are documented but optional. | Keep loopback-only, enforce proxy limits, or add a token bucket for mutating endpoints. |
| 3 | Single writer / single instance | High for HA | SQLite and the in-process write lock cap scale and require downtime for restore/failover. | Accept for the product; add a storage port + Postgres only when multi-instance is required. |
| 4 | Supply chain is only partly gated | Medium | Base images are tag-pinned; Trivy, gitleaks, dependency review, mutation and load are advisory; releases are unsigned. | Digest pins, blocking scans with allowlists, cosign/SLSA provenance, GitHub Release upload. |
| 5 | Frontend monolith and coverage gap | Medium | `app.js` (1,551 lines) has a boot test but is excluded from coverage; `strictNullChecks` is off; no offline queue. | Split into `data/dialogs/toasts/import/bulk` modules, then raise the gate. |
| 6 | Long-tail search/export costs | Medium | Short-term search is a full scan; non-default sorts use bounded offset; exports cap at 10k and buffer in memory. | Minimum query length or external index; keyset for all sorts; streaming export. |
| 7 | Retention/PITR | Medium | Purge is manual; audit/trash can grow; no point-in-time recovery; maintenance events are not pruned. | Scheduled purge + `maintenance_events` retention; consider WAL archiving. |
| 8 | Deploy/migration model | Medium | Migrations run at startup with a brief readiness gap; rollback needs a backup; single instance cannot drain across replicas. | Pre-deploy `migrate --dry-run`, backup, maintenance window; document zero-downtime only if a second instance is introduced. |
| 9 | Advisory CI gates / missing test classes | Medium | Mutation floor 60 advisory, load unseeded, no fuzz, no visual regression, no Windows tests. | Enforce mutation ≥70, seed 50k for k6, add cargo-fuzz and Playwright screenshots, optional Windows job. |
| 10 | Client-side credential storage | Low | Persistent localStorage is the default (session-only now available); CSP has no reporting/Trusted Types. | Keep session option for shared machines; add CSP report-only then Trusted Types. |

---

## Deployment readiness

- **Local / single trusted user:** ready. `cargo run`, Docker Compose, or the systemd unit; take a
  backup before the first start on an existing schema-6 database.
- **Small trusted team behind a proxy:** ready with `AUTH_TOKENS` (read/write) plus proxy
  authentication and rate limits; keep `ALLOWED_HOSTS` synced with the public name.
- **Public internet or multi-tenant:** not yet. Add per-user identity, rate limiting, and an external
  database/HA plan first.

---

## Next three moves (highest value per unit effort)

1. Make supply-chain gates real: digest-pin both images, block Trivy/gitleaks after a short
   allowlist pass, sign artifacts and publish a GitHub Release.
2. Split `app.js` and raise the JS coverage gate; enable `strictNullChecks` incrementally.
3. Add a seeded nightly load test with enforced p95/error thresholds and a scheduled restore drill
   (the drill already exists; schedule it and alert on failure).

## Appendix — raw counts

- Rust: 12 source modules, 7 migrations, 158 tests, 279 locked crates, release binary 5.9 MB.
- Frontend: 13 ES modules, no production npm dependencies, 92 unit tests, 88 browser tests.
- Docs: 14 Markdown files at the root/docs level (16 including nested READMEs), all relative links
  checked.
- OpenAPI: 16 paths, 22 schemas, bearer scheme, response headers/media types documented.
- Local database: 20k-customer benchmark DB 16.2 MB; repository `data/customer-hub.db` at schema 6
  pending the next start's migration to 7.
- Tooling verified: rustfmt, Clippy, rustdoc, machete, llvm-cov, ESLint, tsc, Vitest, Playwright,
  Spectral, Newman, shellcheck, actionlint, hadolint, compose, typos.
- Not verified locally: container build/smoke, k6, cargo-mutants, gitleaks, full advisory scan
  (CI-only).
