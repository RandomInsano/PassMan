//! The on-device guide ("How to use"): one tall document of headings, lines, numbered steps and a
//! diagram of the four buttons, scrolled by pixels under a window the height of the body.
//!
//! The document is a table of blocks at fixed heights. [`Manual::draw`] paints those that reach
//! into the window, through a clipped and shifted view of the target, so a block cut by the window's
//! edge is cut cleanly. The buttons' letters appear only here, in the diagram: everywhere else the
//! buttons are named by what they do.

use embedded_graphics::Drawable;
use embedded_graphics::Pixel;
use embedded_graphics::draw_target::DrawTargetExt;
use embedded_graphics::prelude::{Point, Size};
use embedded_graphics::primitives::{Circle, Primitive, PrimitiveStyle, Rectangle};

use crate::ui::cards::draw_centred;
use crate::ui::layout::{
    BODY_HEIGHT, BODY_Y, CARD_RADIUS, CARD_WIDTH, CARD_X, CELL_HEIGHT, SCREEN,
};
use crate::ui::theme::{BG, BORDER, HINT, INK, MINT, MUTED, SURFACE, SURFACE_DONE, TEXT};
use crate::ui::widgets::{
    Canvas, Ink, draw_fitted, draw_text, fitted, outlined, rounded, shifted, text_width,
};

/// How far the guide scrolls with one press: a little under the window, so the last line stays in
/// view for context.
pub const SCROLL_STEP: i32 = 146;
/// The guide's height in pixels.
pub const DOCUMENT_HEIGHT: i32 = 600;

