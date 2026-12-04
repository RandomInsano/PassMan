//! Conditioning for a chip's raw random number generator: its words are health-checked and hashed
//! before anything uses them.
//!
//! A hardware generator is a physical noise source of undocumented quality (the BCM2835's is), so
//! its output never becomes a key or nonce directly. Each 32 bytes [`Conditioned`] hands out are
//! BLAKE2b-256 of 64 raw bytes: twice the output, so the result stays uniform even if a fair part
//! of the input is predictable. A repetition test watches for a stuck source: two equal 32-bit
//! words in a row (about one chance in four billion from a working generator) stop it with
//! [`NoEntropy`] for good, so nothing is made from a failed one.

use blake2::{Blake2b256, Digest};
use zeroize::{Zeroize, Zeroizing};

use crate::platform::{Entropy, NoEntropy};

/// Raw bytes hashed for each output block.
const RAW_BLOCK_BYTES: usize = 64;
/// Bytes of each output block (BLAKE2b-256's).
const OUTPUT_BLOCK_BYTES: usize = 32;
/// Separates this use of BLAKE2b from any other.
const CONTEXT: &[u8] = b"pass_man entropy v1";

/// A raw source, checked and hashed: use this, never the source itself, for keys and nonces.
#[derive(Debug)]
pub struct Conditioned<Source> {
    source: Source,
    /// The last raw word, for the repetition test across calls.
    last_word: Option<u32>,
    health: Health,
}

/// Whether the source has passed every check so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Health {
    Good,
    /// It failed once: it gives nothing from now on.
    Failed,
}

impl<Source: Entropy> Conditioned<Source> {
    /// Conditions `source`'s raw output.
    pub const fn new(source: Source) -> Self {
        Self {
            source,
            last_word: None,
            health: Health::Good,
        }
    }

    /// One block: 64 raw bytes, checked, then hashed.
    fn next_block(&mut self) -> Result<Zeroizing<[u8; OUTPUT_BLOCK_BYTES]>, NoEntropy> {
        if self.health == Health::Failed {
            return Err(NoEntropy);
        }
        let mut raw = Zeroizing::new([0_u8; RAW_BLOCK_BYTES]);
        let checked = self
            .source
            .fill(raw.as_mut_slice())
            .and_then(|()| self.check(raw.as_slice()));
        if checked.is_err() {
            self.health = Health::Failed;
            return Err(NoEntropy);
        }
        let mut hasher = Blake2b256::new();
        hasher.update(CONTEXT);
        hasher.update(raw.as_slice());
        let mut digest = hasher.finalize();
        let mut block = Zeroizing::new([0_u8; OUTPUT_BLOCK_BYTES]);
        block.copy_from_slice(digest.as_slice());
        digest.as_mut_slice().zeroize();
        Ok(block)
    }

    /// The repetition test: no 32-bit word equals the one before it.
    fn check(&mut self, raw: &[u8]) -> Result<(), NoEntropy> {
        for chunk in raw.as_chunks::<4>().0 {
            let word = u32::from_le_bytes(*chunk);
            if self.last_word == Some(word) {
                return Err(NoEntropy);
            }
            self.last_word = Some(word);
        }
        Ok(())
    }
}

impl<Source: Entropy> Entropy for Conditioned<Source> {
    fn fill(&mut self, buffer: &mut [u8]) -> Result<(), NoEntropy> {
        for chunk in buffer.chunks_mut(OUTPUT_BLOCK_BYTES) {
            let block = self.next_block()?;
            chunk.copy_from_slice(block.get(..chunk.len()).ok_or(NoEntropy)?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not random: a counter, each byte one more than the last.
    struct Counter(u8);

    impl Entropy for Counter {
        fn fill(&mut self, buffer: &mut [u8]) -> Result<(), NoEntropy> {
            for byte in buffer {
                self.0 = self.0.wrapping_add(1);
                *byte = self.0;
            }
            Ok(())
        }
    }

    /// A generator stuck on one value.
    struct Stuck;

    impl Entropy for Stuck {
        fn fill(&mut self, buffer: &mut [u8]) -> Result<(), NoEntropy> {
            buffer.fill(0x5A);
            Ok(())
        }
    }

    /// Repeats one word after `good_blocks` calls.
    struct StuckLater {
        calls: u32,
    }

    impl Entropy for StuckLater {
        fn fill(&mut self, buffer: &mut [u8]) -> Result<(), NoEntropy> {
            self.calls += 1;
            if self.calls > 1 {
                buffer.fill(7);
                return Ok(());
            }
            Counter(0).fill(buffer)
        }
    }

    struct GivenOut;

    impl Entropy for GivenOut {
        fn fill(&mut self, _buffer: &mut [u8]) -> Result<(), NoEntropy> {
            Err(NoEntropy)
        }
    }

    #[test]
    fn output_is_hashed_never_the_raw_bytes() {
        let mut raw = [0_u8; 32];
        Counter(0).fill(&mut raw).unwrap();
        let mut conditioned = Conditioned::new(Counter(0));
        let mut first = [0_u8; 32];
        let mut second = [0_u8; 32];
        conditioned.fill(&mut first).unwrap();
        conditioned.fill(&mut second).unwrap();
        assert_ne!(first, raw);
        assert_ne!(first, second);
    }

    #[test]
    fn any_length_is_filled_from_whole_blocks() {
        let mut conditioned = Conditioned::new(Counter(0));
        let mut odd = [0_u8; 45];
        conditioned.fill(&mut odd).unwrap();
        assert!(odd[32..].iter().any(|&byte| byte != 0));
    }

    #[test]
    fn a_stuck_source_fails_and_stays_failed() {
        let mut conditioned = Conditioned::new(Stuck);
        assert_eq!(conditioned.fill(&mut [0; 16]), Err(NoEntropy));
        assert_eq!(conditioned.fill(&mut [0; 16]), Err(NoEntropy));

        let mut later = Conditioned::new(StuckLater { calls: 0 });
        assert_eq!(later.fill(&mut [0; 32]), Ok(()));
        assert_eq!(later.fill(&mut [0; 32]), Err(NoEntropy));
        assert_eq!(later.fill(&mut [0; 32]), Err(NoEntropy));
    }

    #[test]
    fn a_source_that_gives_out_stops_it() {
        let mut conditioned = Conditioned::new(GivenOut);
        assert_eq!(conditioned.fill(&mut [0; 8]), Err(NoEntropy));
    }
}
