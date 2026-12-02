//! A `usb-device` bus for the BCM2835's Synopsys DesignWare USB 2.0 OTG core ("DWC2"), as a device.
//!
//! Slave mode (the CPU moves every byte through the core's FIFOs; no DMA), polled (no interrupts),
//! and full speed through the chip's UTMI+ high-speed PHY, so endpoints use 64-byte packets. The
//! register sequence follows the Linux `drivers/usb/dwc2` driver (core.c, gadget.c); the slave-mode
//! receive and transmit handling follows the `synopsys-usb-otg` crate, which drives the same IP on
//! STM32 parts. Unlike that crate, a bulk OUT endpoint is only re-armed once its packet has been
//! read, so unread serial data makes the hardware NAK instead of blocking the shared receive FIFO.

use core::cell::RefCell;
use core::fmt;

use critical_section::Mutex;
use pass_man_core::platform::Clock;
use usb_device::bus::PollResult;
use usb_device::endpoint::{EndpointAddress, EndpointType};
use usb_device::{UsbDirection, UsbError};

use crate::mailbox::{self, PowerRequest};
use crate::mmio::{PropertyBuffer, Register, usb};
use crate::timer::SystemTimer;

/// Endpoint 0 plus three: enough for a CDC-ACM serial port (one interrupt IN, one bulk pair).
const ENDPOINT_COUNT: usize = 4;
/// Full speed: the largest bulk and control packet.
const MAX_PACKET_BYTES: usize = 64;

/// How the core's FIFO RAM is shared, in 32-bit words: one receive FIFO, then a transmit FIFO per
/// IN endpoint. Generous next to Linux's sizing rule, and far below the BCM2835's 4080 words.
const RECEIVE_FIFO_WORDS: u32 = 256;
const TRANSMIT_FIFO_WORDS: u32 = 64;
const FIFO_PLAN_WORDS: u32 = 512;

/// Register bits (names after Linux `hw.h`).
mod bits {
    pub(super) const AHB_IDLE: u32 = 1 << 31;
    pub(super) const CORE_SOFT_RESET: u32 = 1 << 0;
    pub(super) const RECEIVE_FIFO_FLUSH: u32 = 1 << 4;
    pub(super) const TRANSMIT_FIFO_FLUSH: u32 = 1 << 5;
    pub(super) const TRANSMIT_FIFO_SHIFT: u32 = 6;

    pub(super) const FORCE_DEVICE_MODE: u32 = 1 << 30;
    pub(super) const FORCE_HOST_MODE: u32 = 1 << 29;
    pub(super) const TURNAROUND_MASK: u32 = 0xF << 10;
    pub(super) const TURNAROUND_SHIFT: u32 = 10;
    pub(super) const HNP_CAPABLE: u32 = 1 << 9;
    pub(super) const SRP_CAPABLE: u32 = 1 << 8;
    pub(super) const ULPI_CLOCK_SUSPEND: u32 = 1 << 19;
    pub(super) const ULPI_FULL_SPEED_ONLY: u32 = 1 << 17;
    pub(super) const ULPI_DOUBLE_DATA_RATE: u32 = 1 << 7;
    pub(super) const PHY_SELECT_FULL_SPEED: u32 = 1 << 6;
    pub(super) const ULPI_NOT_UTMI: u32 = 1 << 4;
    pub(super) const PHY_INTERFACE_16_BIT: u32 = 1 << 3;
    pub(super) const TIMEOUT_CALIBRATION_MASK: u32 = 0x7;

    pub(super) const WAKEUP: u32 = 1 << 31;
    pub(super) const OUT_ENDPOINT: u32 = 1 << 19;
    pub(super) const IN_ENDPOINT: u32 = 1 << 18;
    pub(super) const ENUMERATION_DONE: u32 = 1 << 13;
    pub(super) const USB_RESET: u32 = 1 << 12;
    pub(super) const SUSPEND: u32 = 1 << 11;
    pub(super) const RECEIVE_FIFO_NOT_EMPTY: u32 = 1 << 4;
    pub(super) const CURRENT_MODE_HOST: u32 = 1 << 0;

    pub(super) const DEVICE_SPEED_MASK: u32 = 0x3;
    pub(super) const DEVICE_SPEED_FULL_ON_HIGH_SPEED_PHY: u32 = 1;
    pub(super) const DEVICE_ADDRESS_MASK: u32 = 0x7F << 4;
    pub(super) const DEVICE_ADDRESS_SHIFT: u32 = 4;
    pub(super) const PERIODIC_FRAME_INTERVAL_MASK: u32 = 0x3 << 11;
    pub(super) const POWER_ON_PROGRAMMING_DONE: u32 = 1 << 11;
    pub(super) const CLEAR_GLOBAL_OUT_NAK: u32 = 1 << 10;
    pub(super) const CLEAR_GLOBAL_IN_NAK: u32 = 1 << 8;
    pub(super) const SOFT_DISCONNECT: u32 = 1 << 1;

