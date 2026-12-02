//! Drawing the quick menu: each screen of UI design B is a composition of the widgets in
//! [`crate::ui::widgets`], [`crate::ui::cards`] and [`crate::ui::manual`], painted over a cleared screen.

use embedded_graphics::prelude::{Point, Size};
use embedded_graphics::primitives::Rectangle;

use super::{
    Activity, Content, Entry, EntryStore, EntryView, Gate, HIDDEN_PASSWORD, HomeItem, Kind,
    LOGIN_PARTS, LockNote, LoginItem, PIN_LENGTH, QuickMenu, TRIES_LEFT, View, last_first_line,
    text_rows,
};
use crate::ui::cards::{Badge, Card, CardProgress, CardState, Icon, NoticePanel, PinEntry, Tone};
use crate::ui::layout::{
    BODY_Y, CARD_GAP, CARD_HEIGHT, LINE_PITCH, LIST_ROWS, LIST_TOP_PAD, SCREEN, TEXT_WINDOW_LINES,
};
use crate::ui::manual::Manual;
use crate::ui::theme::BG;
use crate::ui::widgets::{
    Canvas, Header, HintBands, ListRow, ListScrollBar, ReadingProgress, RowState, ShortText,
    Status, TextPanel,
};

/// Characters the keyboard types in a second (a press and a release are a report each, 2 ms
/// apart): for the text item's estimate.
const TYPING_CHARS_PER_SECOND: usize = 250;
/// What the demo notice says, a line each.
const DEMO_NOTICE: [&str; 6] = [
    "No vault yet. Try",
    "two fake examples.",
    "Set up a vault on",
    "the console to add",
    "your own logins",
    "and text items.",
];
/// The words beside the top right key for each part of a login.
const SEND_HINTS: [&str; LOGIN_PARTS] = ["type user", "type tab", "type pass"];
const LOGIN_LABELS: [&str; LOGIN_PARTS] = ["username", "tab", "password"];

/// The note under the lock screen's slots.
struct NoteLines<'text> {
    lines: [&'text str; 3],
    count: usize,
    tone: Tone,
}

/// One of the home screen's three cards.
struct HomeCard<'text> {
    item: HomeItem,
    icon: Icon,
    title: &'text str,
    subtitle: &'text str,
}

impl QuickMenu {
    /// Draws the whole screen for `entries` on `target`: the ground first, then the widgets.
    ///
    /// # Errors
    /// Whatever `target` reports; the screen may then be partly drawn.
    pub fn draw<const BYTES: usize, Target: Canvas>(
        &self,
        entries: &EntryStore<BYTES>,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        let side = u32::try_from(SCREEN).unwrap_or(0);
        let screen = Rectangle::new(Point::zero(), Size::new(side, side));
        target.fill_solid(&screen, BG)?;
        if let Gate::Locked(note) = self.gate {
            return self.draw_lock(note, target);
        }
        match (self.view, self.entry(entries)) {
            (View::Notice, _) => self.draw_notice(target),
            (View::Home, _) => self.draw_home(entries, target),
            (View::Guide(manual), _) => self.draw_guide(manual, target),
            (View::Entry(view), Some(entry)) => self.draw_entry(entry, view, target),
            (View::Entry(_) | View::List, _) => self.draw_list(entries, target),
        }
    }

