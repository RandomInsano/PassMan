//! The SD card slot, through the Arasan "EMMC" SD host controller, as an `embedded-sdmmc`
//! [`BlockDevice`].
//!
//! Polled, one 512-byte block per command, on a 1-bit bus at up to 25 MHz: about 3 MB/s, plenty for
//! a vault file and an app image. Register order, command codes and the clock set-up follow two
//! hardware-tested bare-metal drivers, bztsrc's `raspi3-tutorial` (`0B_readsector/sd.c`) and rsta2's
//! `circle` (`addon/SDCard/emmc.cpp`), with the two corrections the `rpi-hal` crate's `sd.rs` found
//! on hardware: the clock divider is SDHCI 3.0's 10-bit form, and CMD55 expects a response. Bus
//! power is switched on in CONTROL0 as `circle` does. GPIO 48-53 are routed to this controller
//! (alternate function 3); QEMU's `raspi0` routes its SD card the same way. Every wait gives up
//! after a timeout, so a missing card is an error, never a hang.

use core::fmt;

use embedded_hal::delay::DelayNs;
use embedded_sdmmc::{Block, BlockCount, BlockDevice, BlockIdx};
use pass_man_core::platform::Clock;

use crate::gpio::{Function, Line, Pull};
use crate::mmio::emmc;
use crate::timer::SystemTimer;

/// The clock while identifying the card, as the SD specification requires.
const IDENTIFY_HZ: u32 = 400_000;
/// The clock for data transfers: the highest every SD card supports.
const TRANSFER_HZ: u32 = 25_000_000;
/// The base clock when the GPU can't be asked (QEMU, whose model ignores the divider).
#[cfg(feature = "qemu")]
const ASSUMED_BASE_HZ: u32 = 200_000_000;
const BLOCK_BYTES: u32 = 512;
/// How long one command or one block may take.
const STEP_TIMEOUT_MICROS: u64 = 500_000;
/// How long the card may take to finish powering up (ACMD41 busy).
const POWER_UP_TIMEOUT_MICROS: u64 = 1_000_000;
/// SEND_IF_COND's argument: 2.7-3.6 V and a check pattern the card echoes.
const VOLTAGE_AND_PATTERN: u32 = 0x1AA;
/// ACMD41's argument: high capacity supported, 3.2-3.4 V windows.
const OPERATING_CONDITIONS: u32 = 0x51FF_8000;
const OCR_POWERED_UP: u32 = 1 << 31;
const OCR_HIGH_CAPACITY: u32 = 1 << 30;

/// Register bits (names after the BCM2835 datasheet and the SDHCI specification).
mod bits {
    pub(super) const RESET_HOST: u32 = 1 << 24;
    pub(super) const DATA_TIMEOUT_MAX: u32 = 0xE << 16;
    pub(super) const CLOCK_DIVIDER_FIELD: u32 = 0xFFC0;
    pub(super) const CLOCK_INTERNAL_ENABLE: u32 = 1 << 0;
    pub(super) const CLOCK_STABLE: u32 = 1 << 1;
    pub(super) const CLOCK_ENABLE: u32 = 1 << 2;
    /// CONTROL0: SD bus power on at 3.3 V.
    pub(super) const BUS_POWER_3V3: u32 = 0x0F00;
    pub(super) const COMMAND_INHIBIT: u32 = 1 << 0;
    pub(super) const DATA_INHIBIT: u32 = 1 << 1;
    pub(super) const COMMAND_DONE: u32 = 1 << 0;
    pub(super) const DATA_DONE: u32 = 1 << 1;
    pub(super) const WRITE_READY: u32 = 1 << 4;
    pub(super) const READ_READY: u32 = 1 << 5;
    /// Every error interrupt, and the error summary bit.
    pub(super) const ERRORS: u32 = 0xFFFF_8000;
}

