//! The PL011 UART on GPIO 14 (TX) and 15 (RX): the console, on hardware through a 3.3 V USB-serial
//! adapter (wiring in docs/serial-wiring.html), in QEMU on the terminal running it.

use core::fmt;

use embedded_hal::delay::DelayNs;

use crate::gpio::{Function, Line, Pull};
use crate::mmio::uart0;

/// UART0 at 115200 baud, 8 data bits, no parity, one stop bit.
#[derive(Debug)]
pub struct Uart;

/// The transmit FIFO has no room right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Full;

/// The baud divisor for a 48 MHz UART clock (`init_uart_clock` in config.txt): 48 MHz / (16 × 115200)
/// = 26.042, so 26 and round(0.042 × 64) = 3.
const INTEGER_BAUD_DIVISOR: u32 = 26;
const FRACTIONAL_BAUD_DIVISOR: u32 = 3;

const TRANSMIT_FIFO_FULL: u32 = 1 << 5;
const RECEIVE_FIFO_EMPTY: u32 = 1 << 4;
const BUSY: u32 = 1 << 3;
const ENABLE_FIFOS: u32 = 1 << 4;
const EIGHT_DATA_BITS: u32 = 0b11 << 5;
const UART_ENABLE: u32 = 1;
const TRANSMIT_ENABLE: u32 = 1 << 8;
const RECEIVE_ENABLE: u32 = 1 << 9;
const ALL_INTERRUPTS: u32 = 0x7FF;

impl Uart {
    /// Routes GPIO 14 and 15 to UART0 and configures it.
    pub fn init(delay: &mut impl DelayNs) -> Self {
        uart0::CONTROL.write(0);
        for line in [Line::fixed::<14>(), Line::fixed::<15>()] {
            line.select(Function::Alternate0);
            line.set_pull(Pull::None, delay);
        }
        uart0::INTERRUPT_CLEAR.write(ALL_INTERRUPTS);
        uart0::INTEGER_BAUD.write(INTEGER_BAUD_DIVISOR);
        uart0::FRACTIONAL_BAUD.write(FRACTIONAL_BAUD_DIVISOR);
        uart0::LINE_CONTROL.write(ENABLE_FIFOS | EIGHT_DATA_BITS);
        uart0::CONTROL.write(UART_ENABLE | TRANSMIT_ENABLE | RECEIVE_ENABLE);
        Self
    }

    /// Queues `byte` if the transmit FIFO has room; never waits.
    pub fn try_write_byte(&mut self, byte: u8) -> Result<(), Full> {
        if uart0::FLAGS.read() & TRANSMIT_FIFO_FULL != 0 {
            return Err(Full);
        }
        uart0::DATA.write(u32::from(byte));
        Ok(())
    }

    /// Waits until every queued byte has left the shift register.
    pub fn wait_until_sent(&mut self) {
        while uart0::FLAGS.read() & BUSY != 0 {
            core::hint::spin_loop();
        }
    }

    /// The next received byte, if one is waiting. Error flags in the data register are dropped.
    pub fn read_byte(&mut self) -> Option<u8> {
        if uart0::FLAGS.read() & RECEIVE_FIFO_EMPTY != 0 {
            return None;
        }
        u8::try_from(uart0::DATA.read() & 0xFF).ok()
    }

    fn write_byte(&mut self, byte: u8) {
        while uart0::FLAGS.read() & TRANSMIT_FIFO_FULL != 0 {
            core::hint::spin_loop();
        }
        uart0::DATA.write(u32::from(byte));
    }
}

impl fmt::Write for Uart {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            if byte == b'\n' {
                self.write_byte(b'\r');
            }
            self.write_byte(byte);
        }
        Ok(())
    }
}
