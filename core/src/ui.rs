//! Everything that draws the interface (UI design B, `docs/ui-design-b.md`) and nothing that
//! decides: colours and geometry, the stateless widgets, the larger pieces made of them, the
//! on-device guide, and the in-memory frame they are drawn into. The menu's state and keys are
//! in [`crate::quick_menu`], which composes these into screens.

pub mod cards;
pub mod framebuffer;
pub mod layout;
pub mod manual;
pub mod theme;
pub mod widgets;
