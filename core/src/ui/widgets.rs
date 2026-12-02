//! The small drawing pieces of UI design B: text with a fitting rule, the hint bands, the header
//! with its status, list rows and their scroll bar, the reading-progress pill and the text panel.
//!
//! Each widget is a small struct of borrowed data with a `draw` that paints on any
//! `embedded-graphics` target of RGB565 pixels; none keeps state. Text carries the colour it sits
//! on, so each character reaches the display as one block rather than pixel by pixel (bold's
//! second pass is the exception: it is transparent).

use core::fmt;

use embedded_graphics::Drawable;
use embedded_graphics::Pixel;
use embedded_graphics::mono_font::MonoTextStyleBuilder;
use embedded_graphics::mono_font::ascii::FONT_10X20;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::{DrawTarget, Point, Size};
use embedded_graphics::primitives::{
    Circle, Line, Primitive, PrimitiveStyle, PrimitiveStyleBuilder, Rectangle, RoundedRectangle,
    StrokeAlignment,
};
use embedded_graphics::text::{Baseline, Text};

use crate::ui::layout::{
    BAND_HEIGHT, BOTTOM_BAND_Y, CARD_RADIUS, CARD_WIDTH, CARD_X, CELL_HEIGHT, CELL_WIDTH,
    HEADER_HEIGHT, HEADER_INSET, HEADER_Y, HINT_INSET, LINE_PITCH, PANEL_COLUMNS, PANEL_PAD_X,
    PANEL_PAD_Y, READING_HEIGHT, READING_WIDTH, READING_X, READING_Y, ROW_COLUMNS, ROW_RADIUS,
    ROW_TEXT_INSET, ROW_WIDTH, ROW_X, SCREEN, SCROLL_HEIGHT, SCROLL_THUMB_MIN, SCROLL_WIDTH,
    SCROLL_X, SCROLL_Y, STATUS_DOT, STATUS_GAP, TEXT_FOOTER_Y, TEXT_PANEL_HEIGHT, TEXT_PANEL_Y,
    TEXT_WINDOW_LINES, TOP_BAND_Y,
};
use crate::ui::theme::{
    AMBER, BG, BORDER, CORAL, HINT, INK, MINT, MUTED, ORANGE, SURFACE, TEXT, TRACK,
};

/// Anything these widgets can draw on.
pub trait Canvas: DrawTarget<Color = Rgb565> {}

impl<Target: DrawTarget<Color = Rgb565>> Canvas for Target {}

/// How heavy text is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    /// The font as it is.
    Regular,
    /// Drawn twice, a pixel apart.
    Bold,
}

/// How text is drawn: its colour, the colour it sits on (`None` draws only the strokes) and weight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ink {
    /// The text's colour.
    pub color: Rgb565,
    /// What is behind the text.
    pub background: Option<Rgb565>,
    /// Regular or bold.
    pub weight: Weight,
}

/// A short run-time text ("3 of 12"); a text that does not fit is refused whole.
#[derive(Debug, Clone, Copy)]
pub struct ShortText<const BYTES: usize> {
    bytes: [u8; BYTES],
    length: usize,
}

/// A machine status shown at the header's right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status<'text> {
    /// A mint dot and "ready".
    Ready,
    /// A mint dot and "unlocked".
    Unlocked,
    /// An amber dot and "typing".
    Typing,
    /// An amber dot and "locked".
    Locked,
    /// A coral dot and "demo".
    Demo,
    /// A mint tick and "all sent", or "2/3 sent" while only some are.
    Sent {
        /// Parts sent.
        done: u8,
        /// Parts in all.
        total: u8,
    },
    /// Plain muted text ("3 of 12"), no dot.
    Note(&'text str),
}

/// The header: where you are, as a path, and optionally a status.
#[derive(Debug, Clone, Copy)]
pub struct Header<'text> {
    /// The path. Every segment but the last is followed by `/`; the last is bold (and may be
    /// empty, as in a list's `logins/`).
    pub path: &'text [&'text str],
    /// Shown at the right.
    pub status: Option<Status<'text>>,
    /// How a last segment too long for its room is shown.
    pub marquee: Marquee,
}

/// How a text too long for its room is shown: cut with a `~`, or scrolling (for the text in
/// focus), after a pause, a character a step, pausing again at the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Marquee {
    /// Cut, ending in `~`.
    Still,
    /// Scrolled as far as this many steps of [`MARQUEE_STEP_MICROS`] since it came into focus
    /// take it.
    Step(usize),
}

/// The words beside the four buttons; `None` hides one (the button does nothing there).
#[derive(Debug, Clone, Copy, Default)]
pub struct HintBands<'text> {
    /// Top left (the A button).
    pub top_left: Option<&'text str>,
    /// Bottom left (B).
    pub bottom_left: Option<&'text str>,
    /// Top right (X).
    pub top_right: Option<&'text str>,
    /// Bottom right (Y).
    pub bottom_right: Option<&'text str>,
}