    pub(super) const ENDPOINT_ENABLE: u32 = 1 << 31;
    pub(super) const SET_DATA0_PID: u32 = 1 << 28;
    pub(super) const SET_NAK: u32 = 1 << 27;
    pub(super) const CLEAR_NAK: u32 = 1 << 26;
    pub(super) const STALL: u32 = 1 << 21;
    pub(super) const ENDPOINT_TYPE_SHIFT: u32 = 18;
    pub(super) const TRANSMIT_FIFO_NUMBER_SHIFT: u32 = 22;
    pub(super) const ACTIVE: u32 = 1 << 15;
    pub(super) const TRANSFER_COMPLETE: u32 = 1 << 0;

    pub(super) const PACKET_COUNT_SHIFT: u32 = 19;
    pub(super) const PACKET_COUNT_MASK: u32 = 0x3FF << 19;
    pub(super) const SETUP_COUNT_THREE: u32 = 3 << 29;

    pub(super) const HIGH_SPEED_PHY_SHIFT: u32 = 6;
    pub(super) const HIGH_SPEED_PHY_MASK: u32 = 0x3;
    pub(super) const HIGH_SPEED_PHY_UTMI: u32 = 1;
    pub(super) const HIGH_SPEED_PHY_ULPI: u32 = 2;
    pub(super) const HIGH_SPEED_PHY_UTMI_OR_ULPI: u32 = 3;

    pub(super) const DEDICATED_TRANSMIT_FIFOS: u32 = 1 << 25;
    pub(super) const UTMI_WIDTH_SHIFT: u32 = 14;
    pub(super) const UTMI_WIDTH_MASK: u32 = 0x3;
    pub(super) const UTMI_WIDTH_8_ONLY: u32 = 0;
}

/// Packet statuses in the receive status register.
mod packet_status {
    pub(super) const OUT_DATA: u32 = 2;
    pub(super) const OUT_DONE: u32 = 3;
    pub(super) const SETUP_DONE: u32 = 4;
    pub(super) const SETUP_DATA: u32 = 6;
}

/// Interrupt status bits worth logging when they change during bring-up: wakeup, session request,
/// disconnect, enumeration done, USB reset, suspend, early suspend, OTG, mode mismatch, host mode.
const REPORTED_STATUS_BITS: u32 = (0b111 << 29) | (0b1111 << 10) | 0b111;

/// "OT", the top half of every DWC2 core's Synopsys ID register.
const SYNOPSYS_OTG_SIGNATURE: u32 = 0x4F54;
const SHORT_TIMEOUT_MICROS: u64 = 100_000;
/// How long the core takes to switch into forced device mode (Linux `dwc2_force_mode`).
const MODE_SWITCH_MICROS: u64 = 25_000;
/// How long to stay disconnected so the host notices (Linux `dwc2_hsotg_core_init_disconnected`
/// waits at least 3 ms).
const DISCONNECT_MICROS: u64 = 10_000;
/// How long Linux holds "power-on programming done" (after openiboot).
const POWER_ON_PROGRAMMING_MICROS: u64 = 10;

/// What `probe` learned about the core.
#[derive(Debug, Clone, Copy)]
pub struct Hardware {
    /// The Synopsys core version, e.g. 0x4F54_280A for 2.80a.
    pub synopsys_id: u32,
    /// The size of the core's FIFO RAM, in 32-bit words.
    pub fifo_words: u32,
    /// How the core talks to its high-speed PHY.
    pub phy: Phy,
}

/// Why the USB core can't be driven by this driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeError {
    /// The ID register doesn't name a Synopsys OTG core (holds the value read).
    NotDwc2(u32),
    /// The core shares one transmit FIFO between IN endpoints; this driver needs one each.
    SharedTransmitFifos,
    /// The core's FIFO RAM (in words) is smaller than the driver's FIFO plan.
    FifoTooSmall(u32),
    /// The core has no high-speed PHY interface (only a dedicated full-speed one), which this
    /// driver doesn't set up.
    NoHighSpeedPhy,
}

/// The interface between the core and its high-speed PHY, chosen as Linux `dwc2` chooses it:
/// UTMI+ whenever the core offers it, and 16 bits wide unless the core only supports 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phy {
    Utmi8Bit,
    Utmi16Bit,
    Ulpi,
}

/// What an OUT endpoint's buffer holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Packet {
    Empty,
    Data,
    Setup,
}

/// When a bulk or interrupt OUT endpoint may accept its next packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rearm {
    /// Armed, or waiting for the transfer to finish.
    NotNeeded,
    /// The transfer finished while the buffer was full: arm once it is read.
    AfterRead,
}

#[derive(Debug, Clone, Copy)]
struct EndpointSetup {
    kind: EndpointType,
    max_packet_bytes: u16,
}

#[derive(Debug)]
struct OutEndpoint {
    setup: EndpointSetup,
    packet: Packet,
    rearm: Rearm,
    length: usize,
    bytes: [u8; MAX_PACKET_BYTES],
}

