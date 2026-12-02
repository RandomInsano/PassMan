//! A 240×240 RGB565 frame in memory for the drawing tests: it remembers every pixel's colour and
//! how often it was written, so tests can say what is where.

extern crate std;

use core::convert::Infallible;

use embedded_graphics::Pixel;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::RgbColor;
use embedded_graphics::prelude::{DrawTarget, OriginDimensions, Size};
use std::vec;
use std::vec::Vec;

/// The ground colour before anything is drawn: one no design colour uses.
pub(crate) const UNTOUCHED: Rgb565 = Rgb565::RED;

/// A frame that counts writes.
pub(crate) struct Frame {
    pixels: Vec<Rgb565>,
    writes: Vec<u32>,
}

impl Frame {
    pub(crate) fn new() -> Self {
        Self {
            pixels: vec![UNTOUCHED; 240 * 240],
            writes: vec![0; 240 * 240],
        }
    }

    /// The colour at `column` and `line`.
    pub(crate) fn at(&self, column: i32, line: i32) -> Rgb565 {
        let index = usize::try_from(line).unwrap() * 240 + usize::try_from(column).unwrap();
        self.pixels[index]
    }

    /// Pixels of `color` anywhere.
    pub(crate) fn count(&self, color: Rgb565) -> usize {
        self.pixels.iter().filter(|&&pixel| pixel == color).count()
    }

    /// Whether any pixel on lines `from` up to `to` (not including) is not `UNTOUCHED`.
    pub(crate) fn touched_between(&self, from: i32, to: i32) -> bool {
        (from..to).any(|line| (0..240).any(|column| self.at(column, line) != UNTOUCHED))
    }

    /// Whether any pixel of `color` lies in the box from (`left`, `top`) up to (`right`,
    /// `bottom`), not including the far edges.
    pub(crate) fn has_in(&self, color: Rgb565, area: (i32, i32, i32, i32)) -> bool {
        let (left, top, right, bottom) = area;
        (top..bottom).any(|line| (left..right).any(|column| self.at(column, line) == color))
    }

    /// Whether every pixel matches `other`'s.
    pub(crate) fn same_as(&self, other: &Self) -> bool {
        self.pixels == other.pixels
    }

    /// Pixel writes in all: what a redraw costs the display.
    pub(crate) fn total_writes(&self) -> u32 {
        self.writes.iter().sum()
    }

    /// The most any pixel was written.
    pub(crate) fn most_writes(&self) -> u32 {
        self.writes.iter().copied().max().unwrap_or(0)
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
