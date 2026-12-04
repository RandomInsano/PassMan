//! A bounded byte buffer for log text written before anyone is listening.
//!
//! The board's console only exists once the host has opened the USB serial port, but the firmware
//! logs from its first instruction. Text waits here until then; when the buffer is full, newer text
//! is dropped and counted, so a flood can never grow memory or block the firmware.

use core::fmt;

use zeroize::Zeroize;

/// Up to `CAPACITY` bytes of log text, oldest first.
pub struct LogBuffer<const CAPACITY: usize> {
    bytes: [u8; CAPACITY],
    length: usize,
    dropped_bytes: u32,
}

impl<const CAPACITY: usize> LogBuffer<CAPACITY> {
    /// An empty buffer.
    pub const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY],
            length: 0,
            dropped_bytes: 0,
        }
    }

    /// The text waiting to be sent, oldest first.
    pub fn pending(&self) -> &[u8] {
        self.bytes.get(..self.length).unwrap_or_default()
    }

    /// Forgets the first `count` pending bytes, once they have been sent, and zeroes the space
    /// they leave: log text can hold what the console showed, a revealed password among it.
    pub fn consume(&mut self, count: usize) {
        let count = count.min(self.length);
        self.bytes.copy_within(count..self.length, 0);
        let remaining = self.length.saturating_sub(count);
        if let Some(freed) = self.bytes.get_mut(remaining..self.length) {
            freed.zeroize();
        }
        self.length = remaining;
    }

    /// Forgets every pending byte, zeroing them.
    pub fn discard(&mut self) {
        self.consume(self.length);
    }

    /// How many bytes were dropped because the buffer was full, since the last call; resets the count.
    pub fn take_dropped_bytes(&mut self) -> u32 {
        core::mem::take(&mut self.dropped_bytes)
    }

    /// Appends as much of `text` as fits and counts the rest as dropped.
    pub fn push(&mut self, text: &[u8]) {
        let free = self.bytes.get_mut(self.length..).unwrap_or_default();
        let (kept, dropped) = text.split_at(text.len().min(free.len()));
        if let Some(destination) = free.get_mut(..kept.len()) {
            destination.copy_from_slice(kept);
        }
        self.length = self.length.saturating_add(kept.len());
        let dropped = u32::try_from(dropped.len()).unwrap_or(u32::MAX);
        self.dropped_bytes = self.dropped_bytes.saturating_add(dropped);
    }
}

impl<const CAPACITY: usize> Default for LogBuffer<CAPACITY> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const CAPACITY: usize> fmt::Write for LogBuffer<CAPACITY> {
    /// Never fails: text that doesn't fit is dropped and counted.
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.push(text.as_bytes());
        Ok(())
    }
}

impl<const CAPACITY: usize> fmt::Debug for LogBuffer<CAPACITY> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LogBuffer")
            .field("length", &self.length)
            .field("dropped_bytes", &self.dropped_bytes)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_waits_until_consumed() {
        let mut log = LogBuffer::<16>::new();
        log.push(b"hello ");
        log.push(b"world");
        assert_eq!(log.pending(), b"hello world");
        log.consume(6);
        assert_eq!(log.pending(), b"world");
        log.consume(100);
        assert_eq!(log.pending(), b"");
    }

    #[test]
    fn text_past_capacity_is_dropped_and_counted() {
        let mut log = LogBuffer::<4>::new();
        log.push(b"abcdef");
        assert_eq!(log.pending(), b"abcd");
        assert_eq!(log.take_dropped_bytes(), 2);
        assert_eq!(log.take_dropped_bytes(), 0);
    }

    #[test]
    fn sent_and_discarded_bytes_are_zeroed() {
        let mut log = LogBuffer::<16>::new();
        log.push(b"secret password");
        log.consume(7);
        assert_eq!(log.pending(), b"password");
        assert!(log.bytes[8..].iter().all(|&byte| byte == 0));
        log.discard();
        assert_eq!(log.pending(), b"");
        assert!(log.bytes.iter().all(|&byte| byte == 0));
    }
}