#[derive(Debug, Default)]
struct Endpoints {
    inputs: [Option<EndpointSetup>; ENDPOINT_COUNT],
    outputs: [Option<OutEndpoint>; ENDPOINT_COUNT],
    /// The bus-state bits of the interrupt status last written to the log.
    reported_status: u32,
}

/// The USB core as a `usb-device` bus. Build it with [`probe`]'s result, after powering the core on.
pub struct Dwc2Bus {
    hardware: Hardware,
    endpoints: Mutex<RefCell<Endpoints>>,
}

/// Asks the GPU to power the USB core on, without waiting: the GPU takes about 0.5 s, which the
/// caller can spend on other work (but not on other mailbox calls) before [`start`]. `None` if
/// the request could not be sent; the reason is in the log.
pub fn request_power<'message>(
    message: &'message mut PropertyBuffer,
    clock: &impl Clock,
) -> Option<PowerRequest<'message>> {
    mailbox::request_power_on(mailbox::Device::Usb, message, clock)
        .inspect_err(|error| log_line!("usb: power on failed: {error:?}"))
        .ok()
}

/// Waits for the power-on [`request_power`] asked for and probes the core, logging the outcome.
/// `None` if either step failed; the reason is in the log.
pub fn start(power: PowerRequest<'_>, clock: &impl Clock) -> Option<Hardware> {
    if let Err(error) = power.finish(clock) {
        log_line!("usb: power on failed: {error:?}");
        return None;
    }
    match probe() {
        Ok(hardware) => {
            log_line!(
                "usb: core {:#010x}, {} FIFO words, {:?} PHY",
                hardware.synopsys_id,
                hardware.fifo_words,
                hardware.phy
            );
            Some(hardware)
        }
        Err(error) => {
            log_line!("usb: unsupported core: {error:?}");
            None
        }
    }
}

/// Drops off the bus (soft disconnect), so the host sees the device leave before whatever runs
/// next connects afresh. Waits long enough for the host to notice (Linux waits 3 ms).
pub fn disconnect() {
    usb::DEVICE_CONTROL.write(usb::DEVICE_CONTROL.read() | bits::SOFT_DISCONNECT);
    wait_until(|| false, DISCONNECT_MICROS);
}

/// Reads the core's identity and configuration and checks this driver can run it.
pub fn probe() -> Result<Hardware, ProbeError> {
    let synopsys_id = usb::SYNOPSYS_ID.read();
    if synopsys_id >> 16 != SYNOPSYS_OTG_SIGNATURE {
        return Err(ProbeError::NotDwc2(synopsys_id));
    }
    let config_4 = usb::HARDWARE_CONFIG_4.read();
    if config_4 & bits::DEDICATED_TRANSMIT_FIFOS == 0 {
        return Err(ProbeError::SharedTransmitFifos);
    }
    let fifo_words = usb::HARDWARE_CONFIG_3.read() >> 16;
    if fifo_words < FIFO_PLAN_WORDS {
        return Err(ProbeError::FifoTooSmall(fifo_words));
    }
    let phy = phy_of(usb::HARDWARE_CONFIG_2.read(), config_4).ok_or(ProbeError::NoHighSpeedPhy)?;
    Ok(Hardware {
        synopsys_id,
        fifo_words,
        phy,
    })
}

/// Linux `dwc2_set_param_phy_type` and `dwc2_set_param_phy_utmi_width`.
fn phy_of(config_2: u32, config_4: u32) -> Option<Phy> {
    let utmi_width = (config_4 >> bits::UTMI_WIDTH_SHIFT) & bits::UTMI_WIDTH_MASK;
    match (config_2 >> bits::HIGH_SPEED_PHY_SHIFT) & bits::HIGH_SPEED_PHY_MASK {
        bits::HIGH_SPEED_PHY_UTMI | bits::HIGH_SPEED_PHY_UTMI_OR_ULPI => match utmi_width {
            bits::UTMI_WIDTH_8_ONLY => Some(Phy::Utmi8Bit),
            _ => Some(Phy::Utmi16Bit),
        },
        bits::HIGH_SPEED_PHY_ULPI => Some(Phy::Ulpi),
        _ => None,
    }
}

impl Dwc2Bus {
    /// A bus for the probed core. Nothing touches the hardware until `usb-device` enables it.
    pub fn new(hardware: Hardware) -> Self {
        Self {
            hardware,
            endpoints: Mutex::new(RefCell::new(Endpoints::default())),
        }
    }
}

impl fmt::Debug for Dwc2Bus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Dwc2Bus")
            .field("hardware", &self.hardware)
            .finish_non_exhaustive()
    }
}

