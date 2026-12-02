//! The quick menu: worked with four keys on a small square screen. It opens on a choice between
//! logins and text items; each leads to a list of names, and from there to one entry. A login shows
//! its username and password, the password hidden until asked for; a text item shows its lines and
//! can be typed out over USB as a keyboard. An entry longer than the screen scrolls a page at a time.
//!
//! The keys sit at the screen's corners, and each corner shows what its key does now: [`Key::Up`]
//! top left, [`Key::Down`] bottom left, [`Key::Select`] top right, [`Key::Back`] bottom right. A
//! board maps its buttons to keys. The menu is sans-IO: [`QuickMenu::press`] takes a key and says
//! what to do next, and [`QuickMenu::draw`] draws on any `embedded-graphics` target of at least
//! 240×240 RGB565 pixels.

use embedded_graphics::Drawable;
use embedded_graphics::mono_font::ascii::{FONT_6X10, FONT_10X20};
use embedded_graphics::mono_font::{MonoFont, MonoTextStyleBuilder};
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::{DrawTarget, Point, RgbColor, Size};
use embedded_graphics::primitives::Rectangle;
use embedded_graphics::text::{Baseline, Text};

use zeroize::Zeroize;

use crate::entry_store::{Content, Entry, EntryStore, Kind};
use crate::fixed_vec::FixedVec;
use crate::vault::{PIN_LENGTH, PIN_SYMBOLS};

/// Screen width and height in pixels.
const SCREEN_PIXELS: i32 = 240;
/// Characters per row in the main font (10 pixels wide), leaving the margin on both sides: text
/// that ran off the screen would make the display take it pixel by pixel.
const COLUMNS: usize = 23;
/// Rows below the title.
const ROWS: usize = 9;
/// Rows an entry scrolls by: a screenful less one, so the last row stays in view for context.
const PAGE_ROWS: usize = ROWS - 1;
/// The screen top to bottom, in bands that tile it exactly: hints, title, rows, a gap, hints.
const HINTS_HEIGHT: i32 = 12;
const TITLE_TOP: i32 = HINTS_HEIGHT;
const TITLE_HEIGHT: i32 = 24;
const ROWS_TOP: i32 = TITLE_TOP + TITLE_HEIGHT;
const ROW_HEIGHT: i32 = 20;
/// Below the last of the [`ROWS`] rows.
const ROWS_BOTTOM: i32 = ROWS_TOP + 9 * ROW_HEIGHT;
const BOTTOM_HINTS_TOP: i32 = SCREEN_PIXELS - HINTS_HEIGHT;
/// Space between the screen's edge and the corner hints.
const MARGIN: i32 = 2;
/// Bytes of a run-time note: "next try in 3600 s" and some to spare.
const NOTE_BYTES: usize = 24;
/// How much of a PIN is pressed, by number of presses.
const PIN_PROGRESS: [&str; PIN_LENGTH + 1] = [
    "_ _ _ _ _ _ _ _",
    "* _ _ _ _ _ _ _",
    "* * _ _ _ _ _ _",
    "* * * _ _ _ _ _",
    "* * * * _ _ _ _",
    "* * * * * _ _ _",
    "* * * * * * _ _",
    "* * * * * * * _",
    "* * * * * * * *",
];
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
/// Shown in place of a hidden password; always the same length, so it says nothing about the real
/// one.
const HIDDEN_PASSWORD: &str = "********";

const BACKGROUND: Rgb565 = Rgb565::BLACK;
const TEXT: Rgb565 = Rgb565::WHITE;
const LABEL: Rgb565 = Rgb565::CYAN;
const HIGHLIGHT: Rgb565 = Rgb565::YELLOW;
const TITLE_BAR: Rgb565 = Rgb565::BLUE;

/// A key on the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// The previous item, or scroll an entry up (top left).
    Up,
    /// The next item, or scroll an entry down (bottom left).
    Down,
    /// Open the item; in a login show or hide the password, in a text item type it (top right).
    Select,
    /// Back one level (bottom right).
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
}

/// Whether the menu may show entries; the board sets it with [`QuickMenu::set_gate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// There is no vault yet: the screen points to the console's `setup`.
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
    view: View,
    activity: Activity,
    gate: Gate,
    pin_pad: PinPad,
    /// The lock screen's note when it has a number in it.
    note: NoteText,
}

/// A short line of text made at run time.
#[derive(Debug)]
struct NoteText {
    bytes: [u8; NOTE_BYTES],
    length: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Home,
    List,
    Entry(EntryView),
}

/// How an opened entry is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EntryView {
    /// A login's password; text items ignore it.
    password: Password,
    /// The first row on screen; may exceed the last useful one after the password is hidden, so
    /// every use goes through [`EntryView::first_row_within`].
    first_row: usize,
    /// The highlighted part of a login; text items ignore it.
    cursor: LoginItem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Password {
    Hidden,
    Shown,
}

/// What the highlight can rest on in a login, top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginItem {
    Username,
    Tab,
    /// The row that shows or hides the password.
    Reveal,
    Password,
}

/// What select does in an entry.
enum Selected {
    View(EntryView),
    Type(TypeRequest),
}

/// What one screen shows, before drawing.
#[derive(Debug)]
struct Screen<'text> {
    title: &'text str,
    rows: FixedVec<Row<'text>, ROWS>,
    hints: Hints,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Row<'text> {
    text: &'text str,
    style: RowStyle,
    /// The login item this row shows, if any.
    item: Option<LoginItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowStyle {
    Plain,
    Selected,
    Label,
}

/// What each key does now; empty when it does nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hints {
    up: &'static str,
    down: &'static str,
    select: &'static str,
    back: &'static str,
}

/// Rows from `start` up to, not including, `end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    start: usize,
    end: usize,
}

/// Where a lock-screen note's text comes from when it isn't fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoteSource {
    /// The menu's [`NoteText`].
    Made,
}

/// Splits one line into rows of at most [`COLUMNS`] characters; an empty line is one empty row.
struct Wrapped<'text> {
    /// What is left to split; `None` once done.
    rest: Option<&'text str>,
}

/// An entry's rows, whichever its kind.
enum EntryRows<LoginRows, TextRows> {
    Login(LoginRows),
    Text(TextRows),
}

/// A full-width strip of the screen.
#[derive(Debug, Clone, Copy)]
struct Band {
    top: i32,
    height: i32,
    background: Rgb565,
}

/// What a band shows: text against its left and right edges, in one font and colour.
#[derive(Debug, Clone, Copy)]
struct BandText<'text> {
    left: &'text str,
    right: &'text str,
    font: &'static MonoFont<'static>,
    color: Rgb565,
}

