#!/usr/bin/env bash
# Rebuild and redeploy shedwatch on this machine.
#
# Run as your normal user from anywhere in the repo:  ./deploy/update.sh
# It builds and tests as you, then uses sudo only to stop the service, back up
# the database, install and start it again. Config (/etc/shedwatch) and
# the database (/var/lib/shedwatch) are kept.
#
# Before installing, it copies the database (and its -wal/-shm files) next to
# itself as <db>.bak-<rev>-<YYYYmmdd-HHMMSS>: a newer build may migrate the
# schema one way, so that copy is what you restore to roll back (see README).
# The database path is [storage] path in the config ($SHEDWATCH_CONFIG, default
# /etc/shedwatch/config.toml); set SHEDWATCH_DB to override it.
#
# The first run after the rename to Shedwatch also moves an existing
# sunsynk-monitor install over (deploy/migrate-from-sunsynk-monitor.sh).
#
# Options:
#   --skip-tests   don't run the Rust and web test suites first
#   --pull         git pull --ff-only before building
set -euo pipefail

SERVICE=shedwatch
URL=${SHEDWATCH_URL:-${SUNSYNK_URL:-http://localhost:8080}}
CONFIG=${SHEDWATCH_CONFIG:-${SUNSYNK_CONFIG:-/etc/shedwatch/config.toml}}
DEFAULT_DB=/var/lib/shedwatch/shedwatch.db
skip_tests=0
pull=0
for arg in "$@"; do
  case $arg in
    --skip-tests) skip_tests=1 ;;
    --pull) pull=1 ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    *) echo "unknown option: $arg" >&2; exit 2 ;;
  esac
done

if [[ $EUID -eq 0 ]]; then
  echo "Run this as your normal user, not root (it calls sudo itself)." >&2
  exit 1
fi

cd "$(dirname "$0")/.."
step() { printf '\n\033[1m==> %s\033[0m\n' "$*"; }

if [[ -n "$(git status --porcelain)" ]]; then
  echo "Note: deploying with uncommitted changes:"
  git status --short
fi

if (( pull )); then
  step "Pulling latest"
  git pull --ff-only
fi

rev=$(git rev-parse --short HEAD)$([[ -n "$(git status --porcelain)" ]] && echo "-dirty" || true)

if (( ! skip_tests )); then
  step "Testing"
  make test
fi

step "Building $rev"
make build

# The database path: SHEDWATCH_DB (or SUNSYNK_DB), else [storage] path in the config (readable
# by root and the shedwatch group only, hence sudo), else the default.
db_path() {
  local env_db=${SHEDWATCH_DB:-${SUNSYNK_DB:-}}
  if [[ -n "$env_db" ]]; then
    echo "$env_db"
    return
  fi
  local p=""
  if sudo test -r "$CONFIG"; then
    p=$(sudo awk '
      /^[[:space:]]*\[/ { in_storage = ($0 ~ /^[[:space:]]*\[storage\][[:space:]]*(#.*)?$/) ; next }
      in_storage && /^[[:space:]]*path[[:space:]]*=/ {
        sub(/^[^=]*=[[:space:]]*"/, ""); sub(/".*$/, ""); print; exit
      }' "$CONFIG")
  fi
  echo "${p:-$DEFAULT_DB}"
}

# From here on the monitor may be stopped; say so if anything fails.
stopped=1
trap 'if (( stopped )); then echo "Update failed with the monitor stopped. Re-run ./deploy/update.sh, or start it with: sudo systemctl start $SERVICE (or sunsynk-monitor if the migration did not finish)" >&2; fi' EXIT

# One-off: an install from before the rename (sunsynk-monitor) is moved over
# first, so its config and database carry on under the new name.
if [[ -e /etc/systemd/system/sunsynk-monitor.service ]]; then
  step "Migrating sunsynk-monitor to $SERVICE (sudo)"
  sudo ./deploy/migrate-from-sunsynk-monitor.sh
fi

step "Stopping $SERVICE (sudo)"
if systemctl cat "$SERVICE" >/dev/null 2>&1; then
  sudo systemctl stop "$SERVICE"
fi

db=$(db_path)
stamp=$(date +%Y%m%d-%H%M%S)
step "Backing up $db"
if sudo test -e "$db"; then
  for f in "$db" "$db-wal" "$db-shm"; do
    if sudo test -e "$f"; then
      sudo cp -p "$f" "$f.bak-$rev-$stamp"
      echo "  $f -> $f.bak-$rev-$stamp"
    fi
  done
  # keep the newest 5 backup sets
  sudo ./deploy/prune-backups.sh "$(dirname "$db")" 5
else
  echo "  no database at $db yet; nothing to back up"
fi

step "Installing (sudo)"
sudo make install

step "Starting $SERVICE"
sudo systemctl enable "$SERVICE"
sudo systemctl start "$SERVICE"
stopped=0

step "Checking it came back"
for _ in $(seq 1 20); do
  if curl -fsS -o /dev/null "$URL/api/latest" 2>/dev/null; then
    echo "OK: $SERVICE $rev is serving at $URL"
    exit 0
  fi
  if ! systemctl is-active --quiet "$SERVICE"; then
    break
  fi
  sleep 1
done

echo "FAILED: $SERVICE did not come up. Recent logs:" >&2
sudo journalctl -u "$SERVICE" -n 40 --no-pager >&2
exit 1
