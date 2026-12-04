//! The quick menu: worked with four keys on a small square screen, drawn in UI design B
//! (`docs/ui-design-b.md`). It opens on home, a choice between logins, text items and a short
//! guide; logins and text items lead to a list of names and from there to one entry. A login
//! shows three cards (username, tab, password) that are sent one by one; a text item shows its
//! lines in a window and is sent whole. A card never shows the password.
//!
//! The keys sit at the screen's corners, and each corner shows what its key does now, or nothing
//! when it does nothing: [`Key::Up`] top left, [`Key::Down`] bottom left, [`Key::Select`] top
//! right, [`Key::Back`] bottom right. A board maps its buttons to keys. The menu is sans-IO:
//! [`QuickMenu::press`] takes a key and says what to do next, and [`QuickMenu::draw`] draws on any
//! `embedded-graphics` target of at least 240×240 RGB565 pixels.
//!
//! Before there is a vault ([`Gate::NeedsSetup`]) the menu runs in demo mode: a one-time notice,
//! then the same screens over whatever demo entries the board put in the store, every header
//! saying "demo", and no locking.
//!
//! The board can put a [`Question`] on the screen over whatever is there ([`QuickMenu::ask`]):
//! the console asking for something only a person at the device may allow. Select allows it and
//! back refuses ([`Response::Answer`]); the other keys do nothing until it is answered.

use zeroize::Zeroize;

use crate::entry_store::{Content, Entry, EntryStore, Kind};
use crate::ui::layout::{PANEL_COLUMNS, TEXT_WINDOW_LINES};
use crate::ui::manual::Manual;
use crate::ui::widgets::{MARQUEE_STEP_MICROS, marquee_offset};
use crate::vault::{PIN_LENGTH, PIN_SYMBOLS};

mod screens;

/// Bytes of a run-time note: "next try in 3600 s" and some to spare.
const NOTE_BYTES: usize = 24;
/// What a wrong PIN leaves, by tries left: one for each of
/// [`crate::vault::MAX_PIN_FAILURES`].
const TRIES_LEFT: [&str; 10] = [
    "wrong PIN: no tries left",
    "wrong PIN: 1 try left",
    "wrong PIN: 2 tries left",
    "wrong PIN: 3 tries left",
    "wrong PIN: 4 tries left",
    "wrong PIN: 5 tries left",
    "wrong PIN: 6 tries left",
    "wrong PIN: 7 tries left",
    "wrong PIN: 8 tries left",
    "wrong PIN: 9 tries left",
];
/// Shown in place of a password; always the same length, so it says nothing about the real one.
const HIDDEN_PASSWORD: &str = "********";
/// Parts in a login: username, tab, password.
const LOGIN_PARTS: usize = 3;

/// A key on the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// The previous item, or scroll up (top left).
    Up,
    /// The next item, or scroll down (bottom left).
    Down,
    /// Open the item or send the highlighted part (top right).
    Select,
    /// Back one level; on home, lock (bottom right).
    Back,
}

/// What the board should do after a key press.
#[derive(Debug, PartialEq, Eq)]
pub enum Response {
    /// Nothing: the screen is still current.
    Unchanged,
    /// Call [`QuickMenu::draw`].
    Redraw,
    /// Type this out, then call [`QuickMenu::typing_started`] (or nothing, if it can't be typed).
    Type(TypeRequest),
    /// Stop the typing under way; [`QuickMenu::typing_ended`] follows once it has stopped.
    StopTyping,
    /// A whole PIN was pressed on the lock screen: try it, then [`QuickMenu::set_gate`].
    Pin(Pin),
    /// Lock the vault (back, pressed on home), then [`QuickMenu::set_gate`].
    Lock,
    /// The question on the screen was answered; the screen is back as it was (draw it).
    Answer(Question, Answer),
}

/// Something the console asks that only a person at the device may allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    /// Use the open vault from the console (until the terminal closes or the vault locks).
    UseConsole,
    /// Install new firmware sent over the console.
    Update,
    /// Erase the vault and every entry in it.
    Wipe,
}

/// How a [`Question`] was answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Select: allowed.
    Allow,
    /// Back: refused.
    Refuse,
}

/// Whether the menu may show entries; the board sets it with [`QuickMenu::set_gate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// There is no vault yet: demo mode, a notice and then whatever demo entries are in the store.
    NeedsSetup,
    /// The vault is locked: the screen takes a PIN, with this note.
    Locked(LockNote),
    /// The entries can be shown.
    Open,
}

/// What the lock screen says besides asking for the PIN.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockNote {
    /// Nothing: waiting for the PIN.
    Ready,
    /// The last PIN was wrong.
    WrongPin {
        /// Tries before the PIN turns off; `None` when it can't (no passphrase to fall back on).
        tries_left: Option<u8>,
    },
    /// Wrong PINs cost a wait: this many seconds remain. Keys do nothing.
    Wait {
        /// Seconds until the next try.
        seconds: u32,
    },
    /// The vault has no PIN (or too many wrong ones turned it off): only the console's passphrase
    /// opens it. Keys do nothing.
    PinOff,
    /// A PIN is being checked. Keys do nothing.
    Checking,
}

/// A PIN as pressed: [`PIN_LENGTH`] letters from [`PIN_SYMBOLS`]. Zeroed when dropped; never shown.
#[derive(PartialEq, Eq)]
pub struct Pin([u8; PIN_LENGTH]);

/// The presses of a PIN so far.
struct PinPad {
    presses: [u8; PIN_LENGTH],
    count: usize,
}

/// Something to type: part of one entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypeRequest {
    /// The entry's kind.
    pub kind: Kind,
    /// The entry's index among those of its kind (see [`EntryStore::get`]).
    pub index: usize,
    /// Which part of it.
    pub part: Part,
}

/// A typeable part of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// A login's username.
    Username,
    /// A tab, to move from a username field to a password field.
    Tab,
    /// A login's password.
    Password,
    /// A text item's whole text.
    Text,
}

/// How typing ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypingEnd {
    /// Everything was typed.
    Finished,
    /// It was stopped, or there was no keyboard to type with.
    Stopped,
}

/// Whether a change needs the screen drawn again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redraw {
    /// Call [`QuickMenu::draw`].
    Needed,
    /// The screen is still current.
    NotNeeded,
}

/// What the board is doing for the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Activity {
    /// Nothing: keys work the menu.
    Idle,
    /// Typing: any key stops it.
    Typing,
}

/// Where the menu is. Not `Copy`: it holds a PIN while one is being pressed.
#[derive(Debug)]
pub struct QuickMenu {
    /// The kind of entry chosen on the home screen.
    section: Kind,
    /// The entry's index among those of `section`.
    selected: usize,
    /// The card selected on the home screen.
    home: HomeItem,
    view: View,
    activity: Activity,
    gate: Gate,
    pin_pad: PinPad,
    /// The lock screen's note when it has a number in it.
    note: NoteText,
    /// How much of the part being typed is out, if the board says.
    typing_progress: Option<TypingProgress>,
    /// How far a long name in focus has scrolled.
    marquee: MarqueeClock,
    /// A question on the screen, over the rest.
    asking: Option<Question>,
}