/// The rows of pixels a band's text sits on.
#[derive(Debug, Clone, Copy)]
struct Line {
    top: i32,
    bottom: i32,
}

/// Solid fills in one colour.
#[derive(Debug, Clone, Copy)]
struct Fill {
    color: Rgb565,
}

impl QuickMenu {
    /// The home screen, with logins chosen.
    pub const fn new() -> Self {
        Self {
            section: Kind::Login,
            selected: 0,
            view: View::Home,
            activity: Activity::Idle,
            gate: Gate::Open,
            pin_pad: PinPad::EMPTY,
            note: NoteText::EMPTY,
        }
    }

    /// What the menu may show now.
    pub const fn gate(&self) -> Gate {
        self.gate
    }

    /// Back to the home screen, keeping the gate: for when the entries changed under the menu.
    pub fn go_home(&mut self) -> Redraw {
        self.section = Kind::Login;
        self.selected = 0;
        self.view = View::Home;
        Redraw::Needed
    }

    /// Sets what the menu may show. Opening starts from the home screen; any PIN half pressed is
    /// forgotten.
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
        if gate == Gate::Open {
            self.section = Kind::Login;
            self.selected = 0;
            self.view = View::Home;
        }
        self.gate = gate;
        Redraw::Needed
    }

    /// Acts on `key`. On the home screen up and down choose logins or text items and select opens
    /// the list; in a list up and down move (wrapping around), select opens the entry and back
    /// returns home. In a login up and down move the highlight between the username, a tab, the
    /// show/hide row and the password (scrolling through a long one first), and select sends the
    /// highlighted part or shows or hides the password; in a text item up and down scroll a page
    /// and select sends the text; back returns to the list. While typing, any key asks to stop.
    pub fn press<const BYTES: usize>(&mut self, key: Key, entries: &EntryStore<BYTES>) -> Response {
        match self.gate {
            Gate::Open => {}
            Gate::NeedsSetup => return Response::Unchanged,
            Gate::Locked(note) => return self.press_pin(key, note),
        }
        if self.activity == Activity::Typing {
            return Response::StopTyping;
        }
        let before = self.position();
        match self.view {
            View::Home => self.press_home(key),
            View::List => self.press_list(key, entries.count_of(self.section)),
            View::Entry(view) => {
                if let Some(request) = self.press_entry(key, view, entries) {
                    return Response::Type(request);
                }
            }
        }
        if self.position() == before {
            Response::Unchanged
        } else {
            Response::Redraw
        }
    }

    /// Where the menu is, for telling whether a key changed it.
    const fn position(&self) -> (Kind, usize, View) {
        (self.section, self.selected, self.view)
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

    /// Records that the board started typing what [`Response::Type`] asked for.
    pub fn typing_started(&mut self) -> Redraw {
        self.activity = Activity::Typing;
        Redraw::Needed
    }

    /// Records that typing ended. After a text item the menu returns to the list, the item still
    /// selected. In a login it stays, and a finished part moves the highlight on (username to tab,
    /// tab to password), so sending a whole login is select three times.
    pub fn typing_ended<const BYTES: usize>(
        &mut self,
        end: TypingEnd,
        entries: &EntryStore<BYTES>,
    ) -> Redraw {
        self.activity = Activity::Idle;
        self.view = match (self.view, self.entry(entries), end) {
            (View::Entry(view), Some(entry), TypingEnd::Finished)
                if entry.kind() == Kind::Login =>
            {
                View::Entry(view.advanced(entry))
            }
            (View::Entry(view), Some(entry), TypingEnd::Stopped) if entry.kind() == Kind::Login => {
                View::Entry(view)
            }
            (View::Home | View::List | View::Entry(_), _, _) => View::List,
        };
        Redraw::Needed
    }

    /// Draws the whole screen for `entries` on `target`.
    ///
    /// # Errors
    /// Whatever `target` reports; the screen may then be partly drawn.
    pub fn draw<const BYTES: usize, Target>(
        &self,
        entries: &EntryStore<BYTES>,
        target: &mut Target,
    ) -> Result<(), Target::Error>
    where
        Target: DrawTarget<Color = Rgb565>,
    {
        draw_screen(&self.screen(entries), target)
    }

    fn press_home(&mut self, key: Key) {
        match key {
            Key::Up | Key::Down => self.section = other_section(self.section),
            Key::Select => {
                self.view = View::List;
                self.selected = 0;
            }
            Key::Back => {}
        }
    }

    fn press_list(&mut self, key: Key, entry_count: usize) {
        match key {
            Key::Up => self.selected = previous(self.selected, entry_count),
            Key::Down => self.selected = next(self.selected, entry_count),
            Key::Select if self.selected < entry_count => {
                self.view = View::Entry(EntryView::OPENED);
            }
            Key::Select => {}
            Key::Back => self.view = View::Home,
        }
    }

    /// Changes the view, or returns what select asks to type.
    fn press_entry<const BYTES: usize>(
        &mut self,
        key: Key,
        view: EntryView,
        entries: &EntryStore<BYTES>,
    ) -> Option<TypeRequest> {
        let Some(entry) = self.entry(entries) else {
            self.view = View::List;
            return None;
        };
        self.view = match key {
            Key::Select => match view.select(entry, self.selected) {
                Selected::View(view) => View::Entry(view),
                Selected::Type(request) => return Some(request),
            },
            Key::Up => View::Entry(view.up(entry)),
            Key::Down => View::Entry(view.down(entry)),
            Key::Back => View::List,
        };
        None
    }

    fn entry<'store, const BYTES: usize>(
        &self,
        entries: &'store EntryStore<BYTES>,
    ) -> Option<Entry<'store>> {
        entries.get(self.section, self.selected)
    }

    fn screen<'store, const BYTES: usize>(
        &'store self,
        entries: &'store EntryStore<BYTES>,
    ) -> Screen<'store> {
        match self.gate {
            Gate::NeedsSetup => return setup_screen(),
            Gate::Locked(note) => return lock_screen(note, self.pin_pad.count, self.note.as_str()),
            Gate::Open => {}
        }
        match (self.view, self.entry(entries)) {
            (View::Home, _) => home_screen(self.section),
            (View::Entry(view), Some(entry)) => entry_screen(entry, view, self.activity),
            (View::Entry(_) | View::List, _) => self.list_screen(entries),
        }
    }

    fn list_screen<'store, const BYTES: usize>(
        &self,
        entries: &'store EntryStore<BYTES>,
    ) -> Screen<'store> {
        let mut rows = FixedVec::new();
        if entries.count_of(self.section) == 0 {
            let _ = rows.try_push(Row::label(match self.section {
                Kind::Login => "no logins",
                Kind::Text => "no text items",
            }));
        }
        let first_shown = self.selected.saturating_sub(ROWS.saturating_sub(1));
        let shown = entries.of_kind(self.section).enumerate().skip(first_shown);
        for (index, entry) in shown.take(ROWS) {
            let _ = rows.try_push(Row::choice(entry.name, index, self.selected));
        }
        Screen {
            title: section_label(self.section),
            rows,
            hints: Hints::LIST,
        }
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

