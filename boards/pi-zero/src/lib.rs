//! The pass_man board support for a bare-metal Raspberry Pi Zero (BCM2835) with a Pimoroni Pirate
//! Audio hat: the drivers and services the `app` binary is built from.
//!
//! This is the only code that touches the hardware. Drivers implement `embedded-hal`, `usb-device`
//! and the traits in `pass_man_core::platform`; the decisions live in `pass_man_core`. Lints are set
//! for the library and both binaries in Cargo.toml.
#![no_std]

#[macro_use]
pub mod log;

pub mod boot;
pub mod console;
#[cfg(not(feature = "qemu"))]
pub mod dwc2;
pub mod emmc;
pub mod firmware_update;
pub mod gpio;
pub mod interrupts;
#[cfg(not(feature = "qemu"))]
pub mod mailbox;
pub mod mmio;
pub mod pirate_audio;
pub mod rng;
pub mod spi;
pub mod storage;
pub mod timer;
pub mod uart;
pub mod vault_session;
pub mod vault_store;
pub mod watchdog;

use core::panic::PanicInfo;

/// The hardware watchdog resets the board if a main loop stalls this long.
pub const HANG_TIMEOUT_MICROS: u32 = 10_000_000;

/// Writes the panic straight to UART0, then waits for the watchdog, which is no longer fed, to
/// reset the board.
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    use core::fmt::Write;
    let _ = writeln!(uart::Uart, "\npanic: {info}");
    loop {
        core::hint::spin_loop();
    }
}
