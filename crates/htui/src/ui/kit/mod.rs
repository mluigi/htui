//! The shared parts every tab draws with (MOD-115): the pane frame, list rows, key chips, status
//! glyphs, empty states, the modal frame, form rows, the filter band, display labels, text and
//! scrolling.
//! Styles come from [`Theme`](crate::ui::Theme) roles only, and key labels arrive already resolved
//! from [`Keys`](crate::keys::Keys), so nothing here names a colour or a chord.
//!
//! Task 0 of M1 declares the surface; each submodule's body is filled in by its own task. M3's
//! Task 0 adds `form`, `filter` and `label` (filled by M3 Tasks 1 and 2) and `text`. M4's
//! Task 0 adds `scroll`, the scroll state and list window the Backlog lent other tabs; Task 2
//! adds `rule`, the titled rule a part drawn inside a pane opens with. MOD-117 M2 adds `wizard`,
//! the step machine and crumb line of a wizard drawn in a pane. MOD-118 M3 adds `compose`, the
//! compose modal's frame and rewrite turn a new requirement (and, with MOD-119, a new item) is
//! written in.

pub mod chips;
pub mod compose;
pub mod empty;
pub mod filter;
pub mod form;
pub mod label;
pub mod list;
pub mod modal;
pub mod pane;
pub mod rule;
pub mod scroll;
pub mod status;
pub mod text;
pub mod wizard;
