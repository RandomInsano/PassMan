# Status

Target: a bare-metal Raspberry Pi Zero / Zero W (BCM2835) with a Pimoroni Pirate Audio hat. Later boards
(an ESP32, for one) get their own crate in `boards/`; the core stays portable through `embedded-hal`.

## Core (`core/`)

| Module | State | Notes |
| --- | --- | --- |
| `bring_up` | ✅ | `RebootSchedule`: feed the hardware watchdog until two minutes pass, then reset. |
| `command_line` | ✅ | Typed bytes to console commands; `reboot` so far. Overlong lines are reported, never cut down. |
| `crc32` | ✅ | IEEE CRC-32, bitwise, for image transfers. |
| `debounce` | ✅ | A button's level counts once readings agree for 20 ms; one event per press. |
| `entry_store` | 🚧 | Logins (name ≤ 32 bytes, username and password ≤ 1024) packed into one fixed buffer behind 16-bit lengths; refused when too long or full; zeroed on drop; Debug never shows a password. Made-up `EXAMPLES` (`hello`/`world`, ...). Remaining work: text items (multi-line notes to type out); the encrypted vault on storage, replacing the examples. |
| `fixed_vec` | ✅ | Heap-free vector with a compile-time capacity. |
| `image_transfer` | ✅ | The loader's protocol: `PMLD` header, length, CRC-32, image; bounded before any write. |
| `log_buffer` | ✅ | Bounded log text that waits for a console; drops and counts what doesn't fit. |
| `platform` | 🚧 | `Clock` and `Entropy`. Remaining work: a storage trait (likely `embedded-storage`'s `NorFlash`). |
| `quick_menu` | 🚧 | Four-key menu on a 240×240 `embedded-graphics` target: entry list (wraps around), entry view with the password hidden until shown, long entries scrolled a page at a time, each key's action in its corner. Remaining work: a sibling list of text items; typing the chosen item over USB as a keyboard; hide a shown password after a timeout. |

## Pi Zero board (`boards/pi-zero/`)

| Part | State | Notes |
| --- | --- | --- |
| Boot (`boot.rs`, `app.x`, `loader.x`) | ✅ | Unaligned access, I-cache, VFP, stack, `.bss`; `PMAP` marker word; `LoadRegion` and the jump to the app. Loader-to-app chain boots in QEMU. |
| Loader (`bin/loader.rs`) | 🚧 | Takes an app over USB (`image_transfer`), else starts the card's `app.img`; works on hardware (2026-12-01). Remaining work: signature check or leave out of releases; write good images back to the SD card once there is a driver; updating the loader itself over USB. |
| Deploy (`tools/deploy.sh`) | ✅ | Build, `reboot` the app, send the image to the loader, confirm the app is back; `--serve` loops. Under a second on hardware. |
| GPIO (`gpio.rs`) | ✅ | `embedded-hal` `OutputPin`/`InputPin`, pull-ups. Untested on hardware. |
| System timer (`timer.rs`) | ✅ | `Clock` and `embedded-hal` `DelayNs`. |
| UART0 (`uart.rs`) | 🚧 | The console: GPIO 14/15, 115200 8N1, non-blocking transmit, receive. Remaining work: first run on hardware. |
| Log (`log.rs`) | ✅ | One static `LogBuffer` behind a critical section; `log_line!`. |
| Mailbox (`mailbox.rs`) | 🚧 | Powers the USB domain on. Remaining work: first run on hardware. |
| Watchdog (`watchdog.rs`) | 🚧 | Two-minute bring-up reboot verified in QEMU. Remaining work: confirm on hardware that feeding holds off the reset (QEMU resets as soon as it is armed). |
| Status lights (`status_light.rs`) | 🚧 | ACT LED (GPIO 47) and hat backlight blink together: slow alive, fast USB fault; steady lit means stuck before the main loop. Once the display starts the backlight stays lit and only the ACT LED blinks. Remaining work: first run on hardware. |
| Pirate Audio buttons (`pirate_audio.rs`) | 🚧 | Debounced (`debounce`) and mapped to menu keys: A up, B down, X select, Y back (GPIO 24, or 20 on older boards); each press logged. Remaining work: first run on hardware. |
| SPI0 (`spi.rs`) | 🚧 | `embedded-hal` `SpiBus`: polled, mode 0, core clock / 16; every wait gives up after 10 ms without progress. Remaining work: first run on hardware. |
| Display (`pirate_audio.rs`) | 🚧 | `mipidsi` ST7789 (240×240, inverted, rotated 90°) over `embedded-hal-bus` `ExclusiveDevice` (CS GPIO 7, DC GPIO 9); draws the `quick_menu`; backlight steady once started. Entries in a 256 KiB static. Remaining work: first run on hardware (orientation, colours and SPI clock are unverified). |
| USB driver (`dwc2.rs`) | 🚧 | `usb-device` `UsbBus` for the DWC2 core: slave mode, polled, full speed, 4 endpoints, PHY chosen as Linux does. Remaining work: macOS gets no answer to `SET_ADDRESS` (transaction error); debug through the UART log. |
| Console (`console.rs`) | 🚧 | UART console drains the log and echoes typing; the USB CDC link runs beside it, echoing and logging its state. Remaining work: the password-management text interface. |
| SD card storage | 🚧 | Remaining work: an SD host (EMMC) driver exposing a raw region as `NorFlash`, then a wear-spreading log-structured vault (entries and multi-line notes), encrypted. |
