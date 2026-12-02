//! The larger pieces of UI design B: the card (a badge beside two lines of text), the progress bar
//! along a typing card's foot, the notice panel and the lock screen's PIN entry.
//!
//! Like [`crate::ui::widgets`], each is a small struct of borrowed data that draws itself on any
//! RGB565 `embedded-graphics` target and keeps no state.

use embedded_graphics::Drawable;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::{Point, Size};
use embedded_graphics::primitives::{
    Circle, Line, Primitive, PrimitiveStyle, PrimitiveStyleBuilder, Rectangle,
};

use crate::ui::layout::{
    BADGE, CARD_BAR_BOTTOM, CARD_BAR_HEIGHT, CARD_BAR_RIGHT, CARD_COLUMNS, CARD_HEIGHT,
    CARD_ICON_TEXT_X, CARD_RADIUS, CARD_TEXT_X, CARD_WIDTH, CARD_X, ICON_BADGE, LINE_PITCH,
    NOTICE_HEIGHT, NOTICE_Y, PANEL_COLUMNS, PANEL_PAD_X, SCREEN,
};
use crate::ui::theme::{
    AMBER, BG, BORDER, CORAL, DIM, HINT, INK, INK_LABEL, MINT, MUTED, SURFACE, SURFACE_DONE, TEXT,
    TRACK,
};
use crate::ui::widgets::{
    Canvas, Ink, Marquee, ShortText, draw_fitted, draw_text, draw_tick, fitted, outlined,
    proportion, rounded, shifted, shown, text_width,
};

/// How a card looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardState {
    /// Waiting its turn.
    Normal,
    /// The selection: amber.
    Selected,
    /// Already sent: dimmed.
    Done,
}

/// The picture on a card's left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    /// A step's number, 1 to 9.
    Number(u8),
    /// A mint tick: done.
    Check,
    /// A bigger icon, as on the home cards.
    Icon(Icon),
}

/// The home cards' icons, drawn from shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// A key: logins.
    Key,
    /// Three lines: text items.
    Lines,
    /// A question mark: the guide.
    Help,
}

/// A card: a badge, a small label and a value (or, beside an icon, a title and a subtitle).
#[derive(Debug, Clone, Copy)]
pub struct Card<'text> {
    /// The picture on the left.
    pub badge: Badge,
    /// The small line: what the value is ("username"); beside an icon, the subtitle.
    pub label: &'text str,
    /// The main line ("hello@example.com"); beside an icon, the title. Cut to
    /// [`CARD_COLUMNS`] with a `~`.
    pub value: &'text str,
    /// How it looks.
    pub state: CardState,
    /// How a value too long for the card is shown.
    pub marquee: Marquee,
}

/// A 3 px bar along a card's foot showing how much of a part has been typed.
#[derive(Debug, Clone, Copy)]
pub struct CardProgress {
    /// Characters typed.
    pub typed: usize,
    /// Characters to type.
    pub total: usize,
}

/// A bordered panel with a title and a few lines, in the demo's warning colour.
#[derive(Debug, Clone, Copy)]
pub struct NoticePanel<'text> {
    /// Bold, coral.
    pub title: &'text str,
    /// Up to six lines, each at most [`PANEL_COLUMNS`] characters.
    pub lines: &'text [&'text str],
}

/// How a note under the PIN slots is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Quiet: instructions.
    Calm,
    /// Coral: something went wrong.
    Warning,
}

/// The lock screen's body: a prompt, a slot for each press of the PIN, how many are pressed, and
/// a note.
#[derive(Debug, Clone, Copy)]
pub struct PinEntry<'text> {
    /// The line above the slots, bold ("Enter your PIN").
    pub prompt: &'text str,
    /// Presses so far.
    pub filled: usize,
    /// Presses in a whole PIN; none draws no slots and no count.
    pub slots: usize,
    /// Under the count: centred lines.
    pub note: &'text [&'text str],
    /// The note's colour.
    pub tone: Tone,
}

/// The colours of a card in each state.
#[derive(Debug, Clone, Copy)]
struct Palette {
    fill: Rgb565,
    border: Rgb565,
    label: Rgb565,
    value: Rgb565,
    badge: Rgb565,
    badge_ink: Rgb565,
}

