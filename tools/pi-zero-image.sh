#!/usr/bin/env bash
# Builds the Pi Zero app and assembles the SD card's boot directory: the GPU firmware and its
# licence, config.txt and app.img. Prints the directory's path. The firmware is downloaded once into
# target/ and checked against pinned SHA-256 sums (BUILD.md explains how to update them).
set -euo pipefail
cd "$(dirname "$0")/.."

firmware_tag=1.20260915
firmware_files="bootcode.bin start_cd.elf fixup_cd.dat LICENCE.broadcom"
board=boards/pi-zero
out=target/pi-zero-boot
cache=target/pi-firmware-$firmware_tag

mkdir -p "$out" "$cache"
for file in $firmware_files; do
  if [ ! -s "$cache/$file" ]; then
    curl -fsSL -o "$cache/$file.partial" \
      "https://raw.githubusercontent.com/raspberrypi/firmware/$firmware_tag/boot/$file"
    mv "$cache/$file.partial" "$cache/$file"
  fi
done
(cd "$cache" && shasum -a 256 -c "$OLDPWD/$board/firmware.sha256" >/dev/null) || {
  echo "GPU firmware checksum mismatch in $cache; see BUILD.md" >&2
  exit 1
}

(cd "$board" && cargo build --release --locked "$@" >&2)
objcopy=$(rustc +stable --print sysroot)/lib/rustlib/$(rustc +stable -vV | sed -n 's/^host: //p')/bin/llvm-objcopy
"$objcopy" -O binary "$board/target/armv6-none-eabihf/release/app" "$out/app.img"
rm -f "$out/kernel.img" "$out/loader.img" "$out/start.elf" "$out/fixup.dat"
for file in $firmware_files; do cp "$cache/$file" "$out/"; done
cp "$board/config.txt" "$out/"
echo "$out"