impl usb_device::bus::UsbBus for Dwc2Bus {
    fn alloc_ep(
        &mut self,
        direction: UsbDirection,
        address: Option<EndpointAddress>,
        kind: EndpointType,
        max_packet_bytes: u16,
        _interval: u8,
    ) -> usb_device::Result<EndpointAddress> {
        if usize::from(max_packet_bytes) > MAX_PACKET_BYTES {
            return Err(UsbError::EndpointMemoryOverflow);
        }
        if let EndpointType::Isochronous { .. } = kind {
            return Err(UsbError::Unsupported);
        }
        let setup = EndpointSetup {
            kind,
            max_packet_bytes,
        };
        self.endpoints
            .get_mut()
            .get_mut()
            .allocate(direction, address, setup)
    }

    fn enable(&mut self) {
        initialise_core(self.hardware.phy);
        self.endpoints.get_mut().get_mut().configure();
        connect();
        log_line!(
            "usb: connected; USB_CONFIG {:#010x} DEVICE_CONFIG {:#010x} DEVICE_CONTROL {:#010x} \
             INTERRUPT_STATUS {:#010x}",
            usb::USB_CONFIG.read(),
            usb::DEVICE_CONFIG.read(),
            usb::DEVICE_CONTROL.read(),
            usb::INTERRUPT_STATUS.read()
        );
    }

    fn reset(&self) {
        critical_section::with(|section| {
            let mut endpoints = self.endpoints.borrow_ref_mut(section);
            flush_fifos();
            endpoints.configure();
            set_address(0);
        });
    }

    fn set_device_address(&self, address: u8) {
        set_address(address);
    }

    fn write(&self, address: EndpointAddress, bytes: &[u8]) -> usb_device::Result<usize> {
        critical_section::with(|section| {
            let endpoints = self.endpoints.borrow_ref(section);
            let setup = endpoints.input(address).ok_or(UsbError::InvalidEndpoint)?;
            transmit(endpoint_number(address), setup, bytes)
        })
    }

    fn read(&self, address: EndpointAddress, buffer: &mut [u8]) -> usb_device::Result<usize> {
        critical_section::with(|section| {
            let mut endpoints = self.endpoints.borrow_ref_mut(section);
            let number = endpoint_number(address);
            endpoints
                .output_mut(address)
                .ok_or(UsbError::InvalidEndpoint)?
                .take(number, buffer)
        })
    }

    fn set_stalled(&self, address: EndpointAddress, stalled: bool) {
        let registers = registers_of(address);
        let control = registers.control.read() & !bits::ENDPOINT_ENABLE;
        let updated = match (stalled, endpoint_number(address)) {
            (true, _) => control | bits::STALL,
            (false, 0) => control & !bits::STALL,
            // Clearing a halt also resets the data toggle (USB 2.0 section 9.4.5).
            (false, _) => (control & !bits::STALL) | bits::SET_DATA0_PID,
        };
        registers.control.write(updated);
    }

    fn is_stalled(&self, address: EndpointAddress) -> bool {
        registers_of(address).control.read() & bits::STALL != 0
    }

    fn suspend(&self) {}

    fn resume(&self) {}

    fn poll(&self) -> PollResult {
        critical_section::with(|section| {
            let mut endpoints = self.endpoints.borrow_ref_mut(section);
            poll_core(&mut endpoints)
        })
    }

    /// The core applies a new address at once, so `usb-device` must set it before the status stage.
    const QUIRK_SET_ADDRESS_BEFORE_STATUS: bool = true;
}

impl Endpoints {
    fn allocate(
        &mut self,
        direction: UsbDirection,
        address: Option<EndpointAddress>,
        setup: EndpointSetup,
    ) -> usb_device::Result<EndpointAddress> {
        let taken = |number: usize| match direction {
            UsbDirection::In => self.inputs.get(number).is_none_or(Option::is_some),
            UsbDirection::Out => self.outputs.get(number).is_none_or(Option::is_some),
        };
        let number = match address {
            Some(requested) if taken(requested.index()) => return Err(UsbError::InvalidEndpoint),
            Some(requested) => requested.index(),
            None => (1..ENDPOINT_COUNT)
                .find(|&number| !taken(number))
                .ok_or(UsbError::EndpointOverflow)?,
        };
        self.store(direction, number, setup);
        Ok(EndpointAddress::from_parts(number, direction))
    }

    fn store(&mut self, direction: UsbDirection, number: usize, setup: EndpointSetup) {
        match direction {
            UsbDirection::In => {
                if let Some(slot) = self.inputs.get_mut(number) {
                    *slot = Some(setup);
                }
            }
            UsbDirection::Out => {
                if let Some(slot) = self.outputs.get_mut(number) {
                    *slot = Some(OutEndpoint::new(setup));
                }
            }
        }
    }

    fn input(&self, address: EndpointAddress) -> Option<EndpointSetup> {
        match address.direction() {
            UsbDirection::In => self.inputs.get(address.index()).copied().flatten(),
            UsbDirection::Out => None,
        }
    }

    fn output_mut(&mut self, address: EndpointAddress) -> Option<&mut OutEndpoint> {
        match address.direction() {
            UsbDirection::Out => self.outputs.get_mut(address.index())?.as_mut(),
            UsbDirection::In => None,
        }
    }

