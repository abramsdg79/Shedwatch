#!/usr/bin/env bash
# Build the firmware release ZIPs for both chips, signed with the release keys, into
# firmware/dist-release. Prints the command that publishes them; publishes nothing.
# See keys/README.md.
#
# Options:
#   --key PATH                 the classic ESP32's private release key, kept
#                              outside the repository
#   --key-esp32s3 PATH         the ESP32-S3's
#   --write-public-key CHIP    only write the public key file for esp32 or
#                              esp32s3 from that chip's key
#
# Uses python3; set PYTHON to use another.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
exec "${PYTHON:-python3}" "$here/release.py" "$@"