/// How a list row looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowState {
    /// An item.
    Normal,
    /// The selected item: amber.
    Selected,
    /// A note in the list's place ("no logins").
    Muted,
}

/// One line of a list.
#[derive(Debug, Clone, Copy)]
pub struct ListRow<'text> {
    /// What it says, in [`ROW_COLUMNS`].
    pub text: &'text str,
    /// How it looks.
    pub state: RowState,
    /// How a name too long for the row is shown.
    pub marquee: Marquee,
}

/// The thin bar at a list's right edge, drawn only when the list is longer than the screen.
#[derive(Debug, Clone, Copy)]
pub struct ListScrollBar {
    /// Items in the list.
    pub total: usize,
    /// The first item on screen.
    pub first_visible: usize,
    /// Items on screen.
    pub visible: usize,
}

/// How far through a text the screen has reached: a pill at the bottom.
#[derive(Debug, Clone, Copy)]
pub struct ReadingProgress {
    /// Lines (or pixels) seen so far, counting the screen's own.
    pub viewed: usize,
    /// Lines (or pixels) in all.
    pub total: usize,
}

/// A text item's window: a few lines, and a footer under the panel.
#[derive(Debug, Clone, Copy)]
pub struct TextPanel<'text> {
    /// The lines in view, each already wrapped to [`PANEL_COLUMNS`] (longer is cut with `~`).
    pub lines: &'text [&'text str],
    /// Under the panel, muted: "241 chars, about 1 s".
    pub footer: &'text str,
}

/// `text` cut to fit some columns: the start, and whether a `~` stands for the rest.
#[derive(Debug, Clone, Copy)]
pub struct Fitted<'text> {
    head: &'text str,
    cut: bool,
}

/// What stands before a status's words.
#[derive(Debug, Clone, Copy)]
enum Mark {
    Dot(Rgb565),
    Tick,
    None,
}

/// Which edge a hint label sits against.
#[derive(Debug, Clone, Copy)]
enum Side {
    Left,
    Right,
}

/// Longest hint label: each side gets about half the screen.
const LABEL_COLUMNS: usize = 11;
/// Longest parent segment in a header's path.
const PARENT_COLUMNS: usize = 8;
/// How often a scrolling text moves on a character.
pub const MARQUEE_STEP_MICROS: u64 = 250_000;
/// Steps a scrolling text rests at each end: two seconds.
const MARQUEE_PAUSE_STEPS: usize = 8;

impl Ink {
    /// Regular text on `background`.
    pub const fn on(color: Rgb565, background: Rgb565) -> Self {
        Self {
            color,
            background: Some(background),
            weight: Weight::Regular,
        }
    }

    /// The same, bold.
    pub const fn bold(self) -> Self {
        Self {
            weight: Weight::Bold,
            ..self
        }
    }

    /// Only the strokes, over whatever is there.
    pub const fn transparent(self) -> Self {
        Self {
            background: None,
            ..self
        }
    }
}

impl<const BYTES: usize> ShortText<BYTES> {
    /// An empty text.
    pub const fn new() -> Self {
        Self {
            bytes: [0; BYTES],
            length: 0,
        }
    }

    /// What was written.
    pub fn as_str(&self) -> &str {
        let used = self.bytes.get(..self.length).unwrap_or_default();
        core::str::from_utf8(used).unwrap_or_default()
    }
}

impl<const BYTES: usize> Default for ShortText<BYTES> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const BYTES: usize> fmt::Write for ShortText<BYTES> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.length.checked_add(text.len()).ok_or(fmt::Error)?;
        self.bytes
            .get_mut(self.length..end)
            .ok_or(fmt::Error)?
            .copy_from_slice(text.as_bytes());
        self.length = end;
        Ok(())
    }
}

impl Status<'_> {
    /// The words; "2/3 sent" is written into `buffer`.
    fn words<'text>(&'text self, buffer: &'text mut ShortText<12>) -> &'text str {
        match self {
            Self::Ready => "ready",
            Self::Unlocked => "unlocked",
            Self::Typing => "typing",
            Self::Locked => "locked",
            Self::Demo => "demo",
            Self::Sent { done, total } if done >= total => "all sent",
            Self::Sent { done, total } => {
                let _ = fmt::Write::write_fmt(buffer, format_args!("{done}/{total} sent"));
                buffer.as_str()
            }
            Self::Note(text) => text,
        }
    }

    const fn mark(&self) -> Mark {
        match self {
            Self::Ready | Self::Unlocked => Mark::Dot(MINT),
            Self::Typing | Self::Locked => Mark::Dot(AMBER),
            Self::Demo => Mark::Dot(CORAL),
            Self::Sent { .. } => Mark::Tick,
            Self::Note(_) => Mark::None,
        }
    }
}

