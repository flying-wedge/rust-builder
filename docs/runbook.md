# Runbook

## Deployment shape

Customer Hub is a single Rust process with one SQLite database. Run exactly one
instance per database file. Do not point Docker and systemd at the same file, and
do not run two containers against one volume.

- SQLite is in WAL mode. `VACUUM INTO` (used by the backup script) is safe while
  the service is running; copying the `.db` file with `cp` is not.
- Writes are serialized in-process and by SQLite. Horizontal scaling requires a
  different database; there is no shared-write mode.
- The default bind is `127.0.0.1:3000`. Public traffic belongs behind a TLS
  reverse proxy that also authenticates and rate-limits.

## Health

```bash
curl -fsS http://127.0.0.1:3000/api/v1/health/live
curl -fsS http://127.0.0.1:3000/api/v1/health/ready
curl -fsS http://127.0.0.1:3000/api/v1/version
```

`/health/live` does not touch the database. `/health/ready` checks connectivity,
compares the applied migration version with the version compiled into the binary
(`503 unready` on mismatch), and returns `503 draining` while the process is
shutting down. Use readiness for load balancers and probes; restarting on a
failed liveness check hides database problems. On `SIGTERM` the process fails
readiness for `SHUTDOWN_DRAIN_SECS` (default 2) before it stops accepting
connections.

The image healthcheck runs the binary's own `healthcheck` subcommand, which
performs a readiness request. It does not require `curl` at runtime.

## Logs and retention

`LOG_FORMAT=json` is recommended in production. Systemd writes to the journal:

```bash
journalctl -u customer-hub -f
journalctl -u customer-hub-backup --since '24 hours ago'
```

Docker uses the `json-file` driver with size limits in `compose.yaml`
(`max-size=10m`, `max-file=3`). Cap the journal in
`/etc/systemd/journald.conf` (`SystemMaxUse=`) or forward logs to a collector.

Access logs are emitted at INFO for API and navigation requests with method,
path, status, latency, and the request ID; successful static assets are DEBUG so
a page load does not flood the log. Failed writes and audit failures log at
ERROR. The process refreshes SQLite planner statistics every six hours. Do not enable debug logging of request bodies; customer records are
personal data. Logs contain request IDs, paths, status codes, and timing, not
payloads.

## Reverse proxy, TLS, authentication, and rate limiting

The application has no multi-user authentication and no built-in rate limiting.
Set `AUTH_TOKEN` (16+ characters) for a single shared bearer-token gate on API
requests, and `AUTH_ACTOR` to label the resulting audit events. Prefer
`AUTH_TOKENS` for named tokens with roles, e.g.
`AUTH_TOKENS=reader:read:<token>,writer:write:<token>`: audit events record the
token name, and a read token cannot mutate. Rotate by adding a token, moving
clients, then removing the old entry. Tokens are compared in constant time and
never logged. If it is
reachable by anyone other than you, also put an authenticated TLS proxy in front
for per-user identity, rate limiting, and TLS. Browser clients on another origin
need `CORS_ALLOWED_ORIGINS` set to their exact origin; CORS stays closed by
default.

The optional `proxy` profile in `compose.yaml` runs Traefik with:

- ACME/Let's Encrypt TLS and an HTTP-to-HTTPS redirect;
- bcrypt HTTP basic auth;
- a per-client rate limit (20 req/s, burst 40);
- HSTS and other security headers;
- a readiness healthcheck.

Setup:

```bash
cp deploy/traefik/users.example deploy/traefik/users
htpasswd -nB admin > deploy/traefik/users   # prompts; avoids shell history
chmod 600 deploy/traefik/users
# edit the hostname in deploy/traefik/dynamic.yml
ACME_EMAIL=you@example.com docker compose --profile proxy up --build -d
```

Keep `ALLOWED_HOSTS` in sync with the public name. The proxy forwards the
original `Host`, so add it to the application configuration:

```yaml
ALLOWED_HOSTS: "customer-hub.example.com,localhost,127.0.0.1,customer-hub"
```