impl EntryView {
    const OPENED: Self = Self {
        password: Password::Hidden,
        first_row: 0,
        cursor: LoginItem::Username,
    };

    fn select(self, entry: Entry<'_>, index: usize) -> Selected {
        let request = |kind, part| Selected::Type(TypeRequest { kind, index, part });
        match (entry.content, self.cursor.part()) {
            (Content::Text(_), _) => request(Kind::Text, Part::Text),
            (Content::Login { .. }, Some(part)) => request(Kind::Login, part),
            (Content::Login { .. }, None) => Selected::View(self.toggled()),
        }
    }

    const fn toggled(self) -> Self {
        let password = match self.password {
            Password::Hidden => Password::Shown,
            Password::Shown => Password::Hidden,
        };
        Self { password, ..self }
    }

    fn up(self, entry: Entry<'_>) -> Self {
        match entry.content {
            Content::Text(_) => self.scrolled_up(row_count(entry, self.password)),
            Content::Login { .. } => self.moved_up(entry),
        }
    }

    fn down(self, entry: Entry<'_>) -> Self {
        match entry.content {
            Content::Text(_) => self.scrolled_down(row_count(entry, self.password)),
            Content::Login { .. } => self.moved_down(entry),
        }
    }

    fn scrolled_up(self, row_count: usize) -> Self {
        let first_row = self.first_row_within(row_count).saturating_sub(PAGE_ROWS);
        Self { first_row, ..self }
    }

    fn scrolled_down(self, row_count: usize) -> Self {
        let first_row = self
            .first_row
            .saturating_add(PAGE_ROWS)
            .min(last_first_row(row_count));
        Self { first_row, ..self }
    }

    /// Scrolls up through a highlighted item that starts above the screen, else highlights the
    /// item before, showing its end.
    fn moved_up(self, entry: Entry<'_>) -> Self {
        let first = self.first_row_within(row_count(entry, self.password));
        if self.span(entry, self.cursor).start < first {
            return self.scrolled_up(row_count(entry, self.password));
        }
        let Some(cursor) = self.cursor.preceding() else {
            return Self {
                first_row: 0,
                ..self
            };
        };
        let span = self.span(entry, cursor);
        let first_row = if span.start >= first {
            first
        } else {
            span.end.saturating_sub(ROWS)
        };
        Self {
            cursor,
            first_row,
            ..self
        }
    }

    /// Scrolls down through a highlighted item that ends below the screen, else highlights the next
    /// item, showing its start.
    fn moved_down(self, entry: Entry<'_>) -> Self {
        let row_count = row_count(entry, self.password);
        let first = self.first_row_within(row_count);
        if self.span(entry, self.cursor).end > first.saturating_add(ROWS) {
            return self.scrolled_down(row_count);
        }
        match self.cursor.following() {
            Some(cursor) => self.highlighting(cursor, entry),
            None => self,
        }
    }

    /// After typing a login part: highlights the part to send next.
    fn advanced(self, entry: Entry<'_>) -> Self {
        match self.cursor {
            LoginItem::Username => self.highlighting(LoginItem::Tab, entry),
            LoginItem::Tab => self.highlighting(LoginItem::Password, entry),
            LoginItem::Reveal | LoginItem::Password => self,
        }
    }

    /// Highlights `cursor`, scrolling only if its start is off screen.
    fn highlighting(self, cursor: LoginItem, entry: Entry<'_>) -> Self {
        let row_count = row_count(entry, self.password);
        let first = self.first_row_within(row_count);
        let span = self.span(entry, cursor);
        let on_screen = (first..first.saturating_add(ROWS)).contains(&span.start);
        let first_row = if on_screen {
            first
        } else {
            span.start.min(last_first_row(row_count))
        };
        Self {
            cursor,
            first_row,
            ..self
        }
    }

    /// The rows showing `item` of the login `entry`.
    fn span(self, entry: Entry<'_>, item: LoginItem) -> Span {
        let mut rows = entry_rows(entry, self.password)
            .enumerate()
            .filter(|(_, row)| row.item == Some(item))
            .map(|(index, _)| index);
        let start = rows.next().unwrap_or(0);
        let last = rows.last().unwrap_or(start);
        Span {
            start,
            end: last.saturating_add(1),
        }
    }

    /// The first row to show of `row_count`, keeping the screen as full as possible.
    fn first_row_within(self, row_count: usize) -> usize {
        self.first_row.min(last_first_row(row_count))
    }
}

impl LoginItem {
    /// The part select types, or `None` for the show/hide row.
    const fn part(self) -> Option<Part> {
        match self {
            Self::Username => Some(Part::Username),
            Self::Tab => Some(Part::Tab),
            Self::Password => Some(Part::Password),
            Self::Reveal => None,
        }
    }

    const fn following(self) -> Option<Self> {
        match self {
            Self::Username => Some(Self::Tab),
            Self::Tab => Some(Self::Reveal),
            Self::Reveal => Some(Self::Password),
            Self::Password => None,
        }
    }

    const fn preceding(self) -> Option<Self> {
        match self {
            Self::Username => None,
            Self::Tab => Some(Self::Username),
            Self::Reveal => Some(Self::Tab),
            Self::Password => Some(Self::Reveal),
        }
    }
}

impl<'text> Row<'text> {
    const fn label(text: &'text str) -> Self {
        Self {
            text,
            style: RowStyle::Label,
            item: None,
        }
    }

    const fn plain(text: &'text str) -> Self {
        Self {
            text,
            style: RowStyle::Plain,
            item: None,
        }
    }

    /// A row showing `item` of a login.
    const fn of_item(self, item: LoginItem) -> Self {
        Self {
            item: Some(item),
            ..self
        }
    }

    /// A row of a list showing `item`, highlighted if it is the `selected` one.
    fn choice<Item: PartialEq>(text: &'text str, item: Item, selected: Item) -> Self {
        let style = if item == selected {
            RowStyle::Selected
        } else {
            RowStyle::Plain
        };
        Self {
            text,
            style,
            item: None,
        }
    }

    /// Highlighted if it shows the highlighted login item.
    fn highlighted_at(self, cursor: LoginItem) -> Self {
        if self.item == Some(cursor) {
            Self {
                style: RowStyle::Selected,
                ..self
            }
        } else {
            self
        }
    }
}

impl Hints {
    const HOME: Self = Self {
        up: "up",
        down: "down",
        select: "open",
        back: "",
    };