    /// The status to show: demo mode says so on every screen.
    fn status<'text>(&self, usual: Option<Status<'text>>) -> Option<Status<'text>> {
        if self.is_demo() {
            Some(Status::Demo)
        } else {
            usual
        }
    }

    fn draw_notice<Target: Canvas>(&self, target: &mut Target) -> Result<(), Target::Error> {
        let header = Header {
            path: &["pass_man"],
            status: Some(Status::Demo),
        };
        header.draw(target)?;
        let hints = HintBands {
            top_right: Some("start"),
            ..HintBands::default()
        };
        hints.draw(target)?;
        NoticePanel {
            title: "Demo mode",
            lines: &DEMO_NOTICE,
        }
        .draw(target)
    }

    fn draw_lock<Target: Canvas>(
        &self,
        note: LockNote,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        let header = Header {
            path: &["pass_man"],
            status: Some(Status::Locked),
        };
        header.draw(target)?;
        let note = lock_lines(note, self.note.as_str());
        let pin_off = matches!(self.gate, Gate::Locked(LockNote::PinOff));
        PinEntry {
            prompt: if pin_off {
                "PIN is off"
            } else {
                "Enter your PIN"
            },
            filled: self.pin_pad.count,
            slots: if pin_off { 0 } else { PIN_LENGTH },
            note: note.lines.get(..note.count).unwrap_or_default(),
            tone: note.tone,
        }
        .draw(target)
    }

    fn draw_home<const BYTES: usize, Target: Canvas>(
        &self,
        entries: &EntryStore<BYTES>,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        let header = Header {
            path: &["pass_man"],
            status: self.status(Some(Status::Unlocked)),
        };
        header.draw(target)?;
        let hints = HintBands {
            top_left: self.home.preceding().map(|_| "up"),
            bottom_left: self.home.following().map(|_| "down"),
            top_right: Some("open"),
            bottom_right: if self.is_demo() { None } else { Some("lock") },
        };
        hints.draw(target)?;
        self.draw_home_cards(entries, target)
    }

    fn draw_home_cards<const BYTES: usize, Target: Canvas>(
        &self,
        entries: &EntryStore<BYTES>,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        let mut accounts = ShortText::<24>::new();
        let mut snippets = ShortText::<24>::new();
        let logins = Counted(entries.count_of(Kind::Login), "account");
        let texts = Counted(entries.count_of(Kind::Text), "snippet");
        let _ = core::fmt::Write::write_fmt(&mut accounts, format_args!("{logins}"));
        let _ = core::fmt::Write::write_fmt(&mut snippets, format_args!("{texts}"));
        let cards = [
            HomeCard::new(HomeItem::Logins, Icon::Key, "Logins", accounts.as_str()),
            HomeCard::new(
                HomeItem::TextItems,
                Icon::Lines,
                "Text items",
                snippets.as_str(),
            ),
            HomeCard::new(HomeItem::Guide, Icon::Help, "How to use", "a short guide"),
        ];
        for (index, card) in cards.iter().enumerate() {
            self.draw_home_card(index, card, target)?;
        }
        Ok(())
    }

    fn draw_home_card<Target: Canvas>(
        &self,
        index: usize,
        home: &HomeCard<'_>,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        let state = if home.item == self.home {
            CardState::Selected
        } else {
            CardState::Normal
        };
        let card = Card {
            badge: Badge::Icon(home.icon),
            label: home.subtitle,
            value: home.title,
            state,
        };
        card.draw(target, card_top(index))
    }

    fn draw_list<const BYTES: usize, Target: Canvas>(
        &self,
        entries: &EntryStore<BYTES>,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        let count = entries.count_of(self.section);
        self.draw_list_header(count, target)?;
        let many = count > 1;
        let hints = HintBands {
            top_left: many.then_some("up"),
            bottom_left: many.then_some("down"),
            top_right: (count > 0).then_some("open"),
            bottom_right: Some("back"),
        };
        hints.draw(target)?;
        if count > 0 {
            return self.draw_rows(entries, count, target);
        }
        let none = match self.section {
            Kind::Login => "no logins",
            Kind::Text => "no text items",
        };
        let row = ListRow {
            text: none,
            state: RowState::Muted,
        };
        row.draw(target, list_top(0))
    }

    /// `logins/` with "3 of 12" at the right.
    fn draw_list_header<Target: Canvas>(
        &self,
        count: usize,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        let mut position = ShortText::<16>::new();
        let _ = core::fmt::Write::write_fmt(
            &mut position,
            format_args!("{} of {count}", self.selected.saturating_add(1)),
        );
        let usual = (count > 0).then(|| Status::Note(position.as_str()));
        let title = match self.section {
            Kind::Login => "logins",
            Kind::Text => "text",
        };
        let header = Header {
            path: &[title, ""],
            status: self.status(usual),
        };
        header.draw(target)
    }

    fn draw_rows<const BYTES: usize, Target: Canvas>(
        &self,
        entries: &EntryStore<BYTES>,
        count: usize,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        let first = self.selected.saturating_sub(LIST_ROWS.saturating_sub(1));
        let shown = entries
            .of_kind(self.section)
            .enumerate()
            .skip(first)
            .take(LIST_ROWS);
        for (row, (index, entry)) in shown.enumerate() {
            let state = if index == self.selected {
                RowState::Selected
            } else {
                RowState::Normal
            };
            let line = ListRow {
                text: entry.name,
                state,
            };
            line.draw(target, list_top(row))?;
        }
        ListScrollBar {
            total: count,
            first_visible: first,
            visible: LIST_ROWS,
        }
        .draw(target)
    }

    fn draw_entry<Target: Canvas>(
        &self,
        entry: Entry<'_>,
        view: EntryView,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        match entry.content {
            Content::Login { username, .. } => self.draw_login(entry.name, username, view, target),
            Content::Text(text) => self.draw_text_item(entry.name, text, view, target),
        }
    }

    fn draw_login<Target: Canvas>(
        &self,
        name: &str,
        username: &str,
        view: EntryView,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        let header = Header {
            path: &["logins", name],
            status: self.status(Some(self.login_status(view))),
        };
        header.draw(target)?;
        self.login_hints(view).draw(target)?;
        let values = [username, "next field", HIDDEN_PASSWORD];
        for (index, item) in LoginItem::ALL.into_iter().enumerate() {
            let state = login_card_state(view, item);
            let value = values.get(index).copied().unwrap_or_default();
            let label = LOGIN_LABELS.get(index).copied().unwrap_or_default();
            let badge = match state {
                CardState::Done => Badge::Check,
                CardState::Normal | CardState::Selected => {
                    Badge::Number(u8::try_from(index.saturating_add(1)).unwrap_or(0))
                }
            };
            let card = Card {
                badge,
                label,
                value,
                state,
            };
            card.draw(target, card_top(index))?;
            self.draw_typing_bar(state, card_top(index), target)?;
        }
        Ok(())
    }

    /// "ready", then "1/3 sent", then "all sent"; "typing" while a part goes out.
    fn login_status(&self, view: EntryView) -> Status<'static> {
        match (self.activity, view.sent_count()) {
            (Activity::Typing, _) => Status::Typing,
            (Activity::Idle, 0) => Status::Ready,
            (Activity::Idle, done) => Status::Sent {
                done: u8::try_from(done).unwrap_or(u8::MAX),
                total: u8::try_from(LOGIN_PARTS).unwrap_or(u8::MAX),
            },
        }
    }

    /// The bar along the foot of the card being typed, when the board has said how far it is.
    fn draw_typing_bar<Target: Canvas>(
        &self,
        state: CardState,
        top: i32,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        match (self.typing_progress, state) {
            (Some(progress), CardState::Selected) => CardProgress {
                typed: progress.typed,
                total: progress.total,
            }
            .draw(target, top),
            (Some(_) | None, CardState::Normal | CardState::Selected | CardState::Done) => Ok(()),
        }
    }

    fn login_hints(&self, view: EntryView) -> HintBands<'static> {
        if self.activity == Activity::Typing {
            return HintBands {
                top_right: Some("stop"),
                ..HintBands::default()
            };
        }
        HintBands {
            top_left: view.cursor.preceding().map(|_| "up"),
            bottom_left: view.cursor.following().map(|_| "down"),
            top_right: SEND_HINTS.get(view.cursor.index()).copied(),
            bottom_right: Some("back"),
        }
    }

    fn draw_text_item<Target: Canvas>(
        &self,
        name: &str,
        text: &str,
        view: EntryView,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        let usual = (self.activity == Activity::Typing).then_some(Status::Typing);
        let header = Header {
            path: &["text", name],
            status: self.status(usual),
        };
        header.draw(target)?;
        let total = text_rows(text).count();
        self.text_hints(view.first_line, total).draw(target)?;
        let mut lines = [""; TEXT_WINDOW_LINES];
        let shown = fill_window(&mut lines, text, view.first_line);
        let mut footer = ShortText::<40>::new();
        let characters = text.chars().count();
        let seconds = characters.div_ceil(TYPING_CHARS_PER_SECOND).max(1);
        let _ = core::fmt::Write::write_fmt(
            &mut footer,
            format_args!("{characters} chars, about {seconds} s"),
        );
        TextPanel {
            lines: lines.get(..shown).unwrap_or_default(),
            footer: footer.as_str(),
        }
        .draw(target)?;
        let viewed = view.first_line.saturating_add(TEXT_WINDOW_LINES);
        ReadingProgress { viewed, total }.draw(target)
    }

    fn text_hints(&self, first_line: usize, total: usize) -> HintBands<'static> {
        if self.activity == Activity::Typing {
            return HintBands {
                top_right: Some("stop"),
                ..HintBands::default()
            };
        }
        HintBands {
            top_left: (first_line > 0).then_some("up"),
            bottom_left: (first_line < last_first_line(total)).then_some("down"),
            top_right: Some("type all"),
            bottom_right: Some("back"),
        }
    }

    fn draw_guide<Target: Canvas>(
        &self,
        manual: Manual,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        manual.draw(target)?;
        let header = Header {
            path: &["how-to", ""],
            status: self.status(None),
        };
        header.draw(target)?;
        let hints = HintBands {
            top_left: manual.can_go_up().then_some("up"),
            bottom_left: manual.can_go_down().then_some("down"),
            top_right: None,
            bottom_right: Some("back"),
        };
        hints.draw(target)?;
        let (viewed, total) = manual.seen();
        ReadingProgress { viewed, total }.draw(target)
    }
}