impl Mark {
    /// Pixels across, including the gap to the words.
    const fn width(self) -> i32 {
        match self {
            Self::Dot(_) => STATUS_GAP + 8,
            Self::Tick => STATUS_GAP + 10,
            Self::None => 0,
        }
    }
}

impl Header<'_> {
    /// Paints the header, the dashed line under it too.
    ///
    /// # Errors
    /// Whatever `target` reports.
    pub fn draw<Target: Canvas>(&self, target: &mut Target) -> Result<(), Target::Error> {
        self.draw_status(target)?;
        self.draw_path(self.path_columns(), target)?;
        let line = HEADER_Y.saturating_add(HEADER_HEIGHT).saturating_sub(1);
        draw_dashes(target, line)
    }

    /// Characters the last segment of the path has room for, beside the status.
    pub fn last_columns(&self) -> usize {
        let parents = self
            .path
            .split_last()
            .map_or(&[][..], |(_, parents)| parents);
        let mut left = self.path_columns();
        for parent in parents {
            let taken = fitted(parent, left.min(PARENT_COLUMNS)).columns();
            left = left.saturating_sub(taken.saturating_add(1));
        }
        left
    }

    /// Characters the whole path has room for, beside the status.
    fn path_columns(&self) -> usize {
        let room = SCREEN
            .saturating_sub(HEADER_INSET.saturating_mul(2))
            .saturating_sub(self.status_width())
            .saturating_sub(CELL_WIDTH);
        usize::try_from(room.checked_div(CELL_WIDTH).unwrap_or(0)).unwrap_or(0)
    }

    /// Pixels the status takes, its mark included.
    fn status_width(&self) -> i32 {
        self.status.map_or(0, |status| {
            let mut buffer = ShortText::new();
            text_width(status.words(&mut buffer)).saturating_add(status.mark().width())
        })
    }

    /// Paints the status at the right.
    fn draw_status<Target: Canvas>(&self, target: &mut Target) -> Result<(), Target::Error> {
        let Some(status) = self.status else {
            return Ok(());
        };
        let mut buffer = ShortText::new();
        let words = status.words(&mut buffer);
        let mark = status.mark();
        let words_width = text_width(words);
        let words_x = SCREEN
            .saturating_sub(HEADER_INSET)
            .saturating_sub(words_width);
        let color = match mark {
            Mark::None => MUTED,
            Mark::Dot(_) | Mark::Tick => TEXT,
        };
        let top = text_top(HEADER_Y, HEADER_HEIGHT);
        draw_text(target, words, Point::new(words_x, top), Ink::on(color, BG))?;
        draw_mark(target, mark, words_x.saturating_sub(mark.width()))
    }

    /// Paints the path in at most `columns` characters: parents, each followed by `/`, then the
    /// last segment in bold.
    fn draw_path<Target: Canvas>(
        &self,
        columns: usize,
        target: &mut Target,
    ) -> Result<(), Target::Error> {
        let top = text_top(HEADER_Y, HEADER_HEIGHT);
        let ink = Ink::on(HINT, BG);
        let mut column = HEADER_INSET;
        let mut left = columns;
        let (last, parents) = self.path.split_last().unwrap_or((&"", &[]));
        for parent in parents {
            let shown = fitted(parent, left.min(PARENT_COLUMNS));
            column = draw_fitted(target, &shown, Point::new(column, top), ink)?;
            column = draw_text(target, "/", Point::new(column, top), ink)?;
            left = left.saturating_sub(shown.columns().saturating_add(1));
        }
        let shown = shown(last, left, self.marquee);
        draw_fitted(
            target,
            &shown,
            Point::new(column, top),
            Ink::on(TEXT, BG).bold(),
        )?;
        Ok(())
    }
}

impl HintBands<'_> {
    /// Paints both bands' labels: A and B at the left, X and Y at the right.
    ///
    /// # Errors
    /// Whatever `target` reports.
    pub fn draw<Target: Canvas>(&self, target: &mut Target) -> Result<(), Target::Error> {
        draw_label(target, self.top_left, TOP_BAND_Y, Side::Left)?;
        draw_label(target, self.top_right, TOP_BAND_Y, Side::Right)?;
        draw_label(target, self.bottom_left, BOTTOM_BAND_Y, Side::Left)?;
        draw_label(target, self.bottom_right, BOTTOM_BAND_Y, Side::Right)
    }
}

