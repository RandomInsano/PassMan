#!/usr/bin/env bash
# Builds the Pi Zero app and installs it over USB through the loader: asks the running app to
# reboot, then sends the new image when the loader appears. With --serve, keeps sending it at every
# reboot until Ctrl-C. Needs the SD card set up once with target/pi-zero-boot/ (BUILD.md).
set -euo pipefail
cd "$(dirname "$0")/.."

boot_dir=$(tools/pi-zero-image.sh)
exec python3 -I tools/deploy.py "$boot_dir/app.img" "$@"
