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

/// A power-on the GPU is still working on. The GPU writes its answer into `message`, which stays
/// borrowed (and so in place) until [`PowerRequest::finish`].
#[derive(Debug)]
pub struct PowerRequest<'message> {
    message: &'message mut PropertyBuffer,
    address: u32,
}

/// Powers `device` on and waits until it is stable.
pub fn power_on(device: Device, clock: &impl Clock) -> Result<(), MailboxError> {
    let mut message = PropertyBuffer::new();
    request_power_on(device, &mut message, clock)?.finish(clock)
}

/// Asks the GPU to power `device` on and returns without waiting for it, so the ARM can do other
/// work meanwhile (powering USB on takes the GPU about 0.5 s). No other mailbox call may be made
/// until the request is finished: it would take the GPU's answer to this one.
///
/// # Errors
/// [`MailboxError`] if the request can't be sent.
pub fn request_power_on<'message>(
    device: Device,
    message: &'message mut PropertyBuffer,
    clock: &impl Clock,
) -> Result<PowerRequest<'message>, MailboxError> {
    let id = match device {
        Device::SdCard => 0,
        Device::Usb => 3,
    };
    let address = send(
        [TAG_SET_POWER_STATE, 8, 0, id, POWER_ON_AND_WAIT],
        message,
        clock,
    )?;
    Ok(PowerRequest { message, address })
}

impl PowerRequest<'_> {
    /// Waits for the GPU's answer (at most a second from now).
    ///
    /// # Errors
    /// [`MailboxError`] if the GPU doesn't answer, refuses, or the device is still off.
    pub fn finish(self, clock: &impl Clock) -> Result<(), MailboxError> {
        receive(self.address, self.message, clock)?;
        check_power_reply(self.message)
    }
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
    let address = send(tag, &mut message, clock)?;
    receive(address, &message, clock)?;
    Ok(message)
}

/// Writes one tag into `message` and hands it to the GPU; returns the address its answer will
/// carry.
fn send(
    tag: [u32; 5],
    message: &mut PropertyBuffer,
    clock: &impl Clock,
) -> Result<u32, MailboxError> {
    let words = [32, REQUEST].into_iter().chain(tag).chain([0]);
    for (index, word) in words.enumerate() {
        message.set(index, word);
    }
    let address = message
        .bus_address()
        .ok_or(MailboxError::BufferNotAddressable)?;
    let start = clock.now_micros();
    while mailbox::STATUS.read() & STATUS_FULL != 0 {
        if clock.now_micros().saturating_sub(start) > REPLY_TIMEOUT_MICROS {
            return Err(MailboxError::NoReply);
        }
    }
    mailbox::WRITE.write(address | PROPERTY_CHANNEL);
    Ok(address)
}

/// Waits for the GPU's answer to the message at bus `address`, then checks it was accepted.
fn receive(address: u32, message: &PropertyBuffer, clock: &impl Clock) -> Result<(), MailboxError> {
    let start = clock.now_micros();
    loop {
        if clock.now_micros().saturating_sub(start) > REPLY_TIMEOUT_MICROS {
            return Err(MailboxError::NoReply);
        }
        if mailbox::STATUS.read() & STATUS_EMPTY == 0
            && mailbox::READ.read() == address | PROPERTY_CHANNEL
        {
            break;
        }
    }
    if message.get(1) == Some(RESPONSE_OK) {
        Ok(())
    } else {
        Err(MailboxError::Rejected)
    }
}

fn check_power_reply(message: &PropertyBuffer) -> Result<(), MailboxError> {
    let state = message.get(6).unwrap_or(0);
    match (state & DEVICE_MISSING != 0, state & 1 != 0) {
        (true, _) => Err(MailboxError::DeviceMissing),
        (false, false) => Err(MailboxError::StillOff),
        (false, true) => Ok(()),
    }
}
