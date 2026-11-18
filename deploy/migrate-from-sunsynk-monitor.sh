#!/usr/bin/env bash
# One-off move of an existing "sunsynk-monitor" install to "shedwatch".
# Run as root (deploy/update.sh does this when it finds the old service).
#
# - stops and disables sunsynk-monitor.service
# - copies /etc/sunsynk-monitor/config.toml to /etc/shedwatch/config.toml,
#   rewriting the default database path and /dev/sunsynk -> /dev/inverter
# - backs up the database, then moves it (and its -wal/-shm) to
#   /var/lib/shedwatch/shedwatch.db, owned by the shedwatch user
# - removes the old unit, binary and udev rule
# It never overwrites an existing shedwatch config or database, and keeps the
# old config directory and database backups. Running it again does nothing.
#
# ROOT=<dir> runs against a copy of the filesystem; TESTING=1 skips systemctl,
# udevadm, useradd and chown (for deploy/test-migrate.sh).
set -euo pipefail
ROOT=${ROOT:-}
TESTING=${TESTING:-0}
OLD_UNIT=$ROOT/etc/systemd/system/sunsynk-monitor.service
OLD_CONF=$ROOT/etc/sunsynk-monitor/config.toml
NEW_CONF=$ROOT/etc/shedwatch/config.toml
OLD_DB_DEFAULT=/var/lib/sunsynk-monitor/sunsynk.db
NEW_DB_DEFAULT=/var/lib/shedwatch/shedwatch.db

sys() { if (( TESTING )); then :; else "$@"; fi; }
say() { echo "migrate: $*"; }

if [[ ! -e "$OLD_UNIT" && ! -e "$OLD_CONF" ]]; then
  say "no sunsynk-monitor install found; nothing to do"
  exit 0
fi

if ! (( TESTING )) && ! id shedwatch >/dev/null 2>&1; then
  useradd --system --no-create-home --shell /usr/sbin/nologin --groups dialout shedwatch
fi

if [[ -e "$OLD_UNIT" ]]; then
  say "stopping sunsynk-monitor"
  sys systemctl disable --now sunsynk-monitor || true
fi

# The database path the old install used: [storage] path, else the default.
old_db=$OLD_DB_DEFAULT
if [[ -f "$OLD_CONF" ]]; then
  p=$(awk '
    /^[[:space:]]*\[/ { in_storage = ($0 ~ /^[[:space:]]*\[storage\][[:space:]]*(#.*)?$/) ; next }
    in_storage && /^[[:space:]]*path[[:space:]]*=/ { sub(/^[^=]*=[[:space:]]*"/, ""); sub(/".*$/, ""); print; exit }
  ' "$OLD_CONF")
  old_db=${p:-$OLD_DB_DEFAULT}
fi
# Only the default location moves; a custom path is left where it is.
new_db=$old_db
[[ "$old_db" == "$OLD_DB_DEFAULT" ]] && new_db=$NEW_DB_DEFAULT

# "make install" drops the example config in place when none exists; that is
# not a real config, so it is set aside and the old one copied instead.
EXAMPLE=$(cd "$(dirname "$0")" && pwd)/config.example.toml
if [[ -f "$OLD_CONF" && -f "$NEW_CONF" && -f "$EXAMPLE" ]] && cmp -s "$NEW_CONF" "$EXAMPLE"; then
  aside="$NEW_CONF.example-$(date +%Y%m%d-%H%M%S)"
  say "/etc/shedwatch/config.toml is only the example; moving it to $(basename "$aside")"
  mv "$NEW_CONF" "$aside"
fi

if [[ -f "$OLD_CONF" && ! -e "$NEW_CONF" ]]; then
  say "copying config to /etc/shedwatch/config.toml"
  mkdir -p "$(dirname "$NEW_CONF")"
  cp -p "$OLD_CONF" "$NEW_CONF"
  sed -i -e "s#\"$OLD_DB_DEFAULT\"#\"$NEW_DB_DEFAULT\"#" -e 's#"/dev/sunsynk"#"/dev/inverter"#' "$NEW_CONF"
  sys chown root:shedwatch "$NEW_CONF"
  sys chmod 0640 "$NEW_CONF"
elif [[ -e "$NEW_CONF" ]]; then
  say "keeping existing /etc/shedwatch/config.toml"
fi

if [[ "$new_db" != "$old_db" && -e "$ROOT$old_db" ]]; then
  if [[ -e "$ROOT$new_db" ]]; then
    say "keeping existing $new_db; old database left at $old_db"
  else
    stamp=$(date +%Y%m%d-%H%M%S)
    say "backing up and moving the database to $new_db"
    mkdir -p "$(dirname "$ROOT$new_db")"
    for ext in "" -wal -shm; do
      if [[ -e "$ROOT$old_db$ext" ]]; then
        cp -p "$ROOT$old_db$ext" "$ROOT$old_db$ext.bak-migrate-$stamp"
        mv "$ROOT$old_db$ext" "$ROOT$new_db$ext"
      fi
    done
    sys chown -R shedwatch:shedwatch "$(dirname "$ROOT$new_db")"
  fi
fi

say "removing the old service, binary and udev rule"
rm -f "$OLD_UNIT" "$ROOT/usr/local/bin/sunsynk-monitor" "$ROOT/etc/udev/rules.d/99-sunsynk.rules"
sys systemctl daemon-reload
sys udevadm control --reload-rules
say "done (old config kept in /etc/sunsynk-monitor; backups kept next to the old database)"