/// When the text in focus came into focus, and the scrolling step drawn last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MarqueeClock {
    /// Set by the first [`QuickMenu::tick`] after the focus moved.
    since: Option<u64>,
    step: usize,
}

/// A short line of text made at run time.
#[derive(Debug)]
struct NoteText {
    bytes: [u8; NOTE_BYTES],
    length: usize,
}

/// A home screen card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HomeItem {
    Logins,
    TextItems,
    Guide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    /// Demo mode's one-time notice.
    Notice,
    Home,
    List,
    Entry(EntryView),
    Guide(Manual),
}

/// How an opened entry is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EntryView {
    /// The highlighted part of a login; text items ignore it.
    cursor: LoginItem,
    /// Which parts of a login have been sent in this round.
    sent: [Sent; LOGIN_PARTS],
    /// The first line of a text item in its window; logins ignore it.
    first_line: usize,
}

/// What the highlight can rest on in a login, top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginItem {
    Username,
    Tab,
    Password,
}

/// Whether a part of a login has been typed in this round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    No,
    Yes,
}

/// How much of the part being typed is out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TypingProgress {
    typed: usize,
    total: usize,
}

/// Splits one line into rows of at most `columns` characters; an empty line is one empty row.
struct Wrapped<'text> {
    /// What is left to split; `None` once done.
    rest: Option<&'text str>,
    columns: usize,
}

impl QuickMenu {
    /// The home screen, with logins chosen.
    pub const fn new() -> Self {
        Self {
            section: Kind::Login,
            selected: 0,
            home: HomeItem::Logins,
            view: View::Home,
            activity: Activity::Idle,
            gate: Gate::Open,
            pin_pad: PinPad::EMPTY,
            note: NoteText::EMPTY,
            typing_progress: None,
            marquee: MarqueeClock::RESTARTED,
            asking: None,
        }
    }

    /// Puts `question` on the screen over everything else, in place of any question there was.
    pub const fn ask(&mut self, question: Question) -> Redraw {
        self.asking = Some(question);
        Redraw::Needed
    }

    /// Takes the question off the screen unanswered (the console went away, say).
    pub const fn stop_asking(&mut self) -> Redraw {
        match self.asking.take() {
            Some(_) => Redraw::Needed,
            None => Redraw::NotNeeded,
        }
    }

    /// The question on the screen, if any.
    pub const fn question(&self) -> Option<Question> {
        self.asking
    }

    /// What the menu may show now.
    pub const fn gate(&self) -> Gate {
        self.gate
    }

    /// Back to the home screen, keeping the gate: for when the entries changed under the menu.
    pub fn go_home(&mut self) -> Redraw {
        self.reset_to_home();
        Redraw::Needed
    }

    /// Sets what the menu may show. Opening starts from the home screen, demo mode from its
    /// notice; any PIN half pressed is forgotten.
    pub fn set_gate(&mut self, gate: Gate) -> Redraw {
        if gate == self.gate {
            return Redraw::NotNeeded;
        }
        if let Gate::Locked(LockNote::Wait { seconds }) = gate {
            self.note.set_wait(seconds);
        }
        if !matches!(self.gate, Gate::Locked(LockNote::Wait { .. })) || gate == Gate::Open {
            self.pin_pad.clear();
        }
        match gate {
            Gate::Open => self.reset_to_home(),
            Gate::NeedsSetup => {
                self.reset_to_home();
                self.view = View::Notice;
            }
            Gate::Locked(_) => {}
        }
        self.gate = gate;
        Redraw::Needed
    }

    /// Acts on `key`. On the notice (demo mode) select goes on to home. On home up and down move
    /// between logins, text items and the guide, select opens one, and back locks the vault. In a
    /// list up and down move (wrapping around), select opens the entry and back returns home. In
    /// a login up and down move the highlight between the three cards and select sends the
    /// highlighted part, after which the highlight moves on (and wraps), so sending a whole login
    /// is select three times. In a text item up and down scroll a line and select sends the text.
    /// In the guide up and down scroll. Back returns a level. While typing, any key asks to stop.
    pub fn press<const BYTES: usize>(&mut self, key: Key, entries: &EntryStore<BYTES>) -> Response {
        if let Some(question) = self.asking {
            return self.press_question(key, question);
        }
        match self.gate {
            Gate::Open | Gate::NeedsSetup => {}
            Gate::Locked(note) => return self.press_pin(key, note),
        }
        if self.activity == Activity::Typing {
            return Response::StopTyping;
        }
        let before = self.position();
        let special = match self.view {
            View::Notice => self.press_notice(key),
            View::Home => self.press_home(key),
            View::List => self.press_list(key, entries.count_of(self.section)),
            View::Entry(view) => self.press_entry(key, view, entries),
            View::Guide(manual) => self.press_guide(key, manual),
        };
        let moved = self.position() != before;
        if moved {
            self.marquee = MarqueeClock::RESTARTED;
        }
        match special {
            Some(response) => response,
            None if moved => Response::Redraw,
            None => Response::Unchanged,
        }
    }

    /// Scrolls a name too long for its place, if one is in focus: the selected list row, the
    /// highlighted card's value, or an open entry's name in the header. It rests two seconds, moves
    /// a character every quarter second, rests at the end and starts again. Call on every pass of
    /// the main loop; draw when it says.
    pub fn tick<const BYTES: usize>(
        &mut self,
        now_micros: u64,
        entries: &EntryStore<BYTES>,
    ) -> Redraw {
        if self.activity == Activity::Typing {
            return Redraw::NotNeeded;
        }
        let since = *self.marquee.since.get_or_insert(now_micros);
        let elapsed = now_micros.saturating_sub(since);
        let step = elapsed
            .checked_div(MARQUEE_STEP_MICROS)
            .and_then(|step| usize::try_from(step).ok())
            .unwrap_or(0);
        let before = core::mem::replace(&mut self.marquee.step, step);
        let moved = self
            .focus_overflows(entries)
            .iter()
            .any(|&overflow| marquee_offset(overflow, before) != marquee_offset(overflow, step));
        if moved {
            Redraw::Needed
        } else {
            Redraw::NotNeeded
        }
    }

    /// Records that the board started typing what [`Response::Type`] asked for.
    pub fn typing_started(&mut self) -> Redraw {
        self.activity = Activity::Typing;
        self.marquee = MarqueeClock::RESTARTED;
        self.typing_progress = None;
        Redraw::Needed
    }

    /// Records how much of the part being typed is out, for the bar on the card. Draws are slow
    /// next to typing, so a board should call this a few times a part, not for every character.
    pub fn typing_progress(&mut self, typed: usize, total: usize) -> Redraw {
        let progress = TypingProgress { typed, total };
        if self.activity == Activity::Typing && self.typing_progress != Some(progress) {
            self.typing_progress = Some(progress);
            return Redraw::Needed;
        }
        Redraw::NotNeeded
    }

