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
use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::mono_font::ascii::{FONT_6X10, FONT_10X20};
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::{DrawTarget, Point, Primitive, RgbColor, Size};
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use embedded_graphics::text::{Alignment, Baseline, Text, TextStyle, TextStyleBuilder};

use crate::entry_store::{Content, Entry, EntryStore, Kind};
use crate::fixed_vec::FixedVec;

/// Screen width and height in pixels.
const SCREEN_PIXELS: i32 = 240;
/// Characters per row in the main font (10 pixels wide).
const COLUMNS: usize = 24;
/// Rows below the title.
const ROWS: usize = 9;
/// Rows an entry scrolls by: a screenful less one, so the last row stays in view for context.
const PAGE_ROWS: usize = ROWS - 1;
const TITLE_TOP: i32 = 12;
const TITLE_HEIGHT: u32 = 22;
const ROWS_TOP: i32 = 38;
const ROW_HEIGHT: i32 = 20;
/// Space between the screen's edge and the corner hints.
const MARGIN: i32 = 2;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Response {
    /// Nothing: the screen is still current.
    Unchanged,
    /// Call [`QuickMenu::draw`].
    Redraw,
    /// Type out the text item at this index among the text items (see [`EntryStore::get`]), then
    /// report it with [`QuickMenu::set_activity`].
    TypeText(usize),
    /// Stop the typing under way, then report it with [`QuickMenu::set_activity`].
    StopTyping,
}

/// Whether a press changed what the screen should show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redraw {
    /// Call [`QuickMenu::draw`].
    Needed,
    /// The screen is still current.
    NotNeeded,
}

/// What the board is doing for the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    /// Nothing: keys work the menu.
    Idle,
    /// Typing a text item: any key stops it.
    Typing,
}