    /// Programs every allocated endpoint after a bus reset and arms the OUT endpoints.
    fn configure(&mut self) {
        for (number, setup) in numbered(&self.inputs) {
            usb::in_endpoint(number)
                .control
                .write(in_control_bits(number, *setup));
        }
        for (number, endpoint) in numbered_mut(&mut self.outputs) {
            endpoint.packet = Packet::Empty;
            endpoint.rearm = Rearm::NotNeeded;
            if number != 0 {
                let control = endpoint.setup.type_bits() | bits::ACTIVE | bits::SET_DATA0_PID;
                usb::out_endpoint(number)
                    .control
                    .write(control | u32::from(endpoint.setup.max_packet_bytes));
            }
            arm_out(number, endpoint.setup);
        }
    }
}

impl EndpointSetup {
    fn type_bits(self) -> u32 {
        let code: u32 = match self.kind {
            EndpointType::Control => 0,
            EndpointType::Isochronous { .. } => 1,
            EndpointType::Bulk => 2,
            EndpointType::Interrupt => 3,
        };
        code << bits::ENDPOINT_TYPE_SHIFT
    }
}

impl OutEndpoint {
    fn new(setup: EndpointSetup) -> Self {
        Self {
            setup,
            packet: Packet::Empty,
            rearm: Rearm::NotNeeded,
            length: 0,
            bytes: [0; MAX_PACKET_BYTES],
        }
    }

    /// Copies the waiting packet into `buffer`, then re-arms the endpoint if it was waiting on that.
    fn take(&mut self, number: u8, buffer: &mut [u8]) -> usb_device::Result<usize> {
        if self.packet == Packet::Empty {
            return Err(UsbError::WouldBlock);
        }
        let packet = self.bytes.get(..self.length).unwrap_or_default();
        buffer
            .get_mut(..packet.len())
            .ok_or(UsbError::BufferOverflow)?
            .copy_from_slice(packet);
        self.packet = Packet::Empty;
        if self.rearm == Rearm::AfterRead {
            self.rearm = Rearm::NotNeeded;
            arm_out(number, self.setup);
        }
        Ok(self.length)
    }

    /// Reads a `byte_count`-byte packet from the receive FIFO. Words past the buffer are discarded.
    fn fill_from_fifo(&mut self, byte_count: usize, packet: Packet) {
        let mut chunks = self.bytes.chunks_mut(4);
        for _ in 0..byte_count.div_ceil(4) {
            let word = usb::fifo(0).read().to_le_bytes();
            if let Some(chunk) = chunks.next() {
                chunk.copy_from_slice(word.get(..chunk.len()).unwrap_or_default());
            }
        }
        self.length = byte_count.min(MAX_PACKET_BYTES);
        self.packet = packet;
    }
}

/// Brings the core up in device mode, configured but still disconnected from the host.
fn initialise_core(phy: Phy) {
    wait_for_ahb_idle();
    usb::USB_CONFIG.write(phy_config(usb::USB_CONFIG.read(), phy));
    usb::RESET_CONTROL.write(bits::CORE_SOFT_RESET);
    wait_until(
        || usb::RESET_CONTROL.read() & bits::CORE_SOFT_RESET == 0,
        SHORT_TIMEOUT_MICROS,
    );
    wait_for_ahb_idle();
    usb::USB_CONFIG.write(usb::USB_CONFIG.read() | bits::FORCE_DEVICE_MODE);
    wait_until(|| false, MODE_SWITCH_MICROS);
    wait_until(
        || usb::INTERRUPT_STATUS.read() & bits::CURRENT_MODE_HOST == 0,
        SHORT_TIMEOUT_MICROS,
    );
    // Slave mode with the core's interrupt output off: this driver polls.
    usb::AHB_CONFIG.write(0);
    usb::POWER_AND_CLOCK_GATING.write(0);
    usb::DEVICE_CONTROL.write(bits::SOFT_DISCONNECT);
    configure_device_speed();
    configure_fifos();
    flush_fifos();
    configure_interrupt_reporting();
}

/// Finishes power-on programming, clears any global NAK the firmware left set, and lets the host
/// see the device (Linux `dwc2_hsotg_core_init_disconnected`, in that order).
fn connect() {
    let control = usb::DEVICE_CONTROL.read();
    usb::DEVICE_CONTROL.write(control | bits::POWER_ON_PROGRAMMING_DONE);
    wait_until(|| false, POWER_ON_PROGRAMMING_MICROS);
    let control = usb::DEVICE_CONTROL.read() & !bits::POWER_ON_PROGRAMMING_DONE;
    let clear_naks = bits::CLEAR_GLOBAL_OUT_NAK | bits::CLEAR_GLOBAL_IN_NAK;
    usb::DEVICE_CONTROL.write((control | clear_naks) & !bits::SOFT_DISCONNECT);
}

