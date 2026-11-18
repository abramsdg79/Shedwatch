#!/usr/bin/env bash
# Tests deploy/migrate-from-sunsynk-monitor.sh against a fake install in a
# temp directory (no sudo, no systemctl). Run: ./deploy/test-migrate.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }

mkdir -p "$root/etc/sunsynk-monitor" "$root/var/lib/sunsynk-monitor" "$root/etc/systemd/system" \
  "$root/usr/local/bin" "$root/etc/udev/rules.d"
cat > "$root/etc/sunsynk-monitor/config.toml" <<'TOML'
[serial]
port = "/dev/sunsynk"
[storage]
path = "/var/lib/sunsynk-monitor/sunsynk.db"
[discord]
webhook_url = "https://example.invalid/secret"
TOML
echo db > "$root/var/lib/sunsynk-monitor/sunsynk.db"
echo wal > "$root/var/lib/sunsynk-monitor/sunsynk.db-wal"
echo old > "$root/var/lib/sunsynk-monitor/sunsynk.db.bak-older"
touch "$root/etc/systemd/system/sunsynk-monitor.service" "$root/usr/local/bin/sunsynk-monitor" \
  "$root/etc/udev/rules.d/99-sunsynk.rules"

run() { ROOT="$root" TESTING=1 "$here/migrate-from-sunsynk-monitor.sh" >/dev/null; }
run

new="$root/etc/shedwatch/config.toml"
[[ -f "$new" ]] || fail "config not copied"
grep -q 'port = "/dev/inverter"' "$new" || fail "serial port not rewritten"
grep -q 'path = "/var/lib/shedwatch/shedwatch.db"' "$new" || fail "db path not rewritten"
grep -q 'webhook_url = "https://example.invalid/secret"' "$new" || fail "other settings lost"
[[ "$(cat "$root/var/lib/shedwatch/shedwatch.db")" == db ]] || fail "db not moved"
[[ "$(cat "$root/var/lib/shedwatch/shedwatch.db-wal")" == wal ]] || fail "wal not moved"
[[ ! -e "$root/var/lib/sunsynk-monitor/sunsynk.db" ]] || fail "old db still there"
ls "$root/var/lib/sunsynk-monitor/" | grep -q '^sunsynk.db.bak-migrate-' || fail "no pre-migration backup"
[[ -f "$root/var/lib/sunsynk-monitor/sunsynk.db.bak-older" ]] || fail "older backups removed"
[[ -f "$root/etc/sunsynk-monitor/config.toml" ]] || fail "old config should be kept"
for f in etc/systemd/system/sunsynk-monitor.service usr/local/bin/sunsynk-monitor etc/udev/rules.d/99-sunsynk.rules; do
  [[ ! -e "$root/$f" ]] || fail "$f not removed"
done

# Second run: nothing to do, nothing overwritten.
echo changed > "$root/var/lib/shedwatch/shedwatch.db"
run
[[ "$(cat "$root/var/lib/shedwatch/shedwatch.db")" == changed ]] || fail "second run touched the db"

# Never overwrites an existing new install.
root2=$(mktemp -d); trap 'rm -rf "$root" "$root2"' EXIT
mkdir -p "$root2/etc/sunsynk-monitor" "$root2/etc/shedwatch" "$root2/var/lib/sunsynk-monitor" "$root2/var/lib/shedwatch" "$root2/etc/systemd/system"
echo 'old' > "$root2/etc/sunsynk-monitor/config.toml"; echo 'mine' > "$root2/etc/shedwatch/config.toml"
echo old > "$root2/var/lib/sunsynk-monitor/sunsynk.db"; echo mine > "$root2/var/lib/shedwatch/shedwatch.db"
touch "$root2/etc/systemd/system/sunsynk-monitor.service"
ROOT="$root2" TESTING=1 "$here/migrate-from-sunsynk-monitor.sh" >/dev/null
[[ "$(cat "$root2/etc/shedwatch/config.toml")" == mine ]] || fail "existing new config overwritten"
[[ "$(cat "$root2/var/lib/shedwatch/shedwatch.db")" == mine ]] || fail "existing new db overwritten"
[[ -f "$root2/var/lib/sunsynk-monitor/sunsynk.db" ]] || fail "old db removed although not migrated"

# A /etc/shedwatch/config.toml that is just the example (e.g. "make install"
# ran first) is replaced by the old config; the example is kept aside.
root3=$(mktemp -d); trap 'rm -rf "$root" "$root2" "$root3"' EXIT
mkdir -p "$root3/etc/sunsynk-monitor" "$root3/etc/shedwatch" "$root3/etc/systemd/system"
printf '[discord]\nwebhook_url = "https://example.invalid/keep"\n' > "$root3/etc/sunsynk-monitor/config.toml"
cp "$here/config.example.toml" "$root3/etc/shedwatch/config.toml"
touch "$root3/etc/systemd/system/sunsynk-monitor.service"
ROOT="$root3" TESTING=1 "$here/migrate-from-sunsynk-monitor.sh" >/dev/null
grep -q 'https://example.invalid/keep' "$root3/etc/shedwatch/config.toml" || fail "example config not replaced by the old config"
ls "$root3/etc/shedwatch/" | grep -q '^config.toml.example-' || fail "replaced example not kept aside"

echo "migration test: OK"