Keep `customer-hub` for Traefik's backend healthcheck (`Host:
customer-hub:3000`) and `127.0.0.1` for the image healthcheck. Do not add `*` to
`ALLOWED_HOSTS` unless the proxy itself enforces the hostname.
The proxy publishes 80/443; the application stays loopback-only. The Traefik
metrics port is published on `127.0.0.1:8080` and has no authentication.

Any other proxy (Caddy, nginx, HAProxy, a cloud load balancer) is acceptable if
it provides, at minimum:

1. TLS 1.2+ with automatic renewal and HSTS after you are confident in HTTPS.
2. Authentication (basic auth, OIDC, mTLS, or a private network/VPN).
3. Request rate limiting and a body-size limit no larger than the app's
   `MAX_BODY_BYTES` (2 MiB default).
4. Request and upstream timeouts compatible with `REQUEST_TIMEOUT_SECS`.
5. Preservation of the original `Host` header so `ALLOWED_HOSTS` still works.

The app does not trust `X-Forwarded-For` for authorization. Rate-limit on the
real client address at the proxy, and make sure a client cannot spoof it.

For short-lived access without a proxy, use an SSH tunnel:

```bash
ssh -L 3000:127.0.0.1:3000 user@host
```

Then browse `http://127.0.0.1:3000`.

Only set `ALLOW_PUBLIC_BIND=1` when a non-loopback bind is intentional:

```dotenv
HOST=0.0.0.0
ALLOW_PUBLIC_BIND=1
ALLOWED_HOSTS=customer-hub.example.com
```

## Backup

`customer-hub backup <path>` and `scripts/backup.sh` create a consistent online
backup with `VACUUM INTO`, verify `PRAGMA integrity_check`, and set mode `0600`
(the script also writes a sha256 checksum). The CLI refuses to run when the
configured database file is missing and never applies migrations, so a mistyped
`DATABASE_URL` fails loudly instead of producing an empty backup.

```bash
DATABASE_PATH=/var/lib/customer-hub/customer-hub.db \
  ./scripts/backup.sh /var/backups/customer-hub-$(date -u +%Y%m%dT%H%M%SZ).db
```

If `DATABASE_PATH` is unset, the path is derived from `DATABASE_URL`. The
default destination is `$BACKUP_DIR/customer-hub-<UTC timestamp>.db`, where
`BACKUP_DIR` defaults to `<database directory>/backups`.

### Encryption, retention, and offsite

Encryption is off by default so existing jobs keep working. Enable it with age
or GPG:

```bash
# age
BACKUP_ENCRYPTION=age \
BACKUP_AGE_RECIPIENT=age1... \
  ./scripts/backup.sh

# GPG
BACKUP_ENCRYPTION=gpg \
BACKUP_GPG_RECIPIENT=backup@example.com \
  ./scripts/backup.sh

# equivalent flags
./scripts/backup.sh --encrypt=age
./scripts/backup.sh --encrypt=gpg --retention=14
```

Encrypted output is `<destination>.age` or `<destination>.gpg`. The plaintext is
removed only after encryption succeeds; the `.sha256` file covers the final
encrypted file. `shred` is best-effort on copy-on-write filesystems, so use
full-disk encryption as well.

Retention defaults to `0` (keep everything). Set `BACKUP_RETENTION` or
`--retention N` to keep the N newest `customer-hub-*` sets in the destination
directory. Old sets and their checksums are removed after a successful backup.

Copy backups off the host. Keep the encryption key or age identity separate
from the backup storage:

```bash
restic -r s3:https://... backup /var/backups/customer-hub
# or
rclone sync /var/backups/customer-hub remote:customer-hub-backups
```

A practical policy is daily backups, 14 local sets, 30-90 days offsite, and at
least one immutable/object-locked copy. Test a restore before you need it; the
`just restore-drill` recipe backs up the live database (forcing an unencrypted
scratch copy), verifies it, and compares row counts in one step; CI runs the same
script against a fixture database.

### Retention and purge

Trash, audit events, and idempotency records are retained until an operator
removes them:

