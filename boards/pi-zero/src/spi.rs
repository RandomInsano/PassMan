//! SPI0 as an `embedded-hal` [`SpiBus`]: polled, mode 0, MOSI on GPIO 10 and the clock on GPIO 11.
//!
//! Chip select is left to the caller (`embedded-hal-bus`'s `ExclusiveDevice` with a GPIO), so the
//! peripheral's own chip-select lines stay unused. The transfer follows the datasheet's polled
//! sequence (section 10.6.1): clear the FIFOs and set TA, feed the transmit FIFO while draining the
//! receive FIFO, wait for DONE, clear TA. Every wait gives up after [`STALL_MICROS`] without
//! progress, so a missing peripheral (as in QEMU) is an error, not a hang.

use embedded_hal::spi::{self, ErrorKind, ErrorType, SpiBus};
use pass_man_core::platform::Clock;

use crate::gpio::{Function, Line};
use crate::mmio::spi0;
use crate::timer::SystemTimer;

/// Clear both FIFOs (CS register bits 5:4).
const CLEAR_FIFOS: u32 = 0b11 << 4;
/// Transfer active: the peripheral clocks while set.
const TRANSFER_ACTIVE: u32 = 1 << 7;
/// The transfer is complete (transmit FIFO empty, last byte clocked).
const DONE: u32 = 1 << 16;
/// The receive FIFO holds at least one byte.
const RECEIVE_HAS_DATA: u32 = 1 << 17;
/// The transmit FIFO can take a byte.
const TRANSMIT_HAS_ROOM: u32 = 1 << 18;

/// The core clock divided by this is the SPI clock: 15.6 MHz at the 250 MHz default, 25 MHz if the
/// firmware runs the core at 400 MHz. The ST7789 takes up to 62.5 MHz for writes.
const CLOCK_DIVIDER: u32 = 16;
/// Bytes in flight at most, so the receive FIFO never fills and stalls the transfer.
const IN_FLIGHT_BYTES: usize = 16;
/// How long a wait may go without progress before the transfer fails.
const STALL_MICROS: u64 = 10_000;
/// Bytes per chunk of an in-place transfer.
const IN_PLACE_CHUNK_BYTES: usize = 16;

/// The SPI0 peripheral.
#[derive(Debug)]
pub struct Spi0 {
    clock: SystemTimer,
}

/// Why a transfer failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpiError {
    /// The peripheral stopped making progress (or isn't there).
    Stalled,
}

/// The last time a transfer made progress.
#[derive(Debug, Clone, Copy)]
struct Progress {
    at_micros: u64,
}

impl Spi0 {
    /// Connects SPI0 to GPIO 10 and 11, mode 0. GPIO 9 (MISO) stays free: the Pirate Audio uses it
    /// as the display's data/command line.
    pub fn init(clock: SystemTimer) -> Self {
        Line::fixed::<10>().select(Function::Alternate0);
        Line::fixed::<11>().select(Function::Alternate0);
        spi0::CLOCK_DIVIDER.write(CLOCK_DIVIDER);
        spi0::CONTROL_STATUS.write(CLEAR_FIFOS);
        Self { clock }
    }

    /// Clocks out `outgoing` (zeros past its end) while storing received bytes in `incoming`
    /// (dropped past its end), for the longer of the two.
    fn exchange(&mut self, outgoing: &[u8], incoming: &mut [u8]) -> Result<(), SpiError> {
        spi0::CONTROL_STATUS.write(CLEAR_FIFOS | TRANSFER_ACTIVE);
        let result = self
            .pump(outgoing, incoming)
            .and_then(|()| self.wait_until_done());
        spi0::CONTROL_STATUS.write(0);
        result
    }

    fn pump(&mut self, outgoing: &[u8], incoming: &mut [u8]) -> Result<(), SpiError> {
        let length = outgoing.len().max(incoming.len());
        let (mut sent, mut received) = (0_usize, 0_usize);
        let mut progress = Progress::now(&self.clock);
        while received < length {
            let status = spi0::CONTROL_STATUS.read();
            let room = sent < length && sent.saturating_sub(received) < IN_FLIGHT_BYTES;
            let can_send = room && status & TRANSMIT_HAS_ROOM != 0;
            if can_send {
                let byte = outgoing.get(sent).copied().unwrap_or(0);
                spi0::FIFO.write(u32::from(byte));
                sent = sent.saturating_add(1);
            }
            let can_receive = status & RECEIVE_HAS_DATA != 0;
            if can_receive {
                let [byte, ..] = spi0::FIFO.read().to_le_bytes();
                if let Some(slot) = incoming.get_mut(received) {
                    *slot = byte;
                }
                received = received.saturating_add(1);
            }
            if can_send || can_receive {
                progress = Progress::now(&self.clock);
            } else {
                progress.check_stalled(&self.clock)?;
            }
        }
        Ok(())
    }

    fn wait_until_done(&self) -> Result<(), SpiError> {
        let progress = Progress::now(&self.clock);
        while spi0::CONTROL_STATUS.read() & DONE == 0 {
            progress.check_stalled(&self.clock)?;
        }
        Ok(())
    }
}

impl Progress {
    fn now(clock: &SystemTimer) -> Self {
        Self {
            at_micros: clock.now_micros(),
        }
    }

    /// Fails once [`STALL_MICROS`] have passed since the last progress.
    fn check_stalled(&self, clock: &SystemTimer) -> Result<(), SpiError> {
        if clock.now_micros().saturating_sub(self.at_micros) > STALL_MICROS {
            return Err(SpiError::Stalled);
        }
        Ok(())
    }
}

impl spi::Error for SpiError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Stalled => ErrorKind::Other,
        }
    }
}

impl ErrorType for Spi0 {
    type Error = SpiError;
}

impl SpiBus for Spi0 {
    fn read(&mut self, words: &mut [u8]) -> Result<(), SpiError> {
        self.exchange(&[], words)
    }

    fn write(&mut self, words: &[u8]) -> Result<(), SpiError> {
        self.exchange(words, &mut [])
    }

    fn transfer(&mut self, read: &mut [u8], write: &[u8]) -> Result<(), SpiError> {
        self.exchange(write, read)
    }

    /// In chunks: each chunk's outgoing bytes are copied before its replies overwrite them.
    fn transfer_in_place(&mut self, words: &mut [u8]) -> Result<(), SpiError> {
        for chunk in words.chunks_mut(IN_PLACE_CHUNK_BYTES) {
            let mut outgoing = [0_u8; IN_PLACE_CHUNK_BYTES];
            let outgoing = outgoing.get_mut(..chunk.len()).unwrap_or_default();
            outgoing.copy_from_slice(chunk);
            self.exchange(outgoing, chunk)?;
        }
        Ok(())
    }

    /// Every transfer already waits for DONE.
    fn flush(&mut self) -> Result<(), SpiError> {
        Ok(())
    }
}