/// One piece of the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    /// A mint, bold heading.
    Heading(&'static str),
    /// A line of plain text.
    Line(&'static str),
    /// A numbered step in a pill.
    Step(u8, &'static str),
    /// The four buttons around the screen.
    Diagram,
}

/// A block and where its top edge lies in the document.
#[derive(Debug, Clone, Copy)]
struct Placed {
    top: i32,
    block: Block,
}

/// The guide, scrolled `offset` pixels down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Manual {
    /// How far the window has moved down the document; kept within `0..=Manual::LAST_OFFSET`.
    pub offset: i32,
}

/// The diagram's frame.
const DIAGRAM_WIDTH: i32 = 216;
const DIAGRAM_HEIGHT: i32 = 104;
const DIAGRAM_RADIUS: u32 = 10;
/// A letter's badge in the diagram.
const LETTER_BADGE: i32 = 22;
/// A step's pill: height, and the number's disc.
const PILL_HEIGHT: i32 = 28;
const PILL_DISC: u32 = 20;
/// Where text starts in the document, and in a step's pill.
const TEXT_LEFT: i32 = 8;
const STEP_TEXT_LEFT: i32 = 42;
/// Characters of a line of the document.
const LINE_COLUMNS: usize = 22;

const fn at(top: i32, block: Block) -> Placed {
    Placed { top, block }
}

/// The diagram for a console: the buttons sit at the screen's corners.
const DIAGRAM_TEXT: &str = "\
  [A] up              open [X]
         the corners
       are the buttons
  [B] down            back [Y]
";

/// Everything in the guide, top to bottom.
const BLOCKS: [Placed; 19] = [
    at(10, Block::Heading("The buttons")),
    at(30, Block::Diagram),
    at(138, Block::Line("Amber = your pick")),
    at(174, Block::Heading("Logins")),
    at(200, Block::Line("Click the username")),
    at(222, Block::Line("box on your computer,")),
    at(244, Block::Line("then press X:")),
    at(272, Block::Step(1, "types username")),
    at(303, Block::Step(2, "presses Tab")),
    at(334, Block::Step(3, "types password")),
    at(381, Block::Heading("Text items")),
    at(407, Block::Line("Click where it goes,")),
    at(429, Block::Line("open one, press X.")),
    at(451, Block::Line("It types it all.")),
    at(473, Block::Line("Any button stops it.")),
    at(507, Block::Heading("Locking up")),
    at(533, Block::Line("On Home, Y locks.")),
    at(555, Block::Line("Wrong PIN 10 times?")),
    at(577, Block::Line("Unlock on console.")),
];

impl Manual {
    /// The furthest the guide scrolls: its last line then ends the window.
    pub const LAST_OFFSET: i32 = DOCUMENT_HEIGHT - BODY_HEIGHT;

    /// The top of the guide.
    pub const START: Self = Self { offset: 0 };

    /// One step further down; stays at the end once there.
    pub const fn down(self) -> Self {
        let offset = self.offset.saturating_add(SCROLL_STEP);
        Self {
            offset: if offset > Self::LAST_OFFSET {
                Self::LAST_OFFSET
            } else {
                offset
            },
        }
    }

    /// One step back up; stays at the top once there.
    pub const fn up(self) -> Self {
        let offset = self.offset.saturating_sub(SCROLL_STEP);
        Self {
            offset: if offset < 0 { 0 } else { offset },
        }
    }

    /// Whether there is more above.
    pub const fn can_go_up(self) -> bool {
        self.offset > 0
    }

    /// Whether there is more below.
    pub const fn can_go_down(self) -> bool {
        self.offset < Self::LAST_OFFSET
    }

    /// Pixels seen so far, the window's own included, and pixels in all: for
    /// [`crate::ui::widgets::ReadingProgress`].
    pub fn seen(self) -> (usize, usize) {
        let viewed = self.offset.saturating_add(BODY_HEIGHT);
        (
            usize::try_from(viewed).unwrap_or(0),
            usize::try_from(DOCUMENT_HEIGHT).unwrap_or(0),
        )
    }

    /// Writes the whole guide as plain text, for the console: the same words as the screen, the
    /// buttons' diagram drawn with letters.
    ///
    /// # Errors
    /// Whatever `out` reports.
    pub fn write_text(out: &mut impl core::fmt::Write) -> core::fmt::Result {
        for placed in &BLOCKS {
            match placed.block {
                Block::Heading(text) => writeln!(out, "\n{text}")?,
                Block::Line(text) => writeln!(out, "  {text}")?,
                Block::Step(number, text) => writeln!(out, "    {number}. {text}")?,
                Block::Diagram => out.write_str(DIAGRAM_TEXT)?,
            }
        }
        Ok(())
    }

    /// Paints the part of the guide in the window.
    ///
    /// # Errors
    /// Whatever `target` reports.
    pub fn draw<Target: Canvas>(&self, target: &mut Target) -> Result<(), Target::Error> {
        let window = Rectangle::new(
            Point::new(0, BODY_Y),
            Size::new(
                u32::try_from(SCREEN).unwrap_or(0),
                u32::try_from(BODY_HEIGHT).unwrap_or(0),
            ),
        );
        let mut clipped = target.clipped(&window);
        let mut view = clipped.translated(Point::new(0, BODY_Y.saturating_sub(self.offset)));
        let bottom = self.offset.saturating_add(BODY_HEIGHT);
        for placed in &BLOCKS {
            let reaches = placed.top.saturating_add(placed.block.height()) > self.offset;
            if reaches && placed.top < bottom {
                placed.block.draw(&mut view, placed.top)?;
            }
        }
        Ok(())
    }
}

impl Block {
    const fn height(self) -> i32 {
        match self {
            Self::Heading(_) | Self::Line(_) => CELL_HEIGHT,
            Self::Step(..) => PILL_HEIGHT,
            Self::Diagram => DIAGRAM_HEIGHT,
        }
    }

    fn draw<Target: Canvas>(self, target: &mut Target, top: i32) -> Result<(), Target::Error> {
        let at = Point::new(TEXT_LEFT, top);
        match self {
            Self::Heading(text) => draw_text(target, text, at, Ink::on(MINT, BG).bold()).map(drop),
            Self::Line(text) => {
                let shown = fitted(text, LINE_COLUMNS);
                draw_fitted(target, &shown, at, Ink::on(TEXT, BG)).map(drop)
            }
            Self::Step(number, text) => draw_step(target, top, number, text),
            Self::Diagram => draw_diagram(target, top),
        }
    }
}

/// A numbered step in a pill.
fn draw_step<Target: Canvas>(
    target: &mut Target,
    top: i32,
    number: u8,
    text: &str,
) -> Result<(), Target::Error> {
    let area = Rectangle::new(
        Point::new(CARD_X, top),
        Size::new(CARD_WIDTH, u32::try_from(PILL_HEIGHT).unwrap_or(0)),
    );
    rounded(area, CARD_RADIUS)
        .into_styled(outlined(SURFACE, BORDER))
        .draw(target)?;
    let disc = Point::new(CARD_X.saturating_add(6), top.saturating_add(4));
    Circle::new(disc, PILL_DISC)
        .into_styled(PrimitiveStyle::with_fill(BORDER))
        .draw(target)?;
    let mut digit = crate::ui::widgets::ShortText::<3>::new();
    let _ = core::fmt::Write::write_fmt(&mut digit, format_args!("{number}"));
    let digit_at = shifted(disc, 5, 0);
    draw_text(
        target,
        digit.as_str(),
        digit_at,
        Ink::on(TEXT, BORDER).transparent().bold(),
    )?;
    let words = Point::new(STEP_TEXT_LEFT, top.saturating_add(4));
    draw_fitted(target, &fitted(text, 18), words, Ink::on(TEXT, SURFACE))?;
    Ok(())
}

/// The four buttons around the screen's corners, named by their letters and jobs.
fn draw_diagram<Target: Canvas>(target: &mut Target, top: i32) -> Result<(), Target::Error> {
    let left = SCREEN
        .saturating_sub(DIAGRAM_WIDTH)
        .checked_div(2)
        .unwrap_or(0);
    draw_frame(target, left, top)?;
    draw_corners(target, left, top)?;
    let ink = Ink::on(MUTED, SURFACE_DONE);
    draw_centred(target, "the corners", top.saturating_add(30), ink)?;
    draw_centred(target, "are the buttons", top.saturating_add(52), ink)
}

/// The rounded frame, its straight sides dashed.
fn draw_frame<Target: Canvas>(
    target: &mut Target,
    left: i32,
    top: i32,
) -> Result<(), Target::Error> {
    let size = Size::new(
        u32::try_from(DIAGRAM_WIDTH).unwrap_or(0),
        u32::try_from(DIAGRAM_HEIGHT).unwrap_or(0),
    );
    rounded(Rectangle::new(Point::new(left, top), size), DIAGRAM_RADIUS)
        .into_styled(outlined(SURFACE_DONE, BORDER))
        .draw(target)?;
    cut_dashes(target, left, top)
}

/// Each button's letter and job in its corner of the frame.
fn draw_corners<Target: Canvas>(
    target: &mut Target,
    left: i32,
    top: i32,
) -> Result<(), Target::Error> {
    let near = left.saturating_add(4);
    let far = left
        .saturating_add(DIAGRAM_WIDTH)
        .saturating_sub(LETTER_BADGE.saturating_add(4));
    let high = top.saturating_add(3);
    let low = top
        .saturating_add(DIAGRAM_HEIGHT)
        .saturating_sub(LETTER_BADGE.saturating_add(3));
    draw_corner(target, Point::new(near, high), "A", "up")?;
    draw_corner(target, Point::new(near, low), "B", "down")?;
    draw_corner_right(target, Point::new(far, high), "X", "open")?;
    draw_corner_right(target, Point::new(far, low), "Y", "back")
}

/// A button's letter in a small square, and its job after it.
fn draw_corner<Target: Canvas>(
    target: &mut Target,
    badge: Point,
    letter: &str,
    job: &str,
) -> Result<(), Target::Error> {
    draw_letter(target, badge, letter)?;
    let at = shifted(badge, LETTER_BADGE.saturating_add(6), 1);
    draw_text(target, job, at, Ink::on(HINT, SURFACE_DONE))?;
    Ok(())
}

/// The same on the right: the job before the letter.
fn draw_corner_right<Target: Canvas>(
    target: &mut Target,
    badge: Point,
    letter: &str,
    job: &str,
) -> Result<(), Target::Error> {
    draw_letter(target, badge, letter)?;
    let start = badge.x.saturating_sub(6).saturating_sub(text_width(job));
    draw_text(
        target,
        job,
        Point::new(start, badge.y.saturating_add(1)),
        Ink::on(HINT, SURFACE_DONE),
    )?;
    Ok(())
}

fn draw_letter<Target: Canvas>(
    target: &mut Target,
    badge: Point,
    letter: &str,
) -> Result<(), Target::Error> {
    let side = u32::try_from(LETTER_BADGE).unwrap_or(0);
    rounded(Rectangle::new(badge, Size::new(side, side)), 5)
        .into_styled(PrimitiveStyle::with_fill(BORDER))
        .draw(target)?;
    let ink = Ink::on(INK, BORDER).transparent().bold();
    let ink = Ink { color: TEXT, ..ink };
    draw_text(target, letter, shifted(badge, 6, 1), ink)?;
    Ok(())
}

/// Breaks the frame's straight sides into dashes by painting gaps in the ground's colour.
fn cut_dashes<Target: Canvas>(
    target: &mut Target,
    left: i32,
    top: i32,
) -> Result<(), Target::Error> {
    let inset = i32::try_from(DIAGRAM_RADIUS).unwrap_or(0).saturating_add(2);
    let right = left.saturating_add(DIAGRAM_WIDTH).saturating_sub(1);
    let bottom = top.saturating_add(DIAGRAM_HEIGHT).saturating_sub(1);
    let across = left.saturating_add(inset)..right.saturating_sub(inset);
    let down = top.saturating_add(inset)..bottom.saturating_sub(inset);
    let gap = |position: &i32| position.rem_euclid(6) >= 3;
    let horizontal = across.filter(gap).flat_map(|column| {
        [(column, top), (column, bottom)].map(|(column, row)| Pixel(Point::new(column, row), BG))
    });
    let vertical = down.filter(gap).flat_map(|row| {
        [(left, row), (right, row)].map(|(column, row)| Pixel(Point::new(column, row), BG))
    });
    target.draw_iter(horizontal.chain(vertical))
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    use crate::test_frame::{Frame, UNTOUCHED};

    fn drawn(offset: i32) -> Frame {
        let mut frame = Frame::new();
        Manual { offset }.draw(&mut frame).unwrap();
        frame
    }

    #[test]
    fn the_guide_never_draws_outside_the_body() {
        for offset in [0, 1, 100, 146, 292, Manual::LAST_OFFSET] {
            let frame = drawn(offset);
            assert!(!frame.touched_between(0, 48), "above, at offset {offset}");
            assert!(
                !frame.touched_between(214, 240),
                "below, at offset {offset}"
            );
        }
    }

    #[test]
    fn the_first_screen_has_a_heading_and_the_four_buttons() {
        let frame = drawn(0);
        assert!(frame.has_in(MINT, (8, 58, 120, 80)), "the heading");
        assert!(frame.has_in(BORDER, (16, 81, 40, 104)), "A's badge");
        assert!(frame.has_in(BORDER, (200, 81, 224, 104)), "X's badge");
        assert!(frame.has_in(BORDER, (16, 157, 40, 180)), "B's badge");
        assert!(frame.has_in(BORDER, (200, 157, 224, 180)), "Y's badge");
        assert!(frame.has_in(MUTED, (60, 106, 180, 150)), "the centre words");
        assert_eq!(
            frame.at(120, 78),
            BORDER,
            "frame's top edge starts as a dash"
        );
        assert_eq!(frame.at(123, 78), BG, "and has a gap");
    }

    #[test]
    fn a_step_scrolls_into_view_as_a_pill() {
        let frame = drawn(146);
        assert_eq!(frame.at(200, 190), SURFACE, "step 1's pill");
        assert!(frame.has_in(TEXT, (42, 178, 200, 198)), "its words");
        assert_ne!(frame.at(200, 190), UNTOUCHED);
    }

    #[test]
    fn a_block_cut_by_the_window_is_cut_cleanly() {
        let frame = drawn(146);
        assert!(
            frame.has_in(TEXT, (8, 48, 180, 60)),
            "the bottom of the line above"
        );
        assert!(!frame.touched_between(0, 48));
    }

    #[test]
    fn blocks_do_not_overlap_and_end_inside_the_document() {
        let mut end = 0;
        for placed in &BLOCKS {
            assert!(
                placed.top >= end,
                "{:?} starts inside the block before",
                placed.block
            );
            end = placed.top + placed.block.height();
        }
        assert!(end <= DOCUMENT_HEIGHT);
    }

    #[test]
    fn the_guide_scrolls_in_steps_and_stops_at_both_ends() {
        let mut manual = Manual::START;
        assert!(!manual.can_go_up());
        let mut offsets = std::vec![manual.offset];
        while manual.can_go_down() {
            manual = manual.down();
            offsets.push(manual.offset);
        }
        assert_eq!(offsets, [0, 146, 292, Manual::LAST_OFFSET]);
        assert_eq!(manual.down().offset, Manual::LAST_OFFSET);
        while manual.can_go_up() {
            manual = manual.up();
        }
        assert_eq!(manual.offset, 0);
        assert_eq!(manual.up().offset, 0);
    }

    #[test]
    fn the_last_window_has_seen_everything() {
        assert_eq!(
            Manual {
                offset: Manual::LAST_OFFSET
            }
            .seen(),
            (600, 600)
        );
        assert_eq!(Manual::START.seen(), (166, 600));
    }

    #[test]
    fn the_guide_as_text_has_every_heading_step_and_letter() {
        let mut text = std::string::String::new();
        Manual::write_text(&mut text).unwrap();
        for words in [
            "The buttons",
            "Logins",
            "Text items",
            "Locking up",
            "3. types password",
        ] {
            assert!(text.contains(words), "{words}");
        }
        for letter in ["[A]", "[B]", "[X]", "[Y]"] {
            assert!(text.contains(letter));
        }
    }

    #[test]
    fn every_line_fits_its_columns() {
        for placed in &BLOCKS {
            if let Block::Line(text) | Block::Heading(text) = placed.block {
                assert!(text.chars().count() <= LINE_COLUMNS, "{text}");
            }
        }
    }
}
