#!/usr/bin/env bash
# Build and sign the ESP32 firmware into firmware/dist. Uses Docker, or a native
# ESP-IDF when IDF_PATH is set (run its export.sh first).
#
# Options:
#   --key PATH          signing key, created if missing
#                       (default ~/.shedwatch/esp32-signing-key.pem)
#   --test-image NAME   build a deliberately faulty image into dist-<name>;
#                       names are in main/Kconfig.projbuild
set -euo pipefail

IMAGE=espressif/idf:v5.5.1
key=$HOME/.shedwatch/esp32-signing-key.pem
test_image=NONE
while [ $# -gt 0 ]; do
  case $1 in
    --key) key=${2:?--key needs a path}; shift 2 ;;
    --test-image) test_image=${2:?--test-image needs a name}; shift 2 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

here=$(cd "$(dirname "$0")" && pwd)
key_dir=$(dirname "$key")
(umask 077; mkdir -p "$key_dir")
key_dir=$(cd "$key_dir" && pwd)
key_name=$(basename "$key")
key=$key_dir/$key_name
git=$(git -C "$here" describe --always --dirty --abbrev=7 --exclude '*' 2>/dev/null || echo unknown)

# step none|ro|rw <build.py arguments>: the first says how the key is mounted
step() {
  local access=$1; shift
  local args=("$@" --test-image "$test_image")
  if [ -n "${IDF_PATH:-}" ]; then
    [ "$access" = none ] || args+=(--key "$key")
    python "$here/build.py" "${args[@]}"
    return
  fi
  local docker=(run --rm --network none --user "$(id -u):$(id -g)" -e HOME=/tmp
    --mount "type=bind,source=$here,target=/firmware" -w /firmware)
  case $access in
    ro) docker+=(--mount "type=bind,source=$key,target=/key.pem,readonly")
        args+=(--key /key.pem) ;;
    rw) docker+=(--mount "type=bind,source=$key_dir,target=/keys")
        args+=(--key "/keys/$key_name") ;;
  esac
  docker "${docker[@]}" "$IMAGE" python build.py "${args[@]}"
}

if [ ! -e "$key" ]; then
  step rw keygen
  echo "Back up $key. Without it, devices flashed with this key can only be updated over USB."
fi
step ro pubkey
step none build
step ro sign --git "$git"
