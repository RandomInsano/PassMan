//! The colours of UI design B ("technical, but friendly"): a dark blue-grey ground with amber for
//! what is selected, mint for what worked, coral for a warning and orange for how far through a
//! text you are. Values are the design's hex tokens (`docs/ui-design-b.md`).

use embedded_graphics::pixelcolor::Rgb565;

/// The ground every screen is drawn on.
pub const BG: Rgb565 = rgb(0x0f, 0x14, 0x20);
/// Main text.
pub const TEXT: Rgb565 = rgb(0xf3, 0xf1, 0xea);
/// The words beside the buttons.
pub const HINT: Rgb565 = rgb(0xc9, 0xd2, 0xe6);
/// Secondary text: a card's label, a footer.
pub const MUTED: Rgb565 = rgb(0x9a, 0xa6, 0xbf);
/// Faint text: hints about hints.
pub const DIM: Rgb565 = rgb(0x6b, 0x78, 0x94);
/// A card or panel.
pub const SURFACE: Rgb565 = rgb(0x1b, 0x23, 0x36);
/// A card whose part has been sent.
pub const SURFACE_DONE: Rgb565 = rgb(0x15, 0x1c, 0x2c);
/// Outlines and the dashed line under the header.
pub const BORDER: Rgb565 = rgb(0x2c, 0x38, 0x52);
/// The empty part of a bar or a PIN slot.
pub const TRACK: Rgb565 = rgb(0x2a, 0x35, 0x50);
/// The selection.
pub const AMBER: Rgb565 = rgb(0xff, 0xb4, 0x54);
/// Text on amber.
pub const INK: Rgb565 = rgb(0x0f, 0x14, 0x20);
/// A label on amber.
pub const INK_LABEL: Rgb565 = rgb(0x5a, 0x3d, 0x00);
/// Ready, sent, done.
pub const MINT: Rgb565 = rgb(0x6e, 0xe7, 0xb7);
/// The demo warning, and a wrong PIN.
pub const CORAL: Rgb565 = rgb(0xff, 0x8a, 0x7a);
/// How far through a text the screen is.
pub const ORANGE: Rgb565 = rgb(0xff, 0x9f, 0x43);

/// A colour from 8-bit channels, rounded down to RGB565's 5, 6 and 5 bits.
const fn rgb(red: u8, green: u8, blue: u8) -> Rgb565 {
    Rgb565::new(red >> 3, green >> 2, blue >> 3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use embedded_graphics::prelude::RgbColor;

    #[test]
    fn channels_keep_their_top_bits() {
        assert_eq!(AMBER, Rgb565::new(0x1f, 0x2d, 0x0a));
        assert_eq!(rgb(0xff, 0xff, 0xff), Rgb565::WHITE);
        assert_eq!(rgb(0, 0, 0), Rgb565::BLACK);
    }
}
