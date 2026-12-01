//! Typing text as a USB keyboard: characters to HID boot-keyboard reports for a US layout, and the
//! progress through a text.
//!
//! Each character is a key press report followed by an all-keys-up report, so repeated letters
//! register and the host never sees a held key. Only what a US keyboard types without dead keys is
//! supported: printable ASCII, space, tab and newline (as Enter). [`Typing::start`] checks the whole
//! text first, so a text is typed completely or not at all. Sans-IO: the caller sends each report
//! and says when it went.

/// Bytes in a boot-keyboard input report: modifiers, reserved, six key usages.
pub const REPORT_BYTES: usize = 8;

/// One boot-keyboard input report.
pub type Report = [u8; REPORT_BYTES];

/// The report with every key up.
pub const KEYS_UP: Report = [0; REPORT_BYTES];

/// The left shift bit of the modifier byte.
const LEFT_SHIFT: u8 = 0x02;

/// HID usages (USB HID Usage Tables, keyboard page 0x07).
const USAGE_A: u8 = 0x04;
const USAGE_1: u8 = 0x1E;
const USAGE_0: u8 = 0x27;
const USAGE_ENTER: u8 = 0x28;
const USAGE_TAB: u8 = 0x2B;
const USAGE_SPACE: u8 = 0x2C;

/// A text holds a character a US keyboard can't type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Untypeable {
    /// Where the character starts, in bytes. The character itself is left out: it is part of a
    /// secret and would end up in a log.
    pub byte_offset: usize,
}

/// One key with or without shift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KeyStroke {
    shifted: Shift,
    usage: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shift {
    Up,
    Down,
}

/// How far through a text the typing is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Typing {
    /// Where the next character starts.
    next_byte: usize,
    phase: Phase,
    stop: Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    NotRequested,
    /// Let go of the key that is down, if any, then end.
    Requested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The next report presses the next character's key.
    Press,
    /// The next report lets it go.
    Release,
}

impl Typing {
    /// Starts typing `text` from its first character.
    ///
    /// # Errors
    /// [`Untypeable`] at the first character a US keyboard can't type; nothing is typed then.
    pub fn start(text: &str) -> Result<Self, Untypeable> {
        if let Some((byte_offset, _)) = text
            .char_indices()
            .find(|&(_, character)| key_stroke(character).is_none())
        {
            return Err(Untypeable { byte_offset });
        }
        Ok(Self {
            next_byte: 0,
            phase: Phase::Press,
            stop: Stop::NotRequested,
        })
    }

    /// The report to send next, or `None` once all of `text` is typed. `text` must be the text
    /// given to [`Self::start`].
    pub fn report(&self, text: &str) -> Option<Report> {
        let character = text.get(self.next_byte..)?.chars().next()?;
        match (self.phase, self.stop) {
            (Phase::Press, Stop::NotRequested) => key_stroke(character).map(KeyStroke::report),
            (Phase::Press, Stop::Requested) => None,
            (Phase::Release, _) => Some(KEYS_UP),
        }
    }

    /// Ends the typing early: [`Self::report`] gives the all-keys-up report if a key is down, so
    /// the host never sees a key held, then `None`.
    pub fn stop(&mut self) {
        self.stop = Stop::Requested;
    }

    /// Moves past the report [`Self::report`] gave, once it was sent.
    pub fn report_sent(&mut self, text: &str) {
        match self.phase {
            Phase::Press => self.phase = Phase::Release,
            Phase::Release => {
                let width = text
                    .get(self.next_byte..)
                    .and_then(|rest| rest.chars().next())
                    .map_or(0, char::len_utf8);
                self.next_byte = self.next_byte.saturating_add(width);
                self.phase = Phase::Press;
            }
        }
    }

    /// Bytes of the text typed so far.
    pub fn typed_bytes(&self) -> usize {
        self.next_byte
    }
}

impl KeyStroke {
    const fn plain(usage: u8) -> Self {
        Self {
            shifted: Shift::Up,
            usage,
        }
    }

    const fn shifted(usage: u8) -> Self {
        Self {
            shifted: Shift::Down,
            usage,
        }
    }

    const fn report(self) -> Report {
        let modifiers = match self.shifted {
            Shift::Up => 0,
            Shift::Down => LEFT_SHIFT,
        };
        [modifiers, 0, self.usage, 0, 0, 0, 0, 0]
    }
}

/// The key a US keyboard types `character` with, if any.
fn key_stroke(character: char) -> Option<KeyStroke> {
    let byte = u8::try_from(character).ok()?;
    match byte {
        b'a'..=b'z' => Some(KeyStroke::plain(offset(USAGE_A, byte, b'a')?)),
        b'A'..=b'Z' => Some(KeyStroke::shifted(offset(USAGE_A, byte, b'A')?)),
        b'1'..=b'9' => Some(KeyStroke::plain(offset(USAGE_1, byte, b'1')?)),
        b'0' => Some(KeyStroke::plain(USAGE_0)),
        b'\n' => Some(KeyStroke::plain(USAGE_ENTER)),
        b'\t' => Some(KeyStroke::plain(USAGE_TAB)),
        b' ' => Some(KeyStroke::plain(USAGE_SPACE)),
        _ => symbol_key_stroke(byte),
    }
}