/// Space between a card's left edge and its badge.
const BADGE_INSET: i32 = 8;
/// A card's label line, from the card's top.
const LABEL_OFFSET: i32 = 3;
/// A card's value line, from the card's top.
const VALUE_OFFSET: i32 = 25;
/// Where the notice panel's title sits, from the panel's top.
const NOTICE_TITLE_OFFSET: i32 = 6;
/// Where the notice panel's lines start, from the panel's top.
const NOTICE_LINES_OFFSET: i32 = 30;
/// A PIN slot's side and the gap between slots.
const SLOT: i32 = 18;
const SLOT_GAP: i32 = 6;
const SLOT_RADIUS: u32 = 4;
/// Rows (cell tops) of the lock screen.
const PIN_PROMPT_TOP: i32 = 72;
const PIN_SLOTS_TOP: i32 = 107;
const PIN_COUNT_TOP: i32 = 135;
const PIN_NOTE_TOP: i32 = 166;
/// Most slots the row can hold.
const MOST_SLOTS: usize = 9;

impl CardState {
    const fn palette(self) -> Palette {
        match self {
            Self::Normal => Palette {
                fill: SURFACE,
                border: BORDER,
                label: MUTED,
                value: TEXT,
                badge: BORDER,
                badge_ink: TEXT,
            },
            Self::Selected => Palette {
                fill: AMBER,
                border: AMBER,
                label: INK_LABEL,
                value: INK,
                badge: INK,
                badge_ink: TEXT,
            },
            Self::Done => Palette {
                fill: SURFACE_DONE,
                border: BORDER,
                label: MUTED,
                value: MUTED,
                badge: MINT,
                badge_ink: INK,
            },
        }
    }
}

impl Card<'_> {
    /// Paints the card with its top edge at `top`.
    ///
    /// # Errors
    /// Whatever `target` reports.
    pub fn draw<Target: Canvas>(&self, target: &mut Target, top: i32) -> Result<(), Target::Error> {
        let palette = self.state.palette();
        let area = Rectangle::new(
            Point::new(CARD_X, top),
            Size::new(CARD_WIDTH, u32::try_from(CARD_HEIGHT).unwrap_or(0)),
        );
        rounded(area, CARD_RADIUS)
            .into_styled(outlined(palette.fill, palette.border))
            .draw(target)?;
        let middle = top.saturating_add(CARD_HEIGHT.checked_div(2).unwrap_or(0));
        self.draw_badge(target, middle, palette)?;
        self.draw_text(target, top, palette)
    }

    fn draw_badge<Target: Canvas>(
        &self,
        target: &mut Target,
        middle: i32,
        palette: Palette,
    ) -> Result<(), Target::Error> {
        let left = CARD_X.saturating_add(BADGE_INSET);
        match self.badge {
            Badge::Number(number) => {
                let centre = draw_disc(target, left, middle, BADGE, palette.badge)?;
                let mut digit = ShortText::<3>::new();
                let _ = core::fmt::Write::write_fmt(&mut digit, format_args!("{number}"));
                let half = text_width(digit.as_str()).checked_div(2).unwrap_or(0);
                let corner = shifted(centre, half.saturating_neg(), -10);
                let ink = Ink::on(palette.badge_ink, palette.badge).transparent();
                draw_text(target, digit.as_str(), corner, ink.bold())?;
                Ok(())
            }
            Badge::Check => {
                let centre = draw_disc(target, left, middle, BADGE, MINT)?;
                draw_tick(target, centre, INK, 2)
            }
            Badge::Icon(icon) => {
                let centre = draw_disc(target, left, middle, ICON_BADGE, palette.badge)?;
                icon.draw(target, centre, self.state)
            }
        }
    }

    fn draw_text<Target: Canvas>(
        &self,
        target: &mut Target,
        top: i32,
        palette: Palette,
    ) -> Result<(), Target::Error> {
        let (left, first_color, second_color) = match self.badge {
            Badge::Icon(_) => (CARD_ICON_TEXT_X, palette.value, palette.label),
            Badge::Number(_) | Badge::Check => (CARD_TEXT_X, palette.label, palette.value),
        };
        let columns = match self.badge {
            Badge::Icon(_) => CARD_COLUMNS.saturating_sub(1),
            Badge::Number(_) | Badge::Check => CARD_COLUMNS,
        };
        let value = shown(self.value, columns, self.marquee);
        let label = fitted(self.label, columns);
        let (first, second) = match self.badge {
            Badge::Icon(_) => (value, label),
            Badge::Number(_) | Badge::Check => (label, value),
        };
        let first_at = Point::new(left, top.saturating_add(LABEL_OFFSET));
        let second_at = Point::new(left, top.saturating_add(VALUE_OFFSET));
        draw_fitted(target, &first, first_at, Ink::on(first_color, palette.fill))?;
        draw_fitted(
            target,
            &second,
            second_at,
            Ink::on(second_color, palette.fill),
        )?;
        Ok(())
    }
}

