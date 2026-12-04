# Building

Tools the scripts need, and one block to install them:

- `rustup` with stable, plus the `nightly-2026-09-02` toolchain with `rust-src` and `clippy` (the Pi Zero's
  `armv6-none-eabihf` is a tier-3 target with no prebuilt `core`), and `llvm-tools` on stable for `llvm-objcopy`.
- `jq` (Claude Code hooks), `qemu-system-arm` (QEMU boot check), `curl` and `shasum` (GPU firmware download).
- `python3` (for `tools/deploy.py` and `tools/make-test-card.sh`; standard library only).
- `mtools` (`mformat`, for `tools/make-test-card.sh`: the FAT SD card image the QEMU boot check uses).
  `brew install mtools`.

```sh
brew install jq qemu
rustup toolchain install nightly-2026-09-02 --component rust-src clippy
rustup component add llvm-tools --toolchain stable
```

## Day to day

- `ci/check-all.sh`: everything a commit must pass, including a QEMU boot.
- `cargo test`: the core's tests, on the host.
- `cd boards/pi-zero && cargo run --release --features qemu --bin app`: boot the app in QEMU with the console on this terminal
  (Ctrl-A then X to quit). The `qemu` feature puts the console on UART0, because QEMU has no USB device
  controller, and stops the firmware from arming the watchdog to catch hangs, because QEMU resets the moment
  it is armed. The USB driver can only be tested on hardware.

## The consoles

With the app running, `screen /dev/cu.usbmodempass_man1 115200` shows its log since boot (up to 64 KiB) and takes
the console's commands. No extra wiring; works with the Pirate Audio fitted.

A program on the computer can open the console as easily as you can, so while the vault is open the console
must be allowed on the device first: the first thing typed brings up "Allow the console?" (X allows, Y refuses;
type again once allowed). Unlocking with the passphrase or running `setup` on the console allows it too. The
permission ends when the terminal closes, the vault locks, or after 10 minutes without a key pressed or a byte
typed, when an open vault also locks itself (unless it has no secret). `update` and `wipe` ask on the device
every time.

The console works like the screen: `list` numbers the entries, typing a number opens one (the prompt becomes
`2> `), and then a single word acts on it: `reveal`, `name`, `user`, `password`, `text`, `delete`. Each change asks
for one thing and is saved as soon as it is typed; an empty line closes the entry. `add` makes a new login or
text item (a text ends with Ctrl-D or a line holding only `.`). `help` lists everything; `guide` prints the
device's how-to.

The entries live in an encrypted vault on the SD card's boot partition, in `VAULT.BIN` or `VAULT2.BIN` (both made,
empty, at the first start with a card). On a card without a vault, type `setup`: it asks for a recovery passphrase (12 characters or
more) and a PIN (8 of the letters A, B, X, Y, as the hat's keys are marked), each typed twice; leave either empty
for none. With a PIN, the screen asks for it at every start; with a passphrase, `unlock` on the console takes it.
With neither, the vault opens by itself and anyone holding the card can read it. After two wrong PINs each try
waits, from 2 s doubling up to an hour (a power cut restarts the wait), and so do wrong passphrases; with a passphrase, ten wrong PINs turn
the PIN off until `pin` sets a new one. `pin` and `passphrase` change either, or (left empty) remove it; each then asks
for the other secret as it is now (if the vault has one) and seals the vault afresh under a new key, erasing
the old copy.
`wipe` erases the whole vault, open or locked (the way out if both secrets are lost): it asks you to type the
word `erase`, overwrites both vault files, and leaves a card with no vault, ready for `setup`. The SD card's own wear
levelling may keep old blocks, so it is not a secure shredder.

The UART on GPIO 14/15 (`docs/serial-wiring.html`) is not used on hardware any more: touching its pins typed
noise into the console. Only the QEMU build uses it.

## The keyboard

The app is also a USB keyboard (it types text items out). macOS opens its Keyboard Setup Assistant for a
keyboard whose layout it doesn't know; to tell it once, per Mac, that pass_man is an ANSI (US) keyboard:

```
sudo defaults write /Library/Preferences/com.apple.keyboardtype keyboardtype -dict-add "1-4617-33" -int 40
```

The key is the product ID, vendor ID and HID country code in decimal (0x0001, 0x1209, US = 0x21, from
`boards/pi-zero/src/console.rs`); 40 means ANSI. A new VID/PID needs a new entry.

## Deploying over USB

Once, set up the SD card: run `tools/pi-zero-image.sh` and copy everything in `target/pi-zero-boot/`
(`bootcode.bin`, `start_cd.elf`, `fixup_cd.dat`, `LICENCE.broadcom`, `config.txt`, `app.img`) to the card's FAT partition. Delete any
old `kernel.img`, `loader.img`, `start.elf` or `fixup.dat` there.

Then, with the Pi's **USB** port (the inner one, not PWR) connected to this machine:

- `tools/deploy.sh` builds the app and types `update` on the running app's USB port (`/dev/cu.usbmodempass_man1`),
  then sends the new image. The app saves it as the card's `app.img` (the old one as `app.bak`) and restarts
  into it. The vault must be open, or not made yet: a locked app refuses updates. Press X on the device when
  it asks to install the update (and, with the vault open, first to allow the console).

If a new build can't start, put the card in the Mac and rename `app.bak` to `app.img`.

`tools/pi-zero-image.sh` downloads the GPU firmware (`bootcode.bin`, and the cut-down `start_cd.elf` and
`fixup_cd.dat`, which load faster and are all an app without video needs) from the
`raspberrypi/firmware` release pinned in the script, and checks it against `boards/pi-zero/firmware.sha256`.
To move to a newer release, change the tag, delete `target/pi-firmware-*`, download, review, and
regenerate the sums with `shasum -a 256 bootcode.bin start_cd.elf fixup_cd.dat LICENCE.broadcom` (the
licence goes on the card and in each release, as its terms require).

## Releasing

Push `main` and wait for CI to pass on GitHub, then `tools/release.sh 1.2.0` tags that commit `v1.2.0` and pushes
the tag (`1.2.0-rc1` makes a pre-release). `.github/workflows/release.yml` builds and publishes the SD card zip,
but only for a commit CI already passed; if CI was still running, re-run the Release job once it is green.

Dependabot (`.github/dependabot.yml`) opens weekly updates for both lockfiles and the workflows' actions.
Patch and minor ones merge themselves once CI passes (`.github/workflows/dependabot-auto-merge.yml`); a major one
waits for review. Such a merge starts no CI run on `main`, so before tagging it run CI from the Actions tab
(or push something of your own on top).

## Standalone (later)

Copy the contents of `target/pi-zero-boot/` onto the SD card; the card's `app.img` is what runs without a host.
