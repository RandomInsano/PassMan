//! Turning typed bytes into console commands.
//!
//! Bytes arrive one at a time from a terminal; a line ends at CR or LF. A line longer than the
//! buffer is not truncated into a different command: it is reported as [`Command::TooLong`].

/// What a finished line asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// An empty line.
    Nothing,
    /// `reboot`: restart the board now (during bring-up, into the loader for a new image).
    Reboot,
    /// A line this firmware doesn't know.
    Unknown,
    /// A line longer than the buffer.
    TooLong,
}

/// Collects one line of up to `CAPACITY` bytes.
#[derive(Debug)]
pub struct CommandLine<const CAPACITY: usize> {
    bytes: [u8; CAPACITY],
    length: usize,
    overflowed: Overflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overflow {
    No,
    Yes,
}

impl<const CAPACITY: usize> CommandLine<CAPACITY> {
    /// An empty line.
    pub const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY],
            length: 0,
            overflowed: Overflow::No,
        }
    }

    /// Adds a typed byte; returns the command when it ends a line.
    pub fn push(&mut self, byte: u8) -> Option<Command> {
        if byte == b'\r' || byte == b'\n' {
            return Some(self.finish());
        }
        match self.bytes.get_mut(self.length) {
            Some(slot) => {
                *slot = byte;
                self.length = self.length.saturating_add(1);
            }
            None => self.overflowed = Overflow::Yes,
        }
        None
    }

    fn finish(&mut self) -> Command {
        let line = self
            .bytes
            .get(..self.length)
            .unwrap_or_default()
            .trim_ascii();
        let command = match (self.overflowed, line) {
            (Overflow::Yes, _) => Command::TooLong,
            (Overflow::No, b"") => Command::Nothing,
            (Overflow::No, b"reboot") => Command::Reboot,
            (Overflow::No, _) => Command::Unknown,
        };
        *self = Self::new();
        command
    }
}

impl<const CAPACITY: usize> Default for CommandLine<CAPACITY> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    fn type_line(line: &mut CommandLine<8>, text: &[u8]) -> Vec<Command> {
        text.iter().filter_map(|&byte| line.push(byte)).collect()
    }

    #[test]
    fn reboot_is_recognised_with_either_line_ending() {
        let mut line = CommandLine::<8>::new();
        assert_eq!(type_line(&mut line, b"reboot\r"), [Command::Reboot]);
        assert_eq!(type_line(&mut line, b" reboot \n"), [Command::Reboot]);
    }

    #[test]
    fn crlf_gives_the_command_then_an_empty_line() {
        let mut line = CommandLine::<8>::new();
        assert_eq!(
            type_line(&mut line, b"reboot\r\n"),
            [Command::Reboot, Command::Nothing]
        );
    }

    #[test]
    fn an_overlong_line_is_not_cut_down_to_a_command() {
        let mut line = CommandLine::<8>::new();
        assert_eq!(type_line(&mut line, b"rebootxyz\r"), [Command::TooLong]);
        assert_eq!(type_line(&mut line, b"other\r"), [Command::Unknown]);
    }
}