fn wait_for_ahb_idle() {
    wait_until(
        || usb::RESET_CONTROL.read() & bits::AHB_IDLE != 0,
        SHORT_TIMEOUT_MICROS,
    );
}

/// The PHY interface and, for UTMI+, its turnaround time (Linux `dwc2_hs_phy_init`,
/// `dwc2_phy_init` and `dwc2_set_turnaround_time`); timeout calibration 7; no OTG negotiation.
fn phy_config(current: u32, phy: Phy) -> u32 {
    let cleared = current
        & !(bits::ULPI_NOT_UTMI
            | bits::ULPI_DOUBLE_DATA_RATE
            | bits::ULPI_FULL_SPEED_ONLY
            | bits::ULPI_CLOCK_SUSPEND
            | bits::PHY_SELECT_FULL_SPEED
            | bits::PHY_INTERFACE_16_BIT
            | bits::FORCE_HOST_MODE
            | bits::FORCE_DEVICE_MODE
            | bits::SRP_CAPABLE
            | bits::HNP_CAPABLE
            | bits::TIMEOUT_CALIBRATION_MASK);
    let interface = match phy {
        Phy::Utmi8Bit => (cleared & !bits::TURNAROUND_MASK) | (9 << bits::TURNAROUND_SHIFT),
        Phy::Utmi16Bit => {
            (cleared & !bits::TURNAROUND_MASK)
                | (5 << bits::TURNAROUND_SHIFT)
                | bits::PHY_INTERFACE_16_BIT
        }
        Phy::Ulpi => cleared | bits::ULPI_NOT_UTMI,
    };
    interface | bits::TIMEOUT_CALIBRATION_MASK
}

fn configure_device_speed() {
    let config = usb::DEVICE_CONFIG.read()
        & !(bits::DEVICE_SPEED_MASK
            | bits::DEVICE_ADDRESS_MASK
            | bits::PERIODIC_FRAME_INTERVAL_MASK);
    usb::DEVICE_CONFIG.write(config | bits::DEVICE_SPEED_FULL_ON_HIGH_SPEED_PHY);
}

/// Lays out the FIFO RAM: receive FIFO, then one transmit FIFO per IN endpoint, back to back.
fn configure_fifos() {
    usb::RECEIVE_FIFO_SIZE.write(RECEIVE_FIFO_WORDS);
    let mut start = RECEIVE_FIFO_WORDS;
    usb::NON_PERIODIC_TRANSMIT_FIFO_SIZE.write((TRANSMIT_FIFO_WORDS << 16) | start);
    for number in 1..=3 {
        start = start.saturating_add(TRANSMIT_FIFO_WORDS);
        usb::transmit_fifo_size(number).write((TRANSMIT_FIFO_WORDS << 16) | start);
    }
}

/// Status bits latch whatever the masks say, but the endpoint summary bits only reflect unmasked
/// endpoints, so unmask everything this driver reads. The core's interrupt line stays off.
fn configure_interrupt_reporting() {
    usb::DEVICE_IN_ENDPOINT_MASK.write(bits::TRANSFER_COMPLETE);
    usb::DEVICE_ALL_ENDPOINTS_MASK.write(u32::MAX);
    usb::INTERRUPT_MASK.write(
        bits::USB_RESET
            | bits::ENUMERATION_DONE
            | bits::SUSPEND
            | bits::WAKEUP
            | bits::RECEIVE_FIFO_NOT_EMPTY
            | bits::IN_ENDPOINT
            | bits::OUT_ENDPOINT,
    );
    usb::INTERRUPT_STATUS.write(u32::MAX);
}

/// Empties the receive FIFO and every transmit FIFO.
fn flush_fifos() {
    let all_transmit_fifos = 0x10 << bits::TRANSMIT_FIFO_SHIFT;
    usb::RESET_CONTROL.write(bits::TRANSMIT_FIFO_FLUSH | all_transmit_fifos);
    wait_until(
        || usb::RESET_CONTROL.read() & bits::TRANSMIT_FIFO_FLUSH == 0,
        SHORT_TIMEOUT_MICROS,
    );
    usb::RESET_CONTROL.write(bits::RECEIVE_FIFO_FLUSH);
    wait_until(
        || usb::RESET_CONTROL.read() & bits::RECEIVE_FIFO_FLUSH == 0,
        SHORT_TIMEOUT_MICROS,
    );
}

fn flush_transmit_fifo(number: u8) {
    usb::RESET_CONTROL
        .write(bits::TRANSMIT_FIFO_FLUSH | (u32::from(number) << bits::TRANSMIT_FIFO_SHIFT));
    wait_until(
        || usb::RESET_CONTROL.read() & bits::TRANSMIT_FIFO_FLUSH == 0,
        SHORT_TIMEOUT_MICROS,
    );
}

fn set_address(address: u8) {
    let config = usb::DEVICE_CONFIG.read() & !bits::DEVICE_ADDRESS_MASK;
    let address = (u32::from(address) << bits::DEVICE_ADDRESS_SHIFT) & bits::DEVICE_ADDRESS_MASK;
    usb::DEVICE_CONFIG.write(config | address);
}

