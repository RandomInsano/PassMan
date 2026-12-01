# Status

Target: a bare-metal Raspberry Pi Zero / Zero W (BCM2835) with a Pimoroni Pirate Audio hat. Later boards
(an ESP32, for one) get their own crate in `boards/`; the core stays portable through `embedded-hal`.

## Core (`core/`)

| Module | State | Notes |
| --- | --- | --- |
| `bring_up` | ✅ | `RebootSchedule`: feed the hardware watchdog until two minutes pass, then reset. |
| `crc32` | ✅ | IEEE CRC-32, bitwise, for image transfers. |
| `debounce` | ✅ | A button's level counts once readings agree for 20 ms; one event per press. |
| `entry_store` | ✅ | Logins (name ≤ 32 bytes, username and password ≤ 1024) and text items (multi-line, ≤ 32 KiB) packed into one fixed buffer, each record under a lasting `EntryId` and kept in id order; `encode`/`decode` give the canonical form the vault seals (`decode` rechecks every limit); refused when too long or full; replace and remove zero freed bytes; Debug never shows a secret. Made-up `EXAMPLES` for tests. |
| `fixed_vec` | ✅ | Heap-free vector with a compile-time capacity. |
| `image_transfer` | ✅ | The loader's protocol: `PMLD` header, length, CRC-32, image; bounded before any write. |
| `keyboard` | ✅ | Text to USB boot-keyboard reports, US layout (printable ASCII, tab, newline as Enter): press then all-keys-up per character; a text with any other character is refused before anything is typed; stopping lets go of a held key first. |
| `log_buffer` | ✅ | Bounded log text that waits for a console; drops and counts what doesn't fit. |
| `platform` | 🚧 | `Clock` and `Entropy`. Remaining work: a storage trait (likely `embedded-storage`'s `NorFlash`). |
| `quick_menu` | 🚧 | Four-key menu on a 240×240 `embedded-graphics` target, behind a `Gate`: a setup screen before there is a vault; a lock screen taking an 8-press PIN (A, B, X, Y beside the keys; the PIN zeroed when dropped, never shown), with wrong-PIN tries left, "checking" and "PIN turned off"; once open, home (logins or text items), a list of each (wraps around). A login highlights its username, a `[tab]` row, a show/hide row and the password (hidden until shown); select sends the highlighted part and moves on to the next, so a whole login is select three times. A text item shows its lines and select sends it, returning to the list. Any key stops typing; long parts scroll a page at a time; each key's action in its corner. Remaining work: hide a shown password after a timeout; show typing progress and refusals on screen (only logged now). |
| `shell` | 🚧 | The console's 80s-style line terminal: `list`, `show`/`reveal`, `add login`, `add text` (lines ending at a lone `.`), `edit` (empty answers keep), `delete` (asks y/n), `setup` (passphrase and PIN, each typed twice, never echoed), `unlock` (passphrase), `lock`, `pin` (a new PIN), `reboot`, `help`; what is allowed follows the vault's `Access`. Backspace erases a whole character, ctrl-U the line, ctrl-C abandons; CR, LF and CRLF end a line; arrow keys are ignored; a full field rings the bell. Remaining work: changing the passphrase; locking after a spell without use. |
| `vault` | 🚧 | Random 256-bit vault key; entries sealed with XChaCha20-Poly1305 (fresh 192-bit nonce, entry id authenticated); the key sealed twice in a fixed-size `Header`, under Argon2id (`KdfCost::DEVICE`: 8 MiB, 3 passes) of the recovery passphrase (≥ 12 bytes) and of the button PIN; the PIN's copy dropped after `MAX_PIN_FAILURES` (10); derived keys and Argon2 memory zeroed after use. The PIN alphabet (`PIN_SYMBOLS`) and length (`PIN_LENGTH`, 8). A copy of the card can be attacked offline: the PIN's strength rests on the attempt limit while the card stays in the device. Remaining work: measuring Argon2's time on hardware (data cache off; 406 ms for two runs in QEMU). |

## Pi Zero board (`boards/pi-zero/`)

| Part | State | Notes |
| --- | --- | --- |
| Boot (`boot.rs`, `app.x`, `loader.x`) | ✅ | Unaligned access, I-cache, VFP, stack, `.bss`; `PMAP` marker word; `LoadRegion` and the jump to the app. Loader-to-app chain boots in QEMU. |
| Loader (`bin/loader.rs`) | 🚧 | Takes an app over USB (`image_transfer`) and saves it to the SD card's `APP.IMG` before starting it, so deploys survive a power cycle; else starts the card's `app.img`. Works on hardware (2026-12-01; the save checked in QEMU only). Remaining work: signature check or leave out of releases; first save on hardware (copy the new `loader.img` to the card once); updating the loader itself over USB. |
| Deploy (`tools/deploy.sh`) | ✅ | Build, `reboot` the app, send the image to the loader, confirm the app is back; `--serve` loops. Under a second on hardware. |
| GPIO (`gpio.rs`) | ✅ | `embedded-hal` `OutputPin`/`InputPin`, pull-ups. Untested on hardware. |
| System timer (`timer.rs`) | ✅ | `Clock` and `embedded-hal` `DelayNs`. |
| UART0 (`uart.rs`) | 🚧 | The console: GPIO 14/15, 115200 8N1, non-blocking transmit, receive. Remaining work: first run on hardware. |
| Log (`log.rs`) | ✅ | One static `LogBuffer` behind a critical section; `log_line!`. |
| Mailbox (`mailbox.rs`) | 🚧 | Powers the USB controller and SD card on; reads the SD host's clock rate. Remaining work: first run of the SD requests on hardware. |
| Watchdog (`watchdog.rs`) | 🚧 | Two-minute bring-up reboot verified in QEMU. Remaining work: confirm on hardware that feeding holds off the reset (QEMU resets as soon as it is armed). |
| Status lights (`status_light.rs`) | 🚧 | ACT LED (GPIO 47) and hat backlight blink together: slow alive, fast USB fault; steady lit means stuck before the main loop. Once the display starts the backlight stays lit and only the ACT LED blinks. Remaining work: first run on hardware. |
| Pirate Audio buttons (`pirate_audio.rs`) | 🚧 | Debounced (`debounce`) and mapped to menu keys: A up, B down, X select, Y back (GPIO 24, or 20 on older boards); each press logged. Remaining work: first run on hardware. |
| SPI0 (`spi.rs`) | 🚧 | `embedded-hal` `SpiBus`: polled, mode 0, core clock / 16; every wait gives up after 10 ms without progress. Remaining work: first run on hardware. |
| Display (`pirate_audio.rs`) | 🚧 | `mipidsi` ST7789 (240×240, inverted, unrotated: upright on hardware) over `embedded-hal-bus` `ExclusiveDevice` (CS GPIO 7, DC GPIO 9); draws the `quick_menu`; backlight steady once started. Entries in a 1 MiB static. Remaining work: confirm colours and the SPI clock on hardware (it starts and draws, 2026-12-01). |
| USB driver (`dwc2.rs`) | 🚧 | `usb-device` `UsbBus` for the DWC2 core: slave mode, polled, full speed, 4 endpoints, PHY chosen as Linux does. Remaining work: macOS gets no answer to `SET_ADDRESS` (transaction error); debug through the UART log. |
| Console (`console.rs`) | 🚧 | UART and USB consoles hand typed bytes to the `shell` (one shared session; its replies and echo go through the 64 KiB per-console log); the app's USB device is a composite (IADs) of the CDC serial port and a boot-protocol HID keyboard (IN endpoint 3, polled every 2 ms, about 250 characters a second) that types text items. Remaining work: first run of the keyboard on hardware (macOS's Keyboard Setup Assistant appears on first connect; check the port is still `/dev/cu.usbmodemapp1`); typing longer than the two-minute bring-up reboot gets cut off. |
| SD card (`emmc.rs`, `storage.rs`) | 🚧 | Polled driver for the Arasan "EMMC" host (GPIO 48-53, alternate 3; 1-bit bus, 25 MHz; register order and commands after bztsrc's `raspi3-tutorial` and `circle`, with `rpi-hal`'s two hardware fixes) as an `embedded-sdmmc` `BlockDevice`; FAT through `embedded-sdmmc`. Mounts the boot partition and writes files in QEMU (checked by `ci/check-boards.sh` with a `tools/make-test-card.sh` image). Remaining work: first run on hardware. |
| Hardware RNG (`rng.rs`) | 🚧 | The BCM2835 RNG as `Entropy`, started as Linux's `bcm2835-rng` does; a stalled generator is an error, never a stand-in value. Remaining work: first run on hardware. |
| Vault on the card (`vault_store.rs`, `vault_session.rs`) | 🚧 | `VAULT.BIN` (4 MiB, made once, all 0xFF) in the boot partition, presented to `sequential-storage`'s map as NOR flash (64 KiB pages) and run with `embassy_futures::block_on`; the header, the PIN failure count (written before each attempt is checked) and one sealed item per entry, each change written at once. Argon2id runs with the watchdog at 16 s and logs its time. `ci/qemu-vault-test.py` makes a vault in QEMU, reboots and opens it again. Remaining work: first run on hardware (Argon2's time and the watchdog); the two-minute bring-up reboot locks the vault each time. |