impl ListRow<'_> {
    /// Paints the row with its top edge at `top`.
    ///
    /// # Errors
    /// Whatever `target` reports.
    pub fn draw<Target: Canvas>(&self, target: &mut Target, top: i32) -> Result<(), Target::Error> {
        let (color, background) = match self.state {
            RowState::Normal => (TEXT, BG),
            RowState::Selected => (INK, AMBER),
            RowState::Muted => (MUTED, BG),
        };
        if self.state == RowState::Selected {
            let size = Size::new(
                u32::try_from(ROW_WIDTH).unwrap_or(0),
                u32::try_from(LINE_PITCH).unwrap_or(0),
            );
            rounded(Rectangle::new(Point::new(ROW_X, top), size), ROW_RADIUS)
                .into_styled(PrimitiveStyle::with_fill(AMBER))
                .draw(target)?;
        }
        let left = ROW_X.saturating_add(ROW_TEXT_INSET);
        let at = Point::new(left, text_top(top, LINE_PITCH));
        let shown = shown(self.text, ROW_COLUMNS, self.marquee);
        draw_fitted(target, &shown, at, Ink::on(color, background))?;
        Ok(())
    }
}

impl ListScrollBar {
    /// Paints the bar; nothing if everything is on screen.
    ///
    /// # Errors
    /// Whatever `target` reports.
    pub fn draw<Target: Canvas>(&self, target: &mut Target) -> Result<(), Target::Error> {
        if self.total <= self.visible {
            return Ok(());
        }
        let width = SCROLL_WIDTH;
        let track = Rectangle::new(
            Point::new(SCROLL_X, SCROLL_Y),
            Size::new(width, u32::try_from(SCROLL_HEIGHT).unwrap_or(0)),
        );
        target.fill_solid(&track, TRACK)?;
        let height = proportion(self.visible, self.total, SCROLL_HEIGHT).max(SCROLL_THUMB_MIN);
        let furthest = self.total.saturating_sub(self.visible);
        let travel = SCROLL_HEIGHT.saturating_sub(height);
        let offset = proportion(self.first_visible.min(furthest), furthest, travel);
        let thumb = Rectangle::new(
            Point::new(SCROLL_X, SCROLL_Y.saturating_add(offset)),
            Size::new(width, u32::try_from(height).unwrap_or(0)),
        );
        target.fill_solid(&thumb, MUTED)
    }
}

impl ReadingProgress {
    /// Paints the pill: a track with orange filling as far as the reader has got.
    ///
    /// # Errors
    /// Whatever `target` reports.
    pub fn draw<Target: Canvas>(&self, target: &mut Target) -> Result<(), Target::Error> {
        let size = Size::new(u32::try_from(READING_WIDTH).unwrap_or(0), READING_HEIGHT);
        let track = Rectangle::new(Point::new(READING_X, READING_Y), size);
        let radius = READING_HEIGHT.checked_div(2).unwrap_or(0);
        rounded(track, radius)
            .into_styled(PrimitiveStyle::with_fill(TRACK))
            .draw(target)?;
        let viewed = self.viewed.min(self.total);
        let filled = u32::try_from(proportion(viewed, self.total, READING_WIDTH)).unwrap_or(0);
        if filled == 0 {
            return Ok(());
        }
        let fill = Rectangle::new(track.top_left, Size::new(filled, READING_HEIGHT));
        rounded(fill, radius)
            .into_styled(PrimitiveStyle::with_fill(ORANGE))
            .draw(target)
    }
}

impl TextPanel<'_> {
    /// Paints the panel, its lines and the footer.
    ///
    /// # Errors
    /// Whatever `target` reports.
    pub fn draw<Target: Canvas>(&self, target: &mut Target) -> Result<(), Target::Error> {
        let area = Rectangle::new(
            Point::new(CARD_X, TEXT_PANEL_Y),
            Size::new(CARD_WIDTH, TEXT_PANEL_HEIGHT),
        );
        rounded(area, CARD_RADIUS)
            .into_styled(outlined(SURFACE, BORDER))
            .draw(target)?;
        let left = CARD_X.saturating_add(PANEL_PAD_X);
        let first = TEXT_PANEL_Y.saturating_add(PANEL_PAD_Y);
        let lines = self.lines.iter().take(TEXT_WINDOW_LINES);
        for (index, line) in lines.enumerate() {
            let step = i32::try_from(index).unwrap_or(0).saturating_mul(LINE_PITCH);
            let at = Point::new(left, text_top(first.saturating_add(step), LINE_PITCH));
            let shown = fitted(line, PANEL_COLUMNS);
            draw_fitted(target, &shown, at, Ink::on(TEXT, SURFACE))?;
        }
        let footer = fitted(self.footer, ROW_COLUMNS);
        let at = Point::new(left, TEXT_FOOTER_Y);
        draw_fitted(target, &footer, at, Ink::on(MUTED, BG))?;
        Ok(())
    }
}

impl Fitted<'_> {
    /// Characters it will take, the `~` included.
    pub fn columns(&self) -> usize {
        self.head
            .chars()
            .count()
            .saturating_add(usize::from(self.cut))
    }

    /// Pixels across.
    pub fn width(&self) -> i32 {
        i32::try_from(self.columns())
            .unwrap_or(i32::MAX)
            .saturating_mul(CELL_WIDTH)
    }
}

