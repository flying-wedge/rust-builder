#!/usr/bin/env bash
set -euo pipefail
umask 077

# Quarterly restore drill in one command: back up the live database, verify the
# copy's integrity, and compare row counts with the source. It never writes to
# the live database.

database="${DATABASE_PATH:-}"
if [ -z "$database" ] && [ -n "${DATABASE_URL:-}" ]; then
  database="${DATABASE_URL#sqlite://}"
fi
database="${database:-data/customer-hub.db}"

if [ ! -f "$database" ]; then
  echo "restore-drill: database does not exist: $database" >&2
  exit 1
fi

workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT
backup="$workdir/drill.db"

BACKUP_ENCRYPTION=none DATABASE_PATH="$database" "$(dirname "$0")/backup.sh" "$backup" >/dev/null

source_count="$(sqlite3 "$database" 'SELECT COUNT(*) FROM customers;')"
backup_count="$(sqlite3 "$backup" 'SELECT COUNT(*) FROM customers;')"
if [ "$source_count" != "$backup_count" ]; then
  echo "restore-drill: row count mismatch (source $source_count, backup $backup_count)" >&2
  exit 1
fi

integrity="$(sqlite3 "$backup" 'PRAGMA integrity_check;')"
if [ "$integrity" != "ok" ]; then
  echo "restore-drill: integrity check failed: $integrity" >&2
  exit 1
fi

# The applied schema must survive the copy.
source_schema="$(sqlite3 "$database" "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations;" 2>/dev/null || true)"
backup_schema="$(sqlite3 "$backup" "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations;" 2>/dev/null || true)"
if [ -n "$source_schema" ] && [ "$source_schema" != "$backup_schema" ]; then
  echo "restore-drill: schema mismatch (source $source_schema, backup $backup_schema)" >&2
  exit 1
fi

# A sample row must round-trip identically, not just the row count.
has_email="$(sqlite3 "$backup" "SELECT COUNT(*) FROM pragma_table_info('customers') WHERE name = 'email';")"
if [ "$has_email" = "1" ]; then
  source_sample="$(sqlite3 "$database" "SELECT id || '|' || email FROM customers ORDER BY id LIMIT 1;")"
  backup_sample="$(sqlite3 "$backup" "SELECT id || '|' || email FROM customers ORDER BY id LIMIT 1;")"
  if [ "$source_sample" != "$backup_sample" ]; then
    echo "restore-drill: sample row mismatch (source '$source_sample', backup '$backup_sample')" >&2
    exit 1
  fi
fi

# FTS5 external-content indexes keep a separate structure; verify it when present.
if [ "$(sqlite3 "$backup" "SELECT COUNT(*) FROM sqlite_master WHERE name = 'customer_search';")" = "1" ]; then
  if ! sqlite3 "$backup" "INSERT INTO customer_search(customer_search) VALUES('integrity-check');" >/dev/null 2>&1; then
    echo "restore-drill: FTS integrity check failed" >&2
    exit 1
  fi
fi

echo "restore drill ok: $backup_count customers, integrity ok, sample row and FTS checked"