```bash
customer-hub purge --dry-run
customer-hub purge --yes --trash-older-than-days 90 \
  --events-older-than-days 365 --idempotency
```

`--dry-run` prints counts and writes nothing. `--yes` is required for a
destructive run; the command deletes the selected rows in batches, removes
events for purged customers, records a `maintenance_events` row (counts,
cutoffs, actor), and runs `VACUUM`. It refuses a missing database, so a mistyped
`DATABASE_URL` cannot look like a successful no-op. The retention matrix is in
[`retention.md`](retention.md). Run it after a verified backup, and keep the audit retention
at least as long as your compliance policy requires.

### systemd timer

Install the backup units and the optional environment file:

```bash
sudo install -m 0644 deploy/customer-hub-backup.service \
  deploy/customer-hub-backup.timer \
  deploy/customer-hub-backup-verify.service \
  deploy/customer-hub-backup-verify.timer /etc/systemd/system/
sudo install -m 0600 deploy/backup.env.example /etc/customer-hub/backup.env
sudo systemctl daemon-reload
sudo systemctl enable --now customer-hub-backup.timer
sudo systemctl enable --now customer-hub-backup-verify.timer
```

The backup timer runs daily at 03:15 with a randomized delay; the verify timer
runs weekly. Both run as `customer-hub` and write under
`/var/lib/customer-hub/backups`. Override paths and encryption in
`/etc/customer-hub/backup.env`. The host needs `sqlite3`; `age` or `gpg` is
needed only when encryption is enabled.

The verify unit runs `scripts/verify-backup.sh`. For encrypted backups it
decrypts only when `BACKUP_AGE_IDENTITY` is configured (or a GPG secret key is
available). Set `BACKUP_VERIFY_DECRYPT=required` to make a missing key a hard
failure instead of checksum-only verification.

### Docker backup profile

The image can back up its own volume with the binary's SQLite helper:

```bash
docker compose --profile backup run --rm backup
```

That writes an unencrypted file under `/data/backups` on the `customer-hub-data`
volume. For encryption, retention, checksums, and offsite copies, run
`scripts/backup.sh` on the host against the mounted volume or use the systemd
timer.

## Restore drill

Run this quarterly, and before any risky upgrade. Prefer restoring to a scratch
path first; never test a restore over the live database.

1. Stop the service so nothing writes during the swap.

   ```bash
   sudo systemctl stop customer-hub
   # or: docker compose stop customer-hub
   ```

2. Pick the newest backup and verify it:

   ```bash
   BACKUP_DIR=/var/lib/customer-hub/backups \
     ./scripts/verify-backup.sh
   # or verify a specific file
   ./scripts/verify-backup.sh /var/lib/customer-hub/backups/customer-hub-20260101T031500Z.db
   ```

3. If encrypted, decrypt to a private temporary file:

   ```bash
   age --decrypt --identity /etc/customer-hub/age-identity.txt \
     -o /var/lib/customer-hub/restore.db \
     customer-hub-20260101T031500Z.db.age
   # or
   gpg --decrypt --output /var/lib/customer-hub/restore.db \
     customer-hub-20260101T031500Z.db.gpg
   ```

4. Check integrity and copy it into place with private permissions:

   ```bash
   sqlite3 /var/lib/customer-hub/restore.db 'PRAGMA integrity_check;'
   sudo install -o customer-hub -g customer-hub -m 600 \
     /var/lib/customer-hub/restore.db \
     /var/lib/customer-hub/customer-hub.db
   sudo rm -f /var/lib/customer-hub/customer-hub.db-wal \
     /var/lib/customer-hub/customer-hub.db-shm \
     /var/lib/customer-hub/restore.db
   ```

   Remove stale `-wal` and `-shm` files only while the service is stopped. They
   are recreated on startup. Never delete them while the service is running.

5. Start the service and confirm readiness plus a read:

   ```bash
   sudo systemctl start customer-hub
   curl -fsS http://127.0.0.1:3000/api/v1/health/ready
   curl -fsS 'http://127.0.0.1:3000/api/v1/customers?limit=1'
   ```