/// The IN endpoint control word after a reset: NAK until there is data, its own transmit FIFO.
fn in_control_bits(number: u8, setup: EndpointSetup) -> u32 {
    let fifo = u32::from(number) << bits::TRANSMIT_FIFO_NUMBER_SHIFT;
    match number {
        // Endpoint 0's size field is a code; 0 means 64 bytes.
        0 => bits::SET_NAK | fifo,
        _ => {
            let size = u32::from(setup.max_packet_bytes);
            bits::SET_NAK | bits::ACTIVE | bits::SET_DATA0_PID | setup.type_bits() | fifo | size
        }
    }
}

/// Lets an OUT endpoint accept one packet (endpoint 0: also up to three SETUP packets).
fn arm_out(number: u8, setup: EndpointSetup) {
    let registers = usb::out_endpoint(number);
    let size = u32::from(setup.max_packet_bytes);
    let transfer = match number {
        0 => bits::SETUP_COUNT_THREE | (1 << bits::PACKET_COUNT_SHIFT) | size,
        _ => (1 << bits::PACKET_COUNT_SHIFT) | size,
    };
    registers.transfer_size.write(transfer);
    registers
        .control
        .write(registers.control.read() | bits::ENDPOINT_ENABLE | bits::CLEAR_NAK);
}

/// Queues one packet on IN endpoint `number`.
fn transmit(number: u8, setup: EndpointSetup, bytes: &[u8]) -> usb_device::Result<usize> {
    if bytes.len() > usize::from(setup.max_packet_bytes) {
        return Err(UsbError::BufferOverflow);
    }
    let registers = usb::in_endpoint(number);
    // Endpoint 0 is exempt: a SETUP can cut a control transfer short and leave it enabled.
    if number != 0 && registers.control.read() & bits::ENDPOINT_ENABLE != 0 {
        return Err(UsbError::WouldBlock);
    }
    let words = u32::try_from(bytes.len().div_ceil(4)).map_err(|_| UsbError::BufferOverflow)?;
    if words > registers.fifo_status.read() & 0xFFFF {
        return Err(UsbError::WouldBlock);
    }
    let length = u32::try_from(bytes.len()).map_err(|_| UsbError::BufferOverflow)?;
    registers
        .transfer_size
        .write((1 << bits::PACKET_COUNT_SHIFT) | length);
    registers
        .control
        .write(registers.control.read() | bits::ENDPOINT_ENABLE | bits::CLEAR_NAK);
    write_fifo(usb::fifo(number), bytes);
    Ok(bytes.len())
}

fn write_fifo(fifo: Register, bytes: &[u8]) {
    for chunk in bytes.chunks(4) {
        let mut word = [0; 4];
        if let Some(destination) = word.get_mut(..chunk.len()) {
            destination.copy_from_slice(chunk);
        }
        fifo.write(u32::from_le_bytes(word));
    }
}

/// Handles the core's bus events and FIFO traffic, and reports what `usb-device` must act on.
fn poll_core(endpoints: &mut Endpoints) -> PollResult {
    let status = usb::INTERRUPT_STATUS.read();
    report_status_change(endpoints, status);
    if status & bits::USB_RESET != 0 {
        // Re-arm at once, as Linux does in its reset handler: the host's first SETUP can arrive
        // before usb-device has seen the reset.
        usb::INTERRUPT_STATUS.write(bits::USB_RESET);
        flush_fifos();
        set_address(0);
        endpoints.configure();
        log_line!("usb: bus reset");
    }
    let bus_event = [
        (bits::ENUMERATION_DONE, PollResult::Reset),
        (bits::WAKEUP, PollResult::Resume),
        (bits::SUSPEND, PollResult::Suspend),
    ]
    .into_iter()
    .find(|&(bit, _)| status & bit != 0);
    if let Some((bit, result)) = bus_event {
        usb::INTERRUPT_STATUS.write(bit);
        if bit == bits::ENUMERATION_DONE {
            let speed = (usb::DEVICE_STATUS.read() >> 1) & 0b11;
            log_line!(
                "usb: enumeration done, speed code {speed} (1 = full speed on the high-speed PHY)"
            );
        }
        return result;
    }
    if status & bits::RECEIVE_FIFO_NOT_EMPTY != 0 {
        receive(endpoints);
    }
    endpoint_events(endpoints)
}

/// Logs the bus-state bits of the interrupt status when they change.
fn report_status_change(endpoints: &mut Endpoints, status: u32) {
    let reported = status & REPORTED_STATUS_BITS;
    if reported != endpoints.reported_status {
        log_line!("usb: interrupt status {status:#010x}");
        endpoints.reported_status = reported;
    }
}