/// `base` plus how far `byte` is past `first`.
fn offset(base: u8, byte: u8, first: u8) -> Option<u8> {
    base.checked_add(byte.checked_sub(first)?)
}

/// Punctuation: each key's plain and shifted characters, US layout.
fn symbol_key_stroke(byte: u8) -> Option<KeyStroke> {
    const SYMBOL_KEYS: [(u8, u8, u8); 11] = [
        (b'-', b'_', 0x2D),
        (b'=', b'+', 0x2E),
        (b'[', b'{', 0x2F),
        (b']', b'}', 0x30),
        (b'\\', b'|', 0x31),
        (b';', b':', 0x33),
        (b'\'', b'"', 0x34),
        (b'`', b'~', 0x35),
        (b',', b'<', 0x36),
        (b'.', b'>', 0x37),
        (b'/', b'?', 0x38),
    ];
    const SHIFTED_DIGITS: [u8; 10] = *b"!@#$%^&*()";
    if let Some(&(_, _, usage)) = SYMBOL_KEYS.iter().find(|&&(plain, _, _)| plain == byte) {
        return Some(KeyStroke::plain(usage));
    }
    if let Some(&(_, _, usage)) = SYMBOL_KEYS.iter().find(|&&(_, shifted, _)| shifted == byte) {
        return Some(KeyStroke::shifted(usage));
    }
    let digit = SHIFTED_DIGITS.iter().position(|&symbol| symbol == byte)?;
    Some(KeyStroke::shifted(
        USAGE_1.checked_add(u8::try_from(digit).ok()?)?,
    ))
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    fn type_all(text: &str) -> Vec<Report> {
        let mut typing = Typing::start(text).unwrap();
        let mut reports = Vec::new();
        while let Some(report) = typing.report(text) {
            reports.push(report);
            typing.report_sent(text);
        }
        reports
    }

    #[test]
    fn each_character_is_a_press_then_all_keys_up() {
        assert_eq!(
            type_all("aA\n"),
            [
                [0, 0, 0x04, 0, 0, 0, 0, 0],
                KEYS_UP,
                [LEFT_SHIFT, 0, 0x04, 0, 0, 0, 0, 0],
                KEYS_UP,
                [0, 0, USAGE_ENTER, 0, 0, 0, 0, 0],
                KEYS_UP,
            ]
        );
    }

    #[test]
    fn every_printable_ascii_character_has_a_distinct_key_stroke() {
        let printable: Vec<char> = (b' '..=b'~').map(char::from).collect();
        let strokes: Vec<KeyStroke> = printable
            .iter()
            .map(|&character| key_stroke(character).unwrap())
            .collect();
        for (i, stroke) in strokes.iter().enumerate() {
            assert!(!strokes[i + 1..].contains(stroke), "{:?}", printable[i]);
        }
    }

    #[test]
    fn digits_and_their_shifted_symbols_share_keys() {
        assert_eq!(key_stroke('1'), Some(KeyStroke::plain(0x1E)));
        assert_eq!(key_stroke('!'), Some(KeyStroke::shifted(0x1E)));
        assert_eq!(key_stroke('0'), Some(KeyStroke::plain(0x27)));
        assert_eq!(key_stroke(')'), Some(KeyStroke::shifted(0x27)));
        assert_eq!(key_stroke('~'), Some(KeyStroke::shifted(0x35)));
    }

    #[test]
    fn a_text_with_an_untypeable_character_is_refused_before_typing() {
        assert_eq!(
            Typing::start("ok\u{e9}"),
            Err(Untypeable { byte_offset: 2 })
        );
        assert_eq!(Typing::start("a\rb"), Err(Untypeable { byte_offset: 1 }));
    }

    #[test]
    fn progress_counts_typed_bytes() {
        let text = "hi";
        let mut typing = Typing::start(text).unwrap();
        typing.report_sent(text);
        assert_eq!(typing.typed_bytes(), 0);
        typing.report_sent(text);
        assert_eq!(typing.typed_bytes(), 1);
    }

    #[test]
    fn stopping_lets_go_of_a_pressed_key_first() {
        let text = "ab";
        let mut typing = Typing::start(text).unwrap();
        typing.report_sent(text);
        typing.stop();
        assert_eq!(typing.report(text), Some(KEYS_UP));
        typing.report_sent(text);
        assert_eq!(typing.report(text), None);
        assert_eq!(typing.typed_bytes(), 1);
    }

    #[test]
    fn stopping_between_characters_ends_at_once() {
        let mut typing = Typing::start("ab").unwrap();
        typing.stop();
        assert_eq!(typing.report("ab"), None);
    }

    #[test]
    fn an_empty_text_needs_no_reports() {
        assert_eq!(type_all(""), Vec::<Report>::new());
    }
}
