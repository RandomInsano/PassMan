//! Every BCM2835 register this firmware touches, and the only `unsafe` in the crate.
//!
//! Addresses are ARM physical addresses from the BCM2835 ARM Peripherals datasheet (peripheral base
//! 0x2000_0000) unless a block says otherwise. [`Register`] can only be built here, from the constants
//! and functions below, so its safe `read` and `write` can only reach device registers, never
//! Rust-owned memory. [`PropertyBuffer`] is the one piece of RAM shared with the GPU.
#![expect(
    unsafe_code,
    reason = "volatile access to fixed device registers; see each SAFETY comment"
)]

use core::ptr;
#[cfg(not(feature = "qemu"))]
use core::sync::atomic::{Ordering, compiler_fence};

const PERIPHERAL_BASE: usize = 0x2000_0000;

/// One 32-bit device register.
#[derive(Debug, Clone, Copy)]
pub struct Register {
    address: usize,
}

impl Register {
    const fn at(offset_from_peripheral_base: usize) -> Self {
        Self {
            address: PERIPHERAL_BASE.wrapping_add(offset_from_peripheral_base),
        }
    }

    /// Reads the register.
    pub fn read(self) -> u32 {
        // SAFETY: `address` is a fixed, aligned BCM2835 device register (only constants below build a
        // Register), mapped for the whole run with the MMU off; device memory is outside Rust's model.
        unsafe { ptr::read_volatile(ptr::with_exposed_provenance::<u32>(self.address)) }
    }

    /// Writes the register.
    pub fn write(self, value: u32) {
        // SAFETY: as in `read`.
        unsafe { ptr::write_volatile(ptr::with_exposed_provenance_mut::<u32>(self.address), value) }
    }
}

/// GPIO (datasheet section 6).
pub mod gpio {
    use super::Register;

    /// Function select for pins 0-9, 10-19, ... 50-53.
    pub const FUNCTION_SELECT: [Register; 6] = [
        Register::at(0x20_0000),
        Register::at(0x20_0004),
        Register::at(0x20_0008),
        Register::at(0x20_000C),
        Register::at(0x20_0010),
        Register::at(0x20_0014),
    ];
    /// Output set for pins 0-31 and 32-53.
    pub const SET: [Register; 2] = [Register::at(0x20_001C), Register::at(0x20_0020)];
    /// Output clear for pins 0-31 and 32-53.
    pub const CLEAR: [Register; 2] = [Register::at(0x20_0028), Register::at(0x20_002C)];
    /// Pin level for pins 0-31 and 32-53.
    pub const LEVEL: [Register; 2] = [Register::at(0x20_0034), Register::at(0x20_0038)];
    /// Pull-up/down control.
    pub const PULL: Register = Register::at(0x20_0094);
    /// Pull-up/down clock for pins 0-31 and 32-53.
    pub const PULL_CLOCK: [Register; 2] = [Register::at(0x20_0098), Register::at(0x20_009C)];
}

/// The PL011 UART, UART0 (datasheet section 13): the console.
pub mod uart0 {
    use super::Register;

    pub const DATA: Register = Register::at(0x20_1000);
    pub const FLAGS: Register = Register::at(0x20_1018);
    pub const INTEGER_BAUD: Register = Register::at(0x20_1024);
    pub const FRACTIONAL_BAUD: Register = Register::at(0x20_1028);
    pub const LINE_CONTROL: Register = Register::at(0x20_102C);
    pub const CONTROL: Register = Register::at(0x20_1030);
    pub const INTERRUPT_CLEAR: Register = Register::at(0x20_1044);
}

/// SPI0, the "SPI master" (datasheet section 10.5): the Pirate Audio's display.
pub mod spi0 {
    use super::Register;

    pub const CONTROL_STATUS: Register = Register::at(0x20_4000);
    pub const FIFO: Register = Register::at(0x20_4004);
    pub const CLOCK_DIVIDER: Register = Register::at(0x20_4008);
}