/// Commands as the CMDTM register takes them: index, response type and data flags packed (values
/// from bztsrc's `sd.c`; APP_COMMAND with a 48-bit response per `rpi-hal`).
mod commands {
    pub(super) const GO_IDLE: u32 = 0x0000_0000;
    pub(super) const ALL_SEND_CID: u32 = 0x0201_0000;
    pub(super) const SEND_RELATIVE_ADDRESS: u32 = 0x0302_0000;
    pub(super) const SELECT_CARD: u32 = 0x0703_0000;
    pub(super) const SEND_IF_COND: u32 = 0x0802_0000;
    pub(super) const READ_SINGLE: u32 = 0x1122_0010;
    pub(super) const WRITE_SINGLE: u32 = 0x1822_0000;
    pub(super) const SEND_OP_COND: u32 = 0x2902_0000;
    pub(super) const APP_COMMAND: u32 = 0x3702_0000;
}

/// A ready SD card.
#[derive(Debug)]
pub struct SdCard {
    addressing: Addressing,
    timer: SystemTimer,
}

/// How the card numbers data: standard capacity cards take byte addresses, larger ones block
/// numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Addressing {
    Bytes,
    Blocks,
}

/// What the card or controller was doing when it stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Resetting the controller.
    Reset,
    /// Letting the clock settle.
    Clock,
    /// Waiting for the command line or data lines to be free.
    Lines,
    /// Running the command with this index.
    Command(u32),
    /// Waiting for the card to finish powering up.
    PowerUp,
    /// Moving a block.
    Data,
}

/// Why the SD card can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SdError {
    /// Nothing happened in time.
    Timeout(Step),
    /// The controller reported an error (its interrupt register is attached).
    Failed(Step, u32),
    /// The card is not an SD 2.0 card at 3.3 V (or there is no card).
    Unsupported,
    /// The block number is beyond what the card can address.
    OutOfRange,
    /// The card's size is not read (`embedded-sdmmc`'s volume manager never asks for it).
    SizeUnknown,
}

impl SdCard {
    /// Routes the pins, resets the controller and brings the card from power-on to ready for
    /// transfers.
    ///
    /// # Errors
    /// [`SdError`] at the first step that fails or times out.
    pub fn init(mut timer: SystemTimer) -> Result<Self, SdError> {
        connect_pins(&mut timer);
        power_on_card(&timer);
        reset_host(&timer)?;
        let base_hz = base_clock_hz(&timer);
        set_clock(base_hz, IDENTIFY_HZ, &mut timer)?;
        emmc::INTERRUPT_ENABLE.write(u32::MAX);
        emmc::INTERRUPT_MASK.write(u32::MAX);
        let card = Self {
            addressing: Addressing::Bytes,
            timer,
        };
        let card = card.identify()?;
        set_clock(base_hz, TRANSFER_HZ, &mut timer)?;
        Ok(card)
    }

    /// Reads block `index`.
    ///
    /// # Errors
    /// [`SdError`] if the transfer fails or times out.
    pub fn read_block(&self, index: u32, block: &mut [u8; 512]) -> Result<(), SdError> {
        self.start_transfer(commands::READ_SINGLE, index)?;
        self.wait_for(bits::READ_READY, Step::Data)?;
        for word in block.as_chunks_mut::<4>().0 {
            *word = emmc::DATA.read().to_le_bytes();
        }
        self.finish_transfer()
    }

    /// Writes block `index`.
    ///
    /// # Errors
    /// [`SdError`] if the transfer fails or times out.
    pub fn write_block(&self, index: u32, block: &[u8; 512]) -> Result<(), SdError> {
        self.start_transfer(commands::WRITE_SINGLE, index)?;
        self.wait_for(bits::WRITE_READY, Step::Data)?;
        for word in block.as_chunks::<4>().0 {
            emmc::DATA.write(u32::from_le_bytes(*word));
        }
        self.finish_transfer()
    }

    /// From idle to selected, at the identification clock (SD Physical Layer specification's
    /// initialisation flow, as in bztsrc's `sd_init`).
    fn identify(mut self) -> Result<Self, SdError> {
        self.command(commands::GO_IDLE, 0)?;
        let echo = self.command(commands::SEND_IF_COND, VOLTAGE_AND_PATTERN)?;
        if echo & 0xFFF != VOLTAGE_AND_PATTERN {
            return Err(SdError::Unsupported);
        }
        let conditions = self.wait_until_powered_up()?;
        self.addressing = if conditions & OCR_HIGH_CAPACITY == 0 {
            Addressing::Bytes
        } else {
            Addressing::Blocks
        };
        self.command(commands::ALL_SEND_CID, 0)?;
        let relative_address = self.command(commands::SEND_RELATIVE_ADDRESS, 0)? & 0xFFFF_0000;
        self.command(commands::SELECT_CARD, relative_address)?;
        Ok(self)
    }

