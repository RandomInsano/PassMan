# UI design B ("technical, but friendly") - build brief

Status: design agreed with the owner on 2026-12-01; built 2026-12-01 in `core` (`ui::{theme, layout, widgets, cards, manual, framebuffer}`, composed by `quick_menu` and `quick_menu/screens.rs`), not yet seen on the panel. Where the build differs from this brief: the diagram frame's corners are solid (dashes only on the straight sides); a PIN that is off shows "PIN is off" with no slots; "show password" is gone (no place in B yet); demo entries are `entry_store::DEMO` and `setup` clears them.

Source of truth for pixels: the Design artifact "Pass Man UI flows", page "B: Technical and friendly"
(https://claude.ai/code/artifact/ba9b3875-9edb-42d5-a548-28ba6a1cd529; read it with the Artifact tool's `read` action,
files `project/OptB-*.dc.html`, one 240x240 HTML file per screen with exact CSS). Where this file and the artifact
disagree, ask the owner. The mock uses IBM Plex Mono as a stand-in for embedded-graphics `FONT_10X20` (10 px advance,
22 px line pitch). Page "A: Terminal" is the earlier, plainer design, still useful for screens B has not drawn.

## Reference images (`docs/ui-design-b/*.png`)
One 240x240 PNG per screen, 1:1 with the panel's pixels, so a screenshot of the built screen (for example from QEMU)
can sit beside it or be diffed against it: lock, home, logins-list, text-item, login-1-username, login-typing,
login-2-tab, login-3-all-sent, manual-1..4 (the four scroll positions), demo-notice, demo-home, demo-logins,
demo-login, demo-text. They were rendered from the artifact with a stand-in monospace font (DejaVu Sans Mono, about a
10 px advance), so glyph shapes differ from `FONT_10X20`; compare layout, colours and spacing, not letterforms.
Rounded corners and the dashed header line are anti-aliased in the PNGs; the device draws them with
embedded-graphics primitives, so expect small edge differences.