impl<'text> HomeCard<'text> {
    const fn new(item: HomeItem, icon: Icon, title: &'text str, subtitle: &'text str) -> Self {
        Self {
            item,
            icon,
            title,
            subtitle,
        }
    }
}

/// "1 account", "5 accounts".
struct Counted(usize, &'static str);

impl core::fmt::Display for Counted {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let plural = if self.0 == 1 { "" } else { "s" };
        write!(formatter, "{} {}{plural}", self.0, self.1)
    }
}

/// Fills `lines` with the text's lines from `first_line` on; how many there are.
fn fill_window<'text>(
    lines: &mut [&'text str; TEXT_WINDOW_LINES],
    text: &'text str,
    first_line: usize,
) -> usize {
    let window = text_rows(text).skip(first_line);
    let mut shown = 0_usize;
    for (slot, row) in lines.iter_mut().zip(window) {
        *slot = row;
        shown = shown.saturating_add(1);
    }
    shown
}

/// Selected on the cursor's part, dimmed on a part already sent, else normal.
fn login_card_state(view: EntryView, item: LoginItem) -> CardState {
    if item == view.cursor {
        CardState::Selected
    } else if view.has_sent(item) {
        CardState::Done
    } else {
        CardState::Normal
    }
}

/// What the lock screen says under the slots.
fn lock_lines(note: LockNote, made: &str) -> NoteLines<'_> {
    let calm = |lines: [&'static str; 3], count| NoteLines {
        lines,
        count,
        tone: Tone::Calm,
    };
    let warning = |line| NoteLines {
        lines: [line, "", ""],
        count: 1,
        tone: Tone::Warning,
    };
    match note {
        LockNote::Ready => calm(["press the buttons", "", ""], 1),
        LockNote::WrongPin {
            tries_left: Some(tries_left),
        } => warning(
            TRIES_LEFT
                .get(usize::from(tries_left))
                .copied()
                .unwrap_or("wrong PIN"),
        ),
        LockNote::WrongPin { tries_left: None } => warning("wrong PIN"),
        LockNote::Wait { .. } => warning(made),
        LockNote::PinOff => calm(
            ["no PIN: unlock on the", "console with the", "passphrase"],
            3,
        ),
        LockNote::Checking => calm(["checking...", "", ""], 1),
    }
}

/// The top of card number `index` in the body.
fn card_top(index: usize) -> i32 {
    let step = i32::try_from(index)
        .unwrap_or(0)
        .saturating_mul(CARD_HEIGHT.saturating_add(CARD_GAP));
    BODY_Y.saturating_add(step)
}

/// The top of list row number `row`.
fn list_top(row: usize) -> i32 {
    let step = i32::try_from(row).unwrap_or(0).saturating_mul(LINE_PITCH);
    BODY_Y.saturating_add(LIST_TOP_PAD).saturating_add(step)
}