/// Handles the entry at the head of the shared receive FIFO.
fn receive(endpoints: &mut Endpoints) {
    let status = usb::RECEIVE_STATUS_READ.read();
    let number = u8::try_from(status & 0xF).unwrap_or(0);
    let byte_count = usize::try_from((status >> 4) & 0x7FF).unwrap_or(0);
    let endpoint = endpoints
        .outputs
        .get_mut(usize::from(number))
        .and_then(Option::as_mut);
    match ((status >> 17) & 0xF, endpoint) {
        (packet_status::SETUP_DATA, Some(endpoint)) => {
            if usb::in_endpoint(0).transfer_size.read() & bits::PACKET_COUNT_MASK != 0 {
                flush_transmit_fifo(0);
            }
            pop_into(endpoint, byte_count, Packet::Setup);
            log_line!(
                "usb: setup {:02x?}",
                endpoint.bytes.get(..8).unwrap_or_default()
            );
        }
        // Leave the packet in the FIFO until the previous one has been read.
        (packet_status::OUT_DATA, Some(endpoint)) if endpoint.packet != Packet::Empty => {}
        (packet_status::OUT_DATA, Some(endpoint)) => pop_into(endpoint, byte_count, Packet::Data),
        (packet_status::OUT_DONE | packet_status::SETUP_DONE, Some(endpoint)) => {
            let _ = usb::RECEIVE_STATUS_POP.read();
            transfer_finished(number, endpoint);
        }
        (_, _) => discard(byte_count),
    }
}

fn pop_into(endpoint: &mut OutEndpoint, byte_count: usize, packet: Packet) {
    let _ = usb::RECEIVE_STATUS_POP.read();
    endpoint.fill_from_fifo(byte_count, packet);
}

/// Pops an entry nobody wants, including any data words that follow it.
fn discard(byte_count: usize) {
    let _ = usb::RECEIVE_STATUS_POP.read();
    for _ in 0..byte_count.div_ceil(4) {
        let _ = usb::fifo(0).read();
    }
}

/// Re-arms an OUT endpoint whose transfer finished: endpoint 0 at once (a SETUP may follow any
/// moment), others once their buffer is free.
fn transfer_finished(number: u8, endpoint: &mut OutEndpoint) {
    match (number, endpoint.packet) {
        (0, _) | (_, Packet::Empty) => arm_out(number, endpoint.setup),
        (_, Packet::Data | Packet::Setup) => endpoint.rearm = Rearm::AfterRead,
    }
}

/// Collects finished IN transfers and waiting OUT and SETUP packets.
fn endpoint_events(endpoints: &Endpoints) -> PollResult {
    let mut ep_in_complete = 0;
    for (number, _) in numbered(&endpoints.inputs) {
        let interrupt = usb::in_endpoint(number).interrupt;
        if interrupt.read() & bits::TRANSFER_COMPLETE != 0 {
            interrupt.write(bits::TRANSFER_COMPLETE);
            ep_in_complete |= endpoint_bit(number);
        }
    }
    let (mut ep_out, mut ep_setup) = (0, 0);
    for (number, endpoint) in numbered(&endpoints.outputs) {
        match endpoint.packet {
            Packet::Data => ep_out |= endpoint_bit(number),
            Packet::Setup => ep_setup |= endpoint_bit(number),
            Packet::Empty => {}
        }
    }
    match ep_in_complete | ep_out | ep_setup {
        0 => PollResult::None,
        _ => PollResult::Data {
            ep_out,
            ep_in_complete,
            ep_setup,
        },
    }
}

/// The allocated entries of an endpoint table, with their endpoint numbers.
fn numbered<T>(table: &[Option<T>; ENDPOINT_COUNT]) -> impl Iterator<Item = (u8, &T)> {
    (0u8..)
        .zip(table.iter())
        .filter_map(|(number, slot)| Some((number, slot.as_ref()?)))
}

fn numbered_mut<T>(table: &mut [Option<T>; ENDPOINT_COUNT]) -> impl Iterator<Item = (u8, &mut T)> {
    (0u8..)
        .zip(table.iter_mut())
        .filter_map(|(number, slot)| Some((number, slot.as_mut()?)))
}

fn endpoint_bit(number: u8) -> u16 {
    1_u16.checked_shl(u32::from(number)).unwrap_or(0)
}

fn endpoint_number(address: EndpointAddress) -> u8 {
    u8::try_from(address.index()).unwrap_or(u8::MAX)
}

fn registers_of(address: EndpointAddress) -> usb::EndpointRegisters {
    match address.direction() {
        UsbDirection::In => usb::in_endpoint(endpoint_number(address)),
        UsbDirection::Out => usb::out_endpoint(endpoint_number(address)),
    }
}

/// Spins until `condition` holds or `timeout_micros` pass. A timeout is not an error here: the
/// sequence carries on, and the hardware watchdog catches a core that never comes up.
fn wait_until(condition: impl Fn() -> bool, timeout_micros: u64) {
    let clock = SystemTimer;
    let start = clock.now_micros();
    while !condition() && clock.now_micros().saturating_sub(start) < timeout_micros {
        core::hint::spin_loop();
    }
}