impl Icon {
    fn draw<Target: Canvas>(
        self,
        target: &mut Target,
        centre: Point,
        state: CardState,
    ) -> Result<(), Target::Error> {
        let color = if state == CardState::Selected {
            AMBER
        } else {
            HINT
        };
        match self {
            Self::Key => draw_key(target, centre, color),
            Self::Lines => draw_lines(target, centre, color),
            Self::Help => draw_help(target, centre, color),
        }
    }
}

impl CardProgress {
    /// Paints the bar along the foot of the card whose top edge is at `top`.
    ///
    /// # Errors
    /// Whatever `target` reports.
    pub fn draw<Target: Canvas>(&self, target: &mut Target, top: i32) -> Result<(), Target::Error> {
        let right = CARD_X
            .saturating_add(i32::try_from(CARD_WIDTH).unwrap_or(0))
            .saturating_sub(CARD_BAR_RIGHT);
        let width = right.saturating_sub(CARD_TEXT_X);
        let bar_top = top
            .saturating_add(CARD_HEIGHT)
            .saturating_sub(CARD_BAR_BOTTOM)
            .saturating_sub(i32::try_from(CARD_BAR_HEIGHT).unwrap_or(0));
        let track = Rectangle::new(
            Point::new(CARD_TEXT_X, bar_top),
            Size::new(u32::try_from(width).unwrap_or(0), CARD_BAR_HEIGHT),
        );
        target.fill_solid(&track, INK_LABEL)?;
        let typed = self.typed.min(self.total);
        let filled = u32::try_from(proportion(typed, self.total, width)).unwrap_or(0);
        let fill = Rectangle::new(track.top_left, Size::new(filled, CARD_BAR_HEIGHT));
        target.fill_solid(&fill, INK)
    }
}

impl NoticePanel<'_> {
    /// Paints the panel.
    ///
    /// # Errors
    /// Whatever `target` reports.
    pub fn draw<Target: Canvas>(&self, target: &mut Target) -> Result<(), Target::Error> {
        let area = Rectangle::new(
            Point::new(CARD_X, NOTICE_Y),
            Size::new(CARD_WIDTH, NOTICE_HEIGHT),
        );
        rounded(area, CARD_RADIUS)
            .into_styled(outlined(SURFACE, CORAL))
            .draw(target)?;
        let left = CARD_X.saturating_add(PANEL_PAD_X);
        let title_at = Point::new(left, NOTICE_Y.saturating_add(NOTICE_TITLE_OFFSET));
        let title = fitted(self.title, PANEL_COLUMNS);
        draw_fitted(target, &title, title_at, Ink::on(CORAL, SURFACE).bold())?;
        for (index, line) in self.lines.iter().enumerate() {
            let step = i32::try_from(index).unwrap_or(0).saturating_mul(LINE_PITCH);
            let top = NOTICE_Y
                .saturating_add(NOTICE_LINES_OFFSET)
                .saturating_add(step);
            let shown = fitted(line, PANEL_COLUMNS);
            draw_fitted(
                target,
                &shown,
                Point::new(left, top),
                Ink::on(TEXT, SURFACE),
            )?;
        }
        Ok(())
    }
}

