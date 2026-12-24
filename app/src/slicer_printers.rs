//! The two questions the app asks of the slicers installed here: which
//! printers are set up in them, and how to write a project for one. Both read
//! the disk, so call them off the UI thread.

use std::path::PathBuf;

use engine::printers::installed_profiles;
pub use engine::printers::{Found, Places, find, target};
use engine::slicing::presets::{PresetError, PresetLibrary};

/// This user's slicer files on this machine.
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

/// Bambu Studio's presets; `None` when there are none to be found.
pub fn bambu_library(places: &Places) -> Option<Result<PresetLibrary, PresetError>> {
    let profiles = installed_profiles(places)?;
    Some(PresetLibrary::open(&profiles))
}