## Screen facts
240x240 px on a 25x25 mm panel (9.6 px/mm). Buttons are printed on the PCB (A top-left, B bottom-left, X top-right,
Y bottom-right), so the screen NEVER draws the letters A/B/X/Y (the manual's button diagram is the one exception).
Each corner shows only a text label for its job, or nothing when the button does nothing there.
RGB565 only. No floats, no heap.

## Layout (y, height)
- Top hint band: y 0, h 26. A label left (x 4), X label right (ends x 236).
- Header: y 26, h 22, x padding 8, 1 px dashed bottom border BORDER. Left: path, last segment bold (`logins/Mail`).
  Right: optional status (8 px dot + text) or nothing.
- Body: y 48, h 166. Lists show 7 rows; cards show 3.
- Bottom hint band: y 214, h 26. B label left, Y label right, optional reading-progress bar in the middle.

## Tokens (theme.rs, `const Rgb565`)
BG #0f1420, TEXT #f3f1ea, HINT #c9d2e6, MUTED #9aa6bf, DIM #6b7894, SURFACE #1b2336, SURFACE_DONE #151c2c,
BORDER #2c3852, TRACK #2a3550, AMBER #ffb454 (the selection), INK #0f1420 (text on amber), INK_LABEL #5a3d00
(label on amber), MINT #6ee7b7 (ready, done), CORAL #ff8a7a (demo / warning), ORANGE #ff9f43 (reading progress).
Meaning: amber = selected, mint = ok/sent, coral = demo warning, orange = how far through the text you are.

## Modular pieces (one module each, one commit each, host tests with embedded-graphics `MockDisplay`)
Each widget is a small struct of borrowed data with `draw(&self, target) -> Result<(), Target::Error>`; no `bool`
parameters (use enums); no heap; every string length bounded and truncated by a defined rule, never panicking.
1. `HintBands { a, b, x, y: Option<&str> }`: both bands. Labels MUTED-on-BG style = HINT colour, plain text.
2. `Header { path: &[&str], status: Option<Status> }`; `Status` = Ready/Unlocked (mint dot), Typing/Locked
   (amber dot), Demo (coral dot), Sent(text) (mint check, e.g. "all sent", "1/3 sent").
3. `Card { badge: Badge, label, value, state: CardState }`: h 52, margin x 6, gap 5, radius 8, 1 px border.
   `CardState` = Normal | Selected (AMBER fill and border, INK text, INK_LABEL label) | Done (SURFACE_DONE, MUTED text).
   Text starts x 38; value fits 18 columns (decide: truncate with "~" or scroll).
4. `Badge`: circle, number (22 px in cards, 20 px in manual pills) or icon (30 px, Home cards) or mint check when done.
5. `CardProgress { fraction }`: 3 px bar along the bottom of the typing card (left 38, right 8, bottom 2).
6. `ListRow { text, state }` (Normal | Selected | Muted): h 22, margin 0 8 0 6, radius 6; list body has 6 px top padding.
7. `ListScrollBar { total, first_visible, visible }`: 3 px wide at x 235, top 54, h 154, TRACK + MUTED thumb sized by
   `visible/total` (min thumb height 8). Only drawn when total > visible.
8. `TextPanel { lines window, footer }`: x 6, w 228, h 146, padding 6/8, radius 8, SURFACE, 1 px BORDER; footer line
   (MUTED, x 14) such as "241 chars, about 4 s". Scrolls a whole line at a time (A up, B down).
9. `ReadingProgress { fraction_viewed }`: pill x 64..176, y 224, h 6, radius 3, TRACK with ORANGE fill. Used by the
   text item and the manual only (the logins list keeps "3 of 12"). fraction = (offset + window) / total.
10. `NoticePanel { title, lines }`: x 6, y 50, w 228, h 162, radius 8, SURFACE, 1 px CORAL border, title bold CORAL.
11. `PinEntry`: Lock screen, 8 slots (filled amber / empty TRACK) and "3 of 8"; see `OptB-Lock.dc.html` for sizes.
12. Manual blocks: `Heading` (MINT, bold), `TextLine`, `StepPill` (h 28, margin 0 6 3, radius 8, badge 20),
    `KeyDiagram` (dashed frame 216x104 radius 10, corner labels with letters). The manual is ONE scrolling document
    (about 600 px tall), scrolled by pixel offset in steps of about 146 px, with `ReadingProgress` (no right scroll bar).
Screens are then just compositions: `Lock`, `Home`, `LoginsList`, `LoginDetail`, `TextItem`, `Manual`, `DemoNotice`.
Borrow the existing `QuickMenu::draw<Target>` shape: generic `DrawTarget<Color = Rgb565>`, state in `QuickMenu`,
widgets stateless. Keep each function under 30 lines (clippy.toml).

## Behaviour that differs from the current code
- Home has a third item, "How to use". Y on Home locks. Hints name the action ("type user", "type tab", "type pass",
  "stop", "down", "back", "lock"); a hidden hint means the button does nothing (A on the first item, B on the last).
- Login detail: three cards (username, tab, password). After each send the selection walks to the next card and
  wraps from password back to username, so a whole login is X, X, X. Header status: "ready" -> "1/3 sent" -> "all sent";
  "typing" while sending (X says "stop"; any key stops). "Show password" has no row in B yet (decide where it goes).
- Demo mode (no vault yet): two built-in, read-only examples (one login, one text item), a one-time notice, a coral
  "demo" status on every screen, no PIN. Examples go away once a real entry exists (owner to confirm).
  The notice must not suggest typing INTO the device: it only types OUT to the computer.
- Not designed in B yet (use page A as a guide): empty lists, "can't type this", "no computer found", wrong PIN,
  text-item typing progress, "show password".

## Suggested order of work
1. `theme.rs` + `layout.rs` constants and a colour helper (no `as` casts; build Rgb565 from const channels).
2. `HintBands`, `Header`, `ListRow` + `ListScrollBar`, then `Card`/`Badge`, then `TextPanel`/`ReadingProgress`.
3. Rebuild screens one at a time on top, each with MockDisplay tests, keeping `ci/check-all.sh` green.
4. Update STATUS.md in the same commit as each feature. Measure the stack (`llvm-objdump`, see CLAUDE.md) if frames grow.
