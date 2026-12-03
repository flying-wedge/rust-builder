#!/usr/bin/env bash
set -euo pipefail

# Restore drill helper: verify the newest (or a named) backup's checksum and
# SQLite integrity. It never writes to the live database and removes decrypted
# temporary files on exit.
umask 077

usage() {
  cat <<'EOF'
Usage: verify-backup.sh [backup-file]

Verify a backup's sha256 checksum and SQLite integrity. Without an argument,
the newest customer-hub-* backup in $BACKUP_DIR is used.

Environment:
  DATABASE_PATH             Used to derive the default backup directory.
  DATABASE_URL              Fallback for DATABASE_PATH.
  BACKUP_DIR                Default: <database dir>/backups.
  BACKUP_AGE_IDENTITY       age identity file used to decrypt .age backups.
  BACKUP_VERIFY_DECRYPT     auto (default), required, or never.
                            auto: decrypt when an identity/key is available.
                            required: fail if an encrypted backup cannot be
                            decrypted (use this for a restore drill timer).
                            never: checksum only.

Exit status is non-zero when the checksum, decryption, or integrity check fails.
EOF
}

die() {
  echo "verify-backup: $*" >&2
  exit 1
}

verify_mode="${BACKUP_VERIFY_DECRYPT:-auto}"
case "$verify_mode" in
  auto|required|never) ;;
  *) die "BACKUP_VERIFY_DECRYPT must be auto, required, or never" ;;
esac

if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
  usage
  exit 0
fi

database="${DATABASE_PATH:-}"
if [ -z "$database" ] && [ -n "${DATABASE_URL:-}" ]; then
  database="${DATABASE_URL#sqlite://}"
fi
database="${database:-data/customer-hub.db}"
backup_directory="${BACKUP_DIR:-$(dirname "$database")/backups}"

backup_file="${1:-}"
if [ -z "$backup_file" ]; then
  backup_file="$(
    find "$backup_directory" -maxdepth 1 -type f \
      \( -name 'customer-hub-*.db' -o -name 'customer-hub-*.db.age' -o -name 'customer-hub-*.db.gpg' \) \
      -print 2>/dev/null | sort -r | head -n 1
  )"
fi

if [ -z "$backup_file" ] || [ ! -f "$backup_file" ]; then
  die "no backup found (looked in $backup_directory)"
fi

checksum_file="${backup_file}.sha256"
if [ -f "$checksum_file" ]; then
  if command -v sha256sum >/dev/null 2>&1; then
    checksum_command=(sha256sum)
  elif command -v shasum >/dev/null 2>&1; then
    checksum_command=(shasum -a 256)
  else
    die "checksum file exists but neither sha256sum nor shasum is available"
  fi
  if ! (
    cd "$(dirname "$backup_file")"
    "${checksum_command[@]}" -c "$(basename "$checksum_file")"
  ); then
    die "checksum verification failed: $checksum_file"
  fi
  echo "checksum ok: $backup_file"
else
  echo "warning: no checksum file next to $backup_file" >&2
fi

plaintext="$backup_file"
decrypt_kind="none"
case "$backup_file" in
  *.age) decrypt_kind="age" ;;
  *.gpg) decrypt_kind="gpg" ;;
esac

temporary=""
cleanup() {
  if [ -n "$temporary" ] && [ -f "$temporary" ]; then
    rm -f "$temporary"
  fi
}
trap cleanup EXIT

if [ "$decrypt_kind" != "none" ]; then
  temporary="$(mktemp "${TMPDIR:-/tmp}/customer-hub-verify.XXXXXX")"

  if [ "$decrypt_kind" = "age" ]; then
    identity="${BACKUP_AGE_IDENTITY:-}"
    if [ -z "$identity" ] && [ "$verify_mode" = "required" ]; then
      die "BACKUP_AGE_IDENTITY is required to verify an .age backup"
    fi
    if [ -n "$identity" ] && [ "$verify_mode" != "never" ]; then
      command -v age >/dev/null 2>&1 || die "age is required to decrypt $backup_file"
      if age --decrypt --identity "$identity" "$backup_file" >"$temporary"; then
        plaintext="$temporary"
      elif [ "$verify_mode" = "required" ]; then
        die "age decryption failed: $backup_file"
      else
        echo "warning: age decryption failed; checksum-only verification of $backup_file" >&2
      fi
    elif [ "$verify_mode" != "never" ]; then
      echo "warning: no BACKUP_AGE_IDENTITY; checksum-only verification of $backup_file" >&2
    fi
  else
    if [ "$verify_mode" != "never" ]; then
      command -v gpg >/dev/null 2>&1 || {
        [ "$verify_mode" = "required" ] && die "gpg is required to decrypt $backup_file"
        echo "warning: gpg not installed; checksum-only verification of $backup_file" >&2
      }
      if command -v gpg >/dev/null 2>&1; then
        if gpg --batch --quiet --decrypt "$backup_file" >"$temporary"; then
          plaintext="$temporary"
        elif [ "$verify_mode" = "required" ]; then
          die "gpg decryption failed: $backup_file"
        else
          echo "warning: gpg decryption failed; checksum-only verification of $backup_file" >&2
        fi
      fi
    fi
  fi
fi

if [ "$plaintext" = "$backup_file" ] && [ "$decrypt_kind" != "none" ]; then
  echo "verified checksum; skipping SQLite integrity (encrypted backup was not decrypted)" >&2
  exit 0
fi

command -v sqlite3 >/dev/null 2>&1 || die "sqlite3 is required for the integrity check"
if ! sqlite3 "$plaintext" "PRAGMA integrity_check;" | grep -qx "ok"; then
  die "SQLite integrity_check failed: $backup_file"
fi

echo "integrity ok: $backup_file"
