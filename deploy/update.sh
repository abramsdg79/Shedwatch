#!/usr/bin/env bash
# Rebuild and redeploy sunsynk-monitor on this machine.
#
# Run as your normal user from anywhere in the repo:  ./deploy/update.sh
# It builds and tests as you, then uses sudo only to install and restart.
# Config (/etc/sunsynk-monitor) and the database (/var/lib/sunsynk-monitor) are kept.
#
# Options:
#   --skip-tests   don't run the Rust and web test suites first
#   --pull         git pull --ff-only before building
set -euo pipefail

SERVICE=sunsynk-monitor
URL=${SUNSYNK_URL:-http://localhost:8080}
skip_tests=0
pull=0
for arg in "$@"; do
  case $arg in
    --skip-tests) skip_tests=1 ;;
    --pull) pull=1 ;;
    -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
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

step "Installing (sudo)"
sudo make install

step "Restarting $SERVICE"
sudo systemctl restart "$SERVICE"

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
