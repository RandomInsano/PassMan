//! The hardware the core needs, as traits the firmware implements.
//!
//! The core never reads a clock, rolls dice or touches flash itself; extend a trait here rather than
//! reaching out from another module.

/// A monotonic clock.
pub trait Clock {
    /// Microseconds since an arbitrary start. Callers measure elapsed time with `saturating_sub`.
    fn now_micros(&self) -> u64;
}

/// A source of random bytes: a chip's raw generator, or `entropy::Conditioned` over one (which
/// is what keys and nonces must come from).
pub trait Entropy {
    /// Fills `buffer` completely with random bytes.
    ///
    /// # Errors
    /// [`NoEntropy`] if the source gave out; `buffer` must not be used then.
    fn fill(&mut self, buffer: &mut [u8]) -> Result<(), NoEntropy>;
}

/// The randomness source stopped delivering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoEntropy;

#[cfg(test)]
mod tests {
    use super::*;

    struct FixedClock(u64);

    impl Clock for FixedClock {
        fn now_micros(&self) -> u64 {
            self.0
        }
    }

    #[test]
    fn a_clock_reports_its_microseconds() {
        assert_eq!(FixedClock(42).now_micros(), 42);
    }
}
