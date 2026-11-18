#!/usr/bin/env bash
# Keeps the newest KEEP database backup sets in DIR and deletes the rest.
# A set is the files sharing one ".bak-<rev>-<YYYYmmdd-HHMMSS>" suffix
# (the database and, if present, its -wal/-shm). Other files are untouched.
# Usage: prune-backups.sh DIR [KEEP=5]
set -euo pipefail
dir=$1
keep=${2:-5}
[[ -d "$dir" ]] || exit 0
mapfile -t sets < <(
  find "$dir" -maxdepth 1 -type f -name '*.bak-*' -printf '%f\n' \
    | sed -nE 's/.*\.bak-(.*-[0-9]{8}-[0-9]{6})$/\1/p' \
    | sort -u \
    | awk '{ print substr($0, length($0) - 14) " " $0 }' \
    | sort -r \
    | cut -d' ' -f2-
)
for set in "${sets[@]:keep}"; do
  for f in "$dir"/*.bak-"$set"; do
    [[ -e "$f" ]] && rm -f -- "$f" && echo "  removed old backup $(basename "$f")"
  done
done