impl PinEntry<'_> {
    /// Paints the prompt, the slots, the count and the note.
    ///
    /// # Errors
    /// Whatever `target` reports.
    pub fn draw<Target: Canvas>(&self, target: &mut Target) -> Result<(), Target::Error> {
        draw_centred(
            target,
            self.prompt,
            PIN_PROMPT_TOP,
            Ink::on(TEXT, BG).bold(),
        )?;
        if self.slots > 0 {
            self.draw_slots(target)?;
            let mut count = ShortText::<16>::new();
            let _ = core::fmt::Write::write_fmt(
                &mut count,
                format_args!("{} of {}", self.filled, self.slots),
            );
            draw_centred(target, count.as_str(), PIN_COUNT_TOP, Ink::on(MUTED, BG))?;
        }
        let color = match self.tone {
            Tone::Calm => DIM,
            Tone::Warning => CORAL,
        };
        for (index, line) in self.note.iter().enumerate() {
            let step = i32::try_from(index).unwrap_or(0).saturating_mul(LINE_PITCH);
            let top = PIN_NOTE_TOP.saturating_add(step);
            draw_centred(target, line, top, Ink::on(color, BG))?;
        }
        Ok(())
    }

    fn draw_slots<Target: Canvas>(&self, target: &mut Target) -> Result<(), Target::Error> {
        let slots = self.slots.min(MOST_SLOTS);
        let count = i32::try_from(slots).unwrap_or(0);
        let width = count
            .saturating_mul(SLOT.saturating_add(SLOT_GAP))
            .saturating_sub(SLOT_GAP);
        let first = SCREEN.saturating_sub(width).checked_div(2).unwrap_or(0);
        let side = u32::try_from(SLOT).unwrap_or(0);
        for index in 0..slots {
            let step = i32::try_from(index)
                .unwrap_or(0)
                .saturating_mul(SLOT.saturating_add(SLOT_GAP));
            let corner = Point::new(first.saturating_add(step), PIN_SLOTS_TOP);
            let color = if index < self.filled { AMBER } else { TRACK };
            rounded(Rectangle::new(corner, Size::new(side, side)), SLOT_RADIUS)
                .into_styled(PrimitiveStyleBuilder::new().fill_color(color).build())
                .draw(target)?;
        }
        Ok(())
    }
}

/// Draws a line of text centred across the screen with its cell's top at `top`; a line wider than
/// the screen is cut.
///
/// # Errors
/// Whatever `target` reports.
pub fn draw_centred<Target: Canvas>(
    target: &mut Target,
    text: &str,
    top: i32,
    ink: Ink,
) -> Result<(), Target::Error> {
    let shown = fitted(text, usize::try_from(SCREEN / 10).unwrap_or(0));
    let left = SCREEN
        .saturating_sub(shown.width())
        .checked_div(2)
        .unwrap_or(0);
    draw_fitted(target, &shown, Point::new(left, top), ink)?;
    Ok(())
}

/// A filled circle of `diameter` with its left edge at `left` and centred on `middle`; returns the
/// centre.
fn draw_disc<Target: Canvas>(
    target: &mut Target,
    left: i32,
    middle: i32,
    diameter: u32,
    color: Rgb565,
) -> Result<Point, Target::Error> {
    let radius = i32::try_from(diameter)
        .unwrap_or(0)
        .checked_div(2)
        .unwrap_or(0);
    let corner = Point::new(left, middle.saturating_sub(radius));
    Circle::new(corner, diameter)
        .into_styled(PrimitiveStyle::with_fill(color))
        .draw(target)?;
    Ok(Point::new(left.saturating_add(radius), middle))
}

/// A ring with a shaft and a tooth.
fn draw_key<Target: Canvas>(
    target: &mut Target,
    centre: Point,
    color: Rgb565,
) -> Result<(), Target::Error> {
    let stroke = PrimitiveStyle::with_stroke(color, 2);
    Circle::new(shifted(centre, -9, -5), 10)
        .into_styled(stroke)
        .draw(target)?;
    Line::new(shifted(centre, 1, 0), shifted(centre, 9, 0))
        .into_styled(stroke)
        .draw(target)?;
    Line::new(shifted(centre, 6, 0), shifted(centre, 6, 4))
        .into_styled(stroke)
        .draw(target)
}

