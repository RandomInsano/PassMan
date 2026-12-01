//! The status lights: the Pi's green ACT LED and the Pirate Audio's backlight, blinking together so
//! the firmware's state shows with or without the hat, and with no console to read. Once the display
//! is working the backlight stays lit for it and only the ACT LED blinks.
//!
//! The ACT LED is GPIO 47 on the Pi Zero, lit when the pin is low (Raspberry Pi device tree,
//! `led-act` on `bcm2708-rpi-zero`). The backlight is GPIO 13, lit when high (pinout.xyz).

use embedded_hal::digital::OutputPin;
use pass_man_core::platform::Clock;

use crate::gpio::{Line, Output};

/// What the blinking says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blink {
    /// Slow (once a second): running normally.
    Alive,
    /// Fast (five times a second): the USB link could not start.
    #[cfg(not(feature = "qemu"))]
    Fault,
}

/// What the backlight does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backlight {
    /// Blinks with the ACT LED: no working display.
    Blinking,
    /// Stays lit for the display.
    Steady,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Lit,
    Dark,
}

/// Both lights, in step.
#[derive(Debug)]
pub struct StatusLights {
    activity_led: Output,
    backlight: Output,
    backlight_mode: Backlight,
    blink: Blink,
    phase: Phase,
    last_toggle_micros: u64,
}

impl StatusLights {
    /// Claims both pins and lights them.
    pub fn init() -> Self {
        let mut lights = Self {
            activity_led: Output::new(Line::fixed::<47>()),
            backlight: Output::new(Line::fixed::<13>()),
            backlight_mode: Backlight::Blinking,
            blink: Blink::Alive,
            phase: Phase::Lit,
            last_toggle_micros: 0,
        };
        lights.show(Phase::Lit);
        lights
    }

    /// Changes what the blinking says.
    #[cfg(not(feature = "qemu"))]
    pub fn set_blink(&mut self, blink: Blink) {
        self.blink = blink;
    }

    /// Keeps the backlight lit from now on, for a display that started.
    pub fn light_display(&mut self) {
        self.backlight_mode = Backlight::Steady;
        let _ = self.backlight.set_high();
    }

    /// Toggles the lights when a half-period has passed. Call often.
    pub fn poll(&mut self, clock: &impl Clock) {
        let now_micros = clock.now_micros();
        let half_period_micros = match self.blink {
            Blink::Alive => 500_000,
            #[cfg(not(feature = "qemu"))]
            Blink::Fault => 100_000,
        };
        if now_micros.saturating_sub(self.last_toggle_micros) < half_period_micros {
            return;
        }
        self.last_toggle_micros = now_micros;
        let next = match self.phase {
            Phase::Lit => Phase::Dark,
            Phase::Dark => Phase::Lit,
        };
        self.show(next);
    }

    fn show(&mut self, phase: Phase) {
        self.phase = phase;
        let _ = match (phase, self.backlight_mode) {
            (Phase::Lit, _) | (Phase::Dark, Backlight::Steady) => self.backlight.set_high(),
            (Phase::Dark, Backlight::Blinking) => self.backlight.set_low(),
        };
        let _ = match phase {
            Phase::Lit => self.activity_led.set_low(),
            Phase::Dark => self.activity_led.set_high(),
        };
    }
}
