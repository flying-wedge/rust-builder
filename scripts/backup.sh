#!/usr/bin/env bash
set -euo pipefail

# Customer data is private; never create world-readable backups or directories.
umask 077

usage() {
  cat <<'EOF'
Usage: backup.sh [options] [destination]

Create a consistent SQLite online backup, verify it, checksum it, and
optionally encrypt and prune older backups.

Arguments:
  destination             Output file. Defaults to
                          $BACKUP_DIR/customer-hub-<UTC timestamp>.db.
                          The file must not already exist.

Options:
  --encrypt[=age|gpg]     Encrypt the verified backup. `--encrypt` alone means
                          age. Defaults to $BACKUP_ENCRYPTION (none|age|gpg).
  --retention N           Keep the N newest customer-hub-* backup sets in the
                          destination directory. 0 keeps everything.
                          Defaults to $BACKUP_RETENTION (0).
  -h, --help              Show this help.

Environment:
  DATABASE_PATH           Database file. Falls back to DATABASE_URL.
  DATABASE_URL            e.g. sqlite:///var/lib/customer-hub/customer-hub.db.
  BACKUP_DIR              Default backup directory (default: <db dir>/backups).
  BACKUP_ENCRYPTION       none (default), age, or gpg.
  BACKUP_AGE_RECIPIENT    age public key/recipient (required for age).
  BACKUP_GPG_RECIPIENT    GPG key id (required for gpg).
  BACKUP_RETENTION        Number of newest backup sets to keep (default 0).

Encrypted output is written next to the plaintext as <destination>.age or
<destination>.gpg, then the plaintext is removed. The .sha256 file covers the
final (encrypted) file.
EOF
}

die() {
  echo "backup: $*" >&2
  exit 1
}

encrypt_mode="${BACKUP_ENCRYPTION:-none}"
retention="${BACKUP_RETENTION:-0}"
destination=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    -h|--help)
      usage
      exit 0
      ;;
    --encrypt)
      encrypt_mode="age"
      ;;
    --encrypt=*)
      encrypt_mode="${1#*=}"
      ;;
    --retention)
      [ "$#" -ge 2 ] || die "--retention requires a value"
      retention="$2"
      shift
      ;;
    --retention=*)
      retention="${1#*=}"
      ;;
    --)
      shift
      if [ "$#" -gt 1 ]; then
        die "unexpected extra argument: $2"
      fi
      if [ "$#" -eq 1 ]; then
        destination="$1"
      fi
      break
      ;;
    -*)
      echo "backup: unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
    *)
      if [ -n "$destination" ]; then
        die "unexpected extra argument: $1"
      fi
      destination="$1"
      ;;
  esac
  shift
done

encrypt_mode="$(printf '%s' "$encrypt_mode" | tr '[:upper:]' '[:lower:]')"
case "$encrypt_mode" in
  none|age|gpg) ;;
  *) die "invalid encryption mode '$encrypt_mode' (use none, age, or gpg)" ;;
esac

if ! [[ "$retention" =~ ^[0-9]+$ ]]; then
  die "retention must be a non-negative integer: $retention"
fi

encryption_recipient=""
if [ "$encrypt_mode" = "age" ]; then
  encryption_recipient="${BACKUP_AGE_RECIPIENT:-${AGE_RECIPIENT:-}}"
  [ -n "$encryption_recipient" ] || die "BACKUP_AGE_RECIPIENT is required for age encryption"
  command -v age >/dev/null 2>&1 || die "age is required for age encryption"
elif [ "$encrypt_mode" = "gpg" ]; then
  encryption_recipient="${BACKUP_GPG_RECIPIENT:-${GPG_RECIPIENT:-}}"
  [ -n "$encryption_recipient" ] || die "BACKUP_GPG_RECIPIENT is required for gpg encryption"
  command -v gpg >/dev/null 2>&1 || die "gpg is required for gpg encryption"
fi

database="${DATABASE_PATH:-}"
if [ -z "$database" ] && [ -n "${DATABASE_URL:-}" ]; then
  database="${DATABASE_URL#sqlite://}"
fi
database="${database:-data/customer-hub.db}"
database_directory="$(dirname "$database")"
backup_directory="${BACKUP_DIR:-${database_directory}/backups}"
destination="${destination:-${backup_directory}/customer-hub-$(date -u +%Y%m%dT%H%M%SZ).db}"
destination_directory="$(dirname "$destination")"

if ! command -v sqlite3 >/dev/null 2>&1; then
  echo "sqlite3 is required to create a consistent backup" >&2
  exit 1
fi

if [ ! -f "$database" ]; then
  echo "database does not exist: $database" >&2
  exit 1
fi

if [ ! -d "$destination_directory" ]; then
  mkdir -p "$destination_directory"
  chmod 700 "$destination_directory"
fi

if [ -e "$destination" ]; then
  echo "refusing to overwrite existing backup: $destination" >&2
  exit 1
fi

escaped_destination=${destination//\'/\'\'}
sqlite3 "$database" "VACUUM INTO '$escaped_destination';"

if ! sqlite3 "$destination" "PRAGMA integrity_check;" | grep -qx "ok"; then
  echo "backup failed SQLite integrity_check: $destination" >&2
  exit 1
fi

chmod 600 "$destination"

final_destination="$destination"
if [ "$encrypt_mode" != "none" ]; then
  case "$encrypt_mode" in
    age)
      final_destination="${destination}.age"
      [ ! -e "$final_destination" ] || die "refusing to overwrite existing backup: $final_destination"
      if ! age --encrypt --recipient "$encryption_recipient" \
        --output "$final_destination" "$destination"; then
        rm -f "$final_destination"
        die "age encryption failed; plaintext backup left at $destination"
      fi
      ;;
    gpg)
      final_destination="${destination}.gpg"
      [ ! -e "$final_destination" ] || die "refusing to overwrite existing backup: $final_destination"
      if ! gpg --batch --yes --trust-model always --encrypt \
        --recipient "$encryption_recipient" \
        --output "$final_destination" "$destination"; then
        rm -f "$final_destination"
        die "gpg encryption failed; plaintext backup left at $destination"
      fi
      ;;
  esac
  chmod 600 "$final_destination"
  # Remove the plaintext only after encryption succeeded. shred is best-effort;
  # on copy-on-write or log-structured filesystems use full-disk encryption.
  if command -v shred >/dev/null 2>&1; then
    shred -u "$destination" 2>/dev/null || rm -f "$destination"
  else
    rm -f "$destination"
  fi
fi

if command -v sha256sum >/dev/null 2>&1; then
  sha256sum "$final_destination" >"$final_destination.sha256"
elif command -v shasum >/dev/null 2>&1; then
  shasum -a 256 "$final_destination" >"$final_destination.sha256"
else
  echo "warning: no sha256sum/shasum available; skipping checksum" >&2
fi

if [ -f "$final_destination.sha256" ]; then
  chmod 600 "$final_destination.sha256"
fi

if [ "$retention" -gt 0 ]; then
  pruned=0
  while IFS= read -r stale; do
    [ -n "$stale" ] || continue
    rm -f -- "$stale" "$stale.sha256"
    pruned=$((pruned + 1))
  done < <(
    find "$destination_directory" -maxdepth 1 -type f \
      \( -name 'customer-hub-*.db' -o -name 'customer-hub-*.db.age' -o -name 'customer-hub-*.db.gpg' \) \
      -print | sort -r | tail -n +"$((retention + 1))"
  )
  if [ "$pruned" -gt 0 ]; then
    echo "pruned $pruned old backup set(s); keeping $retention"
  fi
fi

echo "backup written to $final_destination"
