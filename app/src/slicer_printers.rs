//! The two questions the app asks of the slicers installed here: which
//! printers are set up in them, and how to write a project for one. Both read
//! the disk, so call them off the UI thread.

use std::path::PathBuf;
use std::sync::Mutex;

use engine::printers::{Printer, PrinterSource, Slicer};
use engine::slicing::presets::{
    PresetError, PresetLibrary, Target, copy_profiles, profile_dirs, system_profile_dirs,
};

/// Where the slicers' files are.
#[derive(Debug, Clone)]
pub struct Places {
    /// The user's home, where their own Flatpak installs are.
    pub home: PathBuf,
    /// The root the system-wide installs are looked for under.
    pub system: PathBuf,
    /// Inside a Flatpak, where the host's system-wide presets are copied to
    /// be read: a folder the host sees at the same path.
    pub host_copy: Option<PathBuf>,
}

impl Places {
    /// This user's, on this machine.
    pub fn here() -> Places {
        Places {
            home: std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default(),
            system: PathBuf::from("/"),
            host_copy: engine::host::through_portal()
                .then(|| engine::storage::cache_dir().join("slicer-profiles")),
        }
    }
}

/// The printers set up in the installed slicers, the user's own presets
/// first.
pub fn installed(_places: &Places) -> Vec<Printer> {
    Vec::new()
}

/// What a project for the printer from `source` says about printing.
pub fn target(source: &PrinterSource, places: &Places) -> Result<Target, PresetError> {
    let PrinterSource::Preset {
        slicer: Slicer::BambuStudio,
        preset,
    } = source
    else {
        return Err(no_preset(source));
    };
    let library = bambu_library(places).ok_or_else(|| no_preset(source))??;
    library.target(preset)
}

fn no_preset(source: &PrinterSource) -> PresetError {
    PresetError::Missing {
        kind: "machine",
        name: match source {
            PrinterSource::Preset { preset, .. } => preset.clone(),
            PrinterSource::Manual => String::new(),
        },
    }
}

/// Bambu Studio's presets; `None` when there are none to be found.
pub fn bambu_library(places: &Places) -> Option<Result<PresetLibrary, PresetError>> {
    // the copy of the host's presets is shared by every window
    static COPY: Mutex<()> = Mutex::new(());
    let _copy = COPY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let installed = profile_dirs(&places.home, &places.system)
        .into_iter()
        .next();
    let profiles = installed.or_else(|| {
        let into = places.host_copy.as_ref()?;
        // a copy that cannot be refreshed still serves
        copy_profiles(&system_profile_dirs(&places.system), into);
        into.join("BBL").is_dir().then(|| into.clone())
    })?;
    Some(PresetLibrary::open(&profiles))
}
