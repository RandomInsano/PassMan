#!/usr/bin/env bash
# Writes a blank 64 MiB SD card image for QEMU: an MBR with one FAT32 partition labelled PASSMAN, as
# on a Pi's card (QEMU wants a power-of-two size). Usage: tools/make-test-card.sh <image>.
# Needs mtools (see BUILD.md). Bash 3.2 compatible (macOS).
set -euo pipefail
image=${1:?usage: make-test-card.sh <image>}
dd if=/dev/zero of="$image" bs=1048576 count=64 2>/dev/null
# One partition entry: type 0x0C (FAT32, LBA), from sector 2048 to the end; then the signature.
python3 -I - "$image" <<'PYTHON'
import struct, sys
with open(sys.argv[1], "r+b") as card:
    card.seek(446)
    card.write(struct.pack("<B3sB3sII", 0, b"\xfe\xff\xff", 0x0C, b"\xfe\xff\xff", 2048, 64 * 2048 - 2048))
    card.seek(510)
    card.write(b"\x55\xaa")
PYTHON
config=$(mktemp)
printf 'drive x: file="%s" partition=1\nmtools_skip_check=1\n' "$image" >"$config"
MTOOLSRC=$config mformat -F -v PASSMAN x: >/dev/null
rm -f "$config"
