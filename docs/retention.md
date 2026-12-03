# Data retention

This page is the retention matrix for everything Customer Hub stores or emits. It complements the
purge procedure in [`runbook.md`](runbook.md) and the PII guidance in [`../SECURITY.md`](../SECURITY.md).

| Data | Location | Default retention | Removal mechanism |
| --- | --- | --- | --- |
| Active customer rows | SQLite `customers` | Until soft-deleted | API `DELETE` (soft), then purge |
| Trashed customers | SQLite `customers.deleted_at` | Operator choice | `customer-hub purge --yes --trash-older-than-days N` |
| Audit events | SQLite `customer_events` | Operator choice | `customer-hub purge --yes --events-older-than-days N` |
| Idempotency cache | SQLite `idempotency_keys` | 24 hours | Pruned on create; `purge --idempotency` for a batch sweep |
| Maintenance history | SQLite `maintenance_events` | Not auto-pruned | Manual SQL or a future purge option |
| WAL / SHM | Next to the database | Until checkpoint | `PRAGMA wal_checkpoint(TRUNCATE)` on shutdown |
| Local backups | `BACKUP_DIR` | `BACKUP_RETENTION` (default: keep all) | `backup.sh --retention N` |
| Offsite backups | Operator storage | Policy-defined | Object lifecycle / restic forget |
| Application logs | Docker json-file or journald | Docker: 10 MB × 3; journald: host policy | Log rotation |
| Proxy logs | Docker json-file | 10 MB × 3 | Log rotation |
| Browser token | localStorage/sessionStorage | Until cleared or tab closes | Token dialog, or "Remember" unchecked |

Recommendations:

1. Pick a trash window (for example 30–90 days) and an audit window that matches compliance
   (for example 1–2 years), then run `customer-hub purge --dry-run` on that schedule before applying.
2. Keep at least one backup older than the purge window so an accidental purge can be investigated.
3. Backups are snapshots: deleting a row from the live database does not delete it from existing
   backups. Document that window and rely on backup retention to age it out.
4. `customer_events` stores before/after snapshots, which is personal data. Treat the database,
   its backups, and any test copy with the same controls.
5. Deletion requests must cover the live database, WAL/SHM, local and offsite backups, and logs.
6. Record each destructive run: `customer-hub purge` writes a `maintenance_events` row with counts,
   cutoffs, and actor `cli`.