/// The Arasan SD host controller, "EMMC" (datasheet section 5, which leaves out the bits an SDHCI
/// 3.0 host defines; see `emmc.rs`): the SD card slot.
pub mod emmc {
    use super::Register;

    pub const BLOCK_SIZE_COUNT: Register = Register::at(0x30_0004);
    pub const ARGUMENT: Register = Register::at(0x30_0008);
    pub const COMMAND: Register = Register::at(0x30_000C);
    pub const RESPONSE_0: Register = Register::at(0x30_0010);
    pub const DATA: Register = Register::at(0x30_0020);
    pub const STATUS: Register = Register::at(0x30_0024);
    pub const CONTROL_0: Register = Register::at(0x30_0028);
    pub const CONTROL_1: Register = Register::at(0x30_002C);
    pub const INTERRUPT: Register = Register::at(0x30_0030);
    pub const INTERRUPT_MASK: Register = Register::at(0x30_0034);
    pub const INTERRUPT_ENABLE: Register = Register::at(0x30_0038);
}

/// The hardware random number generator. Not in the datasheet; layout and start-up from the Linux
/// `bcm2835-rng` driver.
pub mod rng {
    use super::Register;

    pub const CONTROL: Register = Register::at(0x10_4000);
    pub const STATUS: Register = Register::at(0x10_4004);
    pub const DATA: Register = Register::at(0x10_4008);
}

/// The free-running 1 MHz system timer (datasheet section 12).
pub mod system_timer {
    use super::Register;

    pub const COUNTER_LOW: Register = Register::at(0x00_3004);
    pub const COUNTER_HIGH: Register = Register::at(0x00_3008);
}

/// Power management, home of the watchdog. Not in the datasheet; layout from the Linux
/// `bcm2835_wdt` driver.
pub mod power_management {
    use super::Register;

    pub const RESET_CONTROL: Register = Register::at(0x10_001C);
    pub const WATCHDOG: Register = Register::at(0x10_0024);
}

/// The ARM-to-VideoCore mailbox 0 (not in the datasheet; layout from the Raspberry Pi firmware wiki
/// "Mailboxes" page and the Linux `bcm2835-mailbox` driver).
#[cfg(not(feature = "qemu"))]
pub mod mailbox {
    use super::Register;

    pub const READ: Register = Register::at(0x00_B880);
    pub const STATUS: Register = Register::at(0x00_B898);
    pub const WRITE: Register = Register::at(0x00_B8A0);
}

/// The Synopsys DesignWare USB 2.0 OTG core ("DWC2") at 0x2098_0000. The datasheet only names it;
/// offsets and bits come from the Linux `drivers/usb/dwc2/hw.h`. QEMU builds don't use it: QEMU's
/// model only acts as a USB host.
#[cfg(not(feature = "qemu"))]
pub mod usb {
    use super::Register;

    const BASE: usize = 0x98_0000;

    const fn at(offset: usize) -> Register {
        Register::at(BASE.wrapping_add(offset))
    }

    /// The registers of one endpoint in one direction.
    #[derive(Debug, Clone, Copy)]
    pub struct EndpointRegisters {
        pub control: Register,
        pub interrupt: Register,
        pub transfer_size: Register,
        /// IN endpoints only: free space in the endpoint's transmit FIFO, in words.
        pub fifo_status: Register,
    }

    pub const AHB_CONFIG: Register = at(0x008);
    pub const USB_CONFIG: Register = at(0x00C);
    pub const RESET_CONTROL: Register = at(0x010);
    pub const INTERRUPT_STATUS: Register = at(0x014);
    pub const INTERRUPT_MASK: Register = at(0x018);
    pub const RECEIVE_STATUS_READ: Register = at(0x01C);
    pub const RECEIVE_STATUS_POP: Register = at(0x020);
    pub const RECEIVE_FIFO_SIZE: Register = at(0x024);
    pub const NON_PERIODIC_TRANSMIT_FIFO_SIZE: Register = at(0x028);
    pub const SYNOPSYS_ID: Register = at(0x040);
    pub const HARDWARE_CONFIG_2: Register = at(0x048);
    pub const HARDWARE_CONFIG_3: Register = at(0x04C);
    pub const HARDWARE_CONFIG_4: Register = at(0x050);
    pub const DEVICE_CONFIG: Register = at(0x800);
    pub const DEVICE_CONTROL: Register = at(0x804);
    pub const DEVICE_STATUS: Register = at(0x808);
    pub const DEVICE_IN_ENDPOINT_MASK: Register = at(0x810);
    pub const DEVICE_ALL_ENDPOINTS_MASK: Register = at(0x81C);
    pub const POWER_AND_CLOCK_GATING: Register = at(0xE00);

