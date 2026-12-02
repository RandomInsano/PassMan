# pass_man

A password manager for a bare-metal Raspberry Pi Zero / Zero W (BCM2835, ARMv6, `armv6-none-eabihf`) with a
Pimoroni Pirate Audio hat: a quick menu on the 240×240 ST7789 screen, a text console for managing entries, and an encrypted, wear-spreading vault of passwords and multi-line notes on the SD card. No heap.
Dual-licensed MIT OR Apache-2.0. Its coding rules come from The Grabbler (`../the_grabbler`), minus fuzzing and
library packaging.

## Layout

- `core/` (`pass_man_core`): `no_std`, all logic, sans-IO, tested on the host with `cargo test`. Talks to
  hardware only through `embedded-hal` / `embedded-storage` traits and `core/src/platform.rs`, so another board
  (an ESP32 is planned) needs only a new board crate.
- `boards/pi-zero/`: the only code that touches the Pi. Its own target, nightly toolchain, `.cargo/config.toml`
  and lockfile, excluded from the root workspace; run cargo from inside it. A library (drivers, consoles, boot
  code) plus two binaries: `loader` (linked at 0x8000 by `loader.x`; the GPU firmware starts it) and `app` (linked
  at 0x20_0000 by `app.x`). Lints for all three are in its Cargo.toml `[lints]`. Keep it thin: drivers implement
  `embedded-hal` traits (and `usb-device`'s `UsbBus` in `dwc2.rs`); the core decides.
- Deploying: the SD card holds the GPU firmware, `config.txt`, `loader.img` and a fallback `app.img`
  (`initramfs app.img 0x200000`). `tools/deploy.sh` builds, sends `reboot` to the running app's USB port, and
  sends the new app to the loader's USB port (`pass_man_core::image_transfer`). The loader waits 5 s for an offer,
  then starts whatever app is at 0x20_0000 if it carries the `PMAP` marker word (`boot.rs`).
- The console is UART0 on GPIO 14/15 through a 3.3 V USB-serial adapter (`docs/serial-wiring.html`). The owner
  first chose USB CDC on the OTG port only (2026-11-30), then moved to the UART on 2026-12-01 after the Mac could
  not enumerate the Pi through any hub tried. On hardware the USB link still runs beside the UART and logs its
  state. The log (`log.rs`, `log_line!`) keeps one 64 KiB `LogBuffer` per console (enough to show a whole text item) (`log::Sink`): the UART drains
  its copy a FIFO's worth (16 bytes) per pass, so the main loop never blocks; the app's USB port drains its copy
  while a terminal has it open (DTR), so `screen /dev/cu.usbmodemapp1` shows the whole log with the hat on.
- `tools/`: `pi-zero-image.sh` (build + SD boot directory), `deploy.sh`/`deploy.py` (install over USB),
  `qemu-pi-zero.sh` (the `cargo run` runner). `BUILD.md` has the steps.

## Before every commit: `ci/check-all.sh`

Runs fmt, conventions, clippy, tests, docs, the board builds and a QEMU boot, and prints one line on success. A Claude Code
`PreToolUse` hook (`ci/before-commit.sh`) runs it before `git commit` and blocks on failure. After each `.rs` or
`.toml` edit, `ci/after-edit.sh` runs `ci/check-boards.sh`; fix what it reports before continuing. Formatting happens
only at commit time. Hook changes in `.claude/settings.json` don't take effect in the session that made them.

## Checked by tools (don't restate in review; don't weaken to pass)

Never weaken a check, lint or threshold to make something pass; fix the code. When a rule can be checked
mechanically, add it to `clippy.toml`, the `core/src/lib.rs` lints or `ci/check-conventions.sh`.

- **No panics** (`core/src/lib.rs`): no `unwrap`/`expect`/indexing/string slicing/`panic!`/`unreachable!`/`assert!`,
  no unchecked arithmetic, no `as` casts. Use `get`, `checked_*`/`saturating_*`, `try_from`. `debug_assert!` is fine.
- **No heap**: the core has no `alloc`. Every buffer has a compile-time capacity; use `FixedVec` and refuse when
  full. Don't add an allocator.
- **Small stack, no floats, no `std`.**
- **`unsafe`**: forbidden in `core`. In a board crate it is denied, and allowed (`#[expect(unsafe_code, reason)]`)
  only in `mmio.rs` (volatile register access, where `Register` can only be built from the addresses there, and the
  GPU-shared `PropertyBuffer`), `boot.rs` (the entry assembly, and the loader's `LoadRegion`: writes to and a jump
  into RAM no Rust object owns, claimed once by the loader, which `loader.x` keeps below 0x20_0000),
  `interrupts.rs` (the `critical-section` implementation) and each binary's `boot_main` symbol. Anywhere else,
  stop and ask.
- **Readability** (`clippy.toml`): function length 30, 5 arguments, complexity 10, no `bool` parameters (use an
  enum), no `_ =>` on enums we own, no single-letter names except `i`/`j`, `#[allow]` needs a `reason`.
- **Conventions** (`ci/check-conventions.sh`): no `assert!` in core library code (a compile-time `const { assert!
  }` in a board is fine), test module last, `//!` module docs, a STATUS.md row per public core module. Tests are exempt from the panic lints via one `cfg_attr(test, ...)`.

## Judgement rules (no tool checks these)

- **The loader is a back door.** It runs any image sent over USB. Before the device holds real secrets it must
  verify a signature on the image or be left out of release builds; don't ship it as it is.

- **Secrets.** Treat everything off the device (serial, USB, radio) as hostile; bound every length before using it.
  Zero secret buffers when done. Compare secrets in constant time. Randomness only from `Entropy`. Don't
  hand-roll cryptographic primitives; use a vetted `no_std` crate with `default-features = false`.
- **Sans-IO.** The core consumes inputs and produces outputs; it never reads a clock, touches flash or draws
  randomness itself. Extend a trait in `platform.rs` instead. Time is `u64` µs from `Clock`; use `saturating_sub`.
- **Bounded.** Entries, field lengths and queues have configured maximums; exceeding one is an error, never a
  panic or a truncation.
- **Memory over convenience.** Store state once in its most compact form and read it through borrowed views.
- **Code.** Intention-revealing names; small functions at one level of abstraction; comments say why; errors are
  typed; newtypes and enums over primitives and sentinels; no abstraction before a second use. Layout: types,
  then impls, then free functions; private helpers below their public user. Public items document their
  contract (inputs, errors, limits).

## Workflow

- Keep `STATUS.md` current in the same commit as the feature. A row with work left ends with "Remaining work: ..."
  and is 🚧, never ✅.
- Commit early and often: one logical change per commit, message says why, `ci/check-all.sh` passing.
- Add tests alongside code; they run on the host.
- `BUILD.md` lists the tools the scripts need. Agents never install tools: if one is missing, stop and point
  the user at `BUILD.md`.
- Don't rely on tool-specific memory for project knowledge; write it in the repo.

## Hardware facts (verify before relying on more)

- BCM2835 peripherals at ARM physical 0x2000_0000; the GPU firmware loads `kernel.img` at 0x8000 in SVC mode with
  the MMU and data cache off. Register sources are cited in `mmio.rs`.
- Pirate Audio pins (BCM, from pinout.xyz): buttons 5, 6, 16, 24 (20 on older boards), all active low; ST7789 on
  SPI0 with CS = CE1 (7), DC 9, backlight 13; I2S 18, 19, 21; amp enable 25. UART0 on 14/15 is free.
- The watchdog counts 16 µs ticks in 20 bits: at most about 16.7 s. It resets the board if the main loop stalls
  for `HANG_TIMEOUT_MICROS` (10 s); there is no scheduled reboot (the bring-up one was removed on 2026-12-01).
- The Pi Zero has no onboard flash: "flash" is the SD card. The card does its own wear levelling underneath;
  the vault still writes as an append-only log over a region, so an ESP32's raw NOR flash can use the same code.

## Gotchas

- QEMU's `raspi0` resets the instant the watchdog is armed, so the `qemu` feature skips arming it in `feed`.
  `ci/check-boards.sh` builds without the feature last, so `target/` never holds a QEMU image for `deploy.sh`.
- The `qemu` feature also leaves out the mailbox and USB driver: the USB driver is only ever exercised on
  hardware. Its bring-up log lines start with `usb:` (register snapshot at connect, bus resets, enumeration speed,
  every SETUP packet, interrupt-status changes). The lights blink fast if power-on or probe failed (the
  backlight only while the display is down; once the display starts, the backlight stays lit).
- USB bring-up (2026-11-30 to 12-01): with the Pirate Audio fitted, every hub tried gave xHCI result 4 (USB
  transaction error) on macOS's first `SET_ADDRESS`, and the Pi's boot ROM babbled on the same paths. With the hat
  off (2026-12-01) the same driver enumerated cleanly at full speed on the same dock port and echoed CDC data. The
  core reports 2.80a, 4080 FIFO words, an 8-bit-only UTMI+ PHY. With the hat back on (2026-12-01, 01:09) USB
  enumerated and `deploy.sh` worked too, so the hat was not the cause; the early failures (and the boot ROM's
  babble) were most likely the cable or how it was seated. Check the cable first when USB stops answering.
- `UsbLink::new` and `build_device` (`console.rs`) carry `#[expect(clippy::large_stack_frames)]`: clippy
  estimates ~9-10 KB from usb-device's by-value builder chain, but the optimised frame (all inlined into the app's
  `start_consoles`) measured 2,400 bytes on 2026-12-01 with `llvm-objdump` (look for `sub sp, sp, #N`).
  Re-measure if the console grows; the stack is 32 KiB below 0x8000.
