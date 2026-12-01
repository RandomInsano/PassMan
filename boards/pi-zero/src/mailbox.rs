//! The VideoCore property mailbox: asking the GPU firmware to power devices on.
//!
//! Protocol from the Raspberry Pi firmware wiki ("Mailbox property interface"). On the BCM2835 the
//! USB controller sits in a power domain the GPU controls, so it must be switched on before use.

use pass_man_core::platform::Clock;

use crate::mmio::{PropertyBuffer, mailbox};

const PROPERTY_CHANNEL: u32 = 8;
const STATUS_FULL: u32 = 1 << 31;
const STATUS_EMPTY: u32 = 1 << 30;
const REQUEST: u32 = 0;
const RESPONSE_OK: u32 = 0x8000_0000;
const TAG_SET_POWER_STATE: u32 = 0x0002_8001;
const DEVICE_USB: u32 = 3;
/// Bit 0 switches the device on; bit 1 makes the firmware wait until it is stable.
const POWER_ON_AND_WAIT: u32 = 0b11;
/// Set in the reply when the firmware doesn't know the device.
const DEVICE_MISSING: u32 = 0b10;
const REPLY_TIMEOUT_MICROS: u64 = 1_000_000;

/// Why the GPU did not power a device on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerError {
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

/// Powers the USB controller on and waits until it is stable.
pub fn power_on_usb(clock: &impl Clock) -> Result<(), PowerError> {
    let mut message = PropertyBuffer::new();
    let words = [
        32,
        REQUEST,
        TAG_SET_POWER_STATE,
        8,
        0,
        DEVICE_USB,
        POWER_ON_AND_WAIT,
        0,
    ];
    for (index, word) in words.into_iter().enumerate() {
        message.set(index, word);
    }
    let address = message
        .bus_address()
        .ok_or(PowerError::BufferNotAddressable)?;
    call(address, clock)?;
    check_power_reply(&message)
}

fn check_power_reply(message: &PropertyBuffer) -> Result<(), PowerError> {
    if message.get(1) != Some(RESPONSE_OK) {
        return Err(PowerError::Rejected);
    }
    let state = message.get(6).unwrap_or(0);
    match (state & DEVICE_MISSING != 0, state & 1 != 0) {
        (true, _) => Err(PowerError::DeviceMissing),
        (false, false) => Err(PowerError::StillOff),
        (false, true) => Ok(()),
    }
}

/// Sends the message at bus `address` and waits for the GPU's reply to it.
fn call(address: u32, clock: &impl Clock) -> Result<(), PowerError> {
    let start = clock.now_micros();
    let timed_out = || clock.now_micros().saturating_sub(start) > REPLY_TIMEOUT_MICROS;
    while mailbox::STATUS.read() & STATUS_FULL != 0 {
        if timed_out() {
            return Err(PowerError::NoReply);
        }
    }
    mailbox::WRITE.write(address | PROPERTY_CHANNEL);
    loop {
        if timed_out() {
            return Err(PowerError::NoReply);
        }
        if mailbox::STATUS.read() & STATUS_EMPTY == 0
            && mailbox::READ.read() == address | PROPERTY_CHANNEL
        {
            return Ok(());
        }
    }
}