    /// Records that typing ended. After a text item the menu returns to the list, the item still
    /// selected. In a login it stays: a finished part is marked sent and the highlight moves to
    /// the next (password wraps to username), so sending a whole login is select three times.
    pub fn typing_ended<const BYTES: usize>(
        &mut self,
        end: TypingEnd,
        entries: &EntryStore<BYTES>,
    ) -> Redraw {
        self.activity = Activity::Idle;
        self.typing_progress = None;
        self.marquee = MarqueeClock::RESTARTED;
        self.view = match (self.view, self.entry(entries), end) {
            (View::Entry(view), Some(entry), TypingEnd::Finished)
                if entry.kind() == Kind::Login =>
            {
                View::Entry(view.after_sending())
            }
            (View::Entry(view), Some(entry), TypingEnd::Stopped) if entry.kind() == Kind::Login => {
                View::Entry(view)
            }
            (View::Notice | View::Home | View::List | View::Guide(_) | View::Entry(_), _, _) => {
                View::List
            }
        };
        Redraw::Needed
    }

    /// Where the menu is, for telling whether a key changed it.
    const fn position(&self) -> (Kind, usize, HomeItem, View) {
        (self.section, self.selected, self.home, self.view)
    }

    fn reset_to_home(&mut self) {
        self.marquee = MarqueeClock::RESTARTED;
        self.section = Kind::Login;
        self.selected = 0;
        self.home = HomeItem::Logins;
        self.view = View::Home;
    }

    /// Whether this is demo mode.
    const fn is_demo(&self) -> bool {
        matches!(self.gate, Gate::NeedsSetup)
    }

    /// A question is on the screen: select allows, back refuses, the others do nothing.
    const fn press_question(&mut self, key: Key, question: Question) -> Response {
        let answer = match key {
            Key::Select => Answer::Allow,
            Key::Back => Answer::Refuse,
            Key::Up | Key::Down => return Response::Unchanged,
        };
        self.asking = None;
        Response::Answer(question, answer)
    }

    /// On the lock screen: each key adds its letter; the last press hands the PIN over.
    fn press_pin(&mut self, key: Key, note: LockNote) -> Response {
        match note {
            LockNote::PinOff | LockNote::Checking | LockNote::Wait { .. } => {
                return Response::Unchanged;
            }
            LockNote::Ready | LockNote::WrongPin { .. } => {}
        }
        let Some(&symbol) = PIN_SYMBOLS.get(key.position()) else {
            return Response::Unchanged;
        };
        match self.pin_pad.press(symbol) {
            Some(pin) => Response::Pin(pin),
            None => Response::Redraw,
        }
    }

    fn press_notice(&mut self, key: Key) -> Option<Response> {
        if key == Key::Select {
            self.view = View::Home;
        }
        None
    }

    fn press_home(&mut self, key: Key) -> Option<Response> {
        match key {
            Key::Up => self.home = self.home.preceding().unwrap_or(self.home),
            Key::Down => self.home = self.home.following().unwrap_or(self.home),
            Key::Select => self.open_home_item(),
            Key::Back if self.is_demo() => {}
            Key::Back => return Some(Response::Lock),
        }
        None
    }

    fn open_home_item(&mut self) {
        self.selected = 0;
        match self.home {
            HomeItem::Logins => {
                self.section = Kind::Login;
                self.view = View::List;
            }
            HomeItem::TextItems => {
                self.section = Kind::Text;
                self.view = View::List;
            }
            HomeItem::Guide => self.view = View::Guide(Manual::START),
        }
    }

    fn press_list(&mut self, key: Key, entry_count: usize) -> Option<Response> {
        match key {
            Key::Up => self.selected = previous(self.selected, entry_count),
            Key::Down => self.selected = next(self.selected, entry_count),
            Key::Select if self.selected < entry_count => {
                self.view = View::Entry(EntryView::OPENED);
            }
            Key::Select => {}
            Key::Back => self.view = View::Home,
        }
        None
    }

    fn press_guide(&mut self, key: Key, manual: Manual) -> Option<Response> {
        match key {
            Key::Up => self.view = View::Guide(manual.up()),
            Key::Down => self.view = View::Guide(manual.down()),
            Key::Select => {}
            Key::Back => self.view = View::Home,
        }
        None
    }

    /// Changes the view, or returns what select asks to type.
    fn press_entry<const BYTES: usize>(
        &mut self,
        key: Key,
        view: EntryView,
        entries: &EntryStore<BYTES>,
    ) -> Option<Response> {
        let Some(entry) = self.entry(entries) else {
            self.view = View::List;
            return None;
        };
        let request = |kind, part| {
            Some(Response::Type(TypeRequest {
                kind,
                index: self.selected,
                part,
            }))
        };
        match (key, entry.content) {
            (Key::Back, _) => self.view = View::List,
            (Key::Select, Content::Text(_)) => return request(Kind::Text, Part::Text),
            (Key::Select, Content::Login { .. }) => {
                let view = view.before_sending();
                self.view = View::Entry(view);
                return request(Kind::Login, view.cursor.part());
            }
            (Key::Up, Content::Login { .. }) => self.view = View::Entry(view.moved_up()),
            (Key::Down, Content::Login { .. }) => self.view = View::Entry(view.moved_down()),
            (Key::Up, Content::Text(text)) => self.view = View::Entry(view.scrolled_up(text)),
            (Key::Down, Content::Text(text)) => self.view = View::Entry(view.scrolled_down(text)),
        }
        None
    }

    fn entry<'store, const BYTES: usize>(
        &self,
        entries: &'store EntryStore<BYTES>,
    ) -> Option<Entry<'store>> {
        entries.get(self.section, self.selected)
    }
}

impl Default for QuickMenu {
    fn default() -> Self {
        Self::new()
    }
}

impl TypeRequest {
    /// The text to type, borrowed from `entries`; `None` if the entry is gone or has no such part.
    pub fn text<const BYTES: usize>(self, entries: &EntryStore<BYTES>) -> Option<&str> {
        let entry = entries.get(self.kind, self.index)?;
        match (self.part, entry.content) {
            (Part::Tab, _) => Some("\t"),
            (Part::Username, Content::Login { username, .. }) => Some(username),
            (Part::Password, Content::Login { password, .. }) => Some(password),
            (Part::Text, Content::Text(text)) => Some(text),
            (Part::Username | Part::Password, Content::Text(_))
            | (Part::Text, Content::Login { .. }) => None,
        }
    }
}

impl MarqueeClock {
    /// Nothing scrolled; the clock starts at the next tick.
    const RESTARTED: Self = Self {
        since: None,
        step: 0,
    };
}

impl HomeItem {
    const fn following(self) -> Option<Self> {
        match self {
            Self::Logins => Some(Self::TextItems),
            Self::TextItems => Some(Self::Guide),
            Self::Guide => None,
        }
    }

    const fn preceding(self) -> Option<Self> {
        match self {
            Self::Logins => None,
            Self::TextItems => Some(Self::Logins),
            Self::Guide => Some(Self::TextItems),
        }
    }
}

