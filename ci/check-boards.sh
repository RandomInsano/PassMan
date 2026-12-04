#!/usr/bin/env bash
# Lints and builds each board crate for its own target, then boots the Pi Zero app in QEMU on a blank
# SD card image and checks it reaches its console, and works the console through the vault and a
# firmware update (ci/qemu-console-test.py). Bash 3.2 compatible (macOS).
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
release=boards/pi-zero/target/armv6-none-eabihf/release

(
  cd boards/pi-zero
  CLIPPY_CONF_DIR=$root cargo clippy --locked --release --all-targets -- -D warnings
  CLIPPY_CONF_DIR=$root cargo clippy --locked --release --all-targets --features qemu -- -D warnings
  cargo build --locked --release --features qemu
)

# Large statics must start as all zeros, so they go in .bss instead of the image every update sends.
data_bytes=$("$(find "$(rustc --print sysroot)" -name llvm-size | head -1)" -A "$release/app" |
  awk '$1 == ".data" { print $2 }')
if [ "${data_bytes:-0}" -gt 16384 ]; then
  echo "app: .data is $data_bytes bytes; a large static starts non-zero (see llvm-nm -S --size-sort)" >&2
  exit 1
fi

# QEMU has no timeout of its own and macOS has no `timeout`: kill it after a few seconds. The SD
# card is a blank FAT image, as tools/make-test-card.sh writes.
log=$(mktemp)
card=$(mktemp)
tools/make-test-card.sh "$card"
qemu-system-arm -M raspi0 -display none -serial stdio -monitor none -no-reboot \
  -kernel "$release/app" -drive "if=sd,format=raw,file=$card" >"$log" 2>&1 &
qemu=$!
# Wait for the console's greeting (the first start makes the vault file first), at most 30 s.
for _ in $(seq 150); do
  grep -q 'pass_man console' "$log" && break
  perl -e 'select(undef, undef, undef, 0.2)'
done
kill "$qemu" 2>/dev/null || true
wait "$qemu" 2>/dev/null || true
rm -f "$card"
for expected in 'pass_man .* on Raspberry Pi Zero' 'sd: card ready' 'no vault yet'; do
  if ! grep -q "$expected" "$log"; then
    echo "QEMU boot: no '$expected' on UART0. Output was:" >&2
    cat "$log" >&2
    rm -f "$log"
    exit 1
  fi
done
rm -f "$log"

# Work the console on fresh cards: two vaults, a vault file cut short (as an interrupted wipe left
# one on hardware, 2026-12-02), and an update whose APP.IMG must be the image sent (last).
cards=""
for name in vault unprotected short update; do
  card=$(mktemp)
  tools/make-test-card.sh "$card"
  cards="$cards $card"
  if [ "$name" = short ]; then
    short_vault=$(mktemp)
    python3 -I -c 'import sys; open(sys.argv[1], "wb").write(b"\xff" * 1000000)' "$short_vault"
    config=$(mktemp)
    printf 'drive x: file="%s" partition=1\nmtools_skip_check=1\n' "$card" >"$config"
    MTOOLSRC=$config mcopy -o "$short_vault" x:VAULT.BIN
    rm -f "$short_vault" "$config"
  fi
done
flat=$(mktemp)
"$(find "$(rustc --print sysroot)" -name llvm-objcopy | head -1)" -O binary "$release/app" "$flat"
# shellcheck disable=SC2086 # the card paths have no spaces (mktemp)
python3 -I ci/qemu-console-test.py "$release" "$flat" $cards
# The vault card's vault was written afresh twice (into VAULT2.BIN, then back): the idle file
# must hold nothing but erased bytes, old headers and the deleted entry included.
vault_card=$(echo $cards | cut -d' ' -f1)
idle=$(mktemp)
config=$(mktemp)
printf 'drive x: file="%s" partition=1\nmtools_skip_check=1\n' "$vault_card" >"$config"
MTOOLSRC=$config mcopy -o x:VAULT2.BIN "$idle"
if python3 -I -c 'import sys; sys.exit(open(sys.argv[1], "rb").read().strip(b"\xff") != b"")' "$idle"; then
  :
else
  echo "QEMU vault: VAULT2.BIN is not erased after the vault moved back to VAULT.BIN" >&2
  exit 1
fi
rm -f "$idle" "$config"
update_card=${cards##* }
saved=$(mktemp)
config=$(mktemp)
printf 'drive x: file="%s" partition=1\nmtools_skip_check=1\n' "$update_card" >"$config"
MTOOLSRC=$config mcopy -o x:APP.IMG "$saved"
if ! cmp -s "$saved" "$flat"; then
  echo "QEMU update: the APP.IMG saved differs from the image sent" >&2
  exit 1
fi
# shellcheck disable=SC2086
rm -f $cards "$flat" "$saved" "$config"

# Leave hardware builds (watchdog armed, USB on) as the last ones, so deploy never sends QEMU's.
(cd boards/pi-zero && cargo build --locked --release)