    const LIST: Self = Self {
        back: "back",
        ..Self::HOME
    };

    const NONE: Self = Self {
        up: "",
        down: "",
        select: "",
        back: "",
    };

    /// The PIN letters beside their keys.
    const PIN: Self = Self {
        up: "A",
        down: "B",
        select: "X",
        back: "Y",
    };

    const TYPING: Self = Self {
        up: "",
        down: "",
        select: "stop",
        back: "",
    };
}

impl Band {
    const fn new(top: i32, height: i32, background: Rgb565) -> Self {
        Self {
            top,
            height,
            background,
        }
    }

    const fn plain(top: i32, height: i32) -> Self {
        Self::new(top, height, BACKGROUND)
    }
}

impl<'text> BandText<'text> {
    const EMPTY: Self = Self::left("", &FONT_6X10, TEXT);

    const fn left(text: &'text str, font: &'static MonoFont<'static>, color: Rgb565) -> Self {
        Self {
            left: text,
            right: "",
            font,
            color,
        }
    }

    /// Two keys' hints in the small font.
    const fn hints(left: &'static str, right: &'static str) -> Self {
        Self {
            left,
            right,
            font: &FONT_6X10,
            color: HIGHLIGHT,
        }
    }

    /// Pixels `text` takes across.
    fn width(&self, text: &str) -> i32 {
        let advance = self
            .font
            .character_size
            .width
            .saturating_add(self.font.character_spacing);
        let characters = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
        i32::try_from(advance.saturating_mul(characters)).unwrap_or(i32::MAX)
    }

    /// Draws `text` with its top left at `top_left`, every character cell on `background`.
    fn draw<Target>(
        &self,
        text: &str,
        top_left: Point,
        background: Rgb565,
        target: &mut Target,
    ) -> Result<(), Target::Error>
    where
        Target: DrawTarget<Color = Rgb565>,
    {
        let style = MonoTextStyleBuilder::new()
            .font(self.font)
            .text_color(self.color)
            .background_color(background)
            .build();
        Text::with_baseline(text, top_left, style, Baseline::Top).draw(target)?;
        Ok(())
    }
}

impl Fill {
    /// Fills whole rows from `top` up to `bottom`; nothing if that is empty.
    fn rows<Target>(self, top: i32, bottom: i32, target: &mut Target) -> Result<(), Target::Error>
    where
        Target: DrawTarget<Color = Rgb565>,
    {
        let line = Line { top, bottom };
        self.span(line, 0, SCREEN_PIXELS, target)
    }

    /// Fills `line` from column `left` up to `right`; nothing if that is empty.
    fn span<Target>(
        self,
        line: Line,
        left: i32,
        right: i32,
        target: &mut Target,
    ) -> Result<(), Target::Error>
    where
        Target: DrawTarget<Color = Rgb565>,
    {
        let width = u32::try_from(right.saturating_sub(left)).unwrap_or(0);
        let height = u32::try_from(line.bottom.saturating_sub(line.top)).unwrap_or(0);
        if width == 0 || height == 0 {
            return Ok(());
        }
        let area = Rectangle::new(Point::new(left, line.top), Size::new(width, height));
        target.fill_solid(&area, self.color)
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
    const fn new(line: &'text str) -> Self {
        Self { rest: Some(line) }
    }
}

impl<'text> Iterator for Wrapped<'text> {
    type Item = &'text str;

    fn next(&mut self) -> Option<&'text str> {
        let rest = self.rest?;
        let cut = rest
            .char_indices()
            .nth(COLUMNS)
            .map_or(rest.len(), |(index, _)| index);
        let (row, tail) = rest.split_at_checked(cut)?;
        self.rest = Some(tail).filter(|tail| !tail.is_empty());
        Some(row)
    }
}

impl<'text, LoginRows, TextRows> Iterator for EntryRows<LoginRows, TextRows>
where
    LoginRows: Iterator<Item = Row<'text>>,
    TextRows: Iterator<Item = Row<'text>>,
{
    type Item = Row<'text>;

    fn next(&mut self) -> Option<Row<'text>> {
        match self {
            Self::Login(rows) => rows.next(),
            Self::Text(rows) => rows.next(),
        }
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

/// Before there is a vault: where to make one.
fn setup_screen() -> Screen<'static> {
    let mut rows = FixedVec::new();
    for row in [
        Row::label("no vault yet"),
        Row::plain("make one on the console:"),
        Row::plain("type setup"),
    ] {
        let _ = rows.try_push(row);
    }
    Screen {
        title: "pass_man",
        rows,
        hints: Hints::NONE,
    }
}

/// The lock screen: how much of the PIN is pressed, and `note` (with `note_text` for a wait).
fn lock_screen<'text>(note: LockNote, presses: usize, note_text: &'text str) -> Screen<'text> {
    let mut rows = FixedVec::new();
    let progress = PIN_PROGRESS.get(presses).copied().unwrap_or_default();
    let fixed = [
        Row::label("locked"),
        Row::plain("PIN:"),
        Row::plain(progress),
        Row::plain(""),
    ];
    for row in fixed {
        let _ = rows.try_push(row);
    }
    match lock_note_lines(note) {
        Ok(lines) => {
            for &line in lines {
                let _ = rows.try_push(Row::label(line));
            }
        }
        Err(NoteSource::Made) => {
            let _ = rows.try_push(Row::label(note_text));
        }
    }
    let hints = match note {
        LockNote::Ready | LockNote::WrongPin { .. } => Hints::PIN,
        LockNote::PinOff | LockNote::Checking | LockNote::Wait { .. } => Hints::NONE,
    };
    Screen {
        title: "pass_man",
        rows,
        hints,
    }
}

/// What the lock screen says under the PIN: fixed lines, or one made at run time.
fn lock_note_lines(note: LockNote) -> Result<&'static [&'static str], NoteSource> {
    match note {
        LockNote::Ready => Ok(&[]),
        LockNote::WrongPin {
            tries_left: Some(tries_left),
        } => Ok(TRIES_LEFT
            .get(usize::from(tries_left))
            .map_or(&["wrong PIN"], core::slice::from_ref)),
        LockNote::WrongPin { tries_left: None } => Ok(&["wrong PIN"]),
        LockNote::Wait { .. } => Err(NoteSource::Made),
        LockNote::PinOff => Ok(&["no PIN: unlock on the", "console with the", "passphrase"]),
        LockNote::Checking => Ok(&["checking..."]),
    }
}

/// The choice between logins and text items.
fn home_screen(section: Kind) -> Screen<'static> {
    let mut rows = FixedVec::new();
    for kind in [Kind::Login, Kind::Text] {
        let _ = rows.try_push(Row::choice(section_label(kind), kind, section));
    }
    Screen {
        title: "pass_man",
        rows,
        hints: Hints::HOME,
    }
}