impl EntryView {
    const OPENED: Self = Self {
        cursor: LoginItem::Username,
        sent: [Sent::No; LOGIN_PARTS],
        first_line: 0,
    };

    /// When a whole round has been sent, select starts the next one.
    fn before_sending(self) -> Self {
        if self.sent_count() == LOGIN_PARTS {
            Self {
                sent: [Sent::No; LOGIN_PARTS],
                ..self
            }
        } else {
            self
        }
    }

    /// Marks the highlighted part sent and moves the highlight to the next, wrapping.
    fn after_sending(self) -> Self {
        let mut sent = self.sent;
        if let Some(slot) = sent.get_mut(self.cursor.index()) {
            *slot = Sent::Yes;
        }
        Self {
            cursor: self.cursor.following().unwrap_or(LoginItem::Username),
            sent,
            ..self
        }
    }

    fn moved_up(self) -> Self {
        Self {
            cursor: self.cursor.preceding().unwrap_or(self.cursor),
            ..self
        }
    }

    fn moved_down(self) -> Self {
        Self {
            cursor: self.cursor.following().unwrap_or(self.cursor),
            ..self
        }
    }

    fn scrolled_up(self, _text: &str) -> Self {
        Self {
            first_line: self.first_line.saturating_sub(1),
            ..self
        }
    }

    fn scrolled_down(self, text: &str) -> Self {
        let first_line = self
            .first_line
            .saturating_add(1)
            .min(last_first_line(text_rows(text).count()));
        Self { first_line, ..self }
    }

    fn sent_count(self) -> usize {
        self.sent.iter().filter(|&&part| part == Sent::Yes).count()
    }

    /// Whether `item` has been sent in this round.
    fn has_sent(self, item: LoginItem) -> bool {
        self.sent.get(item.index()) == Some(&Sent::Yes)
    }
}

impl LoginItem {
    const ALL: [Self; LOGIN_PARTS] = [Self::Username, Self::Tab, Self::Password];

    const fn part(self) -> Part {
        match self {
            Self::Username => Part::Username,
            Self::Tab => Part::Tab,
            Self::Password => Part::Password,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Username => 0,
            Self::Tab => 1,
            Self::Password => 2,
        }
    }

    const fn following(self) -> Option<Self> {
        match self {
            Self::Username => Some(Self::Tab),
            Self::Tab => Some(Self::Password),
            Self::Password => None,
        }
    }

    const fn preceding(self) -> Option<Self> {
        match self {
            Self::Username => None,
            Self::Tab => Some(Self::Username),
            Self::Password => Some(Self::Tab),
        }
    }
}

impl NoteText {
    const EMPTY: Self = Self {
        bytes: [0; NOTE_BYTES],
        length: 0,
    };

    /// Says how long until the next PIN may be tried.
    fn set_wait(&mut self, seconds: u32) {
        self.length = 0;
        let _ = core::fmt::Write::write_fmt(self, format_args!("next try in {seconds} s"));
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(self.bytes.get(..self.length).unwrap_or_default()).unwrap_or_default()
    }
}

/// Keeps what fits; a longer note is cut (it is only ever a few words with a number).
impl core::fmt::Write for NoteText {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for &byte in text.as_bytes() {
            let Some(slot) = self.bytes.get_mut(self.length) else {
                return Err(core::fmt::Error);
            };
            *slot = byte;
            self.length = self.length.saturating_add(1);
        }
        Ok(())
    }
}

impl<'text> Wrapped<'text> {
    const fn new(line: &'text str, columns: usize) -> Self {
        Self {
            rest: Some(line),
            columns,
        }
    }
}

impl<'text> Iterator for Wrapped<'text> {
    type Item = &'text str;

    fn next(&mut self) -> Option<&'text str> {
        let rest = self.rest?;
        let cut = rest
            .char_indices()
            .nth(self.columns)
            .map_or(rest.len(), |(index, _)| index);
        let (row, tail) = rest.split_at_checked(cut)?;
        self.rest = Some(tail).filter(|tail| !tail.is_empty());
        Some(row)
    }
}

impl Key {
    /// The key's place in [`PIN_SYMBOLS`]: up, down, select, back.
    const fn position(self) -> usize {
        match self {
            Self::Up => 0,
            Self::Down => 1,
            Self::Select => 2,
            Self::Back => 3,
        }
    }
}

impl Pin {
    /// The letters pressed.
    pub const fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Never shows the PIN.
impl core::fmt::Debug for Pin {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str("Pin(..)")
    }
}

impl PinPad {
    const EMPTY: Self = Self {
        presses: [0; PIN_LENGTH],
        count: 0,
    };

    /// Adds a press; the whole PIN once it is complete, leaving the pad empty.
    fn press(&mut self, symbol: u8) -> Option<Pin> {
        let slot = self.presses.get_mut(self.count)?;
        *slot = symbol;
        self.count = self.count.saturating_add(1);
        if self.count < PIN_LENGTH {
            return None;
        }
        let pin = Pin(self.presses);
        self.clear();
        Some(pin)
    }

    fn clear(&mut self) {
        self.presses.zeroize();
        self.count = 0;
    }
}

/// Shows only how many presses there are.
impl core::fmt::Debug for PinPad {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("PinPad")
            .field("count", &self.count)
            .finish_non_exhaustive()
    }
}

impl Drop for PinPad {
    fn drop(&mut self) {
        self.presses.zeroize();
    }
}

/// A text's lines as the panel shows them, wrapped; a final newline ends the last line rather than
/// starting an empty one.
fn text_rows(text: &str) -> impl Iterator<Item = &str> {
    text.strip_suffix('\n')
        .unwrap_or(text)
        .split('\n')
        .flat_map(|line| Wrapped::new(line, PANEL_COLUMNS))
}

/// The highest first line that still fills the window.
fn last_first_line(line_count: usize) -> usize {
    line_count.saturating_sub(TEXT_WINDOW_LINES)
}

fn previous(selected: usize, entry_count: usize) -> usize {
    selected
        .checked_sub(1)
        .unwrap_or_else(|| entry_count.saturating_sub(1))
}

