#!/usr/bin/env bash
# Tests deploy/prune-backups.sh in a temp directory. Run: ./deploy/test-prune.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
d=$(mktemp -d); trap 'rm -rf "$d"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
touch "$d/shedwatch.db" "$d/shedwatch.db-wal" "$d/other.txt"
# 7 backup sets (db, and for some -wal/-shm), oldest first
for i in 1 2 3 4 5 6 7; do
  stamp="2026111$i-120000"
  touch "$d/shedwatch.db.bak-rev$i-$stamp"
  [[ $i == 2 || $i == 7 ]] && touch "$d/shedwatch.db-wal.bak-rev$i-$stamp" "$d/shedwatch.db-shm.bak-rev$i-$stamp"
done
touch "$d/shedwatch.db.bak-migrate-20261110-090000"
"$here/prune-backups.sh" "$d" 5 >/dev/null
left=$(ls "$d" | grep '\.bak-' | sed 's/.*\.bak-//' | sort -u | tr '\n' ' ')
[[ "$left" == "rev3-20261113-120000 rev4-20261114-120000 rev5-20261115-120000 rev6-20261116-120000 rev7-20261117-120000 " ]] || fail "kept: $left"
[[ -e "$d/shedwatch.db-wal.bak-rev7-20261117-120000" ]] || fail "a kept set lost its -wal"
[[ ! -e "$d/shedwatch.db-wal.bak-rev2-20261112-120000" ]] || fail "an old set's -wal was kept"
for f in shedwatch.db shedwatch.db-wal other.txt; do [[ -e "$d/$f" ]] || fail "removed $f"; done
"$here/prune-backups.sh" "$d" 5 >/dev/null   # nothing more to do
[[ $(ls "$d" | grep -c '\.bak-') == 7 ]] || fail "second run removed more"
echo "prune test: OK"
