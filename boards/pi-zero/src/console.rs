//! The consoles: where log text goes and typed commands come from.
//!
//! The main console is UART0 on GPIO 14/15: on hardware through a 3.3 V USB-serial adapter
//! (docs/serial-wiring.html), in QEMU on the terminal running it. It drains [`crate::log`] a FIFO's
//! worth at a time, so a long log never stalls the main loop, and [`Console::flush`] sends the rest
//! before a reset. On hardware the USB link (a CDC-ACM serial port on the OTG connector) runs beside
//! it with its own copy of the log ([`crate::log::Sink`]): it shows the log while a terminal has the
//! port open, takes the same commands, and logs its state changes. The same USB device is also a
//! keyboard, which types text items out ([`Console::send_key_report`]).

use pass_man_core::command_line::Command;
use pass_man_core::keyboard::Report;

/// Longest command line, in bytes.
const COMMAND_LINE_BYTES: usize = 32;

/// What became of a keyboard report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySend {
    /// The host will read it.
    Sent,
    /// The last report hasn't been read yet (or the host hasn't configured the keyboard); try again
    /// on a later pass.
    Busy,
    /// No console here is a keyboard.
    NoKeyboard,
}

/// A console to service each pass of the main loop.
pub trait Console {
    /// Moves typed text and waiting log text, and returns a command if a line was finished. Never
    /// blocks for long.
    fn poll(&mut self) -> Option<Command>;

    /// Sends everything waiting, blocking until done; for just before a reset.
    fn flush(&mut self);

    /// Queues one keyboard report for the host, if this console is also a keyboard.
    fn send_key_report(&mut self, _report: &Report) -> KeySend {
        KeySend::NoKeyboard
    }
}

/// Two consoles serviced together; a command from either counts.
impl<First: Console, Second: Console> Console for (First, Second) {
    fn poll(&mut self) -> Option<Command> {
        let first = self.0.poll();
        let second = self.1.poll();
        first.or(second)
    }

    fn flush(&mut self) {
        self.0.flush();
        self.1.flush();
    }

    fn send_key_report(&mut self, report: &Report) -> KeySend {
        match self.0.send_key_report(report) {
            KeySend::NoKeyboard => self.1.send_key_report(report),
            sent_or_busy @ (KeySend::Sent | KeySend::Busy) => sent_or_busy,
        }
    }
}

#[cfg(not(feature = "qemu"))]
pub use usb::{UsbLink, UsbSerial, usb_serial};

pub use uart::UartConsole;

mod uart {
    use pass_man_core::command_line::{Command, CommandLine};

    use super::{COMMAND_LINE_BYTES, Console};
    use crate::log::{self, Sink};
    use crate::uart::Uart;

    /// UART0 as the console.
    #[derive(Debug)]
    pub struct UartConsole {
        uart: Uart,
        line_end: LineEnd,
        line: CommandLine<COMMAND_LINE_BYTES>,
    }

    /// Where a CRLF stands: terminals want CRLF, the log holds plain LF.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum LineEnd {
        NotStarted,
        CarriageReturnSent,
    }

    impl UartConsole {
        /// A console on an initialised UART.
        pub fn new(uart: Uart) -> Self {
            Self {
                uart,
                line_end: LineEnd::NotStarted,
                line: CommandLine::new(),
            }
        }

        /// Echoes typed bytes into the log until a line finishes, and returns its command. Bytes
        /// after it stay in the receive FIFO for the next poll, so no command is lost.
        fn take_typed_text(&mut self) -> Option<Command> {
            while let Some(byte) = self.uart.read_byte() {
                match byte {
                    b'\r' => log::bytes(b"\n"),
                    _ => log::bytes(&[byte]),
                }
                if let Some(command) = self.line.push(byte) {
                    return Some(command);
                }
            }
            None
        }

        /// Sends log bytes until the transmit FIFO is full; the rest waits for the next poll.
        fn send_log(&mut self) {
            log::with_log(Sink::Uart, |log| {
                if log.take_dropped_bytes() > 0 {
                    log.push(b"[log full: some bytes were dropped]\n");
                }
                let mut sent: usize = 0;
                for &byte in log.pending() {
                    if !self.send(byte) {
                        break;
                    }
                    sent = sent.saturating_add(1);
                }
                log.consume(sent);
            });
        }

        /// Whether `byte` went out completely (an LF only once its CR is out too).
        fn send(&mut self, byte: u8) -> bool {
            if byte != b'\n' {
                return self.uart.try_write_byte(byte).is_ok();
            }
            if self.line_end == LineEnd::NotStarted {
                if self.uart.try_write_byte(b'\r').is_err() {
                    return false;
                }
                self.line_end = LineEnd::CarriageReturnSent;
            }
            let sent = self.uart.try_write_byte(b'\n').is_ok();
            if sent {
                self.line_end = LineEnd::NotStarted;
            }
            sent
        }

        fn log_is_empty() -> bool {
            let mut empty = false;
            log::with_log(Sink::Uart, |log| empty = log.pending().is_empty());
            empty
        }
    }

    impl Console for UartConsole {
        fn poll(&mut self) -> Option<Command> {
            let command = self.take_typed_text();
            self.send_log();
            command
        }

        fn flush(&mut self) {
            while !Self::log_is_empty() {
                self.send_log();
            }
            self.uart.wait_until_sent();
        }
    }
}

