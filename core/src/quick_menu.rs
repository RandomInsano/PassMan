//! The quick menu: a list of entry names on a small square screen, worked with four keys, and one
//! entry's username and password, with the password hidden until asked for. An entry longer than the
//! screen scrolls a page at a time.
//!
//! The keys sit at the screen's corners, and each corner shows what its key does now: [`Key::Up`]
//! top left, [`Key::Down`] bottom left, [`Key::Select`] top right, [`Key::Back`] bottom right. A
//! board maps its buttons to keys. The menu is sans-IO: [`QuickMenu::press`] takes a key and says
//! whether the screen changed, and [`QuickMenu::draw`] draws on any `embedded-graphics` target of
//! at least 240×240 RGB565 pixels.

use embedded_graphics::Drawable;
use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::mono_font::ascii::{FONT_6X10, FONT_10X20};
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::{DrawTarget, Point, Primitive, RgbColor, Size};
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use embedded_graphics::text::{Alignment, Baseline, Text, TextStyle, TextStyleBuilder};

use crate::entry_store::{Entry, EntryStore};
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
    /// The previous entry, or scroll an entry up (top left).
    Up,
    /// The next entry, or scroll an entry down (bottom left).
    Down,
    /// Open the entry, or show or hide its password (top right).
    Select,
    /// Back to the list (bottom right).
    Back,
}

/// Whether a key press changed what the screen should show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redraw {
    /// Call [`QuickMenu::draw`].
    Needed,
    /// The screen is still current.
    NotNeeded,
}

/// Where the menu is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuickMenu {
    selected: usize,
    view: View,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    List,
    Entry(EntryView),
}

/// How an opened entry is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EntryView {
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

/// Splits text into rows of at most [`COLUMNS`] characters.
struct Wrapped<'text> {
    rest: &'text str,
}

impl QuickMenu {
    /// The list, with the first entry selected.
    pub const fn new() -> Self {
        Self {
            selected: 0,
            view: View::List,
        }
    }

