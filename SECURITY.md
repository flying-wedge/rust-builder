# Security policy

## Supported versions

Only the latest release and the `main` branch receive security fixes. Older
builds may contain known vulnerabilities; upgrade or rebuild before reporting a
deployment-specific issue.

## Reporting a vulnerability

Do **not** open a public issue for a vulnerability. Report it privately to the
maintainer with:

- the affected version or commit,
- a minimal reproduction and the deployment shape (loopback, proxy, container,
  or systemd),
- the impact (data disclosure, write access, denial of service, etc.),
- any logs or proof-of-concept you can share safely.

You will receive an acknowledgement as soon as possible. Please allow time for a
fix and coordinated disclosure. Do not access, modify, or retain data that does
not belong to you while testing. We will credit reporters who want credit and
will not pursue good-faith research conducted under this policy.

## Threat model

### Assets

- Customer records: names, email addresses, phone numbers, companies, notes,
  status, timestamps, and versions.
- The SQLite database, WAL/SHM files, and every backup copy (local and offsite).
- Proxy credentials, TLS account keys, backup encryption keys, and host secrets.
- Availability of the directory and integrity of the data.

### Trust boundaries

```text
untrusted network
      │
      ▼
TLS + authentication + rate limiting at the proxy   ← trust boundary
      │
      ▼
customer-hub process (no built-in auth)             ← fully trusted callers
      │
      ▼
SQLite file / volume (0600, one writer)             ← host boundary
```

- **The application has no multi-user authentication or authorization by
  default.** Set `AUTH_TOKEN` to require a single shared
  `Authorization: Bearer <token>` on API requests; health, version, OpenAPI,
  metrics, docs, and the static UI remain public. `AUTH_TOKENS` adds named
  read/write tokens with per-token audit actors, but this is still not per-user
  RBAC. `AUTH_ACTOR` labels events for the legacy single token.
- `HOST` defaults to `127.0.0.1`. Binding a non-loopback address requires
  `ALLOW_PUBLIC_BIND=1`. That flag is a guardrail, not an access control.
- `ALLOWED_HOSTS` limits the `Host` header (DNS-rebinding protection) and
  state-changing requests with a foreign `Origin` are rejected. These are
  defense in depth, not authentication.
- CORS is disabled unless `CORS_ALLOWED_ORIGINS` lists exact origins; wildcards
  are rejected. A browser on another origin cannot read API responses without
  that explicit allowlist.
- Client-supplied `X-Request-Id` values are accepted only when they are at most
  64 URL-safe characters; otherwise the server generates a UUID. This keeps
  audit and log correlation trustworthy.
- The app does not trust `X-Forwarded-For` or other proxy headers for
  authorization. Rate limiting and client identity belong at the proxy.

### In scope

- Authentication bypass or data access caused by the application, its
  dependencies, its default configuration, or the shipped deployment files.
- Injection, path traversal, unsafe rendering, request smuggling, and denial of
  service reachable through the HTTP surface.
- Privilege escalation from the container/systemd service to the host.
- Backup integrity or confidentiality failures in `scripts/backup.sh`,
  `scripts/verify-backup.sh`, or the systemd units.
- Supply-chain issues in pinned dependencies or build inputs.

### Out of scope

- A deployment that deliberately exposes port 3000 without a proxy or trusted
  network.
- Weak proxy credentials, missing TLS, or an unauthenticated metrics endpoint
  chosen by the operator.
- Physical access to an unencrypted host or volume.
- Social engineering and spam.

## Authentication and reverse-proxy expectations

The project intentionally ships without accounts. If the service is reachable by
anyone other than its operator, the deployment must provide:

1. **TLS termination** with a trusted certificate and automatic renewal. Redirect
   HTTP to HTTPS and enable HSTS once HTTPS is confirmed.
2. **Authentication** in front of every path, including `/api/v1/health/*` if the
   health endpoints reveal deployment information. Basic auth, OIDC, mTLS, or a
   VPN are all acceptable. There is no default account.