/// One entry: its name as the title, then the screenful of rows `view` scrolled to.
fn entry_screen(entry: Entry<'_>, view: EntryView, activity: Activity) -> Screen<'_> {
    let first_row = view.first_row_within(row_count(entry, view.password));
    let mut rows = FixedVec::new();
    for row in entry_rows(entry, view.password).skip(first_row).take(ROWS) {
        let _ = rows.try_push(match entry.content {
            Content::Login { .. } => row.highlighted_at(view.cursor),
            Content::Text(_) => row,
        });
    }
    let hints = match activity {
        Activity::Idle => entry_hints(entry, view),
        Activity::Typing => Hints::TYPING,
    };
    Screen {
        title: entry.name,
        rows,
        hints,
    }
}

/// Each key's hint in an entry: up and down only where they would change something.
fn entry_hints(entry: Entry<'_>, view: EntryView) -> Hints {
    let select = match (entry.content, view.cursor, view.password) {
        (Content::Login { .. }, LoginItem::Reveal, Password::Hidden) => "show",
        (Content::Login { .. }, LoginItem::Reveal, Password::Shown) => "hide",
        (Content::Login { .. }, LoginItem::Username | LoginItem::Tab | LoginItem::Password, _)
        | (Content::Text(_), _, _) => "send",
    };
    let hint_if_moves = |moved: EntryView, hint| {
        let first = |view: EntryView| view.first_row_within(row_count(entry, view.password));
        if moved.cursor == view.cursor && first(moved) == first(view) {
            ""
        } else {
            hint
        }
    };
    Hints {
        up: hint_if_moves(view.up(entry), "up"),
        down: hint_if_moves(view.down(entry), "down"),
        select,
        back: "back",
    }
}

fn row_count(entry: Entry<'_>, password: Password) -> usize {
    entry_rows(entry, password).count()
}

/// All of an entry's rows, each wrapped to the screen's width: a login's username, a tab, the
/// show/hide row and the password, or a text item's lines.
fn entry_rows(entry: Entry<'_>, password: Password) -> impl Iterator<Item = Row<'_>> {
    match entry.content {
        Content::Login {
            username,
            password: secret,
        } => EntryRows::Login(login_rows(username, secret, password)),
        Content::Text(text) => EntryRows::Text(text_rows(text)),
    }
}

fn login_rows<'text>(
    username: &'text str,
    secret: &'text str,
    password: Password,
) -> impl Iterator<Item = Row<'text>> {
    let (reveal, shown_password) = match password {
        Password::Hidden => ("show password", HIDDEN_PASSWORD),
        Password::Shown => ("hide password", secret),
    };
    let username_rows =
        Wrapped::new(username).map(|row| Row::plain(row).of_item(LoginItem::Username));
    let password_rows =
        Wrapped::new(shown_password).map(|row| Row::plain(row).of_item(LoginItem::Password));
    core::iter::once(Row::label("user"))
        .chain(username_rows)
        .chain(core::iter::once(
            Row::plain("[tab]").of_item(LoginItem::Tab),
        ))
        .chain(core::iter::once(
            Row::label(reveal).of_item(LoginItem::Reveal),
        ))
        .chain(password_rows)
}

/// A text's lines; a final newline ends the last line rather than starting an empty one.
fn text_rows(text: &str) -> impl Iterator<Item = Row<'_>> {
    text.strip_suffix('\n')
        .unwrap_or(text)
        .split('\n')
        .flat_map(Wrapped::new)
        .map(Row::plain)
}

const fn section_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Login => "Logins",
        Kind::Text => "Text items",
    }
}

const fn other_section(kind: Kind) -> Kind {
    match kind {
        Kind::Login => Kind::Text,
        Kind::Text => Kind::Login,
    }
}