- The DWC2 driver (`dwc2.rs`) follows Linux `drivers/usb/dwc2` for register order and the `synopsys-usb-otg` crate
  for slave-mode FIFO handling. Unverified on hardware: forced full speed over the UTMI PHY, the FIFO plan, and
  that VBUS/B-session-valid needs no override on the Pi Zero (Linux sets none for `brcm,bcm2835-usb`). The VID/PID
  is pid.codes' test pair 1209:0001, for private testing only.
- With the MMU off all memory is strongly ordered, where LDREX/STREX may never succeed. Plain atomic loads and
  stores are fine (usb-device only uses those); don't add atomic read-modify-write until the MMU is on. That rules
  out `static_cell` (`portable-atomic` uses native LDREX/STREX on ARMv6 even with `critical-section`): large
  state such as the entries goes in a `static` `critical_section::Mutex<RefCell<_>>`, as in `log.rs`.
- QEMU doesn't model GPIO pulls: every button reads pressed there.
- `rpiboot` USB boot was tried and abandoned (2026-11-30): the boot ROM babbled through every hub tried. The
  loader replaced it.
- `deploy.sh` only replaces the app. A loader change reaches the Pi only by copying `loader.img` to the SD card,
  so the loader on the card can lag the source; `deploy.py` therefore also counts the app's port coming back as
  success, since loaders before the 200 ms linger drop off the bus before their `OK` is read.