    /// Repeats ACMD41 until the card says it is powered up; returns its operating conditions.
    fn wait_until_powered_up(&self) -> Result<u32, SdError> {
        let started = self.timer.now_micros();
        loop {
            self.command(commands::APP_COMMAND, 0)?;
            let conditions = self.command(commands::SEND_OP_COND, OPERATING_CONDITIONS)?;
            if conditions & OCR_POWERED_UP != 0 {
                return Ok(conditions);
            }
            if self.timer.now_micros().saturating_sub(started) > POWER_UP_TIMEOUT_MICROS {
                return Err(SdError::Timeout(Step::PowerUp));
            }
        }
    }

    /// Sends one command and returns the first word of its response.
    fn command(&self, code: u32, argument: u32) -> Result<u32, SdError> {
        let step = Step::Command(code >> 24);
        self.wait_until_clear(bits::COMMAND_INHIBIT)?;
        emmc::INTERRUPT.write(emmc::INTERRUPT.read());
        emmc::ARGUMENT.write(argument);
        emmc::COMMAND.write(code);
        self.wait_for(bits::COMMAND_DONE, step)?;
        emmc::INTERRUPT.write(bits::COMMAND_DONE);
        Ok(emmc::RESPONSE_0.read())
    }

    fn start_transfer(&self, code: u32, index: u32) -> Result<(), SdError> {
        let address = match self.addressing {
            Addressing::Blocks => index,
            Addressing::Bytes => index.checked_mul(BLOCK_BYTES).ok_or(SdError::OutOfRange)?,
        };
        self.wait_until_clear(bits::DATA_INHIBIT)?;
        emmc::BLOCK_SIZE_COUNT.write((1 << 16) | BLOCK_BYTES);
        self.command(code, address)?;
        Ok(())
    }

    fn finish_transfer(&self) -> Result<(), SdError> {
        self.wait_for(bits::DATA_DONE, Step::Data)?;
        emmc::INTERRUPT.write(bits::DATA_DONE | bits::READ_READY | bits::WRITE_READY);
        Ok(())
    }

    /// Waits for the interrupt bits in `wanted`, failing on any error interrupt.
    fn wait_for(&self, wanted: u32, step: Step) -> Result<(), SdError> {
        let started = self.timer.now_micros();
        loop {
            let interrupt = emmc::INTERRUPT.read();
            if interrupt & bits::ERRORS != 0 {
                emmc::INTERRUPT.write(interrupt);
                return Err(SdError::Failed(step, interrupt));
            }
            if interrupt & wanted == wanted {
                return Ok(());
            }
            if self.timer.now_micros().saturating_sub(started) > STEP_TIMEOUT_MICROS {
                return Err(SdError::Timeout(step));
            }
        }
    }

    fn wait_until_clear(&self, inhibit: u32) -> Result<(), SdError> {
        wait_until(&self.timer, Step::Lines, || {
            emmc::STATUS.read() & inhibit == 0
        })
    }
}

impl BlockDevice for SdCard {
    type Error = SdError;

    fn read(&self, blocks: &mut [Block], start: BlockIdx) -> Result<(), SdError> {
        for (index, block) in (start.0..).zip(blocks.iter_mut()) {
            self.read_block(index, &mut block.contents)?;
        }
        Ok(())
    }

    fn write(&self, blocks: &[Block], start: BlockIdx) -> Result<(), SdError> {
        for (index, block) in (start.0..).zip(blocks.iter()) {
            self.write_block(index, &block.contents)?;
        }
        Ok(())
    }

    fn num_blocks(&self) -> Result<BlockCount, SdError> {
        Err(SdError::SizeUnknown)
    }
}

impl fmt::Display for SdError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, formatter)
    }
}

impl core::error::Error for SdError {}