#[cfg(not(feature = "qemu"))]
mod usb {
    use core::fmt;

    use pass_man_core::command_line::{Command, CommandLine};
    use usb_device::bus::UsbBusAllocator;
    use usb_device::device::{
        StringDescriptors, UsbDevice, UsbDeviceBuilder, UsbDeviceState, UsbVidPid,
    };
    use usbd_hid::descriptor::{KeyboardReport, SerializedDescriptor};
    use usbd_hid::hid_class::{
        HIDClass, HidClassSettings, HidCountryCode, HidProtocol, HidSubClass, ProtocolModeConfig,
    };
    use usbd_serial::SerialPort;

    use pass_man_core::keyboard::Report;
    use pass_man_core::platform::Clock;

    use super::{COMMAND_LINE_BYTES, Console, KeySend};
    use crate::dwc2::Dwc2Bus;
    use crate::log::{self, Sink};
    use crate::timer::SystemTimer;

    /// How long [`Console::flush`] keeps sending before a reset; the host may not be reading.
    const FLUSH_MICROS: u64 = 50_000;

    /// pid.codes' test VID/PID, for private testing only; a release needs its own PID.
    const TEST_VID_PID: UsbVidPid = UsbVidPid(0x1209, 0x0001);
    const EP0_PACKET_BYTES: u8 = 64;
    /// How often the host reads the keyboard, in ms. Each character is two reports (press, then
    /// all keys up), so this types about 250 characters a second.
    const KEYBOARD_POLL_MS: u8 = 2;