/// Cuts `text` to `columns` characters. A longer text keeps `columns - 1` and a `~` takes the last
/// place; a width of zero shows nothing.
pub fn fitted(text: &str, columns: usize) -> Fitted<'_> {
    if text.chars().nth(columns).is_none() {
        return Fitted {
            head: text,
            cut: false,
        };
    }
    let keep = columns.saturating_sub(1);
    let end = text
        .char_indices()
        .nth(keep)
        .map_or(text.len(), |(end, _)| end);
    Fitted {
        head: text.get(..end).unwrap_or_default(),
        cut: columns > 0,
    }
}

/// `text` in `columns` characters as `marquee` says: cut with a `~`, or the window a scrolling text
/// has reached (no `~`: the rest comes into view).
pub fn shown(text: &str, columns: usize, marquee: Marquee) -> Fitted<'_> {
    let overflow = text.chars().count().saturating_sub(columns);
    match marquee {
        Marquee::Step(step) if overflow > 0 => {
            window(text, marquee_offset(overflow, step), columns)
        }
        Marquee::Step(_) | Marquee::Still => fitted(text, columns),
    }
}

/// How many characters a text `overflow` characters too long has scrolled after `step` steps: it
/// rests at the start, moves a character a step to the end, rests there, and starts again.
pub fn marquee_offset(overflow: usize, step: usize) -> usize {
    // At rest for the first steps, then one character a step; once at the end, at rest for as
    // long again before the next round.
    let resting = MARQUEE_PAUSE_STEPS.saturating_sub(1);
    let cycle = overflow
        .saturating_add(resting.saturating_mul(2))
        .saturating_add(1);
    step.checked_rem(cycle)
        .unwrap_or(0)
        .saturating_sub(resting)
        .min(overflow)
}

/// `columns` characters of `text` from character `skip` on.
fn window(text: &str, skip: usize, columns: usize) -> Fitted<'_> {
    let byte_at = |characters: usize| {
        text.char_indices()
            .nth(characters)
            .map_or(text.len(), |(byte, _)| byte)
    };
    let start = byte_at(skip);
    let end = byte_at(skip.saturating_add(columns));
    Fitted {
        head: text.get(start..end).unwrap_or_default(),
        cut: false,
    }
}

/// Pixels `text` takes across.
pub fn text_width(text: &str) -> i32 {
    let characters = i32::try_from(text.chars().count()).unwrap_or(i32::MAX);
    characters.saturating_mul(CELL_WIDTH)
}

/// The top of a line of text centred in a band of `height` starting at `top`.
pub fn text_top(top: i32, height: i32) -> i32 {
    let spare = height.saturating_sub(CELL_HEIGHT);
    top.saturating_add(spare.checked_div(2).unwrap_or(0))
}

/// Draws `text` with its top left at `top_left`; returns where the next character would go.
///
/// # Errors
/// Whatever `target` reports.
pub fn draw_text<Target: Canvas>(
    target: &mut Target,
    text: &str,
    top_left: Point,
    ink: Ink,
) -> Result<i32, Target::Error> {
    let mut style = MonoTextStyleBuilder::new()
        .font(&FONT_10X20)
        .text_color(ink.color);
    if let Some(background) = ink.background {
        style = style.background_color(background);
    }
    Text::with_baseline(text, top_left, style.build(), Baseline::Top).draw(target)?;
    if ink.weight == Weight::Bold {
        let overlay = MonoTextStyleBuilder::new()
            .font(&FONT_10X20)
            .text_color(ink.color)
            .build();
        let shifted = Point::new(top_left.x.saturating_add(1), top_left.y);
        Text::with_baseline(text, shifted, overlay, Baseline::Top).draw(target)?;
    }
    Ok(top_left.x.saturating_add(text_width(text)))
}

/// Draws a [`Fitted`] text; returns where the next character would go.
///
/// # Errors
/// Whatever `target` reports.
pub fn draw_fitted<Target: Canvas>(
    target: &mut Target,
    shown: &Fitted<'_>,
    top_left: Point,
    ink: Ink,
) -> Result<i32, Target::Error> {
    let next = draw_text(target, shown.head, top_left, ink)?;
    if shown.cut {
        return draw_text(target, "~", Point::new(next, top_left.y), ink);
    }
    Ok(next)
}

/// `point` moved by (`dx`, `dy`).
pub const fn shifted(point: Point, dx: i32, dy: i32) -> Point {
    Point::new(point.x.saturating_add(dx), point.y.saturating_add(dy))
}

/// A rounded rectangle with equal corners.
pub fn rounded(area: Rectangle, radius: u32) -> RoundedRectangle {
    RoundedRectangle::with_equal_corners(area, Size::new(radius, radius))
}

