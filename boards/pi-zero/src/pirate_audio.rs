//! The Pimoroni Pirate Audio hat: four buttons and a 240×240 ST7789 display on SPI0.
//!
//! Pins (BCM numbers, from pinout.xyz): buttons A 5, B 6, X 16, Y 24 (20 on older boards); display
//! chip select CE1 (7), data/command 9, MOSI 10, clock 11, backlight 13; I2S 18, 19, 21; amp enable
//! 25. The display driver comes next.

use embedded_hal::delay::DelayNs;
use embedded_hal::digital::InputPin;

use crate::gpio::{Input, Line, Pull};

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
    was_pressed: bool,
}

/// The hat's pins in use.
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
}

impl Button {
    /// The buttons short their pin to ground, so they read low when pressed.
    fn new(name: ButtonName, delay: &mut impl DelayNs) -> Self {
        let pin = Input::new(name.line(), Pull::Up, delay);
        Self {
            name,
            pin,
            was_pressed: false,
        }
    }

    /// Whether the button went down since the last call.
    fn newly_pressed(&mut self) -> bool {
        let pressed = self.pin.is_low().unwrap_or(false);
        let newly = pressed && !self.was_pressed;
        self.was_pressed = pressed;
        newly
    }
}

impl PirateAudio {
    /// Claims the hat's button pins. The backlight belongs to [`crate::status_light`].
    pub fn init(delay: &mut impl DelayNs) -> Self {
        Self {
            buttons: ButtonName::ALL.map(|name| Button::new(name, delay)),
        }
    }

    /// Logs button presses. Call often.
    pub fn poll(&mut self) {
        for button in &mut self.buttons {
            if button.newly_pressed() {
                log_line!("button {:?} pressed", button.name);
            }
        }
    }
}
