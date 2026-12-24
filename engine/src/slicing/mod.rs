//! From plain plates to a slicer project: the installed slicer's presets
//! ([`presets`], OrcaSlicer's packed ones read by [`opc`]), the project writer
//! ([`write`]), where the project is saved ([`save`]), the checks a plate has to
//! pass to print ([`check`]), the printers that can print it ([`fit`]) and the
//! filaments that cannot share it ([`heat`]). Writer and checks agree on which
//! parts are one print (`pieces`).
//!
//! A plate here is the reader's [`Plate`](crate::parsing::slicer::Plate),
//! its parts in mm with the bed's center at x = 0, y = 0 and the bed surface
//! at z = 0.

mod area;
pub mod check;
pub mod fit;
pub mod heat;
pub mod opc;
mod pieces;
mod place;
pub mod presets;
pub mod save;
mod tower;
pub mod write;
