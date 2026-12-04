# pass_man

A pocket password manager for a Raspberry Pi Zero with a Pimoroni Pirate Audio hat. It runs bare metal (no Linux)
and keeps your logins and notes in an encrypted vault on its SD card. Plugged into a computer's USB port, it acts
as a keyboard: pick a login with the hat's four buttons and it types the username, a Tab and the password into
whatever box you clicked.

> **Status: early and unaudited.** Much of the hardware support has only run in QEMU (see [STATUS.md](STATUS.md)).
> The `update` command installs any firmware sent to it while the vault is open, without checking a signature
> yet. Keep another copy of anything you store in it.

## What you need

- **A Raspberry Pi Zero or Zero W** (BCM2835) with a 40-pin header fitted (the Zero WH has one soldered on). The
  Zero 2 W uses a different chip and won't run this firmware.
- **A Pimoroni Pirate Audio hat**: any model with the 1.3" 240×240 screen and four buttons (Line-out, Headphone
  Amp, Speaker or Dual Mic). pass_man uses only the screen and buttons; the audio side is left off. Boards with the
  Y button on GPIO 20 (older ones) or GPIO 24 both work.
- **A microSD card**, 32 GB or smaller is easiest. Its contents will be erased.
- **A micro-USB data cable** (some cables carry power only) from the Pi's port marked **USB** (the inner one, not
  PWR) to your computer. That port powers the Pi and carries both the keyboard and the console.

## Installing to an SD card

1. **Download** `pass_man-<version>-pi-zero.zip` from the [Releases](../../releases) page. To check the download,
   compare `shasum -a 256 pass_man-*.zip` (macOS) or `sha256sum pass_man-*.zip` (Linux) with `SHA256SUMS`.

2. **Format the card as FAT32 with an MBR (master boot record) partition table.** The Pi's boot firmware only reads
   FAT, and pass_man reads the card's first partition from an MBR. Cards over 32 GB come formatted exFAT and must
   be reformatted. Any of these works, and each **erases the whole card**:
   - *Raspberry Pi Imager*: Choose OS → Erase → (pick the card) → Write.
   - *macOS*: find the card with `diskutil list` (say it is `/dev/disk4`; double-check, the wrong disk will be
     wiped), then `diskutil eraseDisk FAT32 PASSMAN MBRFormat /dev/disk4`.
   - *Windows*: File Explorer → right-click the card → Format → FAT32 (Windows only offers FAT32 up to 32 GB; use
     Raspberry Pi Imager for larger cards).
   - *Linux*: one partition of type `c` (W95 FAT32 LBA) with `fdisk`, then `sudo mkfs.vfat -F 32 -n PASSMAN
     /dev/sdX1`.

3. **Extract the zip's contents to the top of the card**, not into a folder. The card should hold:

   | File | What it is |
   | --- | --- |
   | `bootcode.bin`, `start_cd.elf`, `fixup_cd.dat` | The Raspberry Pi GPU firmware that starts the Pi |
   | `LICENCE.broadcom` | That firmware's licence |
   | `config.txt` | Tells the firmware to load `app.img` |
   | `app.img` | pass_man itself |
   | `README.md`, `LICENSE-MIT`, `LICENSE-APACHE` | This file and pass_man's licences (optional on the card) |

   If the card was used for another Pi system, remove any old `kernel*.img`, `start.elf` and `fixup.dat`.

4. **Eject the card**, put it in the Pi, fit the Pirate Audio hat and connect the USB port to your computer.

The screen lights about 1.3 s after power-on. On the first start pass_man makes two empty 4 MiB vault files,
`VAULT.BIN` and `VAULT2.BIN`, on the card and runs in **demo mode** (a sample login and text item, "demo" in each header) until you set up a vault.

## Setting up the vault

Setting up is done on the console, a serial terminal over the same USB cable:

- *macOS*: `screen /dev/cu.usbmodempass_man1 115200` (quit with Ctrl-A then K).
- *Linux*: `screen /dev/ttyACM0 115200` (you may need to be in the `dialout` group).
- *Windows*: open the new COM port (Device Manager → Ports) in PuTTY or another terminal, at 115200.

Opening the console shows the log since start-up, then a prompt. While the vault is open, any program on the
computer could use the console too, so the first thing you type brings up **Allow the console?** on the screen:
press X to allow it (or Y to refuse), then type again. Unlocking with the passphrase on the console allows it
as well. The permission ends when you close the terminal, when the vault locks, and after 10 minutes without
use, when the vault also locks itself. `update` and `wipe` ask on the device every time. Type `setup`. It asks for:

- a **recovery passphrase** (12 characters or more), which unlocks the vault from the console, and
- a **PIN**: 8 presses of the hat's buttons, written with their letters `A`, `B`, `X` and `Y`, e.g. `ABXYYXBA`.

Each is typed twice, and either may be left empty. With a PIN, the screen asks for it at every start. With
neither, the vault opens by itself and anyone holding the card can read it.

After two wrong PINs, each try waits, starting at 2 s and doubling up to an hour; wrong passphrases on
the console cost the same waits. With a passphrase set, ten
wrong PINs turn the PIN off until you unlock with the passphrase and set a new one with `pin`.
`pin` and `passphrase` change a secret (or remove it, left empty); each also asks for the other secret as it is
now, then seals the vault under a new key and erases the old copy. If both are lost,
`wipe` erases the vault so you can start again; nothing in it can be recovered.

Then add entries: `add` makes a login (name, username, password) or a text item (several lines; end it with a
line holding only `.`). `list` numbers the entries and typing a number opens one. `help` lists every command and
`guide` prints the on-device guide. Each change is saved to the card as soon as you type it.

## Using it

The four buttons sit at the screen's corners:

| Button | Job |
| --- | --- |
| A (top left) | up |
| B (bottom left) | down |
| X (top right) | open / select |
| Y (bottom right) | back (on Home, locks the vault) |

- **Logins**: click the username box on your computer, open the login and press X three times: it types the
  username, presses Tab, then types the password. The password is never drawn on the screen.
- **Text items**: click where the text should go, open the item and press X; it types it all. Any button stops
  typing.

pass_man types as a US-layout keyboard. On a computer set to another layout, symbols may come out wrong. On
macOS, the Keyboard Setup Assistant appears the first time; [BUILD.md](BUILD.md#the-keyboard) shows how to tell
it the layout once.

## The Pirate Audio hat

Pimoroni's Pirate Audio is a family of Raspberry Pi hats built around an audio board, a 1.3" IPS screen and four
buttons. pass_man drives the screen and buttons directly:

- **Screen**: ST7789 240×240 panel on SPI0 (chip select CE1/GPIO 7, data/command GPIO 9, backlight GPIO 13). Its
  backlight comes on once the screen answers, so a dark screen means the app didn't start.
- **Buttons**: GPIO 5 (A), 6 (B), 16 (X) and 24 or 20 (Y), active low.
- **Audio** (I2S on GPIO 18, 19 and 21; amplifier enable on 25): not used.

The hat covers the whole header, so nothing else needs wiring. The UART pins (GPIO 14/15) are not used.

## Updating

With a release zip: copy the new `app.img` over the old one on the card (keep the old one as `app.bak` if you
like). Your vault, in `VAULT.BIN` or `VAULT2.BIN`, stays as it is.

When building from source, `tools/deploy.sh` sends a new build over USB while the vault is open (see
[BUILD.md](BUILD.md#deploying-over-usb)). The app saves the old image as `app.bak`. If a new build won't start, put
the card in a computer and rename `app.bak` to `app.img`.

## Backing up

The whole vault is in `VAULT.BIN` or `VAULT2.BIN` on the card (it moves between them when a secret changes or an
entry is deleted); it is encrypted (Argon2id and XChaCha20-Poly1305). Copying both somewhere safe is a backup. A backup made before you change a secret
still opens with the old one, so replace old backups after a change. A copy can be attacked offline, though, and an 8-button PIN alone is weak against that:
the device's waits protect only the card in the device. A long recovery passphrase is what protects a copy.

## Building from source

[BUILD.md](BUILD.md) lists the tools. In short: `tools/pi-zero-image.sh` builds `app.img` and gathers the card's
files in `target/pi-zero-boot/`, and `ci/check-all.sh` runs every check, including a boot in QEMU. GitHub Actions
runs the same checks on each push and pull request (`.github/workflows/ci.yml`). Pushing a tag such as `v0.1.0`
on a commit whose CI run on `main` has passed builds and publishes a release
(`tools/release.sh 1.2.0` tags and pushes) (`.github/workflows/release.yml`); a tag with a hyphen (`v0.2.0-rc1`) becomes a
pre-release.

## Licence

pass_man is dual-licensed under the [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) licence, at your choice.
The GPU firmware in each release (`bootcode.bin`, `start_cd.elf`, `fixup_cd.dat`) is Broadcom's and Raspberry
Pi's, redistributed under `LICENCE.broadcom`.
