# Go-live operations checklist

Use this before exposing Customer Hub to anyone beyond the local machine. Check
each item and record the owner/date; do not mark an item done because a file
exists if it was never exercised.

## Network and TLS

- [ ] DNS points at the host and inbound 80/443 are reachable only as intended.
- [ ] TLS terminates at a trusted proxy; HTTP redirects to HTTPS.
- [ ] Certificate renewal works (ACME HTTP-01 or DNS-01) and the ACME account
      storage is backed up.
- [ ] HSTS is enabled only after HTTPS is confirmed working on every name.
- [ ] The app port (`3000`) is bound to loopback or a private network, not the
      public interface. `docker compose config` shows `127.0.0.1:3000:3000`.
- [ ] Host firewall allows only the proxy ports and administrative access.
- [ ] `ALLOW_PUBLIC_BIND=1` is set only when a non-loopback bind is intentional.
- [ ] `ALLOWED_HOSTS` lists every public hostname/IP and does not use `*` unless
      the proxy enforces the hostname. Keep the internal proxy healthcheck host
      (`customer-hub`) and `127.0.0.1` in the list.

## Authentication and abuse controls

- [ ] The proxy requires authentication (basic auth, OIDC, mTLS, or VPN).
- [ ] Either named `AUTH_TOKENS` (read/write roles) or the legacy `AUTH_TOKEN`
      is configured; `AUTH_ACTOR` labels the legacy token when used.
- [ ] `CORS_ALLOWED_ORIGINS` is empty unless a separate browser origin must call the API.
- [ ] Either `AUTH_TOKEN` is set for a shared API gate, or the proxy is the only
      reachable path and the app is loopback-only.
- [ ] Proxy credentials are unique, long, stored in a `0600` file, and not in
      git, shell history, or the image.
- [ ] The shipped `users.example` placeholder has been replaced; the proxy fails
      closed otherwise.
- [ ] Rate limiting is enabled and tested with a small burst.
- [ ] Request body limits are no larger than `MAX_BODY_BYTES` (2 MiB default).
- [ ] Upstream/read timeouts are compatible with `REQUEST_TIMEOUT_SECS`.
- [ ] The proxy preserves the original `Host` header.
- [ ] The proxy metrics port (`8080`) is loopback-only or private.

## Secrets and configuration

- [ ] `/etc/customer-hub/customer-hub.env` (or the Compose environment) is mode
      `0600`, owned by the service account, and not world-readable.
- [ ] `DATABASE_URL` points at the persistent volume, not a container layer.
- [ ] `LOG_FORMAT=json` and `RUST_LOG=customer_hub=info,tower_http=info` are set.
- [ ] `DB_SYNCHRONOUS` (`normal` or `full`) is a deliberate choice and documented.
- [ ] `SHUTDOWN_DRAIN_SECS` gives the proxy enough time to stop routing on deploy.
- [ ] No secrets are baked into the image; `docker history` and the repository
      have been checked.
- [ ] Backup encryption keys/identities are stored separately from backups.

## Backups and restore

- [ ] `customer-hub-backup.timer` (or the host cron/Docker job) is enabled and
      has produced at least one backup.
- [ ] Backups are checksummed and `0600`; `scripts/verify-backup.sh` passes on
      the newest backup.
- [ ] Encryption is enabled (`BACKUP_ENCRYPTION=age|gpg`) if backups leave the
      host, and a decrypt test has succeeded.
- [ ] Retention is configured (`BACKUP_RETENTION`) and does not delete the only
      offsite copy.
- [ ] An offsite copy exists and is on a different failure domain/account.
- [ ] `just restore-drill` (or an equivalent scratch-path restore) passes, including
      checksum, integrity, copy into place, startup, and a read request.
- [ ] The restore drill date and duration are recorded.
- [ ] `customer-hub migrate --dry-run` is clean before an upgrade.
- [ ] A purge schedule exists for trash/audit retention, and `customer-hub purge --dry-run`
      has been reviewed.

## Monitoring and alerting

- [ ] Readiness is probed externally through the proxy and locally on loopback.
- [ ] The app metrics endpoint (`/api/v1/metrics`) is scraped for route-class latency, 5xx,
      schema version, and database gauges.
- [ ] 5xx rate, p95 latency, DB size, backup age, disk free, and TLS expiry
      alerts are loaded (`deploy/prometheus-alerts.yml`).
- [ ] Alert thresholds match the host's disk layout and capacity plan.
- [ ] Critical alerts route to a human, with a tested notification path.
- [ ] Log retention is bounded in Docker or journald and logs are forwarded if
      required.
- [ ] No customer records or request bodies are logged.
- [ ] Access logs (method, path, status, latency, request ID) are retained long enough for
      incident review.

## Capacity and single-instance rules

- [ ] Exactly one app instance writes to the database file.
- [ ] The data volume has headroom for the database, WAL, and at least two
      backup sets.
- [ ] Backup and restore duration fit inside the maintenance window.
- [ ] `MemoryMax`/`TasksMax`/container limits have been reviewed against real
      usage.
- [ ] Full-disk encryption is enabled if the host or volume may be stolen.

## Upgrade and rollback

- [ ] The current binary/image is retained for rollback.
- [ ] A fresh verified backup exists before the first production migration.
- [ ] The upgrade procedure in `docs/runbook.md` has been rehearsed on staging.
- [ ] The previous version can be restored, including the matching database
      backup for forward-only migrations.
- [ ] Base images are digest-pinned by the release pipeline (or a tracked TODO
      exists for it) and image signing/scanning is part of the release.

## PII and retention

- [ ] The customer data retention period is documented and enforced.
- [ ] Deletion requests cover the live database, WAL/SHM, local backups, offsite
      backups, and logs.
- [ ] Access to backups and the host is limited to named operators.
- [ ] `SECURITY.md` is reviewed with the deployment owner.

## Final smoke test

```bash
curl -fsS https://customer-hub.example.com/api/v1/health/ready
curl -fsSI https://customer-hub.example.com/ | grep -i strict-transport
curl -fsS -u admin:'the-password' https://customer-hub.example.com/api/v1/version
curl -fsS http://127.0.0.1:3000/api/v1/health/ready
./scripts/verify-backup.sh
```
