//! The BCM2835's hardware random number generator as the core's [`Entropy`]: raw words, which the
//! vault only uses through `pass_man_core::entropy::Conditioned`.
//!
//! Start-up as the Linux `bcm2835-rng` driver does it: discard the first 0x40000 numbers (the warm-up
//! count, written to STATUS), then enable. STATUS bits 31:24 count the words ready in DATA. A wait
//! that goes on too long is an error, never a stand-in value.

use pass_man_core::platform::{Clock, Entropy, NoEntropy};

use crate::mmio::rng;
use crate::timer::SystemTimer;

const WARM_UP_COUNT: u32 = 0x4_0000;
const ENABLE: u32 = 1;
/// How long to wait for one word; the warm-up alone takes a few milliseconds.
const WORD_TIMEOUT_MICROS: u64 = 1_000_000;

/// The hardware random number generator, running.
#[derive(Debug)]
pub struct HardwareRng {
    timer: SystemTimer,
}

impl HardwareRng {
    /// Starts the generator (again, if the firmware already did: harmless).
    pub fn start(timer: SystemTimer) -> Self {
        if rng::CONTROL.read() & ENABLE == 0 {
            rng::STATUS.write(WARM_UP_COUNT);
            rng::CONTROL.write(ENABLE);
        }
        Self { timer }
    }

    fn next_word(&self) -> Result<u32, NoEntropy> {
        let started = self.timer.now_micros();
        while rng::STATUS.read() >> 24 == 0 {
            if self.timer.now_micros().saturating_sub(started) > WORD_TIMEOUT_MICROS {
                return Err(NoEntropy);
            }
        }
        Ok(rng::DATA.read())
    }
}

impl Entropy for HardwareRng {
    fn fill(&mut self, buffer: &mut [u8]) -> Result<(), NoEntropy> {
        for chunk in buffer.chunks_mut(4) {
            let word = self.next_word()?.to_le_bytes();
            chunk.copy_from_slice(word.get(..chunk.len()).ok_or(NoEntropy)?);
        }
        Ok(())
    }
}
