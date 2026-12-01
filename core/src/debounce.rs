//! Debouncing a push button.
//!
//! A contact bounces for a few milliseconds as it closes or opens, so one press can read as several.
//! A [`Debouncer`] only reports a new level once readings have agreed for
//! [`Debouncer::SETTLE_MICROS`]. It is sans-IO: the caller reads the pin and the clock.

/// What a button reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Held down.
    Pressed,
    /// Let go.
    Released,
}

/// One button's settled level.
#[derive(Debug, Clone)]
pub struct Debouncer {
    settled: Level,
    candidate: Level,
    candidate_since_micros: u64,
}

impl Debouncer {
    /// How long readings must agree before the level counts.
    pub const SETTLE_MICROS: u64 = 20_000;

    /// A button that starts released.
    pub const fn new() -> Self {
        Self {
            settled: Level::Released,
            candidate: Level::Released,
            candidate_since_micros: 0,
        }
    }

    /// Feeds a reading taken at `now_micros` (from a monotonic clock). Returns the new settled level
    /// when it changes, so a press is reported once however long the button is held.
    pub fn sample(&mut self, level: Level, now_micros: u64) -> Option<Level> {
        if level != self.candidate {
            self.candidate = level;
            self.candidate_since_micros = now_micros;
            return None;
        }
        let held_micros = now_micros.saturating_sub(self.candidate_since_micros);
        if level == self.settled || held_micros < Self::SETTLE_MICROS {
            return None;
        }
        self.settled = level;
        Some(level)
    }
}

impl Default for Debouncer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    fn feed(debouncer: &mut Debouncer, readings: &[(Level, u64)]) -> Vec<Level> {
        readings
            .iter()
            .filter_map(|&(level, micros)| debouncer.sample(level, micros))
            .collect()
    }

    #[test]
    fn a_steady_press_is_reported_once() {
        let mut debouncer = Debouncer::new();
        let readings = [
            (Level::Pressed, 0),
            (Level::Pressed, 10_000),
            (Level::Pressed, 20_000),
            (Level::Pressed, 90_000),
        ];
        assert_eq!(feed(&mut debouncer, &readings), [Level::Pressed]);
    }

    #[test]
    fn bounces_shorter_than_the_settle_time_are_ignored() {
        let mut debouncer = Debouncer::new();
        let readings = [
            (Level::Pressed, 0),
            (Level::Released, 5_000),
            (Level::Pressed, 8_000),
            (Level::Released, 15_000),
            (Level::Released, 40_000),
        ];
        assert_eq!(feed(&mut debouncer, &readings), []);
    }

    #[test]
    fn press_then_release_reports_both() {
        let mut debouncer = Debouncer::new();
        let readings = [
            (Level::Pressed, 0),
            (Level::Pressed, 25_000),
            (Level::Released, 100_000),
            (Level::Released, 125_000),
        ];
        assert_eq!(
            feed(&mut debouncer, &readings),
            [Level::Pressed, Level::Released]
        );
    }
}
