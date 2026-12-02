//! The firmware's log: static buffers that every part of the firmware can write to without passing
//! anything around, one per console that reads it.
//!
//! Each line goes to every [`Sink`]'s buffer, and each console drains its own at its own pace: the
//! UART all the time, the USB link only while a terminal has its port open. A console that isn't
//! being read fills its buffer, then drops (and counts) new text, so it never holds up the other.

use core::cell::RefCell;
use core::fmt::{self, Write};

use critical_section::Mutex;
use pass_man_core::log_buffer::LogBuffer;

/// Bytes of log text each sink holds while it isn't being read: enough for the console to show
/// the longest text item at once.
pub const CAPACITY: usize = 64 * 1024;

/// A console that reads the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sink {
    /// UART0, the serial console.
    Uart,
    /// The app's USB serial port.
    Usb,
}

type Buffer = Mutex<RefCell<LogBuffer<CAPACITY>>>;

/// The buffers live in `.bss`, not on the 32 KiB stack.
static UART_LOG: Buffer = Mutex::new(RefCell::new(LogBuffer::new()));
static USB_LOG: Buffer = Mutex::new(RefCell::new(LogBuffer::new()));

/// The sinks a console drains: USB on hardware, the UART in QEMU (which has no USB).
#[cfg(not(feature = "qemu"))]
const SINKS: [Sink; 1] = [Sink::Usb];
#[cfg(feature = "qemu")]
const SINKS: [Sink; 1] = [Sink::Uart];

/// Appends a formatted line to the log: `log_line!("usb: {error:?}")`.
#[macro_export]
macro_rules! log_line {
    ($($argument:tt)*) => {
        $crate::log::line(format_args!($($argument)*))
    };
}

/// Appends a formatted line for every sink. Dropped for a sink whose buffer is full or already
/// being written (cannot happen while interrupts stay off).
pub fn line(arguments: fmt::Arguments<'_>) {
    for sink in SINKS {
        with_log(sink, |log| {
            let _ = log.write_fmt(arguments);
            log.push(b"\n");
        });
    }
}

/// Appends raw bytes, such as echoed keystrokes, for every sink.
pub fn bytes(text: &[u8]) {
    for sink in SINKS {
        with_log(sink, |log| log.push(text));
    }
}

/// Runs `action` on `sink`'s buffer; does nothing if it is already borrowed.
pub fn with_log(sink: Sink, action: impl FnOnce(&mut LogBuffer<CAPACITY>)) {
    let buffer = match sink {
        Sink::Uart => &UART_LOG,
        Sink::Usb => &USB_LOG,
    };
    critical_section::with(|section| {
        if let Ok(mut log) = buffer.borrow(section).try_borrow_mut() {
            action(&mut log);
        }
    });
}
