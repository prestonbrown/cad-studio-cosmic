//! The shared view kit every window and pane draws with.
//!
//! - [`tone`]: text and glyph colors by role (primary, secondary, …,
//!   accent, the status colors), resolved from the theme with one alpha
//!   table per backdrop.
//! - [`icon`]: the SF Symbols registry and the one icon constructor.
//! - [`surface`]: the material, cards, capsules, washes, dividers, and
//!   corner radii by COSMIC roundness class.
//! - [`segmented`]: the small segmented control.
//! - [`picker`]: the grouped Form's pop-up picker (value + up/down chevron).
//! - [`button`]: borderless icon/text buttons and the toolbar look.
//! - [`form`]: macOS's grouped Form — sections, rows, footers.
//! - [`content_unavailable`]: the empty-pane placeholder (glyph, title,
//!   description).
//! - [`keys`]: who gets the keys, under a sheet and with a menu open.
//! - [`code_block`]: upstream's `CodeBlock`, mono text with a copy button.
//! - [`slider`]: the small rail-and-knob slider of the overlay cards.
//!
//! The kit decides colors, radii and enablement; each caller lays out its
//! own view with them. Only what at least two views share lives here.

pub mod button;
pub mod code_block;
pub mod content_unavailable;
#[cfg(test)]
pub mod drawn;
pub mod form;
pub mod icon;
pub mod keys;
pub mod picker;
pub mod segmented;
pub mod slider;
pub mod surface;
pub mod tone;

pub use icon::Symbol;
pub use surface::Corner;
pub use tone::{Backdrop, Tone};

/// Space between the items of a pane's bottom bar (upstream's 8, widened to 12).
pub const BAR_ITEM_SPACING: f32 = 12.0;