6. Record the drill date, backup name, checksum result, and restore duration in
   the operations log.

Migrations are forward-only. If you restore an older database under a newer
binary, startup migrations will re-apply the forward changes; restoring a
backup taken before an incompatible schema change may not be enough to roll
back the binary. Keep the previous binary/image until the upgrade is validated.

## Monitoring and alerting

See `docs/monitoring.md` for Prometheus scrape examples, the textfile collector,
and alert rules in `deploy/prometheus-alerts.yml`. The minimum useful set is:

- readiness probe failure;
- 5xx rate above 2%;
- p95 latency above 1 second;
- database size above the capacity threshold;
- backup older than 36 hours or missing;
- disk free below 15% (warning) and 5% (critical);
- TLS certificate expiring within 14 days.

Route readiness, backup, and critical disk alerts to a human. A dashboard alone
does not wake anyone up.

## Disk full / corrupt database

Symptoms: readiness returns `500`, writes fail with `internal_error`, the
journal shows SQLite I/O errors, or the backup timer fails.

```bash
df -h
df -i
journalctl -u customer-hub --since '1 hour ago'
sqlite3 /var/lib/customer-hub/customer-hub.db 'PRAGMA integrity_check;'
```

- Free space before retrying writes. Remove old backups only after confirming a
  newer verified copy exists offsite.
- Never delete `-wal` or `-shm` files while the service is running.
- If `integrity_check` is not `ok`, stop the service and restore the newest
  verified backup. Do not attempt to "repair" a corrupt production database
  without a copy.
- A full disk can also prevent the backup from completing; alert on both disk
  free and backup age.
- If the volume is full because of WAL growth, a checkpoint happens on clean
  shutdown. Stop the service, free space, and restart.

## SQLite limits and single-instance rule

- One writer at a time. The app serializes its own writes, but an external
  process (a second instance, a long `sqlite3` session, or a backup copy) can
  still cause `database is locked`.
- Keep `DB_BUSY_TIMEOUT_MS` at 5000 unless you have measured a need. Do not run
  multiple app replicas against the same file.
- `VACUUM INTO` is the supported online backup. `sqlite3 .backup` also works;
  filesystem snapshots must include the WAL or be taken with SQLite's backup
  API.
- Large databases lengthen backups and restores. The alert threshold in
  `deploy/prometheus-alerts.yml` is a starting point, not a hard limit.

## Upgrade and rollback

1. Take and verify a backup, and copy it off the host.
2. Drain traffic at the proxy (stop the profile or remove the route) or stop the
   service.
3. Replace the binary or image tag. Keep the previous artifact.
4. Start the service. Migrations run automatically and are idempotent.
5. Check `/api/v1/health/ready`, `/api/v1/version`, logs, and a read/write
   operation (create and delete a test record, or use a staging database).
6. Re-enable the proxy route.

systemd:

```bash
sudo systemctl stop customer-hub
sudo install -o root -g root -m 0755 customer-hub /opt/customer-hub/customer-hub
sudo systemctl start customer-hub
journalctl -u customer-hub -n 50 --no-pager
```

Docker:

```bash
docker compose build customer-hub
docker compose up -d customer-hub
docker compose logs --tail=50 customer-hub
```

Rollback:

```bash
# systemd: put the previous binary back, then restore the matching backup if the
# new schema is incompatible.
sudo install -o root -g root -m 0755 customer-hub.previous /opt/customer-hub/customer-hub
sudo systemctl restart customer-hub

# Docker: retag the previous image and recreate the service.
docker compose up -d --no-build customer-hub
```

If the upgrade applied a forward migration that the old binary cannot read,
restore the pre-upgrade backup while the service is stopped. That is the only
supported rollback for schema changes.

## Migrations

Migrations run at startup. To inspect or apply them without serving traffic:

```bash
customer-hub migrate --dry-run   # list pending versions; does not create or alter anything
customer-hub migrate             # create/migrate the database
```

Migrations are embedded at compile time and forward-only. Never edit an applied
migration. Back up before running `migrate` in production.
