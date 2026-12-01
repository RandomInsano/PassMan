#!/usr/bin/env bash
# Boots a pass_man ELF in QEMU's Raspberry Pi Zero model, with UART0 on this terminal.
# Used as the `cargo run` runner in boards/pi-zero: `cargo run --release --features qemu --bin app`
# boots the app on its own (QEMU starts it at its 0x200000 entry). The loader alone waits forever;
# ci/check-boards.sh shows how to boot the pair. Quit with Ctrl-A then X.
# Extra QEMU arguments may follow the ELF path (e.g. -no-reboot to exit when the watchdog fires).
set -euo pipefail
elf=$1
shift
exec qemu-system-arm -M raspi0 -display none -serial mon:stdio -kernel "$elf" "$@"
