//! The print plate files under `output/`: plain plates (`plate.3mf`,
//! `plate-2.3mf`, …), each holding one plate, and slicer projects, each
//! holding several. Finding them reads no geometry.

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
/// from the manifest (empty without one). Unlike [`discover`], no file is
/// read, so one that cannot be is listed too.
pub fn plain_plates(output_dir: &Path) -> Vec<(PathBuf, String)> {
    let Ok(entries) = std::fs::read_dir(output_dir) else {
        return Vec::new();
    };
    let titles = titles(output_dir);
    let mut found: Vec<(u32, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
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

/// The plate files in `output_dir`: plain plates in numeric order, then
/// slicer projects by name. A file that cannot be read is left out. The
/// manifest's `plates` give plain plates their names.
pub fn discover(output_dir: &Path) -> Vec<PlateFile> {
    let Ok(entries) = std::fs::read_dir(output_dir) else {
        return Vec::new();
    };
    let titles = titles(output_dir);
    let mut found: Vec<(Option<u32>, PlateFile)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            if !folder::is_plate_file(name) || !path.is_file() {
                return None;
            }
            let number = folder::plate_number(name);
            let file = BufReader::new(File::open(&path).ok()?);
            let mut zip = zip::ZipArchive::new(file).ok()?;
            let (kind, plates) = match number {
                Some(_) => (PlateKind::Plain, vec![title_of(&titles, &path)]),
                None => (
                    PlateKind::SlicerProject,
                    slicer_plate_names(&mut zip).ok()??,
                ),
            };
            Some((number, PlateFile { path, kind, plates }))
        })
        .collect();
    // numbered files sort ahead of the projects
    found.sort_by(|(a, x), (b, y)| (a.is_none(), a, &x.path).cmp(&(b.is_none(), b, &y.path)));
    found.into_iter().map(|(_, file)| file).collect()
}
