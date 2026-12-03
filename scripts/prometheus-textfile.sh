#!/usr/bin/env bash
set -euo pipefail

# Write node_exporter textfile-collector metrics for Customer Hub.
#
# Install as a cron job or systemd timer that runs as a user able to read the
# database and write PROM_TEXTFILE_DIR, for example:
#
#   PROM_TEXTFILE_DIR=/var/lib/node_exporter/textfile \
#   DATABASE_PATH=/var/lib/customer-hub/customer-hub.db \
#   BACKUP_DIR=/var/lib/customer-hub/backups \
#     ./scripts/prometheus-textfile.sh
#
# The output directory must already exist and be writable by the job. The file
# is written atomically so node_exporter never sees a partial scrape.
umask 022

database="${DATABASE_PATH:-}"
if [ -z "$database" ] && [ -n "${DATABASE_URL:-}" ]; then
  database="${DATABASE_URL#sqlite://}"
fi
database="${database:-data/customer-hub.db}"
backup_directory="${BACKUP_DIR:-$(dirname "$database")/backups}"
output_directory="${PROM_TEXTFILE_DIR:-/var/lib/node_exporter/textfile}"

if [ ! -d "$output_directory" ]; then
  echo "textfile output directory does not exist: $output_directory" >&2
  exit 1
fi

file_size() {
  stat -c %s "$1" 2>/dev/null || stat -f %z "$1"
}

file_mtime() {
  stat -c %Y "$1" 2>/dev/null || stat -f %m "$1"
}

latest_backup="$(
  find "$backup_directory" -maxdepth 1 -type f \
    \( -name 'customer-hub-*.db' -o -name 'customer-hub-*.db.age' -o -name 'customer-hub-*.db.gpg' \) \
    -print 2>/dev/null | sort -r | head -n 1
)"

temporary="$(mktemp "$output_directory/.customer-hub.prom.XXXXXX")"
cleanup() {
  rm -f "$temporary"
}
trap cleanup EXIT

{
  echo "# HELP customer_hub_db_size_bytes Size of the live SQLite database."
  echo "# TYPE customer_hub_db_size_bytes gauge"
  if [ -f "$database" ]; then
    printf 'customer_hub_db_size_bytes %s\n' "$(file_size "$database")"
  else
    echo "customer_hub_db_size_bytes 0"
  fi

  echo "# HELP customer_hub_backup_last_success_timestamp_seconds Unix time of the newest backup."
  echo "# TYPE customer_hub_backup_last_success_timestamp_seconds gauge"
  if [ -n "$latest_backup" ] && [ -f "$latest_backup" ]; then
    printf 'customer_hub_backup_last_success_timestamp_seconds %s\n' "$(file_mtime "$latest_backup")"
  else
    echo "customer_hub_backup_last_success_timestamp_seconds 0"
  fi

  echo "# HELP customer_hub_backup_size_bytes Size of the newest backup file."
  echo "# TYPE customer_hub_backup_size_bytes gauge"
  if [ -n "$latest_backup" ] && [ -f "$latest_backup" ]; then
    printf 'customer_hub_backup_size_bytes %s\n' "$(file_size "$latest_backup")"
  else
    echo "customer_hub_backup_size_bytes 0"
  fi

  echo "# HELP customer_hub_backup_count Number of retained backup files."
  echo "# TYPE customer_hub_backup_count gauge"
  backup_count="$(
    find "$backup_directory" -maxdepth 1 -type f \
      \( -name 'customer-hub-*.db' -o -name 'customer-hub-*.db.age' -o -name 'customer-hub-*.db.gpg' \) \
      -print 2>/dev/null | wc -l | tr -d ' '
  )"
  printf 'customer_hub_backup_count %s\n' "${backup_count:-0}"
} >"$temporary"

chmod 0644 "$temporary"
mv -f "$temporary" "$output_directory/customer-hub.prom"
