#!/usr/bin/env bash
# Builds the Pi Zero app and installs it over USB: the running app takes the new image (its
# `update` command), saves it as the SD card's app.img and restarts into it. Needs the SD card set
# up once with target/pi-zero-boot/ (BUILD.md), and the vault open or not yet made.
set -euo pipefail
cd "$(dirname "$0")/.."

boot_dir=$(tools/pi-zero-image.sh)
exec python3 -I tools/deploy.py "$boot_dir/app.img" "$@"
