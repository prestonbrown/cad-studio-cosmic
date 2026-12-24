//! A project's printer: how it is stored and remembered.

use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

use crate::parsing::Part;
use crate::printers::Printer;
use crate::project::store::{ProjectMetadata, ProjectStoreError, update_metadata};
use crate::settings::{PrinterType, Settings};
use crate::slicing::check::TOLERANCE;

/// The most filaments a printer can be set to load at once.
pub const MAX_SLOTS: u8 = 16;

/// A part that reaches above what the printer can print.
#[derive(Debug, Clone, PartialEq)]
pub struct TooTall {
    pub part: String,
    /// How far, in mm, it reaches above the printable height.
    pub by: f32,
}

/// The parts of a plate, bed surface at z = 0, that reach above `height`.
pub fn too_tall(parts: &[Part], height: f64) -> Vec<TooTall> {
    parts
        .iter()
        .filter_map(|part| {
            let by = part.aabb()?.max[2] - height as f32;
            (by > TOLERANCE).then(|| TooTall {
                part: part.name.clone(),
                by,
            })
        })
        .collect()
}

/// A stored value that reads as none when it is not of this shape, so that
/// one bad value never takes its whole file with it.
pub(crate) fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// [`lenient`] for a printer, which also needs a bed to be one.
pub(crate) fn readable<'de, D>(deserializer: D) -> Result<Option<Printer>, D::Error>
where
    D: Deserializer<'de>,
{
    let printer: Option<Printer> = lenient(deserializer)?;
    Ok(printer.filter(|printer| {
        printer
            .bed
            .iter()
            .all(|side| side.is_finite() && *side > 0.0)
    }))
}

/// The printer a project is made for, with the filaments it loads.
pub fn of(metadata: &ProjectMetadata) -> Option<(&Printer, u8)> {
    let printer = metadata.printer.as_ref()?;
    Some((printer, slots_or_default(metadata.filament_slots, printer)))
}

/// What tells one printer from another.
pub fn key(printer: &Printer) -> String {
    serde_json::to_string(&(&printer.source, &printer.name)).unwrap_or_default()
}

/// How many filaments a printer loads at once unless the user says.
pub fn default_slots(printer: &Printer) -> u8 {
    printer.nozzles.len().clamp(1, MAX_SLOTS as usize) as u8
}

/// `slots` if it is a number a printer can be set to, else the printer's own.
pub fn slots_or_default(slots: Option<u8>, printer: &Printer) -> u8 {
    slots
        .filter(|slots| (1..=MAX_SLOTS).contains(slots))
        .unwrap_or_else(|| default_slots(printer))
}

impl Settings {
    /// The number of filaments last set for this printer, else its own.
    pub fn slots_for(&self, printer: &Printer) -> u8 {
        slots_or_default(self.printer_slots.get(&key(printer)).copied(), printer)
    }

    /// Keep the printer chosen and its filaments for new projects.
    pub fn remember_printer(&mut self, printer: &Printer, slots: u8) {
        self.printer_slots.insert(key(printer), slots);
        self.last_printer = Some(printer.clone());
    }
}

/// What the design agent is told about the project's printer, on one line.
/// The only words taken from the user's machine are the printer's name and
/// the filament types.
pub fn briefing(printer: &Printer, slots: u8) -> String {
    let clean = |text: &str| {
        text.split(|c: char| c.is_control() || c.is_whitespace())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let [width, depth] = printer.bed;
    let mut facts = vec![format!("bed {width} × {depth} mm")];
    if let Some(height) = printer.height {
        facts.push(format!("print height {height} mm"));
    }
    let nozzles: Vec<String> = printer.nozzles.iter().map(f64::to_string).collect();
    match nozzles.len() {
        0 => {}
        1 => facts.push(format!("one {} mm nozzle", nozzles[0])),
        count => facts.push(format!("{count} nozzles of {} mm", nozzles.join(" and "))),
    }
    if !printer.filaments.is_empty() {
        let types: Vec<String> = printer.filaments.iter().map(|t| clean(t)).collect();
        facts.push(format!("filament presets for {}", types.join(", ")));
    }
    facts.push(match slots {
        1 => "loads one filament at a time".to_string(),
        slots => format!("loads {slots} filaments at once"),
    });
    format!("{} ({})", clean(&printer.name), facts.join(", "))
}

/// The kind of printing the guidelines are written for: resin and powder are
/// the app's setting, and otherwise the filaments loaded decide.
pub fn printer_type(setting: PrinterType, slots: u8) -> PrinterType {
    match setting {
        PrinterType::Resin | PrinterType::Sls => setting,
        _ if slots > 1 => PrinterType::FdmMultiMaterial,
        _ => PrinterType::Fdm,
    }
}

/// Leave the project to the app-wide printer.
pub fn clear(project_root: &Path) -> Result<(), ProjectStoreError> {
    update_metadata(project_root, |metadata| {
        metadata.printer = None;
        metadata.filament_slots = None;
    })
    .map(drop)
}

/// Make `printer`, loading `slots` filaments, the project's.
pub fn choose(project_root: &Path, printer: &Printer, slots: u8) -> Result<(), ProjectStoreError> {
    update_metadata(project_root, |metadata| {
        metadata.printer = Some(printer.clone());
        metadata.filament_slots = Some(slots);
    })
    .map(drop)
}
