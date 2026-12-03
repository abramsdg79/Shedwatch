#!/usr/bin/env bash
# Build and sign the ESP32 firmware into firmware/dist, or dist-esp32s3. Uses
# Docker, or a native ESP-IDF when IDF_PATH is set (run its export.sh first).
#
# Options:
#   --chip NAME         esp32 (default) or esp32s3
#   --key PATH          signing key (default ~/.shedwatch/esp32-signing-key.pem,
#                       or esp32s3-signing-key.pem; created if missing)
#   --generate-key      also create the --key file if missing
#   --test-image NAME   build a deliberately faulty image into dist-<name>
#                       (dist-esp32s3-<name> for the S3);
#                       names are in main/Kconfig.projbuild
set -euo pipefail

IMAGE=espressif/idf:v5.5.1
chip=esp32
key=
explicit=0
generate_key=0
test_image=NONE
while [ $# -gt 0 ]; do
  case $1 in
    --chip) chip=${2:?--chip needs a name}; shift 2 ;;
    --key) key=${2:?--key needs a path}; explicit=1; shift 2 ;;
    --generate-key) generate_key=1; shift ;;
    --test-image) test_image=${2:?--test-image needs a name}; shift 2 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done
case $chip in
  esp32|esp32s3) ;;
  *) echo "unknown chip: $chip" >&2; exit 2 ;;
esac
key=${key:-$HOME/.shedwatch/$chip-signing-key.pem}
if [ "$explicit" = 1 ] && [ "$generate_key" = 0 ] && [ ! -e "$key" ]; then
  echo "No signing key at $key. Pass --generate-key to create one." >&2
  exit 1
fi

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
  local args=("$@" --chip "$chip" --test-image "$test_image")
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
step none build --git "$git"
step ro sign --git "$git"
