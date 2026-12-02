//! A 240×240 RGB565 frame in memory to draw into before the display sees anything: the menu paints
//! it whole, then the board sends it in one pass, so every display pixel is written once and a
//! redraw cannot flicker. It is a draw target like any other.
//!
//! The frame is 112.5 KiB: a board keeps it in a `static`, not on the stack.

use core::convert::Infallible;

use embedded_graphics::Pixel;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::{DrawTarget, OriginDimensions, Point, RgbColor, Size};
use embedded_graphics::primitives::Rectangle;

/// Width and height in pixels.
pub const SIDE: usize = 240;
/// Pixels in a frame.
pub const PIXELS: usize = SIDE * SIDE;

/// The frame; all black until drawn on.
#[derive(Debug)]
pub struct FrameBuffer {
    pixels: [Rgb565; PIXELS],
}

impl FrameBuffer {
    /// A black frame, for a `static`'s initial value (a function returning it would build it on
    /// the stack).
    #[expect(
        clippy::large_stack_arrays,
        reason = "a constant: it is built at compile time, never on the stack"
    )]
    pub const BLACK: Self = Self {
        pixels: [Rgb565::BLACK; PIXELS],
    };

    /// Every pixel, left to right and top to bottom: what the display takes.
    pub fn pixels(&self) -> impl Iterator<Item = Rgb565> + '_ {
        self.pixels.iter().copied()
    }

    /// The colour at `point`; `None` outside the frame.
    pub fn at(&self, point: Point) -> Option<Rgb565> {
        self.pixels.get(index_of(point)?).copied()
    }
}

impl OriginDimensions for FrameBuffer {
    fn size(&self) -> Size {
        let side = u32::try_from(SIDE).unwrap_or(0);
        Size::new(side, side)
    }
}

impl DrawTarget for FrameBuffer {
    type Color = Rgb565;
    type Error = Infallible;

    /// Pixels outside the frame are dropped.
    fn draw_iter<Pixels>(&mut self, pixels: Pixels) -> Result<(), Infallible>
    where
        Pixels: IntoIterator<Item = Pixel<Rgb565>>,
    {
        for Pixel(point, color) in pixels {
            if let Some(slot) = index_of(point).and_then(|index| self.pixels.get_mut(index)) {
                *slot = color;
            }
        }
        Ok(())
    }

    /// A row at a time, which is most of what the menu draws.
    fn fill_solid(&mut self, area: &Rectangle, color: Rgb565) -> Result<(), Infallible> {
        let area = area.intersection(&Rectangle::new(Point::zero(), self.size()));
        let (Some(bottom_right), Ok(width)) =
            (area.bottom_right(), usize::try_from(area.size.width))
        else {
            return Ok(());
        };
        let first = usize::try_from(area.top_left.x).unwrap_or(0);
        for line in area.top_left.y..=bottom_right.y {
            let start = usize::try_from(line)
                .unwrap_or(0)
                .saturating_mul(SIDE)
                .saturating_add(first);
            if let Some(row) = self.pixels.get_mut(start..start.saturating_add(width)) {
                row.fill(color);
            }
        }
        Ok(())
    }
}

/// Where `point` lies in the pixel array; `None` outside the frame.
fn index_of(point: Point) -> Option<usize> {
    let column = usize::try_from(point.x)
        .ok()
        .filter(|&column| column < SIDE)?;
    let line = usize::try_from(point.y).ok().filter(|&line| line < SIDE)?;
    line.checked_mul(SIDE)?.checked_add(column)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawing_sets_pixels_and_drops_those_outside() {
        let mut frame = FrameBuffer::BLACK;
        let inside = Pixel(Point::new(239, 239), Rgb565::RED);
        let outside = [Point::new(240, 0), Point::new(0, 240), Point::new(-1, 5)];
        frame.draw_iter(core::iter::once(inside)).unwrap();
        frame
            .draw_iter(outside.map(|point| Pixel(point, Rgb565::RED)))
            .unwrap();
        assert_eq!(frame.at(Point::new(239, 239)), Some(Rgb565::RED));
        assert_eq!(
            frame.pixels().filter(|&pixel| pixel == Rgb565::RED).count(),
            1
        );
        assert_eq!(frame.at(Point::new(240, 0)), None);
    }

    #[test]
    fn a_fill_covers_its_area_and_is_clipped_to_the_frame() {
        let mut frame = FrameBuffer::BLACK;
        let area = Rectangle::new(Point::new(230, 10), Size::new(30, 3));
        frame.fill_solid(&area, Rgb565::GREEN).unwrap();
        assert_eq!(
            frame
                .pixels()
                .filter(|&pixel| pixel == Rgb565::GREEN)
                .count(),
            10 * 3
        );
        assert_eq!(frame.at(Point::new(229, 10)), Some(Rgb565::BLACK));
        assert_eq!(frame.at(Point::new(239, 12)), Some(Rgb565::GREEN));
        assert_eq!(frame.at(Point::new(239, 13)), Some(Rgb565::BLACK));
        let off = Rectangle::new(Point::new(-50, -50), Size::new(10, 10));
        frame.fill_solid(&off, Rgb565::BLUE).unwrap();
        assert_eq!(
            frame
                .pixels()
                .filter(|&pixel| pixel == Rgb565::BLUE)
                .count(),
            0
        );
    }

    #[test]
    fn pixels_come_out_row_by_row() {
        let mut frame = FrameBuffer::BLACK;
        frame
            .draw_iter(core::iter::once(Pixel(Point::new(3, 2), Rgb565::WHITE)))
            .unwrap();
        assert_eq!(
            frame.pixels().position(|pixel| pixel == Rgb565::WHITE),
            Some(2 * 240 + 3)
        );
        assert_eq!(frame.pixels().count(), PIXELS);
    }
}
