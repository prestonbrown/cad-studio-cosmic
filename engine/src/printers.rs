//! The printers a project can be made for: those set up in the slicers
//! installed on this machine, and ones the user describes by hand.

use serde::{Deserialize, Serialize};

/// A slicer whose printers and settings the app can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Slicer {
    BambuStudio,
    OrcaSlicer,
}

/// Where a printer's settings come from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum PrinterSource {
    /// A printer preset of a slicer, by its name there.
    Preset { slicer: Slicer, preset: String },
    /// Described by the user, with no slicer settings behind it.
    Manual,
}

/// A printer and what it can do. A project keeps a copy of its printer, so
/// the bed and limits hold on a machine without that slicer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Printer {
    pub source: PrinterSource,
    /// What the user calls it: the preset's name, or the name they typed.
    pub name: String,
    /// Width and depth of the bed, in mm.
    pub bed: [f64; 2],
    /// Printable height in mm, when known.
    pub height: Option<f64>,
    /// The diameter of each nozzle, in mm.
    pub nozzles: Vec<f64>,
    /// The filament types there are presets for ("PLA", "PETG"), sorted;
    /// empty when unknown.
    #[serde(default)]
    pub filaments: Vec<String>,
}