3. **Rate limiting** and a request-body cap no larger than `MAX_BODY_BYTES`.
4. **Host preservation** so `ALLOWED_HOSTS` still sees the public hostname.
5. **Restricted metrics** on loopback or a private, authenticated network.

The optional Traefik profile demonstrates TLS, bcrypt basic auth, rate limiting,
and security headers. `deploy/traefik/users.example` is a placeholder, not a
credential. The proxy uses Traefik's file provider and does not mount the Docker
socket.

Do not publish the application port on `0.0.0.0` unless the network is trusted
and a proxy is in front of it. For local-only use, keep the default
`127.0.0.1:3000` bind or use an SSH tunnel.

## PII retention and privacy

- The only datastore is SQLite. There is no analytics, telemetry, or external
  callout in the application.
- Records remain until deleted through the API. Soft deletion keeps them in the
  trash; `customer-hub purge --yes` permanently removes trash, audit events, and
  expired idempotency records, and `secure_delete=ON` overwrites freed pages.
  **Backups and WAL segments can still contain deleted data** until they age
  out, so retention must cover every copy.
- Backups contain the full database. Encrypt them before they leave the host
  (`BACKUP_ENCRYPTION=age|gpg`), store keys separately, and apply a documented
  retention period (for example 14 local sets and 30-90 days offsite).
- Logs should contain request metadata, not request bodies or customer fields.
  Access logs at the proxy can contain URLs and client IPs; set retention and
  access controls accordingly.
- A deletion request must cover the live database, WAL/SHM, local backups,
  offsite/object-locked copies, and logs. Because backups are snapshots, define
  how long deleted data may persist in them and document that period.
- Enable full-disk encryption when the host or backup media may be stolen.
  `shred` is best-effort on copy-on-write filesystems and is not a substitute for
  encryption.

## Data at rest

- SQLite, WAL/SHM, and backups are created with mode `0600` on Unix; the systemd
  unit also uses `UMask=0077`.
- The container runs as numeric UID/GID `10001`, with a read-only root
  filesystem, all capabilities dropped, and `no-new-privileges`.
- Backups may leave the host; encrypt them (`age`, GPG, or an encrypted volume)
  and apply a retention policy.
- `secure_delete=ON` is enabled so deleted rows do not linger in free pages.

## Supply chain

- `cargo deny check` runs on every push and pull request; a scheduled workflow
  re-checks advisories weekly.
- npm dependencies are audited in CI and reviewed by Dependabot. GitHub Actions
  are pinned to commit SHAs.
- The runtime image contains no compiler, package manager, or `curl`. It is
  built in a multi-stage build from tagged Rust and Debian slim images.
- Base image digests are **not** pinned in this repository yet. The Dockerfile
  marks this as a TODO; production releases should pin `@sha256:...`, scan the
  image (for example with Trivy/Grype), and sign it (cosign/Sigstore) in the
  release pipeline. Those steps need registry credentials and signing keys that
  are intentionally not committed here.
- `Cargo.lock` is committed and builds use `--locked`. Reproduce releases from a
  clean checkout and keep the previous image/binary for rollback.

## Known limitations

- No multi-user RBAC. `AUTH_TOKENS` provides named read/write tokens and
  per-token audit actors, but there is no per-user identity or scope beyond
  read/write; use an authenticated proxy for real user identity.
- Audit events are persisted in `customer_events`, exposed through the history
  endpoint and the `/events` feed, and pruned by `customer-hub purge`; there is
  no administrative audit-log UI.
- No application-level rate limiting; the proxy must provide it.
- No cookie-based sessions, so classic CSRF is not applicable; adding cookies
  would require CSRF tokens and a new threat review.
- Single instance per SQLite file; horizontal scaling needs an external
  database and a new concurrency design.
- Backup encryption is opt-in; unencrypted backups are only appropriate on an
  encrypted volume with strict access control.
