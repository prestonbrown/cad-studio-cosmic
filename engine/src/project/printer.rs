//! A project's printer: how it is stored and remembered.

use std::collections::BTreeMap;
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

use crate::parsing::Part;
use crate::printers::{Printer, PrinterSource};
use crate::project::folder::output_dir;
use crate::project::plates::plain_plates;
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
    Ok(printer.filter(has_bed))
}

/// [`lenient`], with the default for a value of another shape.
pub(crate) fn lenient_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    Ok(lenient(deserializer)?.unwrap_or_default())
}

/// A plate's own printer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlatePrinter {
    pub printer: Printer,
    /// How many filaments it can load at once.
    #[serde(default, rename = "filamentSlots", deserialize_with = "lenient")]
    pub slots: Option<u8>,
}

/// The plates' printers, less the entries that cannot be read.
pub(crate) fn readable_plates<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, PlatePrinter>, D::Error>
where
    D: Deserializer<'de>,
{
    let entries: BTreeMap<String, serde_json::Value> = lenient_or_default(deserializer)?;
    Ok(entries
        .into_iter()
        .filter_map(|(file, value)| Some((file, serde_json::from_value(value).ok()?)))
        .filter(|(_, own): &(_, PlatePrinter)| has_bed(&own.printer))
        .collect())
}

fn has_bed(printer: &Printer) -> bool {
    (printer.bed.iter()).all(|side| side.is_finite() && *side > 0.0)
}

/// The printer the plain plate `file` prints on, one of `plates`: its own,
/// else the project's. A plate that is alone has none of its own.
pub fn of_plate<'a>(
    metadata: &'a ProjectMetadata,
    file: &str,
    plates: usize,
) -> Option<(&'a Printer, u8)> {
    own_of_plate(metadata, file, plates).or_else(|| of(metadata))
}

/// The printer chosen for the plain plate `file` alone.
pub fn own_of_plate<'a>(
    metadata: &'a ProjectMetadata,
    file: &str,
    plates: usize,
) -> Option<(&'a Printer, u8)> {
    let own = metadata.plate_printers.get(file).filter(|_| plates > 1)?;
    Some((&own.printer, slots_or_default(own.slots, &own.printer)))
}

/// The printers of the plates that have their own, by file name.
pub fn own_of_plates(metadata: &ProjectMetadata) -> BTreeMap<String, (Printer, u8)> {
    (metadata.plate_printers.iter())
        .map(|(file, own)| {
            let slots = slots_or_default(own.slots, &own.printer);
            (file.clone(), (own.printer.clone(), slots))
        })
        .collect()
}

/// Give the plate `file` a printer of its own, or with `None` the project's.
pub fn choose_for_plate(
    project_root: &Path,
    file: &str,
    printer: Option<(&Printer, u8)>,
) -> Result<(), ProjectStoreError> {
    update_metadata(project_root, |metadata| {
        match printer {
            Some((printer, slots)) => metadata.plate_printers.insert(
                file.to_string(),
                PlatePrinter {
                    printer: printer.clone(),
                    slots: Some(slots),
                },
            ),
            None => metadata.plate_printers.remove(file),
        };
    })
    .map(drop)
}

/// Open the project in the slicer without asking for a printer from now on.
pub fn open_without(project_root: &Path) -> Result<(), ProjectStoreError> {
    update_metadata(project_root, |metadata| {
        metadata.opens_without_printer = true
    })
    .map(drop)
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

/// Whether two stored printers are one. A copy of a slicer's preset can be
/// older than another; one entered by hand is what was typed.
pub fn same(one: &Printer, other: &Printer) -> bool {
    match one.source {
        PrinterSource::Preset { .. } => key(one) == key(other),
        PrinterSource::Manual => one == other,
    }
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

    /// Keep the number of filaments, unless it is the printer's own and none
    /// was set before.
    fn remember_slots(&mut self, printer: &Printer, slots: u8) {
        let key = key(printer);
        if slots != default_slots(printer) || self.printer_slots.contains_key(&key) {
            self.printer_slots.insert(key, slots);
        }
    }

    /// The number of filaments the user set for this printer.
    pub fn slots_set_for(&self, printer: &Printer) -> Option<u8> {
        self.printer_slots.get(&key(printer)).copied()
    }

    /// Make `printer` the one of every project without its own.
    pub fn set_default_printer(&mut self, printer: Option<(&Printer, u8)>) {
        self.printer_model = printer.map(|(printer, _)| printer.name.clone());
        self.default_printer = printer.map(|(printer, _)| printer.clone());
        self.default_printer_slots = printer.map(|(_, slots)| slots);
        if let Some((printer, slots)) = printer {
            self.remember_slots(printer, slots);
        }
    }

    /// The printer of every project without its own, with its filaments.
    pub fn default_printer(&self) -> Option<(&Printer, u8)> {
        let printer = self.default_printer.as_ref()?;
        Some((
            printer,
            slots_or_default(self.default_printer_slots, printer),
        ))
    }

    /// What the design agent is told about the default printer.
    pub fn default_briefing(&self) -> Option<String> {
        self.default_printer()
            .map(|(printer, slots)| briefing(printer, slots))
            .or_else(|| self.printer_model.clone())
    }

    /// Keep the printer chosen and its filaments for new projects.
    pub fn remember_printer(&mut self, printer: &Printer, slots: u8) {
        self.remember_slots(printer, slots);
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

/// What the design agent is told about the plates with a printer of their
/// own, on one line; empty without any.
pub fn plates_briefing(project_root: &Path, metadata: &ProjectMetadata) -> String {
    if metadata.plate_printers.is_empty() {
        return String::new();
    }
    let plates = plain_plates(&output_dir(project_root));
    let lines: Vec<String> = plates
        .iter()
        .filter_map(|(path, _)| {
            let file = path.file_name()?.to_str()?;
            let (printer, slots) = own_of_plate(metadata, file, plates.len())?;
            Some(format!("{file} is printed on {}", briefing(printer, slots)))
        })
        .collect();
    lines.join("; ")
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
        metadata.opens_without_printer = false;
    })
    .map(drop)
}
