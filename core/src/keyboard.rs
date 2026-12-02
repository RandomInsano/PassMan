//! Typing text as a USB keyboard: characters to HID boot-keyboard reports for a US layout, and the
//! progress through a text.
//!
//! Each character is typed as a real keyboard would: a plain key is pressed and then everything is
//! let go, so repeated letters register and the host never sees a held key; a shifted one presses
//! Shift alone first, then the key with Shift, then lets the key go with Shift still down, then
//! lets go of everything. (A host may ignore a modifier that arrives in the same report as its
//! key, which turned capitals and symbols into lower case and digits.) Enter and Tab are followed by
//! a pause of [`SETTLE_REPORTS`] more all-keys-up reports: some hosts (VS Code, for one) handle
//! those keys as commands on a slower path than letters, and at full speed the line breaks landed
//! late, in the middle of later words. Only what a US keyboard types without dead keys is
//! supported: printable ASCII, space, tab and newline (as Enter). [`Typing::start`] checks the whole
//! text first, so a text is typed completely or not at all. Sans-IO: the caller sends each report
//! and says when it went.

/// Bytes in a boot-keyboard input report: modifiers, reserved, six key usages.
pub const REPORT_BYTES: usize = 8;

/// One boot-keyboard input report.
pub type Report = [u8; REPORT_BYTES];

/// The report with every key up.
pub const KEYS_UP: Report = [0; REPORT_BYTES];

/// All-keys-up reports sent after Enter or Tab before the next key, so a host that handles those
/// keys more slowly than letters has caught up. At one report a poll (2 ms) this is 50 ms.
pub const SETTLE_REPORTS: usize = 25;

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
    after: After,
}

/// What follows a key stroke once everything is let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    NextKey,
    /// [`SETTLE_REPORTS`] more all-keys-up reports first.
    Settle,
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
    /// Which report of the character's key stroke comes next.
    step: usize,
    stop: Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    NotRequested,
    /// Let go of the key that is down, if any, then end.
    Requested,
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
            step: 0,
            stop: Stop::NotRequested,
        })
    }

    /// The report to send next, or `None` once all of `text` is typed. `text` must be the text
    /// given to [`Self::start`].
    pub fn report(&self, text: &str) -> Option<Report> {
        let character = text.get(self.next_byte..)?.chars().next()?;
        match (self.stop, self.step) {
            (Stop::Requested, 0) => None,
            (Stop::Requested, _) => Some(KEYS_UP),
            (Stop::NotRequested, step) => key_stroke(character)?.report_at(step),
        }
    }

    /// Ends the typing early: [`Self::report`] gives the all-keys-up report if a key is down, so
    /// the host never sees a key held, then `None`.
    pub fn stop(&mut self) {
        self.stop = Stop::Requested;
    }

    /// Moves past the report [`Self::report`] gave, once it was sent.
    pub fn report_sent(&mut self, text: &str) {
        let rest = text.get(self.next_byte..).unwrap_or_default();
        let Some(character) = rest.chars().next() else {
            return;
        };
        let last_step = key_stroke(character).map_or(0, KeyStroke::last_step);
        let finished = self.stop == Stop::Requested || self.step >= last_step;
        if finished {
            self.next_byte = self.next_byte.saturating_add(character.len_utf8());
            self.step = 0;
        } else {
            self.step = self.step.saturating_add(1);
        }
    }

    /// Bytes of the text typed so far.
    pub fn typed_bytes(&self) -> usize {
        self.next_byte
    }
}

/// How many reports typing `text` takes; a character a US keyboard can't type counts as none.
/// The host reads one report a poll, so this measures how long the typing lasts.
pub fn report_count(text: &str) -> usize {
    text.chars()
        .filter_map(key_stroke)
        .fold(0, |count, stroke| {
            count.saturating_add(stroke.last_step().saturating_add(1))
        })
}

impl KeyStroke {
    const fn plain(usage: u8) -> Self {
        Self {
            shifted: Shift::Up,
            usage,
            after: After::NextKey,
        }
    }

    const fn shifted(usage: u8) -> Self {
        Self {
            shifted: Shift::Down,
            usage,
            after: After::NextKey,
        }
    }

