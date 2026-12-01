//! BCM2835 GPIO pins as `embedded-hal` digital pins.

use core::convert::Infallible;

use embedded_hal::delay::DelayNs;
use embedded_hal::digital::{ErrorType, InputPin, OutputPin};

use crate::mmio::{Register, gpio};

/// A BCM GPIO number, 0 to 53.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line(u8);

/// What a pin is connected to inside the chip (datasheet table 6-2).
#[derive(Debug, Clone, Copy)]
pub enum Function {
    Input,
    Output,
    /// UART0 on GPIO 14/15, SPI0 on GPIO 7-11.
    Alternate0,
    /// The SD host controller ("EMMC") on GPIO 48-53.
    Alternate3,
}

/// The internal resistor on an input.
#[derive(Debug, Clone, Copy)]
pub enum Pull {
    None,
    Up,
}

/// A pin driven by the CPU.
#[derive(Debug)]
pub struct Output {
    line: Line,
}

/// A pin read by the CPU.
#[derive(Debug)]
pub struct Input {
    line: Line,
}

impl Line {
    /// The highest GPIO number on the BCM2835.
    const LAST: u8 = 53;

    /// The line numbered `NUMBER`, checked at compile time.
    pub const fn fixed<const NUMBER: u8>() -> Self {
        const { assert!(NUMBER <= Self::LAST, "the BCM2835 has GPIO 0 to 53") };
        Self(NUMBER)
    }

    /// Connects the pin to `function`.
    pub fn select(self, function: Function) {
        let Some(register) = gpio::FUNCTION_SELECT.get(usize::from(self.0 / 10)) else {
            return;
        };
        let shift = u32::from(self.0 % 10).saturating_mul(3);
        let cleared = register.read() & !(0b111 << shift);
        register.write(cleared | (function.bits() << shift));
    }

    /// Sets the internal pull resistor. `delay` paces the sequence the datasheet requires.
    pub fn set_pull(self, pull: Pull, delay: &mut impl DelayNs) {
        let Some(clock) = gpio::PULL_CLOCK.get(self.bank()) else {
            return;
        };
        gpio::PULL.write(pull.bits());
        delay.delay_us(1);
        clock.write(self.bank_mask());
        delay.delay_us(1);
        gpio::PULL.write(0);
        clock.write(0);
    }

    fn bank(self) -> usize {
        usize::from(self.0 / 32)
    }

    fn bank_mask(self) -> u32 {
        1 << (self.0 % 32)
    }

    fn write_bank(self, registers: &[Register; 2]) {
        if let Some(register) = registers.get(self.bank()) {
            register.write(self.bank_mask());
        }
    }

    fn is_high(self) -> bool {
        gpio::LEVEL
            .get(self.bank())
            .is_some_and(|level| level.read() & self.bank_mask() != 0)
    }
}

impl Function {
    const fn bits(self) -> u32 {
        match self {
            Self::Input => 0b000,
            Self::Output => 0b001,
            Self::Alternate0 => 0b100,
            Self::Alternate3 => 0b111,
        }
    }
}

impl Pull {
    const fn bits(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Up => 2,
        }
    }
}

impl Output {
    /// Makes `line` an output.
    pub fn new(line: Line) -> Self {
        line.select(Function::Output);
        Self { line }
    }
}

impl Input {
    /// Makes `line` an input with `pull`.
    pub fn new(line: Line, pull: Pull, delay: &mut impl DelayNs) -> Self {
        line.select(Function::Input);
        line.set_pull(pull, delay);
        Self { line }
    }
}

impl ErrorType for Output {
    type Error = Infallible;
}

impl OutputPin for Output {
    fn set_high(&mut self) -> Result<(), Infallible> {
        self.line.write_bank(&gpio::SET);
        Ok(())
    }

    fn set_low(&mut self) -> Result<(), Infallible> {
        self.line.write_bank(&gpio::CLEAR);
        Ok(())
    }
}

impl ErrorType for Input {
    type Error = Infallible;
}

impl InputPin for Input {
    fn is_high(&mut self) -> Result<bool, Infallible> {
        Ok(self.line.is_high())
    }

    fn is_low(&mut self) -> Result<bool, Infallible> {
        Ok(!self.line.is_high())
    }
}