- `config.txt`'s `initramfs app.img 0x200000` is what lets the loader fall back: the GPU firmware loads the card's
  `app.img` before the loader runs. Since 2026-12-01 a loader that receives an app over USB also saves it to
  `APP.IMG` on the card (`storage::Card::replace_file`), so deploys survive a power cycle, but only once that
  loader is on the card; older loaders leave deploys in RAM. The QEMU loader saves the first 64 KiB of the app it
  was given, so `ci/check-boards.sh` can check the write path.
- The vault (`vault_session.rs`) runs Argon2id (`KdfCost::DEVICE`, 8 MiB, 3 passes) with the data cache off,
  at an unmeasured speed: the watchdog is stretched to 16 s around each run and the time is logged
  (`vault: ... took N ms`). Measure it on hardware before raising the cost; setup runs it twice.
- `ci/qemu-vault-test.py` drives QEMU's console (setup, add, reboot, unlock, reveal) on a fresh card image;
  QEMU's buttons all read pressed, so the PIN path is only tested on the host and on hardware.
- The owner allowed writes to the SD card in the Pi on 2026-12-01 (the vault lives in a file on its FAT boot
  partition). Ask before touching any other card.
- Each board pins `target-dir = "target"` in its own `.cargo/config.toml`. Clippy finds the root `clippy.toml`
  through `CLIPPY_CONF_DIR`, which `ci/check-boards.sh` sets; set it yourself when running clippy by hand.
