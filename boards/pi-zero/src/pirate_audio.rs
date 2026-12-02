//! The Pimoroni Pirate Audio hat: four buttons and a 240×240 ST7789 display on SPI0.
//!
//! Pins (BCM numbers, from pinout.xyz): buttons A 5, B 6, X 16, Y 24 (20 on older boards); display
//! chip select CE1 (7), data/command 9, MOSI 10, clock 11, backlight 13; I2S 18, 19, 21; amp enable
//! 25. The display is driven by `mipidsi` through `embedded-hal-bus`'s `ExclusiveDevice`, with
//! chip select as a plain GPIO output. The backlight goes on once the display answers, so a dark
//! screen means the firmware didn't get that far.

use core::convert::Infallible;

use embedded_hal::delay::DelayNs;
use embedded_hal::digital::{InputPin, OutputPin};
use embedded_hal_bus::spi::{DeviceError, ExclusiveDevice};
use mipidsi::dcs::{
    BitsPerPixel, EnterNormalMode, ExitSleepMode, InterfaceExt, PixelFormat, SetAddressMode,
    SetDisplayOn, SetInvertMode, SetPixelFormat,
};
use mipidsi::interface::Interface;
use mipidsi::interface::{SpiError as InterfaceError, SpiInterface};
use mipidsi::models::{Model, ModelInitError, ST7789};
use mipidsi::options::{ColorInversion, ModelOptions, Orientation, Rotation};
use mipidsi::{Builder, InitError, NoResetPin};
use pass_man_core::debounce::{Debouncer, Level};
use pass_man_core::quick_menu::Key;

use crate::gpio::{Input, Line, Output, Pull};
use crate::spi::{Spi0, SpiError};
use crate::timer::SystemTimer;

/// The display panel's size in pixels, both ways.
const DISPLAY_PIXELS: u16 = 240;
/// The ST7789's wait after a software reset: 5 ms from sleep, but 120 ms if the panel was awake, as
/// it is when the app restarts without a power cut (ST7789V datasheet, SWRESET).
const RESET_WAIT_MICROS: u32 = 120_000;
/// The ST7789's wait after leaving sleep, before the next command (datasheet, SLPOUT).
const WAKE_WAIT_MICROS: u32 = 5_000;

/// The display's SPI device: SPI0 with GPIO 7 as chip select.
pub type DisplaySpi = ExclusiveDevice<Spi0, Output, SystemTimer>;

/// The display, ready for `embedded-graphics`; `'buffer` is the SPI interface's pixel buffer.
pub type Display<'buffer> =
    mipidsi::Display<SpiInterface<'buffer, DisplaySpi, Output>, Panel, NoResetPin>;

/// A failed write to the display.
pub type DisplayError = InterfaceError<DeviceError<SpiError, Infallible>, Infallible>;

/// Why the display did not start.
pub type DisplayStartError = InitError<DisplayError, Infallible>;

/// The hat's ST7789 panel: `mipidsi`'s `ST7789` set-up, but waiting only as long as the datasheet
/// requires (125 ms) where `mipidsi` waits 300 ms, which was over half of the app's start-up.
#[derive(Debug, Clone, Copy)]
pub struct Panel;

/// The hat's buttons by position, display facing you (letters printed on the board in brackets).
#[derive(Debug, Clone, Copy)]
enum ButtonName {
    /// A.
    TopLeft,
    /// B.
    BottomLeft,
    /// X.
    TopRight,
    /// Y.
    BottomRight,
    /// Y on boards made before the move from GPIO 20 to 24.
    BottomRightOlderBoards,
}

#[derive(Debug)]
struct Button {
    name: ButtonName,
    pin: Input,
    debouncer: Debouncer,
}

/// The hat's button pins.
#[derive(Debug)]
pub struct PirateAudio {
    buttons: [Button; 5],
}

impl ButtonName {
    const ALL: [Self; 5] = [
        Self::TopLeft,
        Self::BottomLeft,
        Self::TopRight,
        Self::BottomRight,
        Self::BottomRightOlderBoards,
    ];

    const fn line(self) -> Line {
        match self {
            Self::TopLeft => Line::fixed::<5>(),
            Self::BottomLeft => Line::fixed::<6>(),
            Self::TopRight => Line::fixed::<16>(),
            Self::BottomRight => Line::fixed::<24>(),
            Self::BottomRightOlderBoards => Line::fixed::<20>(),
        }
    }

    /// The menu key beside the button: the menu's keys sit at the screen's corners.
    const fn key(self) -> Key {
        match self {
            Self::TopLeft => Key::Up,
            Self::BottomLeft => Key::Down,
            Self::TopRight => Key::Select,
            Self::BottomRight | Self::BottomRightOlderBoards => Key::Back,
        }
    }
}

