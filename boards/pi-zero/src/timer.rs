//! The 1 MHz system timer as the core's [`Clock`] and an `embedded-hal` delay.

use embedded_hal::delay::DelayNs;
use pass_man_core::platform::Clock;

use crate::mmio::system_timer;

/// The free-running system timer. It counts microseconds from power-on and never wraps in practice
/// (64 bits).
#[derive(Debug, Clone, Copy)]
pub struct SystemTimer;

impl Clock for SystemTimer {
    fn now_micros(&self) -> u64 {
        // The two halves are separate registers: re-read if the high half moved in between.
        loop {
            let high = system_timer::COUNTER_HIGH.read();
            let low = system_timer::COUNTER_LOW.read();
            if system_timer::COUNTER_HIGH.read() == high {
                return (u64::from(high) << 32) | u64::from(low);
            }
        }
    }
}

impl DelayNs for SystemTimer {
    fn delay_ns(&mut self, nanoseconds: u32) {
        let start = self.now_micros();
        let micros = u64::from(nanoseconds.div_ceil(1_000));
        while self.now_micros().saturating_sub(start) < micros {
            core::hint::spin_loop();
        }
    }
}
