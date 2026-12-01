//! The VideoCore property mailbox: asking the GPU firmware to power devices on and for clock rates.
//!
//! Protocol from the Raspberry Pi firmware wiki ("Mailbox property interface"). On the BCM2835 the
//! USB controller and the SD card sit in power domains the GPU controls, so they must be switched
//! on before use, and only the GPU knows the clock it feeds the SD host controller.

use pass_man_core::platform::Clock;

use crate::mmio::{PropertyBuffer, mailbox};

const PROPERTY_CHANNEL: u32 = 8;
const STATUS_FULL: u32 = 1 << 31;
const STATUS_EMPTY: u32 = 1 << 30;
const REQUEST: u32 = 0;
const RESPONSE_OK: u32 = 0x8000_0000;
const TAG_SET_POWER_STATE: u32 = 0x0002_8001;
const TAG_GET_CLOCK_RATE: u32 = 0x0003_0002;
/// The clock id of the SD host controller ("EMMC").
const CLOCK_EMMC: u32 = 1;
/// Bit 0 switches the device on; bit 1 makes the firmware wait until it is stable.
const POWER_ON_AND_WAIT: u32 = 0b11;
/// Set in the reply when the firmware doesn't know the device.
const DEVICE_MISSING: u32 = 0b10;
const REPLY_TIMEOUT_MICROS: u64 = 1_000_000;

/// A device in a GPU-controlled power domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    /// The SD card.
    SdCard,
    /// The USB controller.
    Usb,
}

/// Why the GPU did not do what was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailboxError {
    /// The message buffer is above 4 GiB, so the GPU cannot address it (cannot happen on a Pi Zero).
    BufferNotAddressable,
    /// The GPU did not answer within a second.
    NoReply,
    /// The GPU answered but rejected the request.
    Rejected,
    /// The firmware does not know the device.
    DeviceMissing,
    /// The device is still off after the request.
    StillOff,
}

/// Powers `device` on and waits until it is stable.
pub fn power_on(device: Device, clock: &impl Clock) -> Result<(), MailboxError> {
    let id = match device {
        Device::SdCard => 0,
        Device::Usb => 3,
    };
    let message = exchange([TAG_SET_POWER_STATE, 8, 0, id, POWER_ON_AND_WAIT], clock)?;
    check_power_reply(&message)
}

/// The rate of the clock the GPU feeds the SD host controller, in Hz.
pub fn emmc_clock_hz(clock: &impl Clock) -> Result<u32, MailboxError> {
    let message = exchange([TAG_GET_CLOCK_RATE, 8, 0, CLOCK_EMMC, 0], clock)?;
    match message.get(6) {
        Some(rate) if rate > 0 => Ok(rate),
        Some(_) | None => Err(MailboxError::Rejected),
    }
}

/// Sends one tag (id, value size, request code, two value words) and returns the answered message.
fn exchange(tag: [u32; 5], clock: &impl Clock) -> Result<PropertyBuffer, MailboxError> {
    let mut message = PropertyBuffer::new();
    let words = [32, REQUEST].into_iter().chain(tag).chain([0]);
    for (index, word) in words.enumerate() {
        message.set(index, word);
    }
    let address = message
        .bus_address()
        .ok_or(MailboxError::BufferNotAddressable)?;
    call(address, clock)?;
    if message.get(1) != Some(RESPONSE_OK) {
        return Err(MailboxError::Rejected);
    }
    Ok(message)
}

fn check_power_reply(message: &PropertyBuffer) -> Result<(), MailboxError> {
    let state = message.get(6).unwrap_or(0);
    match (state & DEVICE_MISSING != 0, state & 1 != 0) {
        (true, _) => Err(MailboxError::DeviceMissing),
        (false, false) => Err(MailboxError::StillOff),
        (false, true) => Ok(()),
    }
}

/// Sends the message at bus `address` and waits for the GPU's reply to it.
fn call(address: u32, clock: &impl Clock) -> Result<(), MailboxError> {
    let start = clock.now_micros();
    let timed_out = || clock.now_micros().saturating_sub(start) > REPLY_TIMEOUT_MICROS;
    while mailbox::STATUS.read() & STATUS_FULL != 0 {
        if timed_out() {
            return Err(MailboxError::NoReply);
        }
    }
    mailbox::WRITE.write(address | PROPERTY_CHANNEL);
    loop {
        if timed_out() {
            return Err(MailboxError::NoReply);
        }
        if mailbox::STATUS.read() & STATUS_EMPTY == 0
            && mailbox::READ.read() == address | PROPERTY_CHANNEL
        {
            return Ok(());
        }
    }
}