    /// What the device is besides a serial port.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Shape {
        /// Only the serial port: the loader.
        SerialOnly,
        /// The serial port and a keyboard: the app.
        WithKeyboard,
    }

    /// A USB device with one CDC-ACM serial port.
    pub struct UsbSerial<'bus> {
        /// The device, to poll.
        pub device: UsbDevice<'bus, Dwc2Bus>,
        /// Its serial port.
        pub port: SerialPort<'bus, Dwc2Bus>,
    }

    /// Describes a serial-port device to the host; it connects when first polled. macOS names it
    /// `/dev/cu.usbmodem<serial>1`. `None` if `usb-device` rejects the description (only possible
    /// if the constants here are wrong).
    pub fn usb_serial<'bus>(
        allocator: &'bus UsbBusAllocator<Dwc2Bus>,
        product: &'static str,
        serial: &'static str,
    ) -> Option<UsbSerial<'bus>> {
        let port = SerialPort::new(allocator);
        let device = build_device(allocator, product, serial, Shape::SerialOnly)?;
        Some(UsbSerial { device, port })
    }

    /// The device description; every class must be allocated before this.
    #[expect(
        clippy::large_stack_frames,
        reason = "clippy counts each by-value step of usb-device's builder chain separately (~10 KB); \
                  the optimised frame, inlined into the app's start_consoles, measured 2,400 bytes"
    )]
    fn build_device<'bus>(
        allocator: &'bus UsbBusAllocator<Dwc2Bus>,
        product: &'static str,
        serial: &'static str,
        shape: Shape,
    ) -> Option<UsbDevice<'bus, Dwc2Bus>> {
        let strings = StringDescriptors::default()
            .manufacturer("pass_man")
            .product(product)
            .serial_number(serial);
        let builder = UsbDeviceBuilder::new(allocator, TEST_VID_PID);
        let builder = match shape {
            Shape::SerialOnly => builder.device_class(usbd_serial::USB_CLASS_CDC),
            Shape::WithKeyboard => builder.composite_with_iads(),
        };
        let device = builder
            .strings(&[strings])
            .ok()?
            .max_packet_size_0(EP0_PACKET_BYTES)
            .ok()?
            .build();
        Some(device)
    }

    /// A boot-protocol keyboard (8-byte reports, as [`pass_man_core::keyboard`] makes), with a US
    /// layout, so hosts read it without a driver of their own.
    fn keyboard(allocator: &UsbBusAllocator<Dwc2Bus>) -> HIDClass<'_, Dwc2Bus> {
        let settings = HidClassSettings {
            subclass: HidSubClass::Boot,
            protocol: HidProtocol::Keyboard,
            config: ProtocolModeConfig::ForceBoot,
            locale: HidCountryCode::US,
        };
        HIDClass::new_ep_in_with_settings(
            allocator,
            KeyboardReport::desc(),
            KEYBOARD_POLL_MS,
            settings,
        )
    }

    /// The app's USB serial port: shows the log while a terminal has it open, takes commands (typed
    /// text is echoed through the log, so the UART shows it too), and logs its state changes.
    pub struct UsbLink<'bus> {
        usb: UsbSerial<'bus>,
        keyboard: HIDClass<'bus, Dwc2Bus>,
        reported_state: UsbDeviceState,
        line: CommandLine<COMMAND_LINE_BYTES>,
        /// Typed bytes read from the port but not yet fed to `line` (after a finished command).
        unread: [u8; 64],
        unread_start: usize,
        unread_end: usize,
    }

    impl<'bus> UsbLink<'bus> {
        /// The app's serial number: macOS names the port `/dev/cu.usbmodemapp1`.
        pub const APP_SERIAL: &'static str = "app";

        /// The app's serial port, as `serial`, and its keyboard: one composite device. The serial
        /// port's interfaces come first, so macOS still names the port after `serial`. `None` as
        /// for [`usb_serial`].
        #[expect(
            clippy::large_stack_frames,
            reason = "clippy adds up every by-value move of the classes and builder (~9 KB); the \
                      optimised frame of the app's start_consoles, where this is inlined, \
                      measured 2,400 bytes"
        )]
        pub fn new(
            allocator: &'bus UsbBusAllocator<Dwc2Bus>,
            serial: &'static str,
        ) -> Option<Self> {
            let port = SerialPort::new(allocator);
            let keyboard = keyboard(allocator);
            let device = build_device(allocator, "pass_man", serial, Shape::WithKeyboard)?;
            let usb = UsbSerial { device, port };
            let reported_state = usb.device.state();
            Some(Self {
                usb,
                keyboard,
                reported_state,
                line: CommandLine::new(),
                unread: [0; 64],
                unread_start: 0,
                unread_end: 0,
            })
        }

        /// Reads a packet when none is waiting, echoing it into the log, then feeds bytes to the
        /// command line until a line finishes; the rest waits for the next poll, so no command is
        /// lost.
        fn take_typed_text(&mut self) -> Option<Command> {
            if self.unread_start == self.unread_end {
                let count = self.usb.port.read(&mut self.unread).unwrap_or(0);
                for &byte in self.unread.get(..count).unwrap_or_default() {
                    match byte {
                        b'\r' => log::bytes(b"\n"),
                        _ => log::bytes(&[byte]),
                    }
                }
                (self.unread_start, self.unread_end) = (0, count);
            }
            while let Some(&byte) = self.unread.get(self.unread_start..self.unread_end)?.first() {
                self.unread_start = self.unread_start.saturating_add(1);
                if let Some(command) = self.line.push(byte) {
                    return Some(command);
                }
            }
            None
        }

        /// Sends waiting log text while a terminal has the port open (DTR raised).
        fn send_log(&mut self) {
            if !self.usb.port.dtr() {
                return;
            }
            log::with_log(Sink::Usb, |log| {
                if log.take_dropped_bytes() > 0 {
                    log.push(b"\n[log full: some bytes were dropped]\n");
                }
                let sent = send_line_piece(&mut self.usb.port, log.pending());
                log.consume(sent);
            });
        }

        fn report_state_change(&mut self) {
            let state = self.usb.device.state();
            if state != self.reported_state {
                log_line!("usb: device state {:?} -> {state:?}", self.reported_state);
                self.reported_state = state;
            }
        }
    }

    impl UsbLink<'_> {
        fn poll_device(&mut self) {
            let _ = self
                .usb
                .device
                .poll(&mut [&mut self.usb.port, &mut self.keyboard]);
        }
    }

    impl Console for UsbLink<'_> {
        fn poll(&mut self) -> Option<Command> {
            self.poll_device();
            let command = self.take_typed_text();
            self.report_state_change();
            self.send_log();
            command
        }

        /// Best effort: keeps sending for up to 50 ms.
        fn flush(&mut self) {
            let clock = SystemTimer;
            let started = clock.now_micros();
            while clock.now_micros().saturating_sub(started) < FLUSH_MICROS {
                self.poll_device();
                self.send_log();
            }
        }

        fn send_key_report(&mut self, report: &Report) -> KeySend {
            match self.keyboard.push_raw_input(report) {
                Ok(_) => KeySend::Sent,
                Err(_) => KeySend::Busy,
            }
        }
    }

    /// Writes the start of `pending` and returns how many log bytes that consumed. Terminals want
    /// CRLF and the log holds plain LF, so a line ending goes as its own write and counts only once
    /// the whole CRLF went (a lone CR sent first is harmless).
    fn send_line_piece(port: &mut SerialPort<'_, Dwc2Bus>, pending: &[u8]) -> usize {
        let result = match pending.iter().position(|&byte| byte == b'\n') {
            Some(0) => port.write(b"\r\n").map(|written| usize::from(written == 2)),
            Some(line_end) => port.write(pending.get(..line_end).unwrap_or_default()),
            None => port.write(pending),
        };
        result.unwrap_or(0)
    }

    impl fmt::Debug for UsbSerial<'_> {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.debug_struct("UsbSerial").finish_non_exhaustive()
        }
    }

    impl fmt::Debug for UsbLink<'_> {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter
                .debug_struct("UsbLink")
                .field("reported_state", &self.reported_state)
                .finish_non_exhaustive()
        }
    }
}