fn next(selected: usize, entry_count: usize) -> usize {
    match selected.saturating_add(1) {
        following if following < entry_count => following,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::entry_store::{MAX_NAME_BYTES, MAX_PASSWORD_BYTES, MAX_USERNAME_BYTES};
    use crate::test_frame::{Frame, UNTOUCHED};
    use crate::ui::theme::{
        AMBER, CORAL, HINT, INK, INK_LABEL, MUTED, ORANGE, SURFACE, SURFACE_DONE, TEXT, TRACK,
    };
    use crate::vault::MAX_PIN_FAILURES;
    use embedded_graphics::pixelcolor::Rgb565;
    use std::string::String;
    use std::vec::Vec;

    type Store = EntryStore<{ 8 * 1024 }>;

    fn examples() -> Store {
        let mut store = EntryStore::new();
        store.add_examples().unwrap();
        store
    }

    fn press_all(menu: &mut QuickMenu, store: &Store, keys: &[Key]) -> Response {
        keys.iter()
            .map(|&key| menu.press(key, store))
            .last()
            .unwrap()
    }

    fn drawn(menu: &QuickMenu, store: &Store) -> Frame {
        let mut frame = Frame::new();
        menu.draw(store, &mut frame).unwrap();
        frame
    }

    /// Opens the first login ("Example") from home.
    fn open_login(store: &Store) -> QuickMenu {
        let mut menu = QuickMenu::new();
        press_all(&mut menu, store, &[Key::Select, Key::Select]);
        menu
    }

    fn view(menu: &QuickMenu) -> EntryView {
        match menu.view {
            View::Entry(view) => view,
            View::Notice | View::Home | View::List | View::Guide(_) => panic!("not in an entry"),
        }
    }

    /// Whether the top left, top right, bottom left and bottom right bands show a label.
    fn hints_shown(frame: &Frame) -> [bool; 4] {
        [
            frame.has_in(HINT, (0, 0, 120, 26)),
            frame.has_in(HINT, (120, 0, 240, 26)),
            frame.has_in(HINT, (0, 214, 120, 240)),
            frame.has_in(HINT, (120, 214, 240, 240)),
        ]
    }

    /// The card tops in the body: 48, 105, 162.
    fn card_fill(frame: &Frame, index: i32) -> Rgb565 {
        frame.at(225, 48 + index * 57 + 44)
    }

    #[test]
    fn the_lock_screen_takes_a_pin_and_hands_it_over_whole() {
        let store = examples();
        let mut menu = QuickMenu::new();
        assert_eq!(menu.set_gate(Gate::Locked(LockNote::Ready)), Redraw::Needed);
        let keys = [
            Key::Up,
            Key::Down,
            Key::Select,
            Key::Back,
            Key::Up,
            Key::Up,
            Key::Up,
        ];
        for key in keys {
            assert_eq!(menu.press(key, &store), Response::Redraw);
        }
        assert_eq!(menu.pin_pad.count, 7);
        let Response::Pin(pin) = menu.press(Key::Back, &store) else {
            panic!("the eighth press hands the PIN over");
        };
        assert_eq!(pin.as_bytes(), b"ABXYAAAY");
        assert_eq!(std::format!("{pin:?}"), "Pin(..)");
        assert_eq!(menu.pin_pad.count, 0);
        assert!(menu.pin_pad.presses.iter().all(|&press| press == 0));
    }

    #[test]
    fn the_lock_screen_shows_a_slot_for_each_press_and_no_hints_or_entries() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.set_gate(Gate::Locked(LockNote::Ready));
        press_all(&mut menu, &store, &[Key::Up, Key::Down, Key::Select]);
        let frame = drawn(&menu, &store);
        for slot in 0..8 {
            let expected = if slot < 3 { AMBER } else { TRACK };
            assert_eq!(frame.at(27 + 24 * slot + 9, 116), expected, "slot {slot}");
        }
        assert_eq!(
            hints_shown(&frame),
            [false; 4],
            "no letters beside the keys"
        );
        assert_eq!(frame.count(UNTOUCHED), 0, "the whole screen is drawn");
    }

    #[test]
    fn a_wrong_pin_says_how_many_tries_are_left_in_coral() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.set_gate(Gate::Locked(LockNote::WrongPin {
            tries_left: Some(3),
        }));
        assert!(drawn(&menu, &store).has_in(CORAL, (0, 166, 240, 188)));
        assert_eq!(
            menu.press(Key::Up, &store),
            Response::Redraw,
            "still takes a PIN"
        );
        assert_eq!(TRIES_LEFT.len(), usize::from(MAX_PIN_FAILURES));
        menu.set_gate(Gate::Locked(LockNote::WrongPin { tries_left: None }));
        assert!(drawn(&menu, &store).has_in(CORAL, (0, 166, 240, 188)));
    }

    #[test]
    fn a_wait_shows_its_seconds_and_keys_do_nothing_until_it_ends() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.set_gate(Gate::Locked(LockNote::Wait { seconds: 37 }));
        assert_eq!(menu.note.as_str(), "next try in 37 s");
        assert!(drawn(&menu, &store).has_in(CORAL, (0, 166, 240, 188)));
        assert_eq!(menu.press(Key::Up, &store), Response::Unchanged);
        menu.set_gate(Gate::Locked(LockNote::Wait { seconds: 3600 }));
        assert_eq!(menu.note.as_str(), "next try in 3600 s");
        menu.set_gate(Gate::Locked(LockNote::Checking));
        assert_eq!(menu.press(Key::Up, &store), Response::Unchanged);
    }

    #[test]
    fn with_the_pin_off_the_screen_says_so_and_draws_no_slots() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.set_gate(Gate::Locked(LockNote::PinOff));
        assert_eq!(menu.press(Key::Up, &store), Response::Unchanged);
        let frame = drawn(&menu, &store);
        assert_eq!(frame.count(TRACK), 0);
        assert!(
            frame.has_in(crate::ui::theme::DIM, (0, 166, 240, 232)),
            "three lines"
        );
    }

    #[test]
    fn opening_starts_at_home_and_forgets_half_a_pin() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Down, Key::Select]);
        menu.set_gate(Gate::Locked(LockNote::Ready));
        menu.press(Key::Up, &store);
        menu.set_gate(Gate::Open);
        assert_eq!(menu.view, View::Home);
        assert_eq!(menu.home, HomeItem::Logins);
        assert_eq!(menu.pin_pad.count, 0);
        assert_eq!(menu.set_gate(Gate::Open), Redraw::NotNeeded);
    }

    #[test]
    fn home_has_three_cards_and_up_and_down_stop_at_the_ends() {
        let store = examples();
        let mut menu = QuickMenu::new();
        let frame = drawn(&menu, &store);
        assert_eq!(card_fill(&frame, 0), AMBER);
        assert_eq!(card_fill(&frame, 1), SURFACE);
        assert_eq!(card_fill(&frame, 2), SURFACE);
        assert_eq!(menu.press(Key::Up, &store), Response::Unchanged);
        assert_eq!(menu.press(Key::Down, &store), Response::Redraw);
        assert_eq!(card_fill(&drawn(&menu, &store), 1), AMBER);
        assert_eq!(menu.press(Key::Down, &store), Response::Redraw);
        assert_eq!(menu.home, HomeItem::Guide);
        assert_eq!(menu.press(Key::Down, &store), Response::Unchanged);
    }

    #[test]
    fn home_shows_only_the_hints_that_do_something() {
        let store = examples();
        let mut menu = QuickMenu::new();
        assert_eq!(
            hints_shown(&drawn(&menu, &store)),
            [false, true, true, true]
        );
        menu.press(Key::Down, &store);
        assert_eq!(hints_shown(&drawn(&menu, &store)), [true; 4]);
        menu.press(Key::Down, &store);
        assert_eq!(
            hints_shown(&drawn(&menu, &store)),
            [true, true, false, true]
        );
    }

    #[test]
    fn back_on_home_asks_to_lock() {
        let store = examples();
        let mut menu = QuickMenu::new();
        assert_eq!(menu.press(Key::Back, &store), Response::Lock);
    }

    #[test]
    fn the_guide_opens_scrolls_and_goes_back_to_home() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Down, Key::Down, Key::Select]);
        assert_eq!(menu.view, View::Guide(Manual::START));
        assert_eq!(menu.press(Key::Up, &store), Response::Unchanged);
        assert_eq!(menu.press(Key::Down, &store), Response::Redraw);
        assert_eq!(menu.view, View::Guide(Manual { offset: 146 }));
        assert!(drawn(&menu, &store).has_in(ORANGE, (64, 224, 176, 230)));
        assert_eq!(menu.press(Key::Select, &store), Response::Unchanged);
        menu.press(Key::Back, &store);
        assert_eq!((menu.view, menu.home), (View::Home, HomeItem::Guide));
    }

    #[test]
    fn the_login_list_shows_every_login_with_the_first_selected() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.press(Key::Select, &store);
        let frame = drawn(&menu, &store);
        assert_eq!(frame.at(150, 64), AMBER, "first row");
        assert_ne!(frame.at(150, 86), AMBER, "second row");
        assert!(frame.has_in(TEXT, (14, 76, 120, 98)), "'Mail'");
        assert!(
            frame.has_in(MUTED, (150, 26, 232, 47)),
            "1 of 3, in the header"
        );
        assert_eq!(hints_shown(&frame), [true; 4]);
        assert!(
            !frame.has_in(MUTED, (235, 54, 238, 208)),
            "no scroll bar: it all fits"
        );
    }

    #[test]
    fn up_and_down_wrap_around_the_list_and_back_goes_home() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.press(Key::Select, &store);
        assert_eq!(menu.press(Key::Up, &store), Response::Redraw);
        assert_eq!(menu.selected, 2);
        assert_eq!(menu.press(Key::Down, &store), Response::Redraw);
        assert_eq!(menu.selected, 0);
        menu.press(Key::Back, &store);
        assert_eq!(menu.view, View::Home);
    }

    #[test]
    fn a_list_of_one_has_no_up_or_down_and_an_empty_one_no_open() {
        let mut store = Store::new();
        store.add(&Entry::login("Only", "", "")).unwrap();
        let mut menu = QuickMenu::new();
        menu.press(Key::Select, &store);
        assert_eq!(
            hints_shown(&drawn(&menu, &store)),
            [false, true, false, true]
        );
        let empty = Store::new();
        assert_eq!(menu.press(Key::Select, &empty), Response::Unchanged);
        assert_eq!(
            hints_shown(&drawn(&menu, &empty)),
            [false, false, false, true]
        );
        assert!(
            drawn(&menu, &empty).has_in(MUTED, (14, 54, 140, 76)),
            "'no logins'"
        );
    }

    #[test]
    fn a_long_list_scrolls_to_keep_the_selection_on_screen() {
        let mut store = Store::new();
        for index in 0..11_u8 {
            let name = std::format!("e{index}");
            store.add(&Entry::login(&name, "", "")).unwrap();
        }
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Up]);
        let frame = drawn(&menu, &store);
        assert_eq!(frame.at(150, 54 + 6 * 22 + 10), AMBER, "the last row");
        assert_eq!(
            frame.at(236, 205),
            MUTED,
            "the scroll bar's thumb is at the bottom"
        );
        assert_eq!(frame.at(236, 60), TRACK);
    }

    #[test]
    fn an_opened_login_shows_three_cards_with_the_username_selected() {
        let store = examples();
        let menu = open_login(&store);
        let frame = drawn(&menu, &store);
        assert_eq!(card_fill(&frame, 0), AMBER);
        assert_eq!(card_fill(&frame, 1), SURFACE);
        assert_eq!(card_fill(&frame, 2), SURFACE);
        assert_eq!(
            hints_shown(&frame),
            [false, true, true, true],
            "no up on the first card"
        );
    }

    #[test]
    fn sending_a_login_is_select_three_times_and_the_selection_wraps() {
        let store = examples();
        let mut menu = open_login(&store);
        let mut typed = Vec::new();
        for _ in 0..3 {
            let Response::Type(request) = menu.press(Key::Select, &store) else {
                panic!("select should ask to type");
            };
            typed.push(request.text(&store).unwrap());
            menu.typing_started();
            assert_eq!(
                menu.typing_ended(TypingEnd::Finished, &store),
                Redraw::Needed
            );
        }
        assert_eq!(typed, ["hello", "\t", "world"]);
        assert_eq!(view(&menu).cursor, LoginItem::Username);
        assert_eq!(view(&menu).sent_count(), 3);
        let frame = drawn(&menu, &store);
        assert_eq!(card_fill(&frame, 0), AMBER, "back on the username");
        assert_eq!(card_fill(&frame, 1), SURFACE_DONE);
        assert_eq!(card_fill(&frame, 2), SURFACE_DONE);
    }

    #[test]
    fn each_part_sent_dims_its_card_and_moves_the_selection_on() {
        let store = examples();
        let mut menu = open_login(&store);
        menu.press(Key::Select, &store);
        menu.typing_started();
        menu.typing_ended(TypingEnd::Finished, &store);
        let frame = drawn(&menu, &store);
        assert_eq!(card_fill(&frame, 0), SURFACE_DONE);
        assert_eq!(card_fill(&frame, 1), AMBER);
        assert_eq!(card_fill(&frame, 2), SURFACE);
        assert!(
            frame.has_in(crate::ui::theme::MINT, (14, 63, 36, 85)),
            "a tick on the first"
        );
    }

    #[test]
    fn selecting_again_after_a_whole_login_starts_a_new_round() {
        let store = examples();
        let mut menu = open_login(&store);
        for _ in 0..3 {
            menu.press(Key::Select, &store);
            menu.typing_started();
            menu.typing_ended(TypingEnd::Finished, &store);
        }
        let Response::Type(request) = menu.press(Key::Select, &store) else {
            panic!("select types the username again");
        };
        assert_eq!(request.part, Part::Username);
        assert_eq!(view(&menu).sent_count(), 0);
    }

    #[test]
    fn up_and_down_move_between_the_cards_and_stop_at_the_ends() {
        let store = examples();
        let mut menu = open_login(&store);
        assert_eq!(menu.press(Key::Up, &store), Response::Unchanged);
        assert_eq!(menu.press(Key::Down, &store), Response::Redraw);
        assert_eq!(view(&menu).cursor, LoginItem::Tab);
        assert_eq!(menu.press(Key::Down, &store), Response::Redraw);
        assert_eq!(menu.press(Key::Down, &store), Response::Unchanged);
        assert_eq!(
            hints_shown(&drawn(&menu, &store)),
            [true, true, false, true]
        );
        let Response::Type(request) = menu.press(Key::Select, &store) else {
            panic!("select sends the highlighted card");
        };
        assert_eq!(request.text(&store), Some("world"));
    }

    #[test]
    fn stopped_typing_in_a_login_leaves_the_selection_and_marks_nothing() {
        let store = examples();
        let mut menu = open_login(&store);
        menu.press(Key::Select, &store);
        menu.typing_started();
        menu.typing_ended(TypingEnd::Stopped, &store);
        assert_eq!(view(&menu).cursor, LoginItem::Username);
        assert_eq!(view(&menu).sent_count(), 0);
    }

    #[test]
    fn while_typing_only_stop_is_offered_and_any_key_asks_to_stop() {
        let store = examples();
        let mut menu = open_login(&store);
        menu.press(Key::Select, &store);
        menu.typing_started();
        assert_eq!(
            hints_shown(&drawn(&menu, &store)),
            [false, true, false, false]
        );
        assert_eq!(menu.press(Key::Down, &store), Response::StopTyping);
        assert_eq!(view(&menu).cursor, LoginItem::Username);
    }

    #[test]
    fn the_card_being_typed_shows_how_far_it_has_got() {
        let store = examples();
        let mut menu = open_login(&store);
        assert_eq!(
            menu.typing_progress(1, 5),
            Redraw::NotNeeded,
            "nothing is being typed"
        );
        menu.press(Key::Select, &store);
        menu.typing_started();
        assert_eq!(
            drawn(&menu, &store).at(38 + 150, 48 + 47),
            AMBER,
            "no bar until told"
        );
        assert_eq!(menu.typing_progress(1, 2), Redraw::Needed);
        assert_eq!(menu.typing_progress(1, 2), Redraw::NotNeeded);
        let frame = drawn(&menu, &store);
        assert_eq!(frame.at(38 + 10, 48 + 47), INK);
        assert_eq!(frame.at(38 + 150, 48 + 47), INK_LABEL);
        menu.typing_ended(TypingEnd::Finished, &store);
        assert_eq!(
            drawn(&menu, &store).at(38 + 150, 48 + 47),
            SURFACE_DONE,
            "the bar goes"
        );
    }

    #[test]
    fn a_login_never_draws_its_password() {
        let draw_with = |password: &str| {
            let mut store = Store::new();
            store
                .add(&Entry::login("Mail", "me@example.com", password))
                .unwrap();
            let menu = open_login(&store);
            drawn(&menu, &store)
        };
        assert!(draw_with("hunter2").same_as(&draw_with("a different one")));
    }

    #[test]
    fn a_text_item_shows_its_lines_and_select_sends_it() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(
            &mut menu,
            &store,
            &[Key::Down, Key::Select, Key::Down, Key::Select],
        );
        let frame = drawn(&menu, &store);
        assert!(frame.has_in(TEXT, (14, 56, 100, 78)), "'eggs'");
        assert_eq!(
            hints_shown(&frame),
            [false, true, false, true],
            "all of it fits"
        );
        let request = TypeRequest {
            kind: Kind::Text,
            index: 1,
            part: Part::Text,
        };
        assert_eq!(menu.press(Key::Select, &store), Response::Type(request));
        assert_eq!(request.text(&store), Some("eggs\nflour\nmilk\n"));
    }

    #[test]
    fn a_question_covers_any_screen_until_select_or_back_answers_it() {
        let store = Store::new();
        let mut menu = QuickMenu::new();
        menu.set_gate(Gate::Locked(LockNote::Ready));
        let locked = drawn(&menu, &store);
        assert_eq!(menu.ask(Question::Wipe), Redraw::Needed);
        let asked = drawn(&menu, &store);
        assert_eq!(asked.at(100, 50), CORAL, "the notice's border");
        assert_eq!(hints_shown(&asked), [false, true, false, true]);
        for key in [Key::Up, Key::Down] {
            assert_eq!(menu.press(key, &store), Response::Unchanged);
        }
        assert_eq!(
            menu.press(Key::Back, &store),
            Response::Answer(Question::Wipe, Answer::Refuse)
        );
        assert_eq!(drawn(&menu, &store).at(100, 50), locked.at(100, 50));
        assert_eq!(menu.pin_pad.count, 0, "no press went into the PIN");
    }

    #[test]
    fn select_allows_a_question_and_stop_asking_takes_it_away() {
        let store = Store::new();
        let mut menu = QuickMenu::new();
        menu.ask(Question::UseConsole);
        assert_eq!(menu.question(), Some(Question::UseConsole));
        assert_eq!(
            menu.press(Key::Select, &store),
            Response::Answer(Question::UseConsole, Answer::Allow)
        );
        menu.ask(Question::Update);
        assert_eq!(menu.stop_asking(), Redraw::Needed);
        assert_eq!(menu.stop_asking(), Redraw::NotNeeded);
    }

    /// A menu on a text item of thirty lines.
    fn long_text_item() -> (QuickMenu, Store) {
        let text = "line\n".repeat(30);
        let mut store = Store::new();
        store.add(&Entry::text("long", &text)).unwrap();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Down, Key::Select, Key::Select]);
        (menu, store)
    }

    #[test]
    fn a_long_text_item_scrolls_a_line_at_a_time() {
        let (mut menu, store) = long_text_item();
        let mut presses = 0;
        while menu.press(Key::Down, &store) == Response::Redraw {
            presses += 1;
        }
        assert_eq!(presses, 24, "30 lines, 6 in view");
        assert_eq!(view(&menu).first_line, 24);
        assert_eq!(menu.press(Key::Up, &store), Response::Redraw);
        assert_eq!(view(&menu).first_line, 23);
    }

    #[test]
    fn a_long_text_item_offers_scrolling_and_shows_how_far_it_is() {
        let (mut menu, store) = long_text_item();
        let early = drawn(&menu, &store);
        assert_eq!(hints_shown(&early), [false, true, true, true]);
        assert!(early.has_in(ORANGE, (64, 224, 100, 230)));
        assert!(!early.has_in(ORANGE, (150, 224, 176, 230)));
        for _ in 0..24 {
            menu.press(Key::Down, &store);
        }
        let end = drawn(&menu, &store);
        assert_eq!(hints_shown(&end), [true, true, false, true]);
        assert!(end.has_in(ORANGE, (150, 224, 176, 230)));
    }

    #[test]
    fn when_typing_a_text_item_ends_the_menu_returns_to_the_list() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(
            &mut menu,
            &store,
            &[Key::Down, Key::Select, Key::Down, Key::Select, Key::Select],
        );
        menu.typing_started();
        assert_eq!(
            menu.typing_ended(TypingEnd::Finished, &store),
            Redraw::Needed
        );
        assert_eq!(
            (menu.view, menu.selected, menu.section),
            (View::List, 1, Kind::Text)
        );
    }

    #[test]
    fn long_and_empty_text_lines_get_their_own_rows() {
        let text = "a\n\n123456789012345678901234567890\n";
        let rows: Vec<&str> = text_rows(text).collect();
        assert_eq!(rows, ["a", "", "123456789012345678901", "234567890"]);
        assert_eq!(text_rows("").count(), 1);
    }

    #[test]
    fn demo_mode_starts_with_a_notice_then_shows_demo_entries_marked_demo() {
        let mut store = Store::new();
        store.add_demo().unwrap();
        let mut menu = QuickMenu::new();
        assert_eq!(menu.set_gate(Gate::NeedsSetup), Redraw::Needed);
        let notice = drawn(&menu, &store);
        assert_eq!(notice.at(100, 50), CORAL, "the notice's border");
        assert_eq!(
            hints_shown(&notice),
            [false, true, false, false],
            "only start"
        );
        assert_eq!(menu.press(Key::Down, &store), Response::Unchanged);
        assert_eq!(menu.press(Key::Select, &store), Response::Redraw);
        let home = drawn(&menu, &store);
        assert!(home.has_in(CORAL, (170, 30, 190, 44)), "demo status");
        assert_eq!(
            hints_shown(&home),
            [false, true, true, false],
            "no lock in demo"
        );
        assert_eq!(menu.press(Key::Back, &store), Response::Unchanged);
    }

    #[test]
    fn every_screen_in_demo_mode_says_demo() {
        let mut store = Store::new();
        store.add_demo().unwrap();
        let mut menu = QuickMenu::new();
        menu.set_gate(Gate::NeedsSetup);
        menu.press(Key::Select, &store);
        let paths: [&[Key]; 4] = [
            &[Key::Select],
            &[Key::Select],
            &[Key::Back, Key::Back, Key::Down, Key::Select],
            &[Key::Back, Key::Down, Key::Select],
        ];
        for keys in paths {
            press_all(&mut menu, &store, keys);
            let frame = drawn(&menu, &store);
            assert!(frame.has_in(CORAL, (170, 30, 190, 44)), "{:?}", menu.view);
        }
    }

    #[test]
    fn leaving_demo_mode_goes_to_home() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.set_gate(Gate::NeedsSetup);
        menu.press(Key::Select, &store);
        menu.set_gate(Gate::Open);
        assert_eq!((menu.view, menu.gate()), (View::Home, Gate::Open));
        assert!(!drawn(&menu, &store).has_in(CORAL, (170, 30, 190, 44)));
    }

    #[test]
    fn go_home_keeps_the_gate() {
        let store = examples();
        let mut menu = open_login(&store);
        assert_eq!(menu.go_home(), Redraw::Needed);
        assert_eq!((menu.view, menu.gate()), (View::Home, Gate::Open));
    }

    /// A list whose second login has a name too long for a row.
    fn long_names() -> Store {
        let mut store = Store::new();
        store.add(&Entry::login("Short", "me", "pw")).unwrap();
        store
            .add(&Entry::login(
                "A name much too long for one row",
                "someone@example.com",
                "pw",
            ))
            .unwrap();
        store
    }

    #[test]
    fn a_long_name_in_focus_scrolls_after_two_seconds() {
        let store = long_names();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Down]);
        let start = 1_000_000;
        assert_eq!(
            menu.tick(start, &store),
            Redraw::NotNeeded,
            "the clock starts"
        );
        let still = drawn(&menu, &store);
        assert_eq!(menu.tick(start + 1_999_999, &store), Redraw::NotNeeded);
        assert_eq!(menu.tick(start + 2_000_000, &store), Redraw::Needed);
        assert!(!drawn(&menu, &store).same_as(&still), "the name moved");
        assert_eq!(
            menu.tick(start + 2_100_000, &store),
            Redraw::NotNeeded,
            "same step"
        );
        assert_eq!(menu.tick(start + 2_250_000, &store), Redraw::Needed);
    }

    #[test]
    fn moving_the_focus_restarts_the_scrolling() {
        let store = long_names();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Down]);
        menu.tick(0, &store);
        menu.tick(3_000_000, &store);
        menu.press(Key::Up, &store);
        menu.press(Key::Down, &store);
        let restarted = drawn(&menu, &store);
        menu.tick(5_000_000, &store);
        assert_eq!(
            menu.tick(6_000_000, &store),
            Redraw::NotNeeded,
            "two seconds from the move"
        );
        assert!(drawn(&menu, &store).same_as(&restarted));
    }

    #[test]
    fn names_that_fit_never_ask_for_a_redraw() {
        let store = long_names();
        let mut menu = QuickMenu::new();
        menu.press(Key::Select, &store);
        menu.tick(0, &store);
        for second in 1..30 {
            assert_eq!(menu.tick(second * 1_000_000, &store), Redraw::NotNeeded);
        }
    }

    #[test]
    fn an_open_login_scrolls_its_name_and_a_long_username() {
        let store = long_names();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Down, Key::Select]);
        assert!(menu.focus_overflows(&store)[0] > 0, "the header's name");
        assert!(menu.focus_overflows(&store)[1] > 0, "the username card");
        menu.press(Key::Down, &store);
        assert_eq!(menu.focus_overflows(&store)[1], 0, "the tab card is short");
        menu.press(Key::Select, &store);
        menu.typing_started();
        assert_eq!(
            menu.tick(10_000_000, &store),
            Redraw::NotNeeded,
            "not while typing"
        );
    }

    /// A login with the longest name, username and password, and a text item at the longest lines.
    fn extremes() -> Store {
        let name = "n".repeat(MAX_NAME_BYTES);
        let username = "u".repeat(MAX_USERNAME_BYTES);
        let password = "p".repeat(MAX_PASSWORD_BYTES);
        let mut store = Store::new();
        store
            .add(&Entry::login(&name, &username, &password))
            .unwrap();
        let text = "x".repeat(2000);
        store.add(&Entry::text(&name, &text)).unwrap();
        store
    }

    #[test]
    fn every_screen_draws_every_pixel_with_the_longest_entries() {
        let store = extremes();
        let mut menu = QuickMenu::new();
        let walk: [&[Key]; 7] = [
            &[],
            &[Key::Select],
            &[Key::Select],
            &[Key::Down, Key::Down],
            &[Key::Back, Key::Back, Key::Down, Key::Select, Key::Select],
            &[Key::Down; 20],
            &[Key::Back, Key::Back, Key::Down, Key::Select],
        ];
        for keys in walk {
            for &key in keys {
                menu.press(key, &store);
            }
            assert_eq!(drawn(&menu, &store).count(UNTOUCHED), 0, "{:?}", menu.view);
        }
    }

    #[test]
    fn a_redraw_costs_the_display_about_twice_the_screen() {
        let store = examples();
        let menu = open_login(&store);
        let budget = 2 * 240 * 240;
        assert!(drawn(&menu, &store).total_writes() <= budget);
    }

    #[test]
    fn the_demo_entries_are_one_login_and_one_text_item() {
        let mut store = Store::new();
        store.add_demo().unwrap();
        assert_eq!(
            (store.count_of(Kind::Login), store.count_of(Kind::Text)),
            (1, 1)
        );
        let names: Vec<String> = store
            .entries()
            .map(|entry| String::from(entry.name))
            .collect();
        assert_eq!(names, ["Example", "Demo note"]);
    }
}