/// GPIO 48 (clock) to 53 (data 3) to the controller, with pull-ups on the command and data lines.
fn connect_pins(delay: &mut impl DelayNs) {
    let pins = [
        Line::fixed::<48>(),
        Line::fixed::<49>(),
        Line::fixed::<50>(),
        Line::fixed::<51>(),
        Line::fixed::<52>(),
        Line::fixed::<53>(),
    ];
    for (index, line) in pins.into_iter().enumerate() {
        line.select(Function::Alternate3);
        let pull = if index == 0 { Pull::None } else { Pull::Up };
        line.set_pull(pull, delay);
    }
}

/// The GPU powers the card at boot; asking again is harmless and covers a firmware that didn't.
#[cfg(not(feature = "qemu"))]
fn power_on_card(clock: &impl Clock) {
    if let Err(error) = crate::mailbox::power_on(crate::mailbox::Device::SdCard, clock) {
        log_line!("sd: power-on request failed: {error:?}");
    }
}

#[cfg(feature = "qemu")]
const fn power_on_card(_clock: &impl Clock) {}

/// Resets the whole controller, then sets the longest data timeout and switches bus power on.
fn reset_host(timer: &SystemTimer) -> Result<(), SdError> {
    emmc::CONTROL_0.write(0);
    emmc::CONTROL_1.write(emmc::CONTROL_1.read() | bits::RESET_HOST);
    wait_until(timer, Step::Reset, || {
        emmc::CONTROL_1.read() & bits::RESET_HOST == 0
    })?;
    emmc::CONTROL_0.write(emmc::CONTROL_0.read() | bits::BUS_POWER_3V3);
    let control = emmc::CONTROL_1.read() | bits::CLOCK_INTERNAL_ENABLE | bits::DATA_TIMEOUT_MAX;
    emmc::CONTROL_1.write(control);
    Ok(())
}

#[cfg(not(feature = "qemu"))]
fn base_clock_hz(clock: &impl Clock) -> u32 {
    crate::mailbox::emmc_clock_hz(clock).unwrap_or_else(|error| {
        log_line!("sd: no clock rate from the GPU ({error:?}); assuming 200 MHz");
        200_000_000
    })
}

#[cfg(feature = "qemu")]
const fn base_clock_hz(_clock: &impl Clock) -> u32 {
    ASSUMED_BASE_HZ
}

/// Sets the card clock to at most `target_hz`: SDHCI 3.0's divided clock is base / (2 × N), N in
/// 10 bits split across CONTROL1 bits 15:8 (low) and 7:6 (high).
fn set_clock(base_hz: u32, target_hz: u32, timer: &mut SystemTimer) -> Result<(), SdError> {
    wait_until(timer, Step::Lines, || {
        emmc::STATUS.read() & (bits::COMMAND_INHIBIT | bits::DATA_INHIBIT) == 0
    })?;
    emmc::CONTROL_1.write(emmc::CONTROL_1.read() & !bits::CLOCK_ENABLE);
    let divisor = base_hz
        .div_ceil(target_hz.saturating_mul(2).max(1))
        .min(0x3FF);
    let field = ((divisor & 0xFF) << 8) | ((divisor >> 8) << 6);
    let control = emmc::CONTROL_1.read() & !bits::CLOCK_DIVIDER_FIELD;
    emmc::CONTROL_1.write(control | field | bits::CLOCK_INTERNAL_ENABLE);
    wait_until(timer, Step::Clock, || {
        emmc::CONTROL_1.read() & bits::CLOCK_STABLE != 0
    })?;
    emmc::CONTROL_1.write(emmc::CONTROL_1.read() | bits::CLOCK_ENABLE);
    timer.delay_us(10);
    Ok(())
}

/// Polls `done` until it holds, or fails with `step` after [`STEP_TIMEOUT_MICROS`].
fn wait_until(timer: &SystemTimer, step: Step, done: impl Fn() -> bool) -> Result<(), SdError> {
    let started = timer.now_micros();
    while !done() {
        if timer.now_micros().saturating_sub(started) > STEP_TIMEOUT_MICROS {
            return Err(SdError::Timeout(step));
        }
    }
    Ok(())
}