    /// The transmit FIFO size register of IN endpoint `number` (1-15; the number is masked to 4
    /// bits and 0 maps to endpoint 15's slot, so callers pass 1-15).
    pub fn transmit_fifo_size(number: u8) -> Register {
        let slot = usize::from(number.wrapping_sub(1) & 0xF);
        at(0x104_usize.wrapping_add(slot.wrapping_mul(4)))
    }

    /// IN endpoint `number` (masked to 0-15).
    pub fn in_endpoint(number: u8) -> EndpointRegisters {
        endpoint(0x900, number)
    }

    /// OUT endpoint `number` (masked to 0-15).
    pub fn out_endpoint(number: u8) -> EndpointRegisters {
        endpoint(0xB00, number)
    }

    /// The data FIFO of endpoint `number` (masked to 0-15): writes go to that IN endpoint's transmit
    /// FIFO; reads (of any number) pop the shared receive FIFO.
    pub fn fifo(number: u8) -> Register {
        let index = usize::from(number & 0xF);
        at(0x1000_usize.wrapping_add(index.wrapping_mul(0x1000)))
    }

    fn endpoint(block: usize, number: u8) -> EndpointRegisters {
        let base = block.wrapping_add(usize::from(number & 0xF).wrapping_mul(0x20));
        EndpointRegisters {
            control: at(base),
            interrupt: at(base.wrapping_add(0x08)),
            transfer_size: at(base.wrapping_add(0x10)),
            fifo_status: at(base.wrapping_add(0x18)),
        }
    }
}

/// A mailbox property message, in RAM shared with the GPU, which writes its reply in place.
///
/// Every access is volatile, so the compiler neither drops writes the GPU must see nor caches words
/// the GPU rewrote. The data cache is off, so no cache maintenance is needed.
#[cfg(not(feature = "qemu"))]
#[derive(Debug)]
#[repr(C, align(16))]
pub struct PropertyBuffer {
    words: [u32; 8],
}

#[cfg(not(feature = "qemu"))]
impl PropertyBuffer {
    /// GPU bus addresses of ARM RAM go through the L2-coherent alias on the BCM2835.
    const BUS_ALIAS: u32 = 0x4000_0000;

    /// A zeroed message.
    pub const fn new() -> Self {
        Self { words: [0; 8] }
    }

    /// Writes word `index`; out of range does nothing.
    pub fn set(&mut self, index: usize, value: u32) {
        if let Some(word) = self.words.get_mut(index) {
            // SAFETY: `word` is a valid, aligned, exclusive reference.
            unsafe { ptr::write_volatile(word, value) }
        }
    }

    /// Reads word `index`.
    pub fn get(&self, index: usize) -> Option<u32> {
        let word = self.words.get(index)?;
        // SAFETY: `word` is a valid, aligned reference.
        Some(unsafe { ptr::read_volatile(word) })
    }

    /// The address the GPU uses for this buffer, 16-byte aligned. Orders all buffer writes before
    /// the caller's next register access.
    pub fn bus_address(&self) -> Option<u32> {
        compiler_fence(Ordering::SeqCst);
        let address = u32::try_from(ptr::from_ref(self).expose_provenance()).ok()?;
        Some(address | Self::BUS_ALIAS)
    }
}

#[cfg(not(feature = "qemu"))]
impl Default for PropertyBuffer {
    fn default() -> Self {
        Self::new()
    }
}