impl Button {
    /// The buttons short their pin to ground, so they read low when pressed.
    fn new(name: ButtonName, delay: &mut impl DelayNs) -> Self {
        let pin = Input::new(name.line(), Pull::Up, delay);
        Self {
            name,
            pin,
            debouncer: Debouncer::new(),
        }
    }

    /// Whether the button settled into pressed with this reading. Never under QEMU, which has no
    /// buttons and does not model the pull-ups: every pin reads low there, and a pressed back key
    /// on home would lock the vault the tests have just made.
    fn newly_pressed(&mut self, now_micros: u64) -> bool {
        if cfg!(feature = "qemu") {
            return false;
        }
        let level = match self.pin.is_low() {
            Ok(true) => Level::Pressed,
            Ok(false) | Err(_) => Level::Released,
        };
        self.debouncer.sample(level, now_micros) == Some(Level::Pressed)
    }
}

impl PirateAudio {
    /// Claims the hat's button pins.
    pub fn init(delay: &mut impl DelayNs) -> Self {
        Self {
            buttons: ButtonName::ALL.map(|name| Button::new(name, delay)),
        }
    }

    /// Reads every button at `now_micros` and calls `on_press` with the key of each one that was
    /// just pressed (debounced, once per press). Call often.
    pub fn poll(&mut self, now_micros: u64, mut on_press: impl FnMut(Key)) {
        for button in &mut self.buttons {
            if button.newly_pressed(now_micros) {
                on_press(button.name.key());
            }
        }
    }
}

/// Starts the display: SPI0, chip select on GPIO 7, data/command on GPIO 9, then `mipidsi`'s
/// ST7789 set-up (a software reset, as the hat wires no reset line; about 125 ms of waits).
/// `buffer` holds pixels between SPI writes; 512 bytes is plenty.
///
/// The panel is 240×240 in the ST7789's 240×320 memory, colours inverted, in the controller's own
/// orientation: on hardware (2026-12-01) that puts the buttons left and right of upright text.
/// `Rotation::Deg90` showed it turned a quarter clockwise.
///
/// # Errors
/// [`DisplayStartError`] if SPI stalls (no peripheral, as in QEMU) or the configuration is refused.
pub fn start_display<'buffer>(
    buffer: &'buffer mut [u8],
    timer: &mut SystemTimer,
) -> Result<Display<'buffer>, DisplayStartError> {
    let chip_select = Output::new(Line::fixed::<7>());
    let data_command = Output::new(Line::fixed::<9>());
    let spi = match ExclusiveDevice::new(Spi0::init(*timer), chip_select, *timer) {
        Ok(spi) => spi,
        Err(never) => match never {},
    };
    let interface = SpiInterface::new(spi, data_command, buffer);
    let display = Builder::new(Panel, interface)
        .display_size(DISPLAY_PIXELS, DISPLAY_PIXELS)
        .invert_colors(ColorInversion::Inverted)
        .orientation(Orientation::new().rotate(Rotation::Deg0))
        .init(timer)?;
    light_backlight();
    Ok(display)
}

impl Model for Panel {
    type ColorFormat = <ST7789 as Model>::ColorFormat;
    const FRAMEBUFFER_SIZE: (u16, u16) = ST7789::FRAMEBUFFER_SIZE;

    /// Runs after the builder's software reset: wakes the panel and sets its orientation,
    /// inversion and pixel format, then turns it on.
    fn init<Delay, Bus>(
        &mut self,
        bus: &mut Bus,
        delay: &mut Delay,
        options: &ModelOptions,
    ) -> Result<SetAddressMode, ModelInitError<Bus::Error>>
    where
        Delay: DelayNs,
        Bus: Interface,
    {
        let address_mode = SetAddressMode::from(options);
        delay.delay_us(RESET_WAIT_MICROS);
        bus.write_command(ExitSleepMode)?;
        delay.delay_us(WAKE_WAIT_MICROS);
        bus.write_command(address_mode)?;
        bus.write_command(SetInvertMode::new(options.invert_colors))?;
        let format = PixelFormat::with_all(BitsPerPixel::from_rgb_color::<Self::ColorFormat>());
        bus.write_command(SetPixelFormat::new(format))?;
        bus.write_command(EnterNormalMode)?;
        bus.write_command(SetDisplayOn)?;
        Ok(address_mode)
    }
}

/// Switches the backlight (GPIO 13, lit when high) on for good: the pin keeps its level once the
/// handle is gone.
fn light_backlight() {
    let _ = Output::new(Line::fixed::<13>()).set_high();
}