    /// A plain key the host may handle more slowly than letters.
    const fn settling(usage: u8) -> Self {
        Self {
            shifted: Shift::Up,
            usage,
            after: After::Settle,
        }
    }

    /// The report at `step` of the stroke, or `None` past its end.
    fn report_at(self, step: usize) -> Option<Report> {
        let key = |modifiers| Some([modifiers, 0, self.usage, 0, 0, 0, 0, 0]);
        let shift = Some([LEFT_SHIFT, 0, 0, 0, 0, 0, 0, 0]);
        if step > self.last_step() {
            return None;
        }
        match (self.shifted, step) {
            (Shift::Up, 0) => key(0),
            (Shift::Down, 0 | 2) => shift,
            (Shift::Down, 1) => key(LEFT_SHIFT),
            (Shift::Up, _) | (Shift::Down, _) => Some(KEYS_UP),
        }
    }

    /// The step whose report ends the stroke (everything let go, and any pause after it over).
    const fn last_step(self) -> usize {
        let let_go = match self.shifted {
            Shift::Up => 1,
            Shift::Down => 3,
        };
        match self.after {
            After::NextKey => let_go,
            After::Settle => let_go.saturating_add(SETTLE_REPORTS),
        }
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
        b'\n' => Some(KeyStroke::settling(USAGE_ENTER)),
        b'\t' => Some(KeyStroke::settling(USAGE_TAB)),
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

    const SHIFT_ONLY: Report = [LEFT_SHIFT, 0, 0, 0, 0, 0, 0, 0];

    #[test]
    fn a_plain_character_is_a_press_then_all_keys_up() {
        assert_eq!(
            type_all("ab"),
            [
                [0, 0, 0x04, 0, 0, 0, 0, 0],
                KEYS_UP,
                [0, 0, 0x05, 0, 0, 0, 0, 0],
                KEYS_UP,
            ]
        );
    }

    #[test]
    fn enter_and_tab_are_followed_by_a_pause_before_the_next_key() {
        for (character, usage) in [("\n", USAGE_ENTER), ("\t", USAGE_TAB)] {
            let text = std::format!("{character}a");
            let reports = type_all(&text);
            let mut expected = std::vec![[0, 0, usage, 0, 0, 0, 0, 0]];
            expected.extend(std::iter::repeat_n(KEYS_UP, 1 + SETTLE_REPORTS));
            expected.extend([[0, 0, 0x04, 0, 0, 0, 0, 0], KEYS_UP]);
            assert_eq!(reports, expected, "{character:?}");
        }
    }

    #[test]
    fn stopping_in_a_pause_ends_after_one_all_keys_up() {
        let text = "\nb";
        let mut typing = Typing::start(text).unwrap();
        typing.report_sent(text);
        typing.report_sent(text);
        typing.stop();
        assert_eq!(typing.report(text), Some(KEYS_UP));
        typing.report_sent(text);
        assert_eq!(typing.report(text), None);
        assert_eq!(typing.typed_bytes(), 1);
    }

    #[test]
    fn report_count_matches_the_reports_typed() {
        let text = "Ab\n\tc!";
        assert_eq!(report_count(text), type_all(text).len());
    }

    #[test]
    fn a_capital_or_symbol_presses_shift_first_and_lets_it_go_last() {
        let with_key = |usage| [LEFT_SHIFT, 0, usage, 0, 0, 0, 0, 0];
        assert_eq!(
            type_all("A!"),
            [
                SHIFT_ONLY,
                with_key(0x04),
                SHIFT_ONLY,
                KEYS_UP,
                SHIFT_ONLY,
                with_key(0x1E),
                SHIFT_ONLY,
                KEYS_UP,
            ]
        );
    }

    #[test]
    fn stopping_in_a_shifted_character_lets_go_of_shift_too() {
        let text = "A";
        let mut typing = Typing::start(text).unwrap();
        typing.report_sent(text);
        typing.report_sent(text);
        typing.stop();
        assert_eq!(typing.report(text), Some(KEYS_UP));
        typing.report_sent(text);
        assert_eq!(typing.report(text), None);
        assert_eq!(typing.typed_bytes(), 1);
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
