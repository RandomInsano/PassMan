#!/usr/bin/env bash
# Boots a pass_man ELF in QEMU's Raspberry Pi Zero model, with UART0 on this terminal.
# Used as the `cargo run` runner in boards/pi-zero: `cargo run --release --features qemu --bin app`
# boots the app (QEMU starts it at its 0x8000 entry), with no SD card; ci/check-boards.sh shows how
# to give it one. Quit with Ctrl-A then X.
# Extra QEMU arguments may follow the ELF path (e.g. -no-reboot to exit when the watchdog fires).
set -euo pipefail
elf=$1
shift
exec qemu-system-arm -M raspi0 -display none -serial mon:stdio -kernel "$elf" "$@"