/// Three bars, the last shorter.
fn draw_lines<Target: Canvas>(
    target: &mut Target,
    centre: Point,
    color: Rgb565,
) -> Result<(), Target::Error> {
    for (row, width) in [(-6, 14), (-1, 14), (4, 9)] {
        Rectangle::new(shifted(centre, -7, row), Size::new(width, 2))
            .into_styled(PrimitiveStyle::with_fill(color))
            .draw(target)?;
    }
    Ok(())
}

/// A ring around a question mark.
fn draw_help<Target: Canvas>(
    target: &mut Target,
    centre: Point,
    color: Rgb565,
) -> Result<(), Target::Error> {
    Circle::new(shifted(centre, -10, -10), 20)
        .into_styled(PrimitiveStyle::with_stroke(color, 2))
        .draw(target)?;
    let ink = Ink::on(color, BG).transparent().bold();
    draw_text(target, "?", shifted(centre, -5, -10), ink)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_frame::{Frame, UNTOUCHED};

    const TOP: i32 = 48;

    fn drawn(card: &Card<'_>) -> Frame {
        let mut frame = Frame::new();
        card.draw(&mut frame, TOP).unwrap();
        frame
    }

    fn login_card(state: CardState, badge: Badge) -> Card<'static> {
        Card {
            badge,
            label: "username",
            value: "hello@example.com",
            state,
            marquee: Marquee::Still,
        }
    }

    #[test]
    fn a_selected_card_is_amber_with_a_dark_badge() {
        let frame = drawn(&login_card(CardState::Selected, Badge::Number(1)));
        assert_eq!(frame.at(225, 92), AMBER);
        assert_eq!(frame.at(150, 48), AMBER, "the border is amber too");
        assert_eq!(frame.at(17, 74), INK, "the badge");
        assert_eq!(frame.at(6, 48), UNTOUCHED, "rounded corner");
        assert!(frame.has_in(INK_LABEL, (38, 48, 120, 70)), "the label");
        assert!(frame.has_in(TEXT, (20, 64, 30, 84)), "the number");
    }

    #[test]
    fn a_waiting_card_is_a_bordered_surface() {
        let frame = drawn(&login_card(CardState::Normal, Badge::Number(2)));
        assert_eq!(frame.at(225, 92), SURFACE);
        assert_eq!(frame.at(150, 48), BORDER);
        assert!(frame.has_in(MUTED, (38, 48, 120, 70)), "the label");
        assert!(frame.has_in(TEXT, (38, 72, 218, 96)), "the value");
    }

    #[test]
    fn a_sent_card_is_dimmed_with_a_mint_tick() {
        let frame = drawn(&login_card(CardState::Done, Badge::Check));
        assert_eq!(frame.at(225, 92), SURFACE_DONE);
        assert!(frame.has_in(MINT, (14, 63, 36, 85)));
        assert!(frame.has_in(INK, (18, 68, 32, 80)), "the tick");
        assert!(
            !frame.has_in(TEXT, (0, 48, 240, 100)),
            "text is muted, not bright"
        );
    }

    #[test]
    fn a_long_value_is_cut_before_the_card_edge() {
        let card = Card {
            value: "an address far too long to fit in eighteen columns",
            ..login_card(CardState::Normal, Badge::Number(1))
        };
        let frame = drawn(&card);
        assert!(
            frame.has_in(TEXT, (200, 72, 218, 96)),
            "text to the last column"
        );
        assert!(!frame.has_in(TEXT, (219, 72, 234, 96)));
    }

    #[test]
    fn an_icon_card_puts_its_title_above_its_subtitle() {
        for icon in [Icon::Key, Icon::Lines, Icon::Help] {
            let card = Card {
                badge: Badge::Icon(icon),
                label: "12 accounts",
                value: "Logins",
                state: CardState::Normal,
                marquee: Marquee::Still,
            };
            let frame = drawn(&card);
            assert!(frame.has_in(TEXT, (54, 48, 130, 70)), "the title, bright");
            assert!(
                frame.has_in(MUTED, (54, 72, 170, 96)),
                "the subtitle, muted"
            );
            assert!(frame.has_in(HINT, (14, 59, 44, 89)), "the icon: {icon:?}");
            assert!(
                !frame.has_in(TEXT, (14, 48, 46, 100)),
                "icon is not bright text"
            );
        }
    }

    #[test]
    fn a_scrolling_value_moves_along_and_keeps_to_the_card() {
        let long = Card {
            value: "someone.with.a.long.address@example.com",
            ..login_card(CardState::Normal, Badge::Number(1))
        };
        let still = drawn(&long);
        let moved = drawn(&Card {
            marquee: Marquee::Step(12),
            ..long
        });
        assert!(!still.same_as(&moved), "the window has moved on");
        assert!(
            !moved.has_in(TEXT, (219, 72, 234, 96)),
            "it still keeps to its columns"
        );
        let start = drawn(&Card {
            marquee: Marquee::Step(0),
            ..long
        });
        assert!(
            start.has_in(TEXT, (208, 72, 218, 96)),
            "no tilde: the last column is a letter"
        );
    }

    #[test]
    fn the_progress_bar_fills_with_what_has_been_typed() {
        let mut frame = Frame::new();
        CardProgress {
            typed: 50,
            total: 100,
        }
        .draw(&mut frame, TOP)
        .unwrap();
        assert_eq!(frame.at(38 + 10, 48 + 47), INK);
        assert_eq!(frame.at(38 + 150, 48 + 47), INK_LABEL);
        assert_eq!(frame.at(38 + 10, 48 + 46), UNTOUCHED, "three pixels high");
        assert_eq!(frame.at(38 + 10, 48 + 50), UNTOUCHED);
        let mut done = Frame::new();
        CardProgress { typed: 9, total: 3 }
            .draw(&mut done, TOP)
            .unwrap();
        assert_eq!(done.count(INK_LABEL), 0);
    }

    #[test]
    fn the_notice_is_a_coral_bordered_panel_with_a_bold_title() {
        let mut frame = Frame::new();
        let notice = NoticePanel {
            title: "Demo mode",
            lines: &["No vault yet. Try", "two fake examples."],
        };
        notice.draw(&mut frame).unwrap();
        assert_eq!(frame.at(100, 50), CORAL);
        assert_eq!(frame.at(225, 200), SURFACE);
        assert!(frame.has_in(CORAL, (14, 56, 100, 76)), "title");
        assert!(frame.has_in(TEXT, (14, 80, 180, 100)), "first line");
        assert!(frame.has_in(TEXT, (14, 102, 180, 122)), "second line");
    }

    fn pin_entry(filled: usize, slots: usize, tone: Tone) -> Frame {
        let mut frame = Frame::new();
        PinEntry {
            prompt: "Enter your PIN",
            filled,
            slots,
            note: &["press the buttons"],
            tone,
        }
        .draw(&mut frame)
        .unwrap();
        frame
    }

    #[test]
    fn the_pin_slots_fill_with_each_press() {
        let frame = pin_entry(3, 8, Tone::Calm);
        for slot in 0..8 {
            let centre = 27 + 24 * slot + 9;
            let expected = if slot < 3 { AMBER } else { TRACK };
            assert_eq!(frame.at(centre, 116), expected, "slot {slot}");
        }
        assert_eq!(
            frame.at(27 + 8 * 24 - 6 + 2, 116),
            UNTOUCHED,
            "eight slots, no more"
        );
        assert!(frame.has_in(MUTED, (80, 135, 160, 155)), "3 of 8");
        assert!(frame.has_in(DIM, (30, 166, 210, 188)), "the calm note");
    }

    #[test]
    fn a_warning_note_is_coral_and_no_slots_means_no_count() {
        let frame = pin_entry(0, 8, Tone::Warning);
        assert!(frame.has_in(CORAL, (30, 166, 210, 188)));
        let off = pin_entry(0, 0, Tone::Calm);
        assert_eq!(off.count(TRACK), 0);
        assert!(!off.has_in(MUTED, (0, 135, 240, 155)));
        assert!(
            off.has_in(TEXT, (30, 72, 210, 94)),
            "the prompt is still there"
        );
    }

    #[test]
    fn centred_text_is_centred() {
        let mut frame = Frame::new();
        draw_centred(&mut frame, "ab", 100, Ink::on(TEXT, BG)).unwrap();
        assert!(frame.has_in(TEXT, (110, 100, 130, 120)));
        assert!(!frame.has_in(TEXT, (0, 100, 108, 120)));
        assert!(!frame.has_in(TEXT, (132, 100, 240, 120)));
    }
}