/// Where the menu is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuickMenu {
    /// The kind of entry chosen on the home screen.
    section: Kind,
    /// The entry's index among those of `section`.
    selected: usize,
    view: View,
    activity: Activity,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Password {
    Hidden,
    Shown,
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

/// Whether rows are hidden past one edge of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum More {
    Yes,
    No,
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

impl QuickMenu {
    /// The home screen, with logins chosen.
    pub const fn new() -> Self {
        Self {
            section: Kind::Login,
            selected: 0,
            view: View::Home,
            activity: Activity::Idle,
        }
    }

    /// Acts on `key`. On the home screen up and down choose logins or text items and select opens
    /// the list; in a list up and down move (wrapping around), select opens the entry and back
    /// returns home; in an entry up and down scroll a page, select shows or hides a password or
    /// asks to type a text item, and back returns to the list. While typing, any key asks to stop.
    pub fn press<const BYTES: usize>(&mut self, key: Key, entries: &EntryStore<BYTES>) -> Response {
        if self.activity == Activity::Typing {
            return Response::StopTyping;
        }
        let before = *self;
        match self.view {
            View::Home => self.press_home(key),
            View::List => self.press_list(key, entries.count_of(self.section)),
            View::Entry(view) => {
                if let Some(response) = self.press_entry(key, view, entries) {
                    return response;
                }
            }
        }
        if *self == before {
            Response::Unchanged
        } else {
            Response::Redraw
        }
    }

    /// Records what the board is doing, after [`Response::TypeText`] or [`Response::StopTyping`],
    /// or when typing finishes on its own. When typing ends, finished or stopped, the menu returns
    /// to the list with the typed item still selected.
    pub fn set_activity(&mut self, activity: Activity) -> Redraw {
        if self.activity == activity {
            return Redraw::NotNeeded;
        }
        if activity == Activity::Idle {
            self.view = View::List;
        }
        self.activity = activity;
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

    /// Changes the view, or returns the response that leaves it as it is.
    fn press_entry<const BYTES: usize>(
        &mut self,
        key: Key,
        view: EntryView,
        entries: &EntryStore<BYTES>,
    ) -> Option<Response> {
        let row_count = self
            .entry(entries)
            .map_or(0, |entry| entry_rows(entry, view.password).count());
        self.view = match (key, self.section) {
            (Key::Select, Kind::Text) => return Some(Response::TypeText(self.selected)),
            (Key::Select, Kind::Login) => View::Entry(view.toggled()),
            (Key::Up, _) => View::Entry(view.scrolled_up(row_count)),
            (Key::Down, _) => View::Entry(view.scrolled_down(row_count)),
            (Key::Back, _) => View::List,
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
        &self,
        entries: &'store EntryStore<BYTES>,
    ) -> Screen<'store> {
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

impl EntryView {
    const OPENED: Self = Self {
        password: Password::Hidden,
        first_row: 0,
    };

    const fn toggled(self) -> Self {
        let password = match self.password {
            Password::Hidden => Password::Shown,
            Password::Shown => Password::Hidden,
        };
        Self { password, ..self }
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

    /// The first row to show of `row_count`, keeping the screen as full as possible.
    fn first_row_within(self, row_count: usize) -> usize {
        self.first_row.min(last_first_row(row_count))
    }
}

impl<'text> Row<'text> {
    const fn label(text: &'text str) -> Self {
        Self {
            text,
            style: RowStyle::Label,
        }
    }

    const fn plain(text: &'text str) -> Self {
        Self {
            text,
            style: RowStyle::Plain,
        }
    }

    /// A row of a list showing `item`, highlighted if it is the `selected` one.
    fn choice<Item: PartialEq>(text: &'text str, item: Item, selected: Item) -> Self {
        let style = if item == selected {
            RowStyle::Selected
        } else {
            RowStyle::Plain
        };
        Self { text, style }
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

    const TYPING: Self = Self {
        up: "",
        down: "",
        select: "stop",
        back: "",
    };

    /// For an entry, given what select does and whether rows are hidden above and below.
    const fn entry(select: &'static str, more_above: More, more_below: More) -> Self {
        Self {
            up: more_above.hint("up"),
            down: more_below.hint("down"),
            select,
            back: "back",
        }
    }
}

impl More {
    /// Whether there is anything past `first` when `shown` of `total` are on screen.
    fn after(first: usize, shown: usize, total: usize) -> Self {
        if first.saturating_add(shown) < total {
            Self::Yes
        } else {
            Self::No
        }
    }

    const fn hint(self, hint: &'static str) -> &'static str {
        match self {
            Self::Yes => hint,
            Self::No => "",
        }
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
    let row_count = entry_rows(entry, view.password).count();
    let first_row = view.first_row_within(row_count);
    let mut rows = FixedVec::new();
    for row in entry_rows(entry, view.password).skip(first_row).take(ROWS) {
        let _ = rows.try_push(row);
    }
    let more_above = if first_row > 0 { More::Yes } else { More::No };
    let more_below = More::after(first_row, ROWS, row_count);
    let select = match (entry.content, view.password) {
        (Content::Login { .. }, Password::Hidden) => "show",
        (Content::Login { .. }, Password::Shown) => "hide",
        (Content::Text(_), _) => "type",
    };
    let hints = match activity {
        Activity::Idle => Hints::entry(select, more_above, more_below),
        Activity::Typing => Hints::TYPING,
    };
    Screen {
        title: entry.name,
        rows,
        hints,
    }
}

/// All of an entry's rows, each wrapped to the screen's width: a login's username and password
/// under their labels, or a text item's lines.
fn entry_rows(entry: Entry<'_>, password: Password) -> impl Iterator<Item = Row<'_>> {
    match entry.content {
        Content::Login {
            username,
            password: secret,
        } => {
            let shown_password = match password {
                Password::Hidden => HIDDEN_PASSWORD,
                Password::Shown => secret,
            };
            EntryRows::Login(login_rows(username, shown_password))
        }
        Content::Text(text) => EntryRows::Text(text_rows(text)),
    }
}

fn login_rows<'text>(
    username: &'text str,
    shown_password: &'text str,
) -> impl Iterator<Item = Row<'text>> {
    core::iter::once(Row::label("user"))
        .chain(Wrapped::new(username).map(Row::plain))
        .chain(core::iter::once(Row::label("password")))
        .chain(Wrapped::new(shown_password).map(Row::plain))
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

fn draw_screen<Target>(screen: &Screen<'_>, target: &mut Target) -> Result<(), Target::Error>
where
    Target: DrawTarget<Color = Rgb565>,
{
    target.clear(BACKGROUND)?;
    draw_bar(TITLE_TOP.saturating_sub(1), TITLE_HEIGHT, TITLE_BAR, target)?;
    let title_style = MonoTextStyle::new(&FONT_10X20, TEXT);
    draw_text(
        screen.title,
        Point::new(MARGIN, TITLE_TOP),
        title_style,
        target,
    )?;
    for index in 0..screen.rows.len() {
        if let Some(row) = screen.rows.get(index) {
            draw_row(index, row, target)?;
        }
    }
    draw_hints(&screen.hints, target)
}

fn draw_row<Target>(index: usize, row: &Row<'_>, target: &mut Target) -> Result<(), Target::Error>
where
    Target: DrawTarget<Color = Rgb565>,
{
    let top = i32::try_from(index)
        .unwrap_or(i32::MAX)
        .saturating_mul(ROW_HEIGHT)
        .saturating_add(ROWS_TOP);
    let color = match row.style {
        RowStyle::Plain => TEXT,
        RowStyle::Label => LABEL,
        RowStyle::Selected => {
            draw_bar(top, ROW_HEIGHT.unsigned_abs(), HIGHLIGHT, target)?;
            BACKGROUND
        }
    };
    let style = MonoTextStyle::new(&FONT_10X20, color);
    draw_text(row.text, Point::new(MARGIN, top), style, target)
}

/// Each key's hint in its corner, in the small font.
fn draw_hints<Target>(hints: &Hints, target: &mut Target) -> Result<(), Target::Error>
where
    Target: DrawTarget<Color = Rgb565>,
{
    let (left, right) = (Alignment::Left, Alignment::Right);
    let (top, bottom) = (Baseline::Top, Baseline::Bottom);
    let corners = [
        (hints.up, left, top),
        (hints.down, left, bottom),
        (hints.select, right, top),
        (hints.back, right, bottom),
    ];
    let style = MonoTextStyle::new(&FONT_6X10, HIGHLIGHT);
    for (hint, alignment, baseline) in corners {
        let placement = TextStyleBuilder::new()
            .alignment(alignment)
            .baseline(baseline)
            .build();
        Text::with_text_style(hint, corner(alignment, baseline), style, placement).draw(target)?;
    }
    Ok(())
}

/// The screen corner a hint with this placement is anchored to.
const fn corner(alignment: Alignment, baseline: Baseline) -> Point {
    let column = match alignment {
        Alignment::Right => SCREEN_PIXELS.saturating_sub(MARGIN),
        Alignment::Left | Alignment::Center => MARGIN,
    };
    let line = match baseline {
        Baseline::Bottom | Baseline::Alphabetic => SCREEN_PIXELS.saturating_sub(1),
        Baseline::Top | Baseline::Middle => 0,
    };
    Point::new(column, line)
}

fn draw_bar<Target>(
    top: i32,
    height: u32,
    color: Rgb565,
    target: &mut Target,
) -> Result<(), Target::Error>
where
    Target: DrawTarget<Color = Rgb565>,
{
    Rectangle::new(
        Point::new(0, top),
        Size::new(SCREEN_PIXELS.unsigned_abs(), height),
    )
    .into_styled(PrimitiveStyle::with_fill(color))
    .draw(target)
}

/// Draws `text` with its top-left corner at `top_left`.
fn draw_text<Target>(
    text: &str,
    top_left: Point,
    style: MonoTextStyle<'_, Rgb565>,
    target: &mut Target,
) -> Result<(), Target::Error>
where
    Target: DrawTarget<Color = Rgb565>,
{
    let placement: TextStyle = TextStyleBuilder::new().baseline(Baseline::Top).build();
    Text::with_text_style(text, top_left, style, placement).draw(target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::entry_store::{MAX_PASSWORD_BYTES, MAX_USERNAME_BYTES};
    use core::convert::Infallible;
    use embedded_graphics::Pixel;
    use embedded_graphics::prelude::{OriginDimensions, Size};
    use std::string::String;
    use std::vec;
    use std::vec::Vec;

    /// A 240×240 frame in memory.
    struct Frame {
        pixels: Vec<Rgb565>,
    }

    impl Frame {
        fn new() -> Self {
            Self {
                pixels: vec![Rgb565::RED; 240 * 240],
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

    #[test]
    fn an_opened_login_hides_its_password_until_select_is_pressed() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Select]);
        let hidden = menu.screen(&store);
        assert_eq!(hidden.title, "Example");
        assert_eq!(
            row_texts(&hidden),
            ["user", "hello", "password", "********"]
        );

        assert_eq!(menu.press(Key::Select, &store), Response::Redraw);
        let shown = menu.screen(&store);
        assert_eq!(row_texts(&shown), ["user", "hello", "password", "world"]);
        assert_eq!(shown.hints.select, "hide");
    }

    #[test]
    fn back_returns_to_the_list_and_hides_the_password_again() {
        let store = examples();
        let mut menu = QuickMenu::new();
        let keys = [Key::Select, Key::Down, Key::Select, Key::Select, Key::Back];
        assert_eq!(press_all(&mut menu, &store, &keys), Response::Redraw);
        assert_eq!(
            menu.screen(&store).rows.get(1).unwrap().style,
            RowStyle::Selected
        );
        menu.press(Key::Select, &store);
        assert_eq!(row_texts(&menu.screen(&store))[3], HIDDEN_PASSWORD);
    }

    #[test]
    fn a_text_item_shows_its_lines_and_select_asks_to_type_it() {
        let store = examples();
        let mut menu = QuickMenu::new();
        let keys = [Key::Down, Key::Select, Key::Down, Key::Select];
        press_all(&mut menu, &store, &keys);
        let screen = menu.screen(&store);
        assert_eq!(screen.title, "Shopping list");
        assert_eq!(row_texts(&screen), ["eggs", "flour", "milk"]);
        assert_eq!(screen.hints.select, "type");
        assert_eq!(menu.press(Key::Select, &store), Response::TypeText(1));
    }

    #[test]
    fn while_typing_any_key_asks_to_stop() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Down, Key::Select, Key::Select]);
        assert_eq!(menu.set_activity(Activity::Typing), Redraw::Needed);
        assert_eq!(menu.screen(&store).hints, Hints::TYPING);
        assert_eq!(menu.press(Key::Back, &store), Response::StopTyping);
        assert_eq!(menu.set_activity(Activity::Idle), Redraw::Needed);
        assert_eq!(menu.set_activity(Activity::Idle), Redraw::NotNeeded);
    }

    #[test]
    fn when_typing_ends_the_menu_returns_to_the_list_of_text_items() {
        let store = examples();
        let mut menu = QuickMenu::new();
        let keys = [Key::Down, Key::Select, Key::Down, Key::Select, Key::Select];
        assert_eq!(press_all(&mut menu, &store, &keys), Response::TypeText(1));
        menu.set_activity(Activity::Typing);
        assert_eq!(menu.set_activity(Activity::Idle), Redraw::Needed);
        let screen = menu.screen(&store);
        assert_eq!(screen.title, "Text items");
        assert_eq!(screen.rows.get(1).unwrap().style, RowStyle::Selected);
        assert_eq!(screen.hints, Hints::LIST);
    }

    #[test]
    fn empty_and_long_text_lines_get_their_own_rows() {
        let text = "a\n\n123456789012345678901234567890\n";
        let rows: Vec<&str> = text_rows(text).map(|row| row.text).collect();
        assert_eq!(rows, ["a", "", "123456789012345678901234", "567890"]);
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

    fn longest_entry() -> Store {
        let username = "u".repeat(MAX_USERNAME_BYTES);
        let password = "p".repeat(MAX_PASSWORD_BYTES);
        let mut store = EntryStore::new();
        store
            .add(&Entry::login("long", &username, &password))
            .unwrap();
        store
    }

    #[test]
    fn a_short_entry_does_not_scroll() {
        let store = examples();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Select]);
        assert_eq!(menu.press(Key::Down, &store), Response::Unchanged);
        assert_eq!(menu.screen(&store).hints.up, "");
        assert_eq!(menu.screen(&store).hints.down, "");
    }

    fn shown_first_row(menu: &QuickMenu, row_count: usize) -> usize {
        match menu.view {
            View::Entry(view) => view.first_row_within(row_count),
            View::Home | View::List => panic!("not in an entry"),
        }
    }

    fn all_rows(store: &Store) -> Vec<String> {
        entry_rows(store.get(Kind::Login, 0).unwrap(), Password::Shown)
            .map(|row| String::from(row.text))
            .collect()
    }

    #[test]
    fn a_long_entry_scrolls_by_pages_through_every_row() {
        let store = longest_entry();
        let all = all_rows(&store);
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Select, Key::Select]);
        let mut first = 0;
        loop {
            assert_eq!(row_texts(&menu.screen(&store)), all[first..first + ROWS]);
            if menu.press(Key::Down, &store) == Response::Unchanged {
                break;
            }
            let next_first = shown_first_row(&menu, all.len());
            assert!(next_first > first && next_first <= first + PAGE_ROWS);
            first = next_first;
        }
        assert_eq!(
            first + ROWS,
            all.len(),
            "the last page ends at the last row"
        );
        assert_eq!(menu.screen(&store).hints.down, "");
        assert_eq!(menu.screen(&store).hints.up, "up");
    }

    #[test]
    fn the_longest_fields_wrap_whole_into_rows_that_fit() {
        let all = all_rows(&longest_entry());
        let password_start = all.iter().position(|row| row == "password").unwrap();
        assert_eq!(
            all[1..password_start].concat(),
            "u".repeat(MAX_USERNAME_BYTES)
        );
        assert_eq!(
            all[password_start + 1..].concat(),
            "p".repeat(MAX_PASSWORD_BYTES)
        );
        assert!(all.iter().all(|row| row.chars().count() <= COLUMNS));
    }

    #[test]
    fn hiding_the_password_while_scrolled_keeps_the_screen_full() {
        let store = longest_entry();
        let mut menu = QuickMenu::new();
        press_all(&mut menu, &store, &[Key::Select, Key::Select, Key::Select]);
        while menu.press(Key::Down, &store) == Response::Redraw {}
        menu.press(Key::Select, &store);
        let rows = row_texts(&menu.screen(&store));
        assert_eq!(rows.len(), ROWS);
        assert_eq!(rows.last().unwrap(), HIDDEN_PASSWORD);
        assert_eq!(menu.screen(&store).hints.down, "");
        while menu.press(Key::Up, &store) == Response::Redraw {}
        assert_eq!(row_texts(&menu.screen(&store))[0], "user");
    }

    #[test]
    fn drawing_covers_the_screen_and_marks_the_title_bar() {
        let store = examples();
        let mut frame = Frame::new();
        QuickMenu::new().draw(&store, &mut frame).unwrap();
        assert!(!frame.pixels.contains(&Rgb565::RED));
        assert_eq!(
            frame.at(239, usize::try_from(TITLE_TOP).unwrap() + 1),
            TITLE_BAR
        );
        assert_eq!(
            frame.at(239, usize::try_from(ROWS_TOP).unwrap() + 1),
            HIGHLIGHT
        );
    }
}
