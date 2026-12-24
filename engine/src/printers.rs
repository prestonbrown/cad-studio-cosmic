//! The printers a project can be made for: those set up in the slicers
//! installed on this machine, and ones the user describes by hand.
//!
//! A slicer's settings are in `~/.config/<slicer>`, or in the same place
//! inside its Flatpak. Of the settings file, which also holds access codes
//! and account data, only the name of the user's preset folder and the list
//! of printer models set up are read.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::parsing::slicer::bed_outline;
use crate::project::materials::Materials;
use crate::slicing::presets::{
    PresetError, PresetLibrary, Target, VendorDir, copy_profiles, profile_dirs, system_profile_dirs,
};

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

/// Where the slicers' files are looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    /// The user's home, where their settings and own Flatpak installs are.
    pub home: PathBuf,
    /// The root the system-wide installs are looked for under.
    pub system: PathBuf,
    /// Inside a Flatpak, where the host's system-wide presets are copied to
    /// be read: a folder the host sees at the same path.
    pub host_copy: Option<PathBuf>,
}

/// The settings file's keys that are read; everything else in it is skipped.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Settings {
    app: AppSettings,
    models: Vec<ModelSetUp>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AppSettings {
    preset_folder: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ModelSetUp {
    vendor: String,
    model: String,
    /// The nozzle variants set up, as "0.4;0.6".
    nozzle_diameter: String,
}

impl Slicer {
    /// The name of its settings folder and file.
    fn folder(self) -> &'static str {
        match self {
            Slicer::BambuStudio => "BambuStudio",
            Slicer::OrcaSlicer => "OrcaSlicer",
        }
    }
}

/// The slicer's settings folder: of those there are, the one whose settings
/// file was written last.
fn config_dir(slicer: Slicer, home: &Path) -> Option<PathBuf> {
    let name = slicer.folder();
    let flatpaks = std::fs::read_dir(home.join(".var/app"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|app| app.path().join("config").join(name));
    let mut dirs: Vec<PathBuf> = std::iter::once(home.join(".config").join(name))
        .chain(flatpaks)
        .filter(|dir| dir.is_dir())
        .collect();
    dirs.sort();
    dirs.into_iter().max_by_key(|dir| {
        std::fs::metadata(dir.join(format!("{name}.conf")))
            .and_then(|file| file.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH)
    })
}

fn settings(slicer: Slicer, config: &Path) -> Settings {
    let path = config.join(format!("{}.conf", slicer.folder()));
    // the slicer writes a checksum line after the JSON; a failure is not
    // reported, since its text could quote the file
    std::fs::read(path)
        .ok()
        .and_then(|bytes| {
            serde_json::Deserializer::from_slice(&bytes)
                .into_iter::<Settings>()
                .next()?
                .ok()
        })
        .unwrap_or_default()
}

/// Bambu Studio's presets as installed, which fill in what its settings
/// folder does not hold.
pub fn installed_profiles(places: &Places) -> Option<PathBuf> {
    // every window of the app shares the copy of the host's presets
    static COPY: Mutex<()> = Mutex::new(());
    let _copy = COPY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(installed) = profile_dirs(&places.home, &places.system)
        .into_iter()
        .next()
    {
        return Some(installed);
    }
    let into = places.host_copy.as_ref()?;
    // a copy that cannot be refreshed still serves
    copy_profiles(&system_profile_dirs(&places.system), into);
    into.join("BBL").is_dir().then(|| into.clone())
}

fn library(slicer: Slicer, places: &Places) -> (PresetLibrary, Settings) {
    let config = config_dir(slicer, &places.home);
    let set_up = config
        .as_deref()
        .map(|config| settings(slicer, config))
        .unwrap_or_default();
    let system = config.as_ref().map(|config| config.join("system"));
    let install = match slicer {
        Slicer::BambuStudio => installed_profiles(places),
        Slicer::OrcaSlicer => None,
    };
    let wanted: Vec<String> = std::iter::once("BBL".to_string())
        .chain(set_up.models.iter().map(|model| model.vendor.clone()))
        .collect();
    let dirs: Vec<VendorDir> = system
        .iter()
        .map(|dir| VendorDir { dir, only: None })
        .chain(install.iter().map(|dir| VendorDir {
            dir,
            only: Some(&wanted),
        }))
        .collect();
    let folder = Path::new(&set_up.app.preset_folder);
    let folder = match folder.components().collect::<Vec<_>>()[..] {
        [std::path::Component::Normal(_)] => folder,
        _ => Path::new("default"),
    };
    let user = config
        .as_ref()
        .map(|config| config.join("user").join(folder));
    (PresetLibrary::load(slicer, &dirs, user.as_deref()), set_up)
}

/// What a printer preset says about its printer; `None` when it names no bed.
fn printer(library: &PresetLibrary, slicer: Slicer, name: &str) -> Option<Printer> {
    let preset = library.machine(name).ok()?;
    let items = |key: &str| {
        preset
            .strings(key)
            .into_iter()
            .flat_map(|item| item.split(','))
            .map(str::trim)
            .collect::<Vec<_>>()
    };
    let numbers = |key: &str| {
        items(key)
            .into_iter()
            .filter_map(|item| item.parse::<f64>().ok())
            .filter(|number| number.is_finite() && *number > 0.0)
            .collect::<Vec<_>>()
    };
    Some(Printer {
        source: PrinterSource::Preset {
            slicer,
            preset: name.to_string(),
        },
        name: name.to_string(),
        bed: bed_outline(items("printable_area").into_iter())?.size,
        height: numbers("printable_height").first().copied(),
        nozzles: numbers("nozzle_diameter"),
        filaments: Vec::new(),
    })
}

/// The printers set up in the slicers installed here: the user's own presets
/// first, then the vendors' of the models set up, each group by name. A name
/// both slicers have is listed once, from Bambu Studio for a Bambu printer
/// and from OrcaSlicer for any other. Reads the disk, so call it off the UI
/// thread.
pub fn installed(places: &Places) -> Vec<Printer> {
    find(places).printers
}

/// A vendor's presets a slicer has that could not be read, as after an update
/// to a newer format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unreadable {
    pub slicer: Slicer,
    pub vendor: String,
}

