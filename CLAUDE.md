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
  code) plus the `app` binary (linked at 0x8000 by `app.x`; the GPU firmware loads `app.img` there and starts it).
  Lints for both are in its Cargo.toml `[lints]`. Keep it thin: drivers implement
  `embedded-hal` traits (and `usb-device`'s `UsbBus` in `dwc2.rs`); the core decides.
- Deploying: the SD card holds the GPU firmware, `config.txt` and `app.img` (`kernel=app.img`). `tools/deploy.sh`
  builds, types `update` on the running app's USB port, and sends the image (`pass_man_core::image_transfer`); the
  app checks the `PMAP` marker word (`boot.rs`), copies `APP.IMG` to `APP.BAK`, writes the new one and restarts
  (`firmware_update.rs`). There is no loader any more (removed 2026-12-01): an app that can't boot or take an
  update needs the card in the Mac (rename `app.bak` back to `app.img`).
- On hardware the console is the app's USB serial port: `screen /dev/cu.usbmodempass_man1` (macOS names it
  `usbmodem` + the USB serial number + 1; it can't drop the `usbmodem`) shows the whole log and takes commands.
  History: USB only (2026-11-30), then UART0 on GPIO 14/15 beside USB (2026-12-01, while USB would not enumerate),
  then USB only again (2026-12-02): the owner found touching the UART pins typed noise into the shell. The UART is
  not set up on hardware; under the `qemu` feature (QEMU has no USB) it is the console. The log (`log.rs`,
  `log_line!`) keeps a 64 KiB `LogBuffer` (enough to show a whole text item) for the console's sink (`log::Sink`),
  drained while a terminal has the port open (DTR).
- `.github/workflows/`: `ci.yml` runs `ci/check-all.sh` on Ubuntu; `release.yml` publishes `target/pi-zero-boot/`
  as a zip on a `v*` tag, if `ci.yml` already passed on that commit (push `main`, wait for green, then tag; it never
  runs the checks itself). The board's nightly is named there too: keep it in step with `rust-toolchain.toml`.
- `tools/`: `pi-zero-image.sh` (build + SD boot directory), `release.sh` (tag and push a release once CI passed), `deploy.sh`/`deploy.py` (install over USB),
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
  GPU-shared `PropertyBuffer`), `boot.rs` (the entry assembly), `interrupts.rs` (the `critical-section` implementation) and each binary's `boot_main` symbol. Anywhere else,
  stop and ask.
- **Readability** (`clippy.toml`): function length 30, 5 arguments, complexity 10, no `bool` parameters (use an
  enum), no `_ =>` on enums we own, no single-letter names except `i`/`j`, `#[allow]` needs a `reason`.
- **Conventions** (`ci/check-conventions.sh`): no `assert!` in core library code (a compile-time `const { assert!
  }` in a board is fine), test module last, `//!` module docs, a STATUS.md row per public core module. Tests are exempt from the panic lints via one `cfg_attr(test, ...)`.

## Judgement rules (no tool checks these)

- **`update` is a back door.** It installs any image sent over the console, and new firmware can read the vault
  next time it is opened. The owner chose (2026-12-01) to allow it only while the vault is open or not yet made;
  since 2026-12-03 a person must also press X on the device for each update (`wipe` too), and an open vault's
  console must be allowed on the device first (unless it unlocked with the passphrase or ran `setup`). Before
  release `update` must also verify a signature on the image.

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
  every SETUP packet, interrupt-status changes). Nothing blinks any more (dropped 2026-12-01): the screen is the
  health indicator, its backlight on once the display answers.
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
- QEMU has no buttons to answer the device's questions (allow the console, an update, a wipe), so under the
  `qemu` feature they are allowed at once and logged (`qemu: ... allowed`); the refusing path is only tested on
  the host (`quick_menu`) and on hardware.
- QEMU doesn't model GPIO pulls: every button would read pressed there, so under the `qemu` feature the hat
  reports no presses at all (back on home locks the vault, which would break `ci/qemu-console-test.py`).
- `rpiboot` USB boot was tried and abandoned (2026-11-30): the boot ROM babbled through every hub tried. A loader
  took its place, and on 2026-12-01 the app's own `update` replaced the loader.
- An update reaches the card, not RAM: the new build runs from the restart that follows. `ci/qemu-console-test.py`
  sends an image over QEMU's serial console and `ci/check-boards.sh` checks the card's `APP.IMG` is that image.
- A card set up before 2026-12-01 has `kernel=loader.img` and `initramfs` in `config.txt`: copy the new
  `target/pi-zero-boot/` over it once.
- Start-up time (2026-12-01): `config.txt` uses the cut-down GPU firmware (`start_cd.elf`, `gpu_mem=16`) and
  `boot_delay=0`; before that a reboot took about 2.9 s to bring the USB port back. A card set up earlier still has
  `start.elf`: copy the new `target/pi-zero-boot/` over it once. The `boot:` log line gives the split between the
  firmware and the app. Measured with a temporary timestamp on every log line: the firmware hands over at ~920 ms;
  the app then spends ~210 ms reading the vault's 64 page boundaries (132 reads, two SD blocks each: FAT and
  data, ~0.8 ms a block), 125 ms on the ST7789's datasheet waits (`pirate_audio::Panel`; mipidsi's own model
  waited 300 ms) and 50 ms drawing the menu. Powering USB on takes the GPU ~530 ms, so the app asks for it
  before the display starts and collects it after the menu (`mailbox::request_power_on`).
- The vault (`vault_session.rs`) runs Argon2id (`KdfCost::DEVICE`, 8 MiB, 3 passes) with the data cache off,
  at an unmeasured speed: the watchdog is stretched to 16 s around each run and the time is logged
  (`vault: ... took N ms`). Measure it on hardware before raising the cost; setup runs it twice.
- `ci/qemu-vault-test.py` drives QEMU's console (setup, add, reboot, unlock, reveal) on a fresh card image;
  QEMU's buttons all read pressed, so the PIN path is only tested on the host and on hardware.
- The owner allowed writes to the SD card in the Pi on 2026-12-01 (the vault lives in a file on its FAT boot
  partition). Ask before touching any other card.
- Each board pins `target-dir = "target"` in its own `.cargo/config.toml`. Clippy finds the root `clippy.toml`
  through `CLIPPY_CONF_DIR`, which `ci/check-boards.sh` sets; set it yourself when running clippy by hand.
