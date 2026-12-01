//! The BCM2835 power-management watchdog: resets the whole chip when its countdown reaches zero.
//!
//! Register layout and magic values come from the Linux `bcm2835_wdt` driver; the datasheet omits
//! this block. After a reset the boot ROM runs again, so with `rpiboot` waiting on the host the board
//! fetches the latest build.

use crate::mmio::power_management;

/// Every write to a power-management register must carry this in its top byte.
const PASSWORD: u32 = 0x5A00_0000;
/// Bits 4-5 of the reset control register choose what the watchdog does on expiry.
const RESET_CONFIG_MASK: u32 = 0b11 << 4;
/// Reads return the register's bits without the password byte.
const VALUE_MASK: u32 = 0x00FF_FFFF;
const RESET_CONFIG_FULL_RESET: u32 = 0b10 << 4;
/// The countdown field is 20 bits of 16 µs ticks, so the longest timeout is just under 17 s.
const MAX_TICKS: u32 = 0xF_FFFF;
const MICROS_PER_TICK: u32 = 16;
/// The shortest countdown that still resets reliably, used to reset now.
const RESET_NOW_TICKS: u32 = 10;

/// The chip's watchdog.
#[derive(Debug)]
pub struct Watchdog;

impl Watchdog {
    /// Restarts the countdown: the chip resets unless this is called again within `timeout_micros`
    /// (capped at about 16.7 s).
    ///
    /// With the `qemu` feature this does nothing: QEMU's model resets the machine the moment the
    /// watchdog is armed instead of counting down, so hang protection can't be emulated.
    pub fn feed(&mut self, timeout_micros: u32) {
        let ticks = (timeout_micros / MICROS_PER_TICK).clamp(RESET_NOW_TICKS, MAX_TICKS);
        if cfg!(not(feature = "qemu")) {
            Self::arm(ticks);
        }
    }

    /// Resets the chip within a few hundred microseconds.
    pub fn reset_now(&mut self) -> ! {
        Self::arm(RESET_NOW_TICKS);
        loop {
            core::hint::spin_loop();
        }
    }

    fn arm(ticks: u32) {
        power_management::WATCHDOG.write(PASSWORD | ticks);
        let reset_control =
            power_management::RESET_CONTROL.read() & VALUE_MASK & !RESET_CONFIG_MASK;
        power_management::RESET_CONTROL.write(PASSWORD | reset_control | RESET_CONFIG_FULL_RESET);
    }
}