/// What a look for printers came to. No printers and nothing unreadable means
/// no slicer with a printer set up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    pub printers: Vec<Printer>,
    pub unreadable: Vec<Unreadable>,
}

/// [`installed`], saying too what could not be read.
pub fn find(places: &Places) -> Found {
    let mut unreadable = Vec::new();
    // (a vendor's preset, not the slicer to prefer, the printer)
    let mut found: Vec<(bool, bool, Printer)> = Vec::new();
    for slicer in [Slicer::OrcaSlicer, Slicer::BambuStudio] {
        let (library, set_up) = library(slicer, places);
        unreadable.extend(library.unreadable().map(|vendor| Unreadable {
            slicer,
            vendor: vendor.to_string(),
        }));
        let mut names: Vec<(bool, &str)> =
            library.user_printers().map(|name| (false, name)).collect();
        for model in &set_up.models {
            let variants: Vec<&str> = model.nozzle_diameter.split(';').collect();
            names.extend(
                library
                    .model_printers(&model.vendor, &model.model, &variants)
                    .into_iter()
                    .map(|name| (true, name)),
            );
        }
        let printers: Vec<(bool, Printer)> = names
            .into_iter()
            .filter_map(|(stock, name)| Some((stock, printer(&library, slicer, name)?)))
            .collect();
        let types =
            library.filament_types_of(printers.iter().map(|(_, printer)| printer.name.as_str()));
        for ((stock, mut printer), filaments) in printers.into_iter().zip(types) {
            printer.filaments = filaments;
            let bambu = library.printer_vendor(&printer.name) == Some("BBL");
            let other = bambu != (slicer == Slicer::BambuStudio);
            found.push((stock, other, printer));
        }
    }
    found.sort_by_cached_key(|(stock, other, printer)| {
        (
            *stock,
            printer.name.to_lowercase(),
            printer.name.clone(),
            *other,
        )
    });
    let mut listed = HashSet::new();
    let printers = found
        .into_iter()
        .filter(|(_, _, printer)| listed.insert(printer.name.clone()))
        .map(|(_, _, printer)| printer)
        .collect();
    Found {
        printers,
        unreadable,
    }
}

/// Everything a project for the printer of `source` says about how to print
/// it. Reads the disk, so call it off the UI thread.
pub fn target(
    source: &PrinterSource,
    places: &Places,
    materials: &Materials,
) -> Result<Target, PresetError> {
    match source {
        PrinterSource::Manual => Err(PresetError::Manual),
        PrinterSource::Preset { slicer, preset } => {
            library(*slicer, places).0.target_in(preset, materials)
        }
    }
}
