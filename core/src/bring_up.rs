//! The bring-up reboot schedule: reboot on a fixed schedule so new firmware is always loaded.
//!
//! During bring-up the board boots over USB from the development machine, and every reboot fetches
//! the latest build. The firmware asks [`RebootSchedule::decide`] each pass of its main loop and
//! either feeds the hardware watchdog (so a hang still resets the board) or resets right away.

use crate::platform::Clock;

/// What the firmware should do with its hardware watchdog now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogAction {
    /// Restart the hardware watchdog's countdown.
    Feed,
    /// The reboot interval has passed: reset the board.
    Reset,
}

/// Reboots the board once `reboot_after_micros` have passed since it was created.
#[derive(Debug, Clone, Copy)]
pub struct RebootSchedule {
    started_at_micros: u64,
    reboot_after_micros: u64,
}

impl RebootSchedule {
    /// Two minutes, the bring-up reboot interval.
    pub const DEFAULT_REBOOT_AFTER_MICROS: u64 = 120_000_000;

    /// Starts the interval at the clock's current time.
    pub fn start(clock: &impl Clock, reboot_after_micros: u64) -> Self {
        Self {
            started_at_micros: clock.now_micros(),
            reboot_after_micros,
        }
    }

    /// Whether to feed the hardware watchdog or reset now. A clock that jumps backwards counts as no
    /// time passed, so it never causes an early reset.
    pub fn decide(&self, clock: &impl Clock) -> WatchdogAction {
        match self.elapsed_micros(clock) >= self.reboot_after_micros {
            true => WatchdogAction::Reset,
            false => WatchdogAction::Feed,
        }
    }

    /// Microseconds until the reset, for a countdown on the screen or console.
    pub fn remaining_micros(&self, clock: &impl Clock) -> u64 {
        self.reboot_after_micros
            .saturating_sub(self.elapsed_micros(clock))
    }

    fn elapsed_micros(&self, clock: &impl Clock) -> u64 {
        clock.now_micros().saturating_sub(self.started_at_micros)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct FakeClock(Cell<u64>);

    impl Clock for FakeClock {
        fn now_micros(&self) -> u64 {
            self.0.get()
        }
    }

    #[test]
    fn the_watchdog_is_fed_until_the_interval_passes_then_resets() {
        let clock = FakeClock(Cell::new(1_000));
        let watchdog = RebootSchedule::start(&clock, 500);
        assert_eq!(watchdog.decide(&clock), WatchdogAction::Feed);
        clock.0.set(1_499);
        assert_eq!(watchdog.decide(&clock), WatchdogAction::Feed);
        assert_eq!(watchdog.remaining_micros(&clock), 1);
        clock.0.set(1_500);
        assert_eq!(watchdog.decide(&clock), WatchdogAction::Reset);
    }

    #[test]
    fn a_clock_that_jumps_backwards_never_resets_early() {
        let clock = FakeClock(Cell::new(1_000));
        let watchdog = RebootSchedule::start(&clock, 500);
        clock.0.set(10);
        assert_eq!(watchdog.decide(&clock), WatchdogAction::Feed);
        assert_eq!(watchdog.remaining_micros(&clock), 500);
    }
}