/// The highest first row that still fills the screen.
fn last_first_row(row_count: usize) -> usize {
    row_count.saturating_sub(ROWS)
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

/// Paints the whole screen as bands that tile it exactly, writing every pixel once: no clearing
/// first, so nothing flickers, and text carries its background, so each character goes to the
/// display as one block rather than pixel by pixel.
fn draw_screen<Target>(screen: &Screen<'_>, target: &mut Target) -> Result<(), Target::Error>
where
    Target: DrawTarget<Color = Rgb565>,
{
    let hints = &screen.hints;
    draw_band(
        Band::plain(0, HINTS_HEIGHT),
        BandText::hints(hints.up, hints.select),
        target,
    )?;
    let title = BandText::left(fitted(screen.title), &FONT_10X20, TEXT);
    draw_band(Band::new(TITLE_TOP, TITLE_HEIGHT, TITLE_BAR), title, target)?;
    for index in 0..ROWS {
        draw_row(index, screen.rows.get(index), target)?;
    }
    let below_rows = Band::plain(ROWS_BOTTOM, BOTTOM_HINTS_TOP.saturating_sub(ROWS_BOTTOM));
    draw_band(below_rows, BandText::EMPTY, target)?;
    let bottom_hints = BandText::hints(hints.down, hints.back);
    draw_band(
        Band::plain(BOTTOM_HINTS_TOP, HINTS_HEIGHT),
        bottom_hints,
        target,
    )
}

/// Row `index` below the title; an empty band where there is no row.
fn draw_row<Target>(
    index: usize,
    row: Option<&Row<'_>>,
    target: &mut Target,
) -> Result<(), Target::Error>
where
    Target: DrawTarget<Color = Rgb565>,
{
    let top = i32::try_from(index)
        .unwrap_or(i32::MAX)
        .saturating_mul(ROW_HEIGHT)
        .saturating_add(ROWS_TOP);
    let (text, style) = row.map_or(("", RowStyle::Plain), |row| (row.text, row.style));
    let (background, color) = match style {
        RowStyle::Plain => (BACKGROUND, TEXT),
        RowStyle::Label => (BACKGROUND, LABEL),
        RowStyle::Selected => (HIGHLIGHT, BACKGROUND),
    };
    let band = Band::new(top, ROW_HEIGHT, background);
    draw_band(
        band,
        BandText::left(fitted(text), &FONT_10X20, color),
        target,
    )
}

/// Paints `band` edge to edge with `text` on it: fills above and below the line of text, then
/// the line itself.
fn draw_band<Target>(
    band: Band,
    text: BandText<'_>,
    target: &mut Target,
) -> Result<(), Target::Error>
where
    Target: DrawTarget<Color = Rgb565>,
{
    let line_height = i32::try_from(text.font.character_size.height).unwrap_or(0);
    let spare = band.height.saturating_sub(line_height);
    let line = Line {
        top: band.top.saturating_add(spare.checked_div(2).unwrap_or(0)),
        bottom: band
            .top
            .saturating_add(spare.checked_div(2).unwrap_or(0))
            .saturating_add(line_height),
    };
    let fill = Fill {
        color: band.background,
    };
    fill.rows(band.top, line.top, target)?;
    fill.rows(line.bottom, band.top.saturating_add(band.height), target)?;
    draw_line(line, text, fill, target)
}

/// Paints one line of a band left to right: margin, left text, gap, right text, margin.
fn draw_line<Target>(
    line: Line,
    text: BandText<'_>,
    fill: Fill,
    target: &mut Target,
) -> Result<(), Target::Error>
where
    Target: DrawTarget<Color = Rgb565>,
{
    let left_end = MARGIN.saturating_add(text.width(text.left));
    let right_start = SCREEN_PIXELS
        .saturating_sub(MARGIN)
        .saturating_sub(text.width(text.right));
    fill.span(line, 0, MARGIN, target)?;
    text.draw(text.left, Point::new(MARGIN, line.top), fill.color, target)?;
    fill.span(line, left_end, right_start, target)?;
    text.draw(
        text.right,
        Point::new(right_start, line.top),
        fill.color,
        target,
    )?;
    fill.span(
        line,
        SCREEN_PIXELS.saturating_sub(MARGIN),
        SCREEN_PIXELS,
        target,
    )
}

/// The start of `text` that fits on a row; the rest is not drawn (it would leave the screen).
fn fitted(text: &str) -> &str {
    text.char_indices()
        .nth(COLUMNS)
        .and_then(|(end, _)| text.get(..end))
        .unwrap_or(text)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::entry_store::{MAX_PASSWORD_BYTES, MAX_USERNAME_BYTES};
    use crate::vault::MAX_PIN_FAILURES;
    use core::convert::Infallible;
    use embedded_graphics::Pixel;
    use embedded_graphics::prelude::{OriginDimensions, Size};
    use std::string::String;
    use std::vec;
    use std::vec::Vec;

    /// A 240×240 frame in memory that counts how often each pixel is written.
    struct Frame {
        pixels: Vec<Rgb565>,
        writes: Vec<u32>,
    }

    impl Frame {
        fn new() -> Self {
            Self {
                pixels: vec![Rgb565::RED; 240 * 240],
                writes: vec![0; 240 * 240],
            }
        }

        fn at(&self, column: usize, line: usize) -> Rgb565 {
            self.pixels[line * 240 + column]
        }
    }

    impl OriginDimensions for Frame {
        fn size(&self) -> Size {
            Size::new(240, 240)
        }
    }

    impl DrawTarget for Frame {
        type Color = Rgb565;
        type Error = Infallible;

        fn draw_iter<Pixels>(&mut self, pixels: Pixels) -> Result<(), Infallible>
        where
            Pixels: IntoIterator<Item = Pixel<Rgb565>>,
        {
            for Pixel(point, color) in pixels {
                if let (Ok(column @ 0..240), Ok(line @ 0..240)) =
                    (usize::try_from(point.x), usize::try_from(point.y))
                {
                    self.pixels[line * 240 + column] = color;
                    self.writes[line * 240 + column] += 1;
                }
            }
            Ok(())
        }
    }

    type Store = EntryStore<{ 8 * 1024 }>;

    fn examples() -> Store {
        let mut store = EntryStore::new();
        store.add_examples().unwrap();
        store
    }

    fn row_texts(screen: &Screen<'_>) -> Vec<String> {
        (0..screen.rows.len())
            .map(|index| String::from(screen.rows.get(index).unwrap().text))
            .collect()
    }

    fn press_all(menu: &mut QuickMenu, store: &Store, keys: &[Key]) -> Response {
        keys.iter()
            .map(|&key| menu.press(key, store))
            .last()
            .unwrap()
    }

    #[test]
    fn the_lock_screen_takes_a_pin_and_hands_it_over_whole() {
        let store = examples();
        let mut menu = QuickMenu::new();
        assert_eq!(menu.set_gate(Gate::Locked(LockNote::Ready)), Redraw::Needed);
        assert_eq!(menu.screen(&store).hints, Hints::PIN);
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
        assert_eq!(row_texts(&menu.screen(&store))[2], "* * * * * * * _");
        let Response::Pin(pin) = menu.press(Key::Back, &store) else {
            panic!("the eighth press hands the PIN over");
        };
        assert_eq!(pin.as_bytes(), b"ABXYAAAY");
        assert_eq!(std::format!("{pin:?}"), "Pin(..)");
        assert_eq!(row_texts(&menu.screen(&store))[2], "_ _ _ _ _ _ _ _");
        assert!(menu.pin_pad.presses.iter().all(|&press| press == 0));
    }

    #[test]
    fn the_lock_screen_shows_no_entries_and_says_what_happened() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.set_gate(Gate::Locked(LockNote::WrongPin {
            tries_left: Some(3),
        }));
        let rows = row_texts(&menu.screen(&store));
        assert!(rows.contains(&String::from("wrong PIN: 3 tries left")));
        assert!(!rows.iter().any(|row| row.contains("Example")));
        menu.set_gate(Gate::Locked(LockNote::PinOff));
        assert_eq!(menu.press(Key::Up, &store), Response::Unchanged);
        assert_eq!(menu.screen(&store).hints, Hints::NONE);
        menu.set_gate(Gate::NeedsSetup);
        assert!(row_texts(&menu.screen(&store)).contains(&String::from("type setup")));
        assert_eq!(TRIES_LEFT.len(), usize::from(MAX_PIN_FAILURES));
    }

    #[test]
    fn a_wait_shows_its_seconds_and_keys_do_nothing_until_it_ends() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.set_gate(Gate::Locked(LockNote::Wait { seconds: 37 }));
        assert!(row_texts(&menu.screen(&store)).contains(&String::from("next try in 37 s")));
        assert_eq!(menu.press(Key::Up, &store), Response::Unchanged);
        menu.set_gate(Gate::Locked(LockNote::Wait { seconds: 3600 }));
        assert!(row_texts(&menu.screen(&store)).contains(&String::from("next try in 3600 s")));
        menu.set_gate(Gate::Locked(LockNote::WrongPin { tries_left: None }));
        assert!(row_texts(&menu.screen(&store)).contains(&String::from("wrong PIN")));
        assert_eq!(menu.press(Key::Up, &store), Response::Redraw);
    }

    #[test]
    fn opening_starts_at_home_and_forgets_half_a_pin() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Down]);
        menu.set_gate(Gate::Locked(LockNote::Ready));
        menu.press(Key::Up, &store);
        menu.set_gate(Gate::Open);
        assert_eq!(menu.view, View::Home);
        assert_eq!(menu.pin_pad.count, 0);
        assert_eq!(menu.set_gate(Gate::Open), Redraw::NotNeeded);
    }

    #[test]
    fn home_offers_logins_and_text_items() {
        let store = examples();
        let mut menu = QuickMenu::new();
        assert_eq!(row_texts(&menu.screen(&store)), ["Logins", "Text items"]);
        assert_eq!(menu.press(Key::Down, &store), Response::Redraw);
        assert_eq!(
            menu.screen(&store).rows.get(1).unwrap().style,
            RowStyle::Selected
        );
        assert_eq!(menu.press(Key::Back, &store), Response::Unchanged);
    }

    #[test]
    fn the_login_list_shows_every_login_with_the_first_selected() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.press(Key::Select, &store);
        let screen = menu.screen(&store);
        assert_eq!(screen.title, "Logins");
        assert_eq!(row_texts(&screen), ["Example", "Mail", "Home router"]);
        assert_eq!(screen.rows.get(0).unwrap().style, RowStyle::Selected);
        assert_eq!(screen.hints, Hints::LIST);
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

    fn cursor(menu: &QuickMenu) -> LoginItem {
        match menu.view {
            View::Entry(view) => view.cursor,
            View::Home | View::List => panic!("not in an entry"),
        }
    }

    fn first_row(menu: &QuickMenu, store: &Store) -> usize {
        match menu.view {
            View::Entry(view) => {
                let entry = menu.entry(store).unwrap();
                view.first_row_within(row_count(entry, view.password))
            }
            View::Home | View::List => panic!("not in an entry"),
        }
    }

    fn selected_rows(screen: &Screen<'_>) -> Vec<String> {
        (0..screen.rows.len())
            .map(|index| screen.rows.get(index).unwrap())
            .filter(|row| row.style == RowStyle::Selected)
            .map(|row| String::from(row.text))
            .collect()
    }

    #[test]
    fn an_opened_login_highlights_the_username_and_hides_the_password() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Select]);
        let screen = menu.screen(&store);
        assert_eq!(screen.title, "Example");
        assert_eq!(
            row_texts(&screen),
            ["user", "hello", "[tab]", "show password", "********"]
        );
        assert_eq!(selected_rows(&screen), ["hello"]);
        assert_eq!(
            (screen.hints.up, screen.hints.down, screen.hints.select),
            ("", "down", "send")
        );
    }

    #[test]
    fn sending_a_login_is_select_three_times() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Select]);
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
        assert_eq!(cursor(&menu), LoginItem::Password);
    }

    #[test]
    fn up_and_down_move_the_highlight_over_each_part() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Select]);
        let mut highlighted = vec![selected_rows(&menu.screen(&store))];
        while menu.press(Key::Down, &store) == Response::Redraw {
            highlighted.push(selected_rows(&menu.screen(&store)));
        }
        assert_eq!(
            highlighted,
            [["hello"], ["[tab]"], ["show password"], ["********"]]
        );
        assert_eq!(menu.screen(&store).hints.down, "");
        press_all(&mut menu, &store, &[Key::Up, Key::Up, Key::Up]);
        assert_eq!(cursor(&menu), LoginItem::Username);
        assert_eq!(menu.press(Key::Up, &store), Response::Unchanged);
    }

    #[test]
    fn the_show_row_shows_and_hides_the_password() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(
            &mut menu,
            &store,
            &[Key::Select, Key::Select, Key::Down, Key::Down],
        );
        assert_eq!(menu.screen(&store).hints.select, "show");
        assert_eq!(menu.press(Key::Select, &store), Response::Redraw);
        let screen = menu.screen(&store);
        assert_eq!(row_texts(&screen)[3..], ["hide password", "world"]);
        assert_eq!(screen.hints.select, "hide");
        press_all(&mut menu, &store, &[Key::Back, Key::Select]);
        assert_eq!(row_texts(&menu.screen(&store))[4], HIDDEN_PASSWORD);
    }

    #[test]
    fn stopped_typing_in_a_login_leaves_the_highlight_where_it_was() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Select, Key::Select]);
        menu.typing_started();
        menu.typing_ended(TypingEnd::Stopped, &store);
        assert_eq!(cursor(&menu), LoginItem::Username);
    }

    #[test]
    fn a_text_item_shows_its_lines_and_select_sends_it() {
        let store = examples();
        let mut menu = QuickMenu::new();
        let keys = [Key::Down, Key::Select, Key::Down, Key::Select];
        press_all(&mut menu, &store, &keys);
        let screen = menu.screen(&store);
        assert_eq!(screen.title, "Shopping list");
        assert_eq!(row_texts(&screen), ["eggs", "flour", "milk"]);
        assert_eq!(selected_rows(&screen), Vec::<String>::new());
        assert_eq!(screen.hints.select, "send");
        let request = TypeRequest {
            kind: Kind::Text,
            index: 1,
            part: Part::Text,
        };
        assert_eq!(menu.press(Key::Select, &store), Response::Type(request));
        assert_eq!(request.text(&store), Some("eggs\nflour\nmilk\n"));
    }

    #[test]
    fn while_typing_any_key_asks_to_stop() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Select]);
        menu.typing_started();
        assert_eq!(menu.screen(&store).hints, Hints::TYPING);
        assert_eq!(menu.press(Key::Down, &store), Response::StopTyping);
        assert_eq!(cursor(&menu), LoginItem::Username);
    }

    #[test]
    fn when_typing_a_text_item_ends_the_menu_returns_to_the_list() {
        let store = examples();
        let mut menu = QuickMenu::new();
        let keys = [Key::Down, Key::Select, Key::Down, Key::Select, Key::Select];
        press_all(&mut menu, &store, &keys);
        menu.typing_started();
        assert_eq!(
            menu.typing_ended(TypingEnd::Finished, &store),
            Redraw::Needed
        );
        let screen = menu.screen(&store);
        assert_eq!(screen.title, "Text items");
        assert_eq!(selected_rows(&screen), ["Shopping list"]);
        assert_eq!(screen.hints, Hints::LIST);
    }

    #[test]
    fn empty_and_long_text_lines_get_their_own_rows() {
        let text = "a\n\n123456789012345678901234567890\n";
        let rows: Vec<&str> = text_rows(text).map(|row| row.text).collect();
        assert_eq!(rows, ["a", "", "12345678901234567890123", "4567890"]);
    }

    #[test]
    fn select_on_an_empty_list_does_nothing() {
        let store = Store::new();
        let mut menu = QuickMenu::new();
        menu.press(Key::Select, &store);
        assert_eq!(menu.press(Key::Select, &store), Response::Unchanged);
        assert_eq!(row_texts(&menu.screen(&store)), ["no logins"]);
    }

    #[test]
    fn a_long_list_scrolls_to_keep_the_selection_on_screen() {
        let mut store = Store::new();
        let names = [
            "e0", "e1", "e2", "e3", "e4", "e5", "e6", "e7", "e8", "e9", "e10",
        ];
        for name in names {
            store.add(&Entry::login(name, "", "")).unwrap();
        }
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Up]);
        let screen = menu.screen(&store);
        assert_eq!(screen.rows.len(), ROWS);
        assert_eq!(row_texts(&screen)[ROWS - 1], "e10");
        assert_eq!(screen.rows.get(ROWS - 1).unwrap().style, RowStyle::Selected);
    }

    fn longest_login() -> Store {
        let username = "u".repeat(MAX_USERNAME_BYTES);
        let password = "p".repeat(MAX_PASSWORD_BYTES);
        let mut store = EntryStore::new();
        store
            .add(&Entry::login("long", &username, &password))
            .unwrap();
        store
    }

    fn all_rows(store: &Store, password: Password) -> Vec<String> {
        entry_rows(store.get(Kind::Login, 0).unwrap(), password)
            .map(|row| String::from(row.text))
            .collect()
    }

    /// Presses `key` until nothing changes, checking every screen is a full, gapless window onto
    /// `all`; returns each screen's first row.
    fn walk(menu: &mut QuickMenu, store: &Store, key: Key, all: &[String]) -> Vec<usize> {
        let mut firsts = vec![first_row(menu, store)];
        while menu.press(key, store) == Response::Redraw {
            let first = first_row(menu, store);
            assert_eq!(row_texts(&menu.screen(store)), all[first..first + ROWS]);
            assert!(first.abs_diff(*firsts.last().unwrap()) <= PAGE_ROWS);
            firsts.push(first);
        }
        firsts
    }

    #[test]
    fn down_scrolls_through_a_long_username_before_moving_on() {
        let store = longest_login();
        let all = all_rows(&store, Password::Hidden);
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Select]);
        let firsts = walk(&mut menu, &store, Key::Down, &all);
        assert_eq!(
            *firsts.last().unwrap() + ROWS,
            all.len(),
            "ends at the last row"
        );
        assert_eq!(cursor(&menu), LoginItem::Password);
        let back_up = walk(&mut menu, &store, Key::Up, &all);
        assert_eq!(*back_up.last().unwrap(), 0);
        assert_eq!(cursor(&menu), LoginItem::Username);
    }

    #[test]
    fn a_shown_long_password_scrolls_to_its_end() {
        let store = longest_login();
        let all = all_rows(&store, Password::Shown);
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Select]);
        while cursor(&menu) != LoginItem::Reveal {
            menu.press(Key::Down, &store);
        }
        menu.press(Key::Select, &store);
        assert!(selected_rows(&menu.screen(&store)) == ["hide password"]);
        let firsts = walk(&mut menu, &store, Key::Down, &all);
        assert_eq!(*firsts.last().unwrap() + ROWS, all.len());
        assert_eq!(menu.screen(&store).hints.down, "");
    }

    #[test]
    fn a_long_text_item_scrolls_by_pages_and_back() {
        let text = "line\n".repeat(30);
        let mut store = Store::new();
        store.add(&Entry::text("long", &text)).unwrap();
        let all: Vec<String> = text_rows(&text).map(|row| String::from(row.text)).collect();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Down, Key::Select, Key::Select]);
        let firsts = walk(&mut menu, &store, Key::Down, &all);
        assert_eq!(*firsts.last().unwrap() + ROWS, all.len());
        assert_eq!(*walk(&mut menu, &store, Key::Up, &all).last().unwrap(), 0);
    }

    #[test]
    fn the_longest_fields_wrap_whole_into_rows_that_fit() {
        let all = all_rows(&longest_login(), Password::Shown);
        let tab = all.iter().position(|row| row == "[tab]").unwrap();
        assert_eq!(all[1..tab].concat(), "u".repeat(MAX_USERNAME_BYTES));
        assert_eq!(all[tab + 2..].concat(), "p".repeat(MAX_PASSWORD_BYTES));
        assert!(all.iter().all(|row| row.chars().count() <= COLUMNS));
    }

    #[test]
    fn hiding_the_password_while_scrolled_keeps_the_screen_full() {
        let store = longest_login();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Select]);
        while cursor(&menu) != LoginItem::Reveal {
            menu.press(Key::Down, &store);
        }
        menu.press(Key::Select, &store);
        while menu.press(Key::Down, &store) == Response::Redraw {}
        while cursor(&menu) != LoginItem::Reveal {
            menu.press(Key::Up, &store);
        }
        menu.press(Key::Select, &store);
        let rows = row_texts(&menu.screen(&store));
        assert_eq!(rows.len(), ROWS);
        assert_eq!(rows.last().unwrap(), HIDDEN_PASSWORD);
    }

    #[test]
    fn the_bands_tile_the_screen() {
        let rows = i32::try_from(ROWS).unwrap();
        assert_eq!(ROWS_BOTTOM, ROWS_TOP + rows * ROW_HEIGHT);
        const { assert!(ROWS_BOTTOM <= BOTTOM_HINTS_TOP) };
        assert!(MARGIN + i32::try_from(COLUMNS).unwrap() * 10 <= SCREEN_PIXELS - MARGIN);
    }

    #[test]
    fn every_screen_writes_each_pixel_exactly_once() {
        let store = longest_login();
        let examples = examples();
        let mut menu = QuickMenu::new();
        let mut screens = 0;
        for keys in [
            &[][..],
            &[Key::Select],
            &[Key::Select],
            &[Key::Down, Key::Down],
        ] {
            press_all_or_none(&mut menu, &store, keys);
            for entries in [&store, &examples] {
                let mut frame = Frame::new();
                menu.draw(entries, &mut frame).unwrap();
                assert!(frame.writes.iter().all(|&count| count == 1));
                screens += 1;
            }
        }
        assert_eq!(screens, 8);
    }

    fn press_all_or_none(menu: &mut QuickMenu, store: &Store, keys: &[Key]) {
        for &key in keys {
            menu.press(key, store);
        }
    }

    #[test]
    fn drawing_marks_the_title_bar_and_the_selected_row() {
        let store = examples();
        let mut frame = Frame::new();
        QuickMenu::new().draw(&store, &mut frame).unwrap();
        let title_line = usize::try_from(TITLE_TOP).unwrap();
        let first_row_line = usize::try_from(ROWS_TOP).unwrap();
        assert_eq!(frame.at(239, title_line), TITLE_BAR);
        assert_eq!(frame.at(239, first_row_line), HIGHLIGHT);
        assert_eq!(frame.at(239, first_row_line + 20), BACKGROUND);
    }
}
