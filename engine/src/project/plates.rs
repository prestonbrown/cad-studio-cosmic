//! The print plate files under `output/`: plain plates (`plate.3mf`,
//! `plate-2.3mf`, …), each holding one plate, and slicer projects, each
//! listing its own. Finding them reads no geometry.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use super::folder;
use super::manifest::{Manifest, PlateTitle};
use crate::parsing::slicer::slicer_plate_names;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlateKind {
    Plain,
    SlicerProject,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlateFile {
    pub path: PathBuf,
    pub kind: PlateKind,
    /// One entry per plate in the file; empty when the plate has no name.
    pub plates: Vec<String>,
}

impl PlateFile {
    pub fn file_name(&self) -> &str {
        self.path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
    }
}

/// The plain plates in `output_dir`, in numeric order, each with its title
/// from the manifest (empty without one). A slicer project saved under a
/// plate's number is not one. A file that cannot be read is listed too.
pub fn plain_plates(output_dir: &Path) -> Vec<(PathBuf, String)> {
    let Ok(entries) = std::fs::read_dir(output_dir) else {
        return Vec::new();
    };
    let titles = titles(output_dir);
    let mut found: Vec<(u32, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && !is_slicer_project(path))
        .filter_map(|path| {
            let number = folder::plate_number(path.file_name()?.to_str()?)?;
            Some((number, path))
        })
        .collect();
    found.sort();
    found
        .into_iter()
        .map(|(_, path)| {
            let title = title_of(&titles, &path);
            (path, title)
        })
        .collect()
}

fn titles(output_dir: &Path) -> Vec<PlateTitle> {
    Manifest::load(&output_dir.join(folder::MANIFEST))
        .map(|manifest| manifest.plates)
        .unwrap_or_default()
}

fn title_of(titles: &[PlateTitle], path: &Path) -> String {
    titles
        .iter()
        .find(|plate| Path::new(&plate.file).file_name() == path.file_name())
        .map(|plate| plate.title.clone())
        .unwrap_or_default()
}

/// What a look through an output folder finds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Listing {
    /// Plain plates and projects saved under their numbers, in numeric order,
    /// then the other slicer projects by name.
    pub files: Vec<PlateFile>,
    /// Files that may hold plates but cannot be read, as one half written.
    pub unreadable: Vec<PathBuf>,
}

/// Look through `output_dir`. A file is a slicer project when it lists
/// plates, whatever its name. The manifest's `plates` give plain plates
/// their names.
pub fn list(output_dir: &Path) -> Listing {
    let mut listing = Listing::default();
    let Ok(entries) = std::fs::read_dir(output_dir) else {
        return listing;
    };
    let titles = titles(output_dir);
    let mut found: Vec<(Option<u32>, PlateFile)> = Vec::new();
    for path in entries.flatten().map(|entry| entry.path()) {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !folder::is_plate_file(name) || !path.is_file() {
            continue;
        }
        let number = folder::plate_number(name);
        let (kind, plates) = match plate_names(&path) {
            Ok(Some(names)) => (PlateKind::SlicerProject, names),
            Ok(None) if number.is_some() => (PlateKind::Plain, vec![title_of(&titles, &path)]),
            // a 3MF that is neither is nothing to print
            Ok(None) => continue,
            Err(()) => {
                listing.unreadable.push(path);
                continue;
            }
        };
        found.push((number, PlateFile { path, kind, plates }));
    }
    // numbered files sort ahead of the others
    found.sort_by(|(a, x), (b, y)| (a.is_none(), a, &x.path).cmp(&(b.is_none(), b, &y.path)));
    listing.files = found.into_iter().map(|(_, file)| file).collect();
    listing
}

/// The files of [`list`] that can be read.
pub fn discover(output_dir: &Path) -> Vec<PlateFile> {
    list(output_dir).files
}

/// Whether the 3MF at `path` is a slicer project; `false` for one that cannot
/// be read.
pub fn is_slicer_project(path: &Path) -> bool {
    matches!(plate_names(path), Ok(Some(_)))
}

/// The plate names a slicer project lists, `None` for any other 3MF.
fn plate_names(path: &Path) -> Result<Option<Vec<String>>, ()> {
    let file = BufReader::new(File::open(path).map_err(drop)?);
    let mut zip = zip::ZipArchive::new(file).map_err(drop)?;
    slicer_plate_names(&mut zip).map_err(drop)
}