/// A fill with a one-pixel border drawn inside the shape.
pub fn outlined(fill: Rgb565, border: Rgb565) -> PrimitiveStyle<Rgb565> {
    PrimitiveStyleBuilder::new()
        .fill_color(fill)
        .stroke_color(border)
        .stroke_width(1)
        .stroke_alignment(StrokeAlignment::Inside)
        .build()
}

/// `span × part / whole`, or 0 when `whole` is 0.
pub fn proportion(part: usize, whole: usize, span: i32) -> i32 {
    let scaled = u64::try_from(part)
        .ok()
        .zip(u64::try_from(span).ok())
        .and_then(|(part, span)| part.checked_mul(span))
        .and_then(|product| product.checked_div(u64::try_from(whole).ok()?));
    scaled
        .and_then(|value| i32::try_from(value).ok())
        .unwrap_or(0)
}

/// A one-pixel dashed line across the screen at row `line` in the border colour: three pixels on,
/// three off.
///
/// # Errors
/// Whatever `target` reports.
pub fn draw_dashes<Target: Canvas>(target: &mut Target, line: i32) -> Result<(), Target::Error> {
    let dashes = (0..SCREEN).filter(|column| column.rem_euclid(6) < 3);
    target.draw_iter(dashes.map(|column| Pixel(Point::new(column, line), BORDER)))
}

/// A tick about 10 px wide centred on `centre`.
///
/// # Errors
/// Whatever `target` reports.
pub fn draw_tick<Target: Canvas>(
    target: &mut Target,
    centre: Point,
    color: Rgb565,
    thickness: u32,
) -> Result<(), Target::Error> {
    let style = PrimitiveStyle::with_stroke(color, thickness);
    let start = shifted(centre, -5, 0);
    let elbow = shifted(centre, -2, 3);
    let end = shifted(centre, 5, -4);
    Line::new(start, elbow).into_styled(style).draw(target)?;
    Line::new(elbow, end).into_styled(style).draw(target)
}

/// One hint label in a band.
fn draw_label<Target: Canvas>(
    target: &mut Target,
    label: Option<&str>,
    band_y: i32,
    side: Side,
) -> Result<(), Target::Error> {
    let Some(label) = label else {
        return Ok(());
    };
    let shown = fitted(label, LABEL_COLUMNS);
    let left = match side {
        Side::Left => HINT_INSET,
        Side::Right => SCREEN
            .saturating_sub(HINT_INSET)
            .saturating_sub(shown.width()),
    };
    let at = Point::new(left, text_top(band_y, BAND_HEIGHT));
    draw_fitted(target, &shown, at, Ink::on(HINT, BG))?;
    Ok(())
}

