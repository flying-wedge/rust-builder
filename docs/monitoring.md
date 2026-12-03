# Monitoring and alerting

Customer Hub has no authentication and runs as a single instance. Monitoring
should answer four questions quickly: is it reachable, is it serving without
errors, is SQLite healthy, and can we restore the data?

## Signals

| Signal | Source | Why it matters |
| --- | --- | --- |
| Readiness | Blackbox exporter on `/api/v1/health/ready` | A failing readiness probe means the process cannot reach SQLite or migrations failed. Liveness alone is not enough. |
| 5xx rate | App `/api/v1/metrics` or Traefik | Errors after the proxy (panics, DB failure, timeouts) are not visible from a TCP check. |
| p95 latency | App histogram or Traefik | SQLite is single-writer; rising latency often means lock contention or a full disk. |
| Database size | `scripts/prometheus-textfile.sh` via node_exporter | Sizes backup duration, restore time, and disk capacity. |
| Backup age | `scripts/prometheus-textfile.sh` | A silent backup failure is worse than a loud one. |
| Disk free | node_exporter | A full volume can corrupt the write path and prevent backups. |
| TLS expiry | Blackbox exporter | Detect ACME renewal failures before the certificate expires. |

The application exposes a dependency-free Prometheus endpoint at
`/api/v1/metrics` (also `/metrics` on the root). It is public so a scrape needs
no token. The proxy, node_exporter, and blackbox_exporter remain useful for
network-level and disk signals.

## Enable Traefik metrics

`compose.yaml` already enables the metrics entrypoint and publishes it on host
loopback only:

```yaml
ports:
  - "127.0.0.1:8080:8080"
```

Do not publish `8080` on a public interface. Scrape it from Prometheus on the
same host, or through an authenticated private network.

## Application metrics

`/api/v1/metrics` renders:

| Metric | Type | Notes |
| --- | --- | --- |
| `customer_hub_requests_total` | counter | All requests observed by the outermost middleware. |
| `customer_hub_errors_total` | counter | `5xx` responses. |
| `customer_hub_request_latency_ms_total` | counter | Cumulative latency (legacy average). |
| `customer_hub_route_requests_total{route_class}` | counter | `system`, `read`, `write`, `static`. |
| `customer_hub_route_errors_total{route_class}` | counter | `5xx` per class. |
| `customer_hub_request_duration_ms_bucket{route_class,le}` | histogram | p50/p95 per class with PromQL `histogram_quantile`. |
| `customer_hub_customers` | gauge | Active customers. |
| `customer_hub_customers_by_status{status}` | gauge | `active`, `lead`, `inactive`. |
| `customer_hub_customers_trashed` | gauge | Soft-deleted records. |
| `customer_hub_audit_events_total` | gauge | Retained audit events. |
| `customer_hub_schema_version` | gauge | Applied migration version. |
| `customer_hub_expected_schema_version` | gauge | Version compiled into the binary; alert when the two differ. |
| `customer_hub_auth_failures_total` | counter | Rejected bearer-token attempts. |
| `customer_hub_database_size_bytes` | gauge | Pages × page size (the textfile collector keeps `customer_hub_db_size_bytes` for the file on disk). |

Labels are limited to four route classes, so cardinality cannot grow with
traffic. Counters reset on restart; gauges are recomputed on every scrape.

## Prometheus scrape example

```yaml
scrape_configs:
  - job_name: customer-hub-app
    metrics_path: /api/v1/metrics
    static_configs:
      - targets: ["127.0.0.1:3000"]

  - job_name: customer-hub-readiness
    metrics_path: /probe
    params:
      module: [http_2xx]
    static_configs:
      - targets:
          - https://customer-hub.example.com/api/v1/health/ready
    relabel_configs:
      - source_labels: [__address__]
        target_label: __param_target
      - source_labels: [__param_target]
        target_label: instance
      - target_label: __address__
        replacement: 127.0.0.1:9115  # blackbox_exporter

  - job_name: traefik
    static_configs:
      - targets: ["127.0.0.1:8080"]

  - job_name: node
    static_configs:
      - targets: ["127.0.0.1:9100"]
```

For a private deployment with no TLS, probe `http://127.0.0.1:3000/api/v1/health/ready`
instead. Keep the probe on loopback so it does not need proxy credentials.

## Textfile collector

`scripts/prometheus-textfile.sh` writes:

- `customer_hub_db_size_bytes`
- `customer_hub_backup_last_success_timestamp_seconds`
- `customer_hub_backup_size_bytes`
- `customer_hub_backup_count`

It writes atomically and needs read access to the database and backup
directory. Run it every few minutes as a user that can read those files, for
example with a systemd timer or cron:

```cron
*/5 * * * * /usr/bin/env PROM_TEXTFILE_DIR=/var/lib/node_exporter/textfile DATABASE_PATH=/var/lib/customer-hub/customer-hub.db BACKUP_DIR=/var/lib/customer-hub/backups /opt/customer-hub/scripts/prometheus-textfile.sh
```

Start node_exporter with the matching directory:

```bash
node_exporter --collector.textfile.directory=/var/lib/node_exporter/textfile
```

The output contains no customer records, only file metadata. The directory is
readable by node_exporter, so keep it free of unrelated secrets.

## Alert rules

`deploy/prometheus-alerts.yml` ships these rules:

| Alert | Expression summary | Default |
| --- | --- | --- |
| `CustomerHubReadinessFailing` | `probe_success == 0` | 2m |
| `CustomerHubTargetDown` | `up == 0` | 5m |
| `CustomerHubHigh5xxRate` | 5xx / total > 2% | 10m |
| `CustomerHubP95LatencyHigh` | Traefik p95 > 1s | 10m |
| `CustomerHubAppP95LatencyHigh` | app read/write p95 > 1s | 10m |
| `CustomerHubSchemaMismatch` | applied ≠ expected schema version | 5m |
| `CustomerHubAuthFailures` | > 10 rejected tokens / 5m | 5m |
| `CustomerHubDatabaseLarge` | DB > 5 GiB | 1h |
| `CustomerHubBackupStale` | newest backup > 36h old | 30m |
| `CustomerHubBackupMissing` | metric absent | 1h |
| `CustomerHubDiskFreeLow` | root filesystem < 15% free | 15m |
| `CustomerHubDiskFreeCritical` | root filesystem < 5% free | 5m |
| `CustomerHubTlsExpiringSoon` | certificate < 14 days | 1h |

Replace the `mountpoint="/"` selector if `/var/lib/customer-hub` lives on a
separate volume. Replace the 5 GiB threshold with the capacity plan for your
host. The p95 threshold assumes the proxy is the measurement point; internal
request timeouts are 15 seconds by default.

Load the rules with:

```yaml
rule_files:
  - /etc/prometheus/rules/customer-hub.yml
```

```bash
promtool check rules deploy/prometheus-alerts.yml
systemctl reload prometheus
```

## Log retention

- Docker: `compose.yaml` uses the `json-file` driver with `max-size=10m` and
  `max-file=3`. Increase only if you ship logs elsewhere.
- systemd: the journal is the log store. Configure `SystemMaxUse=` in
  `/etc/systemd/journald.conf`, or forward to a central collector.
- Do not log request bodies or customer records. `RUST_LOG=customer_hub=info`
  is enough for production; raise it temporarily while debugging.

## Alert routing

At minimum route `CustomerHubReadinessFailing`, `CustomerHubBackupStale`, and
`CustomerHubDiskFreeCritical` to a human. A backup alert that only goes to a
dashboard is not an alert.
