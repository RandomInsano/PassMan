//! Where things go on the 240×240 panel in UI design B, in pixels. The font is
//! `embedded-graphics`' `FONT_10X20`: a 10 px advance, a 22 px line pitch.

/// Screen width and height.
pub const SCREEN: i32 = 240;
/// A character cell's width: the font's advance.
pub const CELL_WIDTH: i32 = 10;
/// A character cell's height.
pub const CELL_HEIGHT: i32 = 20;
/// The distance between lines of text.
pub const LINE_PITCH: i32 = 22;

/// The band above the header, with the top two buttons' labels.
pub const TOP_BAND_Y: i32 = 0;
/// Height of each hint band.
pub const BAND_HEIGHT: i32 = 26;
/// The header: path on the left, status on the right.
pub const HEADER_Y: i32 = TOP_BAND_Y + BAND_HEIGHT;
/// Height of the header.
pub const HEADER_HEIGHT: i32 = 22;
/// The body between the header and the bottom band.
pub const BODY_Y: i32 = HEADER_Y + HEADER_HEIGHT;
/// Height of the body.
pub const BODY_HEIGHT: i32 = 166;
/// The band below the body, with the bottom two buttons' labels.
pub const BOTTOM_BAND_Y: i32 = BODY_Y + BODY_HEIGHT;
/// Inset of a button's label from the screen's edge.
pub const HINT_INSET: i32 = 4;
/// Inset of the header's text from the screen's edge.
pub const HEADER_INSET: i32 = 8;
/// The gap between a status's dot (or tick) and its words.
pub const STATUS_GAP: i32 = 6;
/// Width and height of a status's dot.
pub const STATUS_DOT: u32 = 8;

/// Most rows a list shows.
pub const LIST_ROWS: usize = 7;
/// Space between the body's top and a list's first row.
pub const LIST_TOP_PAD: i32 = 6;
/// A list row's left edge.
pub const ROW_X: i32 = 6;
/// A list row's width: 6 px margin on the left, 8 on the right.
pub const ROW_WIDTH: i32 = SCREEN - 6 - 8;
/// Corner radius of a selected row.
pub const ROW_RADIUS: u32 = 6;
/// Space between a row's left edge and its text.
pub const ROW_TEXT_INSET: i32 = 8;
/// Characters of text a list row holds.
pub const ROW_COLUMNS: usize = 21;
/// The scroll bar's left edge, top and height; it is three pixels wide.
pub const SCROLL_X: i32 = 235;
/// The scroll bar's top.
pub const SCROLL_Y: i32 = BODY_Y + LIST_TOP_PAD;
/// The scroll bar's height: seven rows.
pub const SCROLL_HEIGHT: i32 = 154;
/// The scroll bar's width.
pub const SCROLL_WIDTH: u32 = 3;
/// The shortest thumb.
pub const SCROLL_THUMB_MIN: i32 = 8;

/// A card's left edge (and a panel's).
pub const CARD_X: i32 = 6;
/// A card's width (and a panel's).
pub const CARD_WIDTH: u32 = 228;
/// A card's height.
pub const CARD_HEIGHT: i32 = 52;
/// Space between cards.
pub const CARD_GAP: i32 = 5;
/// Corner radius of a card or panel.
pub const CARD_RADIUS: u32 = 8;
/// Where a card's text starts when its badge is a number or a tick.
pub const CARD_TEXT_X: i32 = 38;
/// Where a card's text starts when its badge is an icon.
pub const CARD_ICON_TEXT_X: i32 = 54;
/// Characters of a card's text.
pub const CARD_COLUMNS: usize = 18;
/// The diameter of a number or tick badge.
pub const BADGE: u32 = 22;
/// The diameter of an icon badge.
pub const ICON_BADGE: u32 = 30;
/// A card's progress bar: thickness, space from the card's bottom and from its right edge.
pub const CARD_BAR_HEIGHT: u32 = 3;
/// Space between a card's bottom and its progress bar.
pub const CARD_BAR_BOTTOM: i32 = 2;
/// Space between a card's right edge and its progress bar.
pub const CARD_BAR_RIGHT: i32 = 8;

/// The text panel's top, and its height.
pub const TEXT_PANEL_Y: i32 = 50;
/// The text panel's height.
pub const TEXT_PANEL_HEIGHT: u32 = 146;
/// Space between a panel's edge and its text, across and down.
pub const PANEL_PAD_X: i32 = 8;
/// Space above a panel's first line.
pub const PANEL_PAD_Y: i32 = 6;
/// Lines of a text item on screen at once.
pub const TEXT_WINDOW_LINES: usize = 6;
/// Characters of a line in a panel.
pub const PANEL_COLUMNS: usize = 21;
/// The line under the text panel.
pub const TEXT_FOOTER_Y: i32 = TEXT_PANEL_Y + 146;

/// The notice panel's top and height.
pub const NOTICE_Y: i32 = 50;
/// The notice panel's height.
pub const NOTICE_HEIGHT: u32 = 162;

/// The reading-progress pill.
pub const READING_X: i32 = 64;
/// The pill's width.
pub const READING_WIDTH: i32 = 112;
/// The pill's top.
pub const READING_Y: i32 = 224;
/// The pill's height.
pub const READING_HEIGHT: u32 = 6;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bands_tile_the_screen() {
        assert_eq!(BOTTOM_BAND_Y + BAND_HEIGHT, SCREEN);
    }

    #[test]
    fn seven_rows_fit_the_body_and_the_scroll_bar() {
        let rows = i32::try_from(LIST_ROWS).unwrap();
        assert_eq!(
            LIST_TOP_PAD + rows * LINE_PITCH,
            SCROLL_HEIGHT + LIST_TOP_PAD
        );
        assert!(LIST_TOP_PAD + rows * LINE_PITCH <= BODY_HEIGHT);
    }

    #[test]
    fn three_cards_fill_the_body() {
        assert_eq!(3 * CARD_HEIGHT + 2 * CARD_GAP, BODY_HEIGHT);
    }

    #[test]
    fn text_fits_its_columns() {
        let columns = |count: usize| i32::try_from(count).unwrap() * CELL_WIDTH;
        assert!(ROW_TEXT_INSET + columns(ROW_COLUMNS) <= ROW_WIDTH);
        assert!(CARD_TEXT_X + columns(CARD_COLUMNS) <= CARD_X + i32::try_from(CARD_WIDTH).unwrap());
        assert!(2 * PANEL_PAD_X + columns(PANEL_COLUMNS) <= i32::try_from(CARD_WIDTH).unwrap());
    }
}