/// The dot or tick standing before a status's words, `left` being its left edge.
fn draw_mark<Target: Canvas>(
    target: &mut Target,
    mark: Mark,
    left: i32,
) -> Result<(), Target::Error> {
    let middle = HEADER_Y.saturating_add(HEADER_HEIGHT.checked_div(2).unwrap_or(0));
    match mark {
        Mark::None => Ok(()),
        Mark::Dot(color) => {
            let top_left = Point::new(left, middle.saturating_sub(4));
            Circle::new(top_left, STATUS_DOT)
                .into_styled(PrimitiveStyle::with_fill(color))
                .draw(target)
        }
        Mark::Tick => {
            let centre = Point::new(left.saturating_add(5), middle);
            draw_tick(target, centre, MINT, 2)
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::test_frame::{Frame, UNTOUCHED};

    fn fitted_text(text: &str, columns: usize) -> std::string::String {
        let shown = fitted(text, columns);
        let tilde = if shown.cut { "~" } else { "" };
        std::format!("{}{tilde}", shown.head)
    }

    #[test]
    fn text_that_fits_is_kept_and_longer_text_ends_in_a_tilde() {
        assert_eq!(fitted_text("hello", 5), "hello");
        assert_eq!(fitted_text("hello!", 5), "hell~");
        assert_eq!(fitted_text("héllo wörld", 6), "héllo~");
        assert_eq!(fitted_text("anything", 0), "");
        assert_eq!(fitted_text("", 0), "");
        assert_eq!(fitted("hello!", 5).columns(), 5);
        assert_eq!(fitted("hello!", 5).width(), 50);
    }

    #[test]
    fn short_text_is_refused_whole_when_it_does_not_fit() {
        let mut text = ShortText::<8>::new();
        assert!(fmt::Write::write_str(&mut text, "12345").is_ok());
        assert!(fmt::Write::write_str(&mut text, "6789").is_err());
        assert_eq!(text.as_str(), "12345");
        assert!(fmt::Write::write_str(&mut text, "678").is_ok());
        assert_eq!(text.as_str(), "12345678");
    }

    #[test]
    fn status_words_count_what_was_sent() {
        let mut buffer = ShortText::new();
        assert_eq!(
            Status::Sent { done: 1, total: 3 }.words(&mut buffer),
            "1/3 sent"
        );
        let mut buffer = ShortText::new();
        assert_eq!(
            Status::Sent { done: 3, total: 3 }.words(&mut buffer),
            "all sent"
        );
        let mut buffer = ShortText::new();
        assert_eq!(Status::Note("3 of 12").words(&mut buffer), "3 of 12");
    }

    #[test]
    fn a_scrolling_text_rests_moves_rests_and_starts_again() {
        let offsets: std::vec::Vec<usize> = (0..24).map(|step| marquee_offset(3, step)).collect();
        assert_eq!(
            offsets,
            [
                0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 3, 3, 3, 3, 3, 3, 3, 0, 0, 0, 0, 0, 0
            ]
        );
        assert_eq!(marquee_offset(0, 9), 0);
    }

    #[test]
    fn a_scrolling_text_shows_a_window_without_a_tilde() {
        let text =
            |shown: Fitted<'_>| std::format!("{}{}", shown.head, if shown.cut { "~" } else { "" });
        assert_eq!(text(shown("abcdefgh", 5, Marquee::Still)), "abcd~");
        assert_eq!(text(shown("abcdefgh", 5, Marquee::Step(0))), "abcde");
        assert_eq!(text(shown("abcdefgh", 5, Marquee::Step(9))), "cdefg");
        assert_eq!(text(shown("abcdefgh", 5, Marquee::Step(15))), "defgh");
        assert_eq!(text(shown("short", 5, Marquee::Step(15))), "short");
        assert_eq!(text(shown("héllo wörld", 5, Marquee::Step(13))), "wörld");
    }

    #[test]
    fn the_header_knows_the_room_left_for_its_last_segment() {
        let header = Header {
            path: &["logins", "Mail"],
            status: Some(Status::Ready),
            marquee: Marquee::Still,
        };
        // 22 columns less "ready" and its dot (64 px) and a gap: 15; less "logins/": 8.
        assert_eq!(header.last_columns(), 8);
    }

    #[test]
    fn proportion_scales_and_never_divides_by_zero() {
        assert_eq!(proportion(1, 4, 112), 28);
        assert_eq!(proportion(4, 4, 112), 112);
        assert_eq!(proportion(5, 0, 112), 0);
        assert_eq!(proportion(5, 10, -3), 0);
    }

    #[test]
    fn hint_labels_stay_in_their_bands_and_a_hidden_one_draws_nothing() {
        let mut frame = Frame::new();
        let hints = HintBands {
            top_left: Some("up"),
            bottom_left: None,
            top_right: Some("open"),
            bottom_right: Some("back"),
        };
        hints.draw(&mut frame).unwrap();
        assert!(frame.has_in(HINT, (0, 0, 120, 26)), "top left");
        assert!(frame.has_in(HINT, (120, 0, 240, 26)), "top right");
        assert!(
            !frame.has_in(HINT, (0, 214, 120, 240)),
            "bottom left is hidden"
        );
        assert!(frame.has_in(HINT, (120, 214, 240, 240)), "bottom right");
        assert!(!frame.touched_between(26, 214), "nothing in between");
    }

    #[test]
    fn the_header_has_a_dashed_line_a_bold_path_and_a_status() {
        let mut frame = Frame::new();
        let header = Header {
            path: &["logins", "Mail"],
            status: Some(Status::Demo),
            marquee: Marquee::Still,
        };
        header.draw(&mut frame).unwrap();
        assert_eq!(frame.at(0, 47), BORDER);
        assert_eq!(frame.at(3, 47), UNTOUCHED);
        assert!(
            frame.has_in(HINT, (8, 26, 68, 47)),
            "the parent in the hint colour"
        );
        assert!(frame.has_in(TEXT, (68, 26, 120, 47)), "the last segment");
        assert!(frame.has_in(CORAL, (170, 30, 190, 44)), "the demo dot");
        assert!(frame.has_in(TEXT, (190, 26, 232, 47)), "the status words");
    }

    #[test]
    fn a_long_path_gives_way_to_the_status() {
        let mut frame = Frame::new();
        let header = Header {
            path: &["logins", "A very long name indeed"],
            status: Some(Status::Sent { done: 3, total: 3 }),
            marquee: Marquee::Still,
        };
        header.draw(&mut frame).unwrap();
        let tick_left = 232 - 80 - STATUS_GAP - 10;
        assert!(frame.has_in(MINT, (tick_left, 26, tick_left + 12, 47)));
        assert!(
            !frame.has_in(TEXT, (tick_left - 10, 26, tick_left, 47)),
            "kept clear of the tick"
        );
    }

    #[test]
    fn a_selected_row_is_a_rounded_amber_band_and_others_are_bare() {
        let mut frame = Frame::new();
        let selected = ListRow {
            text: "Mail",
            state: RowState::Selected,
            marquee: Marquee::Still,
        };
        selected.draw(&mut frame, 54).unwrap();
        assert_eq!(frame.at(150, 64), AMBER);
        assert_eq!(frame.at(6, 54), UNTOUCHED, "the corner is rounded off");
        assert_eq!(frame.at(150, 77), UNTOUCHED, "the band is one line high");
        assert!(frame.has_in(INK, (14, 54, 60, 76)), "ink on amber");
        let mut frame = Frame::new();
        let plain = ListRow {
            text: "Mail",
            state: RowState::Normal,
            marquee: Marquee::Still,
        };
        plain.draw(&mut frame, 54).unwrap();
        assert_eq!(frame.count(AMBER), 0);
        assert!(frame.has_in(TEXT, (14, 54, 60, 76)));
    }

    #[test]
    fn a_long_row_is_cut_to_fit_beside_the_scroll_bar() {
        let mut frame = Frame::new();
        let row = ListRow {
            text: "A name far too long for one row of the list",
            state: RowState::Normal,
            marquee: Marquee::Still,
        };
        row.draw(&mut frame, 54).unwrap();
        assert!(!frame.has_in(TEXT, (14 + 210, 54, 240, 76)));
    }

    #[test]
    fn the_scroll_bar_shows_only_for_a_long_list_and_its_thumb_travels() {
        let mut frame = Frame::new();
        let short = ListScrollBar {
            total: 7,
            first_visible: 0,
            visible: 7,
        };
        short.draw(&mut frame).unwrap();
        assert!(!frame.touched_between(0, 240));
        let mut frame = Frame::new();
        let top = ListScrollBar {
            total: 20,
            first_visible: 0,
            visible: 7,
        };
        top.draw(&mut frame).unwrap();
        assert_eq!(frame.at(236, 60), MUTED);
        assert_eq!(frame.at(236, 205), TRACK);
        assert_eq!(
            frame.at(234, 100),
            UNTOUCHED,
            "three pixels wide, at the edge"
        );
        let mut frame = Frame::new();
        let end = ListScrollBar {
            first_visible: 13,
            ..top
        };
        end.draw(&mut frame).unwrap();
        assert_eq!(frame.at(236, 205), MUTED);
        assert_eq!(frame.at(236, 60), TRACK);
    }

    #[test]
    fn the_thumb_of_a_very_long_list_stays_visible() {
        let mut frame = Frame::new();
        let bar = ListScrollBar {
            total: 5000,
            first_visible: 0,
            visible: 7,
        };
        bar.draw(&mut frame).unwrap();
        assert_eq!(frame.at(236, 54 + 7), MUTED);
        assert_eq!(frame.at(236, 54 + 8), TRACK);
    }

    #[test]
    fn reading_progress_fills_as_far_as_the_reader_has_got() {
        let draw = |viewed, total| {
            let mut frame = Frame::new();
            ReadingProgress { viewed, total }.draw(&mut frame).unwrap();
            frame
        };
        let half = draw(50, 100);
        assert_eq!(half.at(64 + 30, 227), ORANGE);
        assert_eq!(half.at(64 + 90, 227), TRACK);
        let all = draw(500, 100);
        assert_eq!(all.at(64 + 110, 227), ORANGE);
        let none = draw(0, 100);
        assert_eq!(none.count(ORANGE), 0);
        assert_eq!(none.at(64 + 56, 227), TRACK);
    }

    #[test]
    fn the_text_panel_holds_lines_and_a_footer() {
        let mut frame = Frame::new();
        let panel = TextPanel {
            lines: &["Agenda", "", "1. Welcome"],
            footer: "412 chars, about 2 s",
        };
        panel.draw(&mut frame).unwrap();
        assert_eq!(frame.at(100, 50), BORDER);
        assert_eq!(frame.at(220, 190), SURFACE);
        assert!(frame.has_in(TEXT, (14, 56, 100, 78)), "first line");
        assert!(frame.has_in(TEXT, (14, 100, 120, 122)), "third line");
        assert!(frame.has_in(MUTED, (14, 196, 220, 216)), "footer");
    }

    #[test]
    fn bold_text_is_a_pixel_wider() {
        let width_of = |ink: Ink| {
            let mut frame = Frame::new();
            draw_text(&mut frame, "l", Point::new(0, 0), ink).unwrap();
            (0..20)
                .filter(|&column| (0..20).any(|line| frame.at(column, line) == TEXT))
                .count()
        };
        let regular = width_of(Ink::on(TEXT, BG));
        let bold = width_of(Ink::on(TEXT, BG).bold());
        assert_eq!(bold, regular + 1);
    }

    #[test]
    fn nothing_here_writes_a_pixel_twice_except_bold_and_overlap() {
        let mut frame = Frame::new();
        let row = ListRow {
            text: "Mail",
            state: RowState::Normal,
            marquee: Marquee::Still,
        };
        row.draw(&mut frame, 54).unwrap();
        assert_eq!(frame.most_writes(), 1);
    }
}