    /// Acts on `key`. In the list, up and down move (wrapping around) and select opens the entry;
    /// in an entry, up and down scroll a page, select shows or hides the password, and back returns
    /// to the list, hiding it again.
    pub fn press<const BYTES: usize>(&mut self, key: Key, entries: &EntryStore<BYTES>) -> Redraw {
        let before = *self;
        let entry_count = entries.len();
        match (self.view, key) {
            (View::List, Key::Up) => self.selected = previous(self.selected, entry_count),
            (View::List, Key::Down) => self.selected = next(self.selected, entry_count),
            (View::List, Key::Select) if self.selected < entry_count => {
                self.view = View::Entry(EntryView::OPENED);
            }
            (View::Entry(view), Key::Select) => self.view = View::Entry(view.toggled()),
            (View::Entry(view), Key::Up) => {
                self.view = View::Entry(view.scrolled_up(entries, self))
            }
            (View::Entry(view), Key::Down) => {
                self.view = View::Entry(view.scrolled_down(entries, self));
            }
            (View::Entry(_), Key::Back) => self.view = View::List,
            (View::List, Key::Select | Key::Back) => {}
        }
        if *self == before {
            Redraw::NotNeeded
        } else {
            Redraw::Needed
        }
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

    fn screen<'store, const BYTES: usize>(
        &self,
        entries: &'store EntryStore<BYTES>,
    ) -> Screen<'store> {
        match (self.view, entries.get(self.selected)) {
            (View::Entry(view), Some(entry)) => entry_screen(entry, view),
            (View::Entry(_) | View::List, _) => self.list_screen(entries),
        }
    }

    fn list_screen<'store, const BYTES: usize>(
        &self,
        entries: &'store EntryStore<BYTES>,
    ) -> Screen<'store> {
        let mut rows = FixedVec::new();
        if entries.is_empty() {
            let _ = rows.try_push(Row::label("no entries"));
        }
        let first_shown = self.selected.saturating_sub(ROWS.saturating_sub(1));
        for (index, entry) in entries.entries().enumerate().skip(first_shown).take(ROWS) {
            let style = if index == self.selected {
                RowStyle::Selected
            } else {
                RowStyle::Plain
            };
            let _ = rows.try_push(Row {
                text: entry.name,
                style,
            });
        }
        Screen {
            title: "pass_man",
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

    fn scrolled_up<const BYTES: usize>(
        self,
        entries: &EntryStore<BYTES>,
        menu: &QuickMenu,
    ) -> Self {
        let first_row = self
            .first_row_within(self.row_count(entries, menu))
            .saturating_sub(PAGE_ROWS);
        Self { first_row, ..self }
    }

    fn scrolled_down<const BYTES: usize>(
        self,
        entries: &EntryStore<BYTES>,
        menu: &QuickMenu,
    ) -> Self {
        let row_count = self.row_count(entries, menu);
        let first_row = self
            .first_row
            .saturating_add(PAGE_ROWS)
            .min(last_first_row(row_count));
        Self { first_row, ..self }
    }

    /// How many rows the selected entry takes as this view shows it.
    fn row_count<const BYTES: usize>(self, entries: &EntryStore<BYTES>, menu: &QuickMenu) -> usize {
        entries
            .get(menu.selected)
            .map_or(0, |entry| entry_rows(entry, self.password).count())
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
}

impl Hints {
    const LIST: Self = Self {
        up: "up",
        down: "down",
        select: "open",
        back: "",
    };

    /// For an entry, given whether rows are hidden above and below.
    const fn entry(password: Password, more_above: More, more_below: More) -> Self {
        Self {
            up: more_above.hint("up"),
            down: more_below.hint("down"),
            select: match password {
                Password::Hidden => "show",
                Password::Shown => "hide",
            },
            back: "back",
        }
    }
}

impl<'text> Iterator for Wrapped<'text> {
    type Item = &'text str;

    fn next(&mut self) -> Option<&'text str> {
        if self.rest.is_empty() {
            return None;
        }
        let cut = self
            .rest
            .char_indices()
            .nth(COLUMNS)
            .map_or(self.rest.len(), |(index, _)| index);
        let (row, rest) = self.rest.split_at_checked(cut)?;
        self.rest = rest;
        Some(row)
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

/// One entry: its name as the title, then the screenful of rows `view` scrolled to.
fn entry_screen(entry: Entry<'_>, view: EntryView) -> Screen<'_> {
    let row_count = entry_rows(entry, view.password).count();
    let first_row = view.first_row_within(row_count);
    let mut rows = FixedVec::new();
    for row in entry_rows(entry, view.password).skip(first_row).take(ROWS) {
        let _ = rows.try_push(row);
    }
    let more_above = if first_row > 0 { More::Yes } else { More::No };
    let more_below = More::after(first_row, ROWS, row_count);
    Screen {
        title: entry.name,
        rows,
        hints: Hints::entry(view.password, more_above, more_below),
    }
}

/// All of an entry's rows: the username and the password under their labels, each wrapped to the
/// screen's width.
fn entry_rows(entry: Entry<'_>, password: Password) -> impl Iterator<Item = Row<'_>> {
    let shown_password = match password {
        Password::Hidden => HIDDEN_PASSWORD,
        Password::Shown => entry.password,
    };
    let username_rows = Wrapped {
        rest: entry.username,
    };
    let password_rows = Wrapped {
        rest: shown_password,
    };
    core::iter::once(Row::label("user"))
        .chain(username_rows.map(Row::plain))
        .chain(core::iter::once(Row::label("password")))
        .chain(password_rows.map(Row::plain))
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

    fn examples() -> EntryStore<256> {
        let mut store = EntryStore::new();
        store.add_examples().unwrap();
        store
    }

    fn row_texts(screen: &Screen<'_>) -> Vec<String> {
        (0..screen.rows.len())
            .map(|index| String::from(screen.rows.get(index).unwrap().text))
            .collect()
    }

    #[test]
    fn the_list_shows_every_name_with_the_first_selected() {
        let store = examples();
        let screen = QuickMenu::new().screen(&store);
        assert_eq!(row_texts(&screen), ["Example", "Mail", "Home router"]);
        assert_eq!(screen.rows.get(0).unwrap().style, RowStyle::Selected);
        assert_eq!(screen.rows.get(1).unwrap().style, RowStyle::Plain);
        assert_eq!(screen.hints, Hints::LIST);
    }

    #[test]
    fn up_and_down_wrap_around_the_list() {
        let store = examples();
        let mut menu = QuickMenu::new();
        assert_eq!(menu.press(Key::Up, &store), Redraw::Needed);
        assert_eq!(menu.selected, 2);
        assert_eq!(menu.press(Key::Down, &store), Redraw::Needed);
        assert_eq!(menu.selected, 0);
        assert_eq!(menu.press(Key::Back, &store), Redraw::NotNeeded);
    }

    #[test]
    fn an_opened_entry_hides_its_password_until_select_is_pressed() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.press(Key::Select, &store);
        let hidden = menu.screen(&store);
        assert_eq!(hidden.title, "Example");
        assert_eq!(
            row_texts(&hidden),
            ["user", "hello", "password", "********"]
        );

        assert_eq!(menu.press(Key::Select, &store), Redraw::Needed);
        let shown = menu.screen(&store);
        assert_eq!(row_texts(&shown), ["user", "hello", "password", "world"]);
        assert_eq!(shown.hints.select, "hide");
    }

    #[test]
    fn back_returns_to_the_list_and_hides_the_password_again() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.press(Key::Down, &store);
        menu.press(Key::Select, &store);
        menu.press(Key::Select, &store);
        assert_eq!(menu.press(Key::Back, &store), Redraw::Needed);
        assert_eq!(
            menu.screen(&store).rows.get(1).unwrap().style,
            RowStyle::Selected
        );
        menu.press(Key::Select, &store);
        assert_eq!(row_texts(&menu.screen(&store))[3], HIDDEN_PASSWORD);
    }

    #[test]
    fn select_on_an_empty_list_does_nothing() {
        let store = EntryStore::<16>::new();
        let mut menu = QuickMenu::new();
        assert_eq!(menu.press(Key::Select, &store), Redraw::NotNeeded);
        assert_eq!(row_texts(&menu.screen(&store)), ["no entries"]);
    }

    #[test]
    fn a_long_list_scrolls_to_keep_the_selection_on_screen() {
        let mut store = EntryStore::<512>::new();
        let names = [
            "e0", "e1", "e2", "e3", "e4", "e5", "e6", "e7", "e8", "e9", "e10",
        ];
        for name in names {
            let entry = Entry {
                name,
                username: "",
                password: "",
            };
            store.add(&entry).unwrap();
        }
        let mut menu = QuickMenu::new();
        menu.press(Key::Up, &store);
        let screen = menu.screen(&store);
        assert_eq!(screen.rows.len(), ROWS);
        assert_eq!(row_texts(&screen)[ROWS - 1], "e10");
        assert_eq!(screen.rows.get(ROWS - 1).unwrap().style, RowStyle::Selected);
    }

    fn longest_entry() -> EntryStore<4096> {
        let username = "u".repeat(MAX_USERNAME_BYTES);
        let password = "p".repeat(MAX_PASSWORD_BYTES);
        let mut store = EntryStore::new();
        let entry = Entry {
            name: "long",
            username: &username,
            password: &password,
        };
        store.add(&entry).unwrap();
        store
    }

    #[test]
    fn a_short_entry_does_not_scroll() {
        let store = examples();
        let mut menu = QuickMenu::new();
        menu.press(Key::Select, &store);
        assert_eq!(menu.press(Key::Down, &store), Redraw::NotNeeded);
        assert_eq!(menu.screen(&store).hints.up, "");
        assert_eq!(menu.screen(&store).hints.down, "");
    }

    fn shown_first_row(menu: &QuickMenu, row_count: usize) -> usize {
        match menu.view {
            View::Entry(view) => view.first_row_within(row_count),
            View::List => panic!("not in an entry"),
        }
    }

    #[test]
    fn a_long_entry_scrolls_by_pages_through_every_row() {
        let store = longest_entry();
        let all: Vec<String> = entry_rows(store.get(0).unwrap(), Password::Shown)
            .map(|row| String::from(row.text))
            .collect();
        let mut menu = QuickMenu::new();
        menu.press(Key::Select, &store);
        menu.press(Key::Select, &store);
        let mut first = 0;
        loop {
            assert_eq!(row_texts(&menu.screen(&store)), all[first..first + ROWS]);
            if menu.press(Key::Down, &store) == Redraw::NotNeeded {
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
        let store = longest_entry();
        let all: Vec<String> = entry_rows(store.get(0).unwrap(), Password::Shown)
            .map(|row| String::from(row.text))
            .collect();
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
        menu.press(Key::Select, &store);
        menu.press(Key::Select, &store);
        while menu.press(Key::Down, &store) == Redraw::Needed {}
        menu.press(Key::Select, &store);
        let rows = row_texts(&menu.screen(&store));
        assert_eq!(rows.len(), ROWS);
        assert_eq!(rows.last().unwrap(), HIDDEN_PASSWORD);
        assert_eq!(menu.screen(&store).hints.down, "");
        while menu.press(Key::Up, &store) == Redraw::Needed {}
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
