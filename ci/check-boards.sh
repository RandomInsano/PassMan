#!/usr/bin/env bash
# Lints and builds each board crate for its own target, then boots the Pi Zero loader in QEMU with
# the app in memory (as the GPU firmware's initramfs would put it) and checks that the loader hands
# over and the app reaches its banner. Bash 3.2 compatible (macOS).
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

# QEMU has no timeout of its own and macOS has no `timeout`: kill it after a few seconds. The SD
# card is a blank FAT image, as tools/make-test-card.sh writes.
log=$(mktemp)
card=$(mktemp)
tools/make-test-card.sh "$card"
qemu-system-arm -M raspi0 -display none -serial stdio -monitor none -no-reboot \
  -kernel "$release/loader" -device "loader,file=$release/app" \
  -drive "if=sd,format=raw,file=$card" >"$log" 2>&1 &
qemu=$!
# Wait for the console's greeting (the first start makes the vault file first), at most 30 s.
for _ in $(seq 150); do
  grep -q 'pass_man console' "$log" && break
  perl -e 'select(undef, undef, undef, 0.2)'
done
kill "$qemu" 2>/dev/null || true
wait "$qemu" 2>/dev/null || true
# The QEMU loader saves the start of the app it was given to the card, as it would one received
# over USB: it must match the app as it sits in memory (the ELF's loadable bytes).
saved=$(mktemp)
flat=$(mktemp)
config=$(mktemp)
printf 'drive x: file="%s" partition=1\nmtools_skip_check=1\n' "$card" >"$config"
MTOOLSRC=$config mcopy -o x:APP.IMG "$saved"
"$(find "$(rustc --print sysroot)" -name llvm-objcopy | head -1)" -O binary "$release/app" "$flat"
if ! head -c 65536 "$flat" | cmp -s - "$saved"; then
  echo "QEMU boot: the APP.IMG the loader saved differs from the app" >&2
  exit 1
fi
rm -f "$card" "$saved" "$flat" "$config"
for expected in 'loader: starting the app' 'pass_man .* on Raspberry Pi Zero' 'sd: card ready' \
  'loader: saved 65536 bytes'; do
  if ! grep -q "$expected" "$log"; then
    echo "QEMU boot: no '$expected' on UART0. Output was:" >&2
    cat "$log" >&2
    rm -f "$log"
    exit 1
  fi
done
rm -f "$log"

# Make a vault on a fresh card, reboot, and open it again (ci/qemu-vault-test.py).
card=$(mktemp)
second_card=$(mktemp)
tools/make-test-card.sh "$card"
tools/make-test-card.sh "$second_card"
python3 -I ci/qemu-vault-test.py "$release" "$card" "$second_card"
rm -f "$card" "$second_card"

# Leave hardware builds (watchdog armed, USB on) as the last ones, so deploy never sends QEMU's.
(cd boards/pi-zero && cargo build --locked --release)
