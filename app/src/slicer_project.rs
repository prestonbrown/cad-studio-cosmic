//! What "Open in Slicer" hands over, and to which slicer. A project made for
//! a printer of a slicer has its plain plates joined into a project for that
//! printer, one project for each printer when plates have their own. Without
//! one, Bambu Studio set as the slicer gets them joined for the app-wide
//! printer. Anything else opens as it is.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};

use engine::parsing::slicer::Plate;
use engine::parsing::threemf::parse_3mf;
use engine::printers::{Printer, PrinterSource, Slicer};
use engine::project::materials::Materials;
use engine::project::{folder, plates, printer, store};
use engine::slicer_apps::{self, SlicerApp};
use engine::slicing::fit::Needs;
use engine::slicing::heat;
use engine::slicing::presets::{PresetError, Target};
use engine::slicing::save::save_project;
use engine::slicing::write::{color_need, slot_colors, slots_with_parts, write_project};

use crate::filaments::{self, Excess};
use crate::slicer_printers::{self, Places};

/// The file picked to open and the settings that decide what becomes of it.
#[derive(Debug, Clone)]
pub struct Request {
    pub project_root: PathBuf,
    pub file: PathBuf,
    /// The desktop id of the slicer chosen in Settings.
    pub slicer: Option<String>,
    pub printer_model: Option<String>,
    /// The project's own printer and how many filaments it loads.
    pub printer: Option<(Printer, u8)>,
    /// The printers of the plates that have one of their own, by file name.
    pub plate_printers: BTreeMap<String, (Printer, u8)>,
    /// The filament type of each color.
    pub materials: Materials,
    /// Where the slicers' presets are.
    pub places: Places,
    /// The installed applications; `None` to have them listed.
    pub apps: Option<Vec<SlicerApp>>,
}

impl Request {
    /// The request for this user on this machine.
    pub fn new(
        project_root: PathBuf,
        file: PathBuf,
        slicer: Option<String>,
        printer_model: Option<String>,
        printer: Option<(Printer, u8)>,
        plate_printers: BTreeMap<String, (Printer, u8)>,
        materials: Materials,
    ) -> Request {
        Request {
            project_root,
            file,
            slicer,
            printer_model,
            printer,
            plate_printers,
            materials,
            places: slicer_printers::here(),
            apps: None,
        }
    }

    /// Whether a plate to be opened has no printer: none of its own, none of
    /// the project's and none set in Settings. Reads the plate files.
    pub fn lacks_printer(&self) -> bool {
        if self.printer.is_some() || self.app_wide_printer().is_some() || !self.opens_plates() {
            return false;
        }
        let plates = self.plates();
        (plates.iter()).any(|(path, _)| self.own(path, plates.len()).is_none())
    }

    /// The printer model the plates are joined for when the project has no
    /// printer, which only Bambu Studio's presets are looked up for.
    fn app_wide_printer(&self) -> Option<&str> {
        let bambu = |id: &str| id.to_lowercase().contains("bambu");
        self.slicer.as_deref().filter(|id| bambu(id))?;
        (self.printer_model.as_deref()).filter(|model| !model.trim().is_empty())
    }

    /// Whether the group's printer is the one named in Settings.
    fn is_app_wide(&self, group: &Group) -> bool {
        let name = group.printer.as_ref().map(|(printer, _)| &printer.name);
        name.is_some() && name == self.printer_model.as_ref()
    }

    /// Whether the file to open is one of the plain plates.
    fn opens_plates(&self) -> bool {
        let name = self.file.file_name().and_then(|name| name.to_str());
        name.and_then(folder::plate_number).is_some() && !plates::is_slicer_project(&self.file)
    }

    fn plates(&self) -> Vec<(PathBuf, String)> {
        plates::plain_plates(&folder::output_dir(&self.project_root))
    }

    /// The printer the plate at `path`, one of `plates`, has to itself. One
    /// that is alone has none.
    fn own(&self, path: &Path, plates: usize) -> Option<&(Printer, u8)> {
        let name = path.file_name()?.to_str()?;
        self.plate_printers.get(name).filter(|_| plates > 1)
    }
}

/// Plates that go to one printer.
struct Group {
    /// The plate opened when they cannot be joined.
    file: PathBuf,
    printer: Option<(Printer, u8)>,
    plates: Vec<(PathBuf, String)>,
    /// What tells its project's file from those of the other groups.
    name: Option<String>,
}

/// The plates by printer, in the order of each printer's first plate. A file
/// that is not a plain plate is a group of its own.
fn groups(request: &Request) -> Vec<Group> {
    let alone = || {
        vec![Group {
            file: request.file.clone(),
            printer: request.printer.clone(),
            plates: vec![(request.file.clone(), String::new())],
            name: None,
        }]
    };
    if !request.opens_plates() {
        return alone();
    }
    let mut groups: Vec<Group> = Vec::new();
    let plates = request.plates();
    let count = plates.len();
    for (path, title) in plates {
        let printer = request
            .own(&path, count)
            .or(request.printer.as_ref())
            .cloned();
        let same = |group: &&mut Group| match (&group.printer, &printer) {
            (Some((one, _)), Some((other, _))) => printer::same(one, other),
            (one, other) => one.is_none() && other.is_none(),
        };
        match groups.iter_mut().find(same) {
            Some(group) => {
                if path == request.file {
                    group.file = path.clone();
                }
                if let (Some((_, slots)), Some((_, more))) = (&mut group.printer, &printer) {
                    *slots = (*slots).max(*more);
                }
                group.plates.push((path, title));
            }
            None => groups.push(Group {
                file: path.clone(),
                printer,
                plates: vec![(path, title)],
                name: None,
            }),
        }
    }
    match groups.len() {
        0 => return alone(),
        1 => {}
        _ => name_apart(&mut groups, &request.project_root),
    }
    groups
}

/// Name each group after its printer, numbered where the files would be the
/// same: one printer can be set up in two slicers.
fn name_apart(groups: &mut [Group], root: &Path) {
    let mut taken = Vec::new();
    for group in groups {
        let Some((printer, _)) = &group.printer else {
            continue;
        };
        let numbered = (2..).map(|number| format!("{number} {}", printer.name));
        let name = std::iter::once(printer.name.clone())
            .chain(numbered)
            .find(|name| !taken.contains(&folder::slicer_project_path(root, Some(name))));
        taken.extend(
            name.as_deref()
                .map(|name| folder::slicer_project_path(root, Some(name))),
        );
        group.name = name;
    }
}

/// What the plate `file` needs of a printer, or without one the plates that
/// have none of their own; `None` when none can be read.
pub fn needs(project_root: &Path, file: Option<&str>) -> Option<Needs> {
    let metadata = store::load_metadata_or_new(project_root);
    let files = plates::plain_plates(&folder::output_dir(project_root));
    let count = files.len();
    let plates: Vec<Plate> = files
        .into_iter()
        .filter(|(path, _)| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            match file {
                Some(file) => name == file,
                None => printer::own_of_plate(&metadata, name, count).is_none(),
            }
        })
        .filter_map(|(path, name)| read_plate(&path, name))
        .collect();
    (!plates.is_empty()).then(|| Needs::of(&plates))
}

/// The colors that print, each a filament of the project opened in the
/// slicer, with the names of the parts in it: those of the plain plates, or
/// without any the model's. Reads the files.
pub fn colors(project_root: &Path) -> Vec<([u8; 3], Vec<String>)> {
    let mut plates: Vec<Plate> = plates::plain_plates(&folder::output_dir(project_root))
        .into_iter()
        .filter_map(|(path, name)| read_plate(&path, name))
        .collect();
    if plates.is_empty() {
        let model = folder::output_dir(project_root).join(folder::MODEL_3MF);
        plates.extend(read_plate(&model, String::new()));
    }
    slots_with_parts(&plates)
}

/// What the user is told about an opening.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// No printer model is set, so several plates could not be joined.
    PrinterNotSet,
    /// The printer model set names no one printer.
    PrinterUnknown,
    /// Bambu Studio's printer presets were not found.
    NoPresets,
    /// Joining failed.
    NotJoined,
    /// The project's printer is of a slicer that is not installed.
    SlicerMissing(Slicer),
    /// The project's printer is no longer among its slicer's presets.
    PresetMissing,
    /// Presets that may hold the printer are in a form that cannot be read.
    PresetsUnreadable,
    /// The slicer's launch did not come back.
    NotStarted,
    /// A plate has more colors than the printer loads.
    TooManyColors(Excess),
    /// Every plate fits the printer, but not all of them with the same
    /// filaments loaded.
    FilamentChanges,
    /// Of several plates for one of the printers, one was opened.
    PlatesLeft,
    /// The printer has no preset for these filament types.
    FilamentMissing(Vec<String>),
    /// Two filament types on one plate print at temperatures the slicer does
    /// not allow together.
    FilamentsClash([String; 2]),
}

/// Which plates an opening is for, where there are several.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub printer: Option<String>,
    /// The number and title of each plate opened.
    pub plates: Vec<(u32, String)>,
}

/// What there is to tell of one opening.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub share: Option<Share>,
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opening {
    pub file: PathBuf,
    pub notes: Vec<Note>,
    /// The desktop id of the application to open it with; `None` for the
    /// system default.
    pub slicer: Option<String>,
    /// `None` when it is the only one.
    pub share: Option<Share>,
}

/// The project written, and what there is to tell about its filaments.
type Joined = (PathBuf, Vec<Note>);

/// Why the file opens as it is.
enum Skip {
    /// There is nothing to join it with, or nothing to join it for.
    Quietly,
    Tell(Note),
}

/// The files to open for `request`, one for each printer, joining the plates
/// when that applies. Reads presets and plates and writes the projects, so
/// call it off the UI thread.
pub fn prepare(request: &Request) -> Vec<Opening> {
    let groups = groups(request);
    let several = groups.len() > 1;
    (groups.iter())
        .map(|group| prepare_group(request, group, several))
        .collect()
}

fn prepare_group(request: &Request, group: &Group, several: bool) -> Opening {
    let mut slicer = request.slicer.clone();
    let source = group.printer.as_ref().map(|(printer, _)| &printer.source);
    let joined = match source {
        // a slicer project of the user's opens as itself
        _ if plates::is_slicer_project(&group.file) => Err(Skip::Quietly),
        Some(source @ PrinterSource::Preset { slicer: wanted, .. }) => {
            let apps = match &request.apps {
                Some(apps) => apps.clone(),
                None => slicer_apps::installed(),
            };
            match app_for(*wanted, &apps, request.slicer.as_deref()) {
                Some(app) => {
                    slicer = Some(app);
                    join_for_printer(request, group, source)
                }
                None => Err(Skip::Tell(Note::SlicerMissing(*wanted))),
            }
        }
        // of the printers entered by hand only the one in Settings is looked
        // up by its name
        Some(PrinterSource::Manual) if !request.is_app_wide(group) => Err(Skip::Quietly),
        Some(PrinterSource::Manual) | None => join_for_setting(request, group),
    };
    let left = several && group.plates.len() > 1;
    let opened: Vec<_> = (group.plates.iter())
        .filter(|(path, _)| joined.is_ok() || *path == group.file)
        .map(|(path, title)| {
            let name = path.file_name().and_then(|name| name.to_str());
            let number = name.and_then(folder::plate_number).unwrap_or(1);
            (number, title.clone())
        })
        .collect();
    let (file, mut notes) = match joined {
        Ok(joined) => joined,
        Err(Skip::Quietly) if left => (group.file.clone(), vec![Note::PlatesLeft]),
        Err(Skip::Quietly) => (group.file.clone(), Vec::new()),
        Err(Skip::Tell(note)) => (group.file.clone(), vec![note]),
    };
    notes.extend(too_many_colors(group));
    let share = several.then(|| Share {
        printer: (group.printer.as_ref()).map(|(printer, _)| printer.name.clone()),
        plates: opened,
    });
    Opening {
        file,
        notes,
        slicer,
        share,
    }
}

/// The note on colors the group's printer cannot load. A slicer project of
/// the user's carries filaments of its own.
fn too_many_colors(group: &Group) -> Option<Note> {
    let (_, slots) = group.printer.as_ref()?;
    if plates::is_slicer_project(&group.file) {
        return None;
    }
    let plates: Vec<Plate> = (group.plates.iter())
        .filter_map(|(path, name)| read_plate(path, name.clone()))
        .collect();
    let need = color_need(&plates);
    let largest = need.plates.iter().copied().max().unwrap_or(0);
    filaments::excess(largest, *slots)
        .map(Note::TooManyColors)
        .or_else(|| filaments::excess(need.total, *slots).map(|_| Note::FilamentChanges))
}

/// Open what was prepared, one after the other, with `open`, which answers
/// whether the launch came back, and return everything there is to tell.
pub async fn hand_over<F: Future<Output = bool>>(
    openings: Vec<Opening>,
    mut open: impl FnMut(Option<String>, PathBuf) -> F,
) -> Vec<Told> {
    let mut told = Vec::new();
    for opening in openings {
        let mut notes = opening.notes;
        if !open(opening.slicer, opening.file).await {
            notes.push(Note::NotStarted);
        }
        told.push(Told {
            share: opening.share,
            notes,
        });
    }
    told
}

/// The installed application that is `wanted`: the one set in Settings if it
/// is, else the first.
fn app_for(wanted: Slicer, apps: &[SlicerApp], setting: Option<&str>) -> Option<String> {
    let mark = match wanted {
        Slicer::BambuStudio => "bambustudio",
        Slicer::OrcaSlicer => "orcaslicer",
    };
    let named = |text: &str| {
        let plain: String = text.chars().filter(char::is_ascii_alphanumeric).collect();
        plain.to_lowercase().contains(mark)
    };
    let mut found = apps.iter().filter(|app| named(&app.id) || named(&app.name));
    let first = found.clone().next();
    found
        .find(|app| Some(app.id.as_str()) == setting)
        .or(first)
        .map(|app| app.id.clone())
}

/// [`prepare`] on a blocking thread.
pub async fn prepare_off_thread(request: Request) -> Vec<Opening> {
    let file = request.file.clone();
    let slicer = request.slicer.clone();
    tokio::task::spawn_blocking(move || prepare(&request))
        .await
        .unwrap_or_else(|_| {
            vec![Opening {
                file,
                notes: vec![Note::NotJoined],
                slicer,
                share: None,
            }]
        })
}

/// The plates for the printer they have, one plate or several, so that the
/// slicer opens with that printer chosen.
fn join_for_printer(
    request: &Request,
    group: &Group,
    source: &PrinterSource,
) -> Result<Joined, Skip> {
    if !request.opens_plates() {
        return Err(Skip::Quietly);
    }
    let plates = read_plates(group)?;
    let materials = request.materials.only(&slot_colors(&plates));
    let target = slicer_printers::target(source, &request.places, &materials).map_err(|error| {
        Skip::Tell(match error {
            PresetError::Unreadable { .. } => Note::PresetsUnreadable,
            _ => Note::PresetMissing,
        })
    })?;
    save_joined(request, group, &plates, &target)
}

/// The plates for the printer named in Settings, when Bambu Studio is the
/// slicer set there.
fn join_for_setting(request: &Request, group: &Group) -> Result<Joined, Skip> {
    if !request.opens_plates() {
        return Err(Skip::Quietly);
    }
    let bambu = |id: &str| id.to_lowercase().contains("bambu");
    if !request.slicer.as_deref().is_some_and(bambu) {
        return Err(Skip::Quietly);
    }
    // with one plate nothing is left behind, so nothing needs saying
    let missed = |note| match group.plates.len() {
        0 | 1 => Skip::Quietly,
        _ => Skip::Tell(note),
    };
    let failed = |_| Skip::Tell(Note::NotJoined);
    let library = slicer_printers::bambu_library(&request.places)
        .ok_or_else(|| missed(Note::NoPresets))?
        .map_err(failed)?;
    let model = request
        .app_wide_printer()
        .ok_or_else(|| missed(Note::PrinterNotSet))?;
    let printer = library
        .find_printer(model)
        .ok_or_else(|| missed(Note::PrinterUnknown))?;
    let plates = read_plates(group)?;
    let materials = request.materials.only(&slot_colors(&plates));
    let target = library.target_in(printer, &materials).map_err(failed)?;
    save_joined(request, group, &plates, &target)
}

fn read_plates(group: &Group) -> Result<Vec<Plate>, Skip> {
    (group.plates.iter())
        .map(|(path, name)| read_plate(path, name.clone()))
        .collect::<Option<_>>()
        .ok_or(Skip::Tell(Note::NotJoined))
}

/// Write the group's plates as one project for `target`.
fn save_joined(
    request: &Request,
    group: &Group,
    plates: &[Plate],
    target: &Target,
) -> Result<Joined, Skip> {
    let bytes = write_project(plates, target).map_err(|_| Skip::Tell(Note::NotJoined))?;
    let wanted = folder::slicer_project_path(&request.project_root, group.name.as_deref());
    let project = save_project(&wanted, &bytes).map_err(|_| Skip::Tell(Note::NotJoined))?;
    let missing = &target.missing;
    let missing = (!missing.is_empty()).then(|| Note::FilamentMissing(missing.clone()));
    let clash = heat::clash(plates, target).map(Note::FilamentsClash);
    Ok((project, missing.into_iter().chain(clash).collect()))
}

fn read_plate(path: &Path, name: String) -> Option<Plate> {
    let parts = parse_3mf(&std::fs::read(path).ok()?).ok()?;
    Some(Plate { name, parts })
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::parsing::slicer::parse_slicer_project;
    use std::io::Write as _;

    const PROFILES: &str = ".local/share/flatpak/app/com.bambulab.BambuStudio/current/active/files/share/BambuStudio/profiles";

    /// The one opening of `request`.
    fn only(request: &Request) -> Opening {
        let mut openings = prepare(request);
        assert_eq!(openings.len(), 1);
        openings.remove(0)
    }

    fn preset(profiles: &Path, kind: &str, name: &str, json: &str) {
        let folder = profiles.join("BBL").join(kind);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{name}.json")), json).unwrap();
    }

    fn presets(profiles: &Path) {
        preset(
            profiles,
            "machine",
            "printer",
            r#"{"type": "machine", "name": "Bambu Lab P1S 0.4 nozzle", "instantiation": "true",
                "printer_model": "Bambu Lab P1S", "nozzle_diameter": ["0.4"],
                "printable_area": ["0x0", "200x0", "200x200", "0x200"],
                "default_print_profile": "fine", "default_filament_profile": ["pla"]}"#,
        );
        preset(profiles, "process", "fine", r#"{"name": "fine"}"#);
        preset(profiles, "filament", "pla", r#"{"name": "pla"}"#);
        std::fs::write(profiles.join("BBL.json"), r#"{"version": "2.0.0.0"}"#).unwrap();
    }

    /// A plain plate holding one triangle named `part`.
    fn plate(part: &str) -> Vec<u8> {
        let model = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
<resources><object id="1" name="{part}" type="model"><mesh><vertices>
<vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="10" z="0"/>
</vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources>
<build><item objectid="1"/></build></model>"#
        );
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("3D/3dmodel.model", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(model.as_bytes()).unwrap();
        zip.finish().unwrap().into_inner()
    }

    /// A plain plate of one triangle in `color`.
    fn colored_plate(color: &str) -> Vec<u8> {
        let model = format!(
            r##"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
<resources><basematerials id="2"><base name="c" displaycolor="{color}"/></basematerials>
<object id="1" type="model" pid="2" pindex="0"><mesh><vertices>
<vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="10" z="0"/>
</vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources>
<build><item objectid="1"/></build></model>"##
        );
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("3D/3dmodel.model", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(model.as_bytes()).unwrap();
        zip.finish().unwrap().into_inner()
    }

    /// A plain plate of a red and a blue triangle.
    fn two_colored_plate() -> Vec<u8> {
        let model = r##"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
<resources><basematerials id="2"><base name="r" displaycolor="#FF0000"/>
<base name="b" displaycolor="#0000FF"/></basematerials>
<object id="1" type="model" pid="2" pindex="0"><mesh><vertices>
<vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="10" z="0"/>
</vertices><triangles><triangle v1="0" v2="1" v3="2"/>
<triangle v1="0" v2="2" v3="1" pid="2" p1="1"/></triangles></mesh></object></resources>
<build><item objectid="1"/></build></model>"##;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("3D/3dmodel.model", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(model.as_bytes()).unwrap();
        zip.finish().unwrap().into_inner()
    }

    fn typed() -> Printer {
        Printer {
            source: PrinterSource::Manual,
            name: "Mine".into(),
            bed: [200.0, 200.0],
            height: None,
            nozzles: vec![0.4],
            filaments: Vec::new(),
        }
    }

    /// A project `Chest` with three plates, the middle one titled, and a
    /// request to open the first that meets every condition for joining.
    fn chest() -> (tempfile::TempDir, Request) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        presets(&home.join(PROFILES));
        let root = dir.path().join("Chest");
        let output = folder::output_dir(&root);
        std::fs::create_dir_all(&output).unwrap();
        for (file, part) in [
            ("plate-10.3mf", "third"),
            ("plate.3mf", "first"),
            ("plate-2.3mf", "second"),
            ("model.3mf", "model"),
        ] {
            std::fs::write(output.join(file), plate(part)).unwrap();
        }
        std::fs::write(
            output.join("manifest.json"),
            r#"{"plates": [{"file": "plate-2.3mf", "title": "Lids"}]}"#,
        )
        .unwrap();
        let request = Request {
            project_root: root,
            file: output.join("plate.3mf"),
            slicer: Some("com.bambulab.BambuStudio.desktop".into()),
            printer_model: Some("P1S".into()),
            printer: None,
            plate_printers: BTreeMap::new(),
            materials: Materials::default(),
            places: Places {
                home,
                system: dir.path().join("system"),
                host_copy: None,
            },
            apps: Some(Vec::new()),
        };
        (dir, request)
    }

    fn joined(opening: &Opening) -> Vec<(String, Vec<String>)> {
        let bytes = std::fs::read(&opening.file).unwrap();
        parse_slicer_project(&bytes)
            .unwrap()
            .expect("a slicer project")
            .plates
            .into_iter()
            .map(|plate| {
                let parts = plate.parts.into_iter().map(|part| part.name).collect();
                (plate.name, parts)
            })
            .collect()
    }

    fn as_it_is(request: &Request, note: Option<Note>) {
        assert_eq!(
            only(request),
            Opening {
                file: request.file.clone(),
                notes: note.into_iter().collect(),
                slicer: request.slicer.clone(),
                share: None,
            }
        );
        assert!(!folder::slicer_project_path(&request.project_root, None).exists());
    }

    #[test]
    fn all_plain_plates_are_joined_in_order_with_their_titles() {
        let (_dir, mut request) = chest();
        // whichever plain plate is in view
        request.file = request.file.with_file_name("plate-2.3mf");
        let opening = only(&request);
        assert_eq!(opening.notes, []);
        assert_eq!(
            opening.file,
            request.project_root.join(".cadstudio/slicer/Chest.3mf")
        );
        let plate = |name: &str, part: &str| (name.to_string(), vec![part.to_string()]);
        assert_eq!(
            joined(&opening),
            [
                plate("", "first"),
                plate("Lids", "second"),
                plate("", "third")
            ]
        );
    }

    #[test]
    fn a_file_that_is_not_a_plain_plate_opens_as_it_is() {
        let (_dir, mut request) = chest();
        for name in ["model.3mf", "project.3mf"] {
            request.file = request.file.with_file_name(name);
            as_it_is(&request, None);
        }
    }

    /// A slicer project saved under a plate's number.
    fn saved_project(path: &Path) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        zip.start_file(
            "Metadata/model_settings.config",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"<config><plate></plate></config>").unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn a_project_under_a_plates_number_opens_itself_and_is_left_out_of_the_join() {
        let (_dir, mut request) = chest();
        saved_project(&request.file);
        as_it_is(&request, None);

        request.file = request.file.with_file_name("plate-2.3mf");
        let names: Vec<_> = joined(&only(&request))
            .into_iter()
            .flat_map(|(_, parts)| parts)
            .collect();
        assert_eq!(names, ["second", "third"]);
    }

    #[test]
    fn only_bambu_studio_gets_the_plates_joined() {
        let (_dir, mut request) = chest();
        for slicer in [None, Some("orca-slicer.desktop")] {
            request.slicer = slicer.map(String::from);
            as_it_is(&request, None);
        }
        request.slicer = Some("BambuStudio.desktop".into());
        assert_ne!(only(&request).file, request.file);
    }

    /// Leave the project with its first plate alone.
    fn one_plate(request: &Request) {
        for name in ["plate-2.3mf", "plate-10.3mf"] {
            std::fs::remove_file(request.file.with_file_name(name)).unwrap();
        }
    }

    #[test]
    fn without_installed_presets_it_says_so_when_there_are_plates_to_miss() {
        let (_dir, mut request) = chest();
        request.places.home = request.places.home.join("nobody");
        as_it_is(&request, Some(Note::NoPresets));
        one_plate(&request);
        as_it_is(&request, None);
    }

    #[test]
    fn a_printer_not_set_or_not_known_is_told_when_there_are_plates_to_miss() {
        let (_dir, mut request) = chest();
        for (model, note) in [
            (None, Note::PrinterNotSet),
            (Some("  "), Note::PrinterNotSet),
            (Some("Prusa MK4"), Note::PrinterUnknown),
        ] {
            request.printer_model = model.map(String::from);
            as_it_is(&request, Some(note));
        }
        one_plate(&request);
        as_it_is(&request, None);
    }

    #[test]
    fn a_flatpak_joins_with_a_copy_of_the_hosts_presets() {
        let (dir, mut request) = chest();
        let home = std::mem::replace(&mut request.places.home, dir.path().join("nobody"));
        let copy = dir.path().join("cache/profiles");
        request.places.host_copy = Some(copy.clone());
        // nothing on the host and nothing copied before
        as_it_is(&request, Some(Note::NoPresets));
        // an earlier copy serves when the host's cannot be read again
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::rename(home.join(PROFILES), &copy).unwrap();
        let opening = only(&request);
        assert_eq!(opening.notes, []);
        assert_ne!(opening.file, request.file);
    }

    #[test]
    fn a_failure_opens_the_plate_and_says_so() {
        let (_dir, request) = chest();
        std::fs::write(request.file.with_file_name("plate-2.3mf"), b"half").unwrap();
        as_it_is(&request, Some(Note::NotJoined));

        let (_dir, request) = chest();
        preset(&request.places.home.join(PROFILES), "process", "bad", "{");
        as_it_is(&request, Some(Note::NotJoined));

        let (_dir, request) = chest();
        // a file where the folder for the project belongs
        std::fs::create_dir_all(request.project_root.join(".cadstudio")).unwrap();
        std::fs::write(request.project_root.join(".cadstudio/slicer"), b"").unwrap();
        as_it_is(&request, Some(Note::NotJoined));
    }

    fn app(id: &str, name: &str) -> SlicerApp {
        SlicerApp {
            id: id.into(),
            name: name.into(),
        }
    }

    /// The chest's request for a printer of `slicer`, with `apps` installed.
    fn made_for(
        slicer: Slicer,
        preset: &str,
        apps: Vec<SlicerApp>,
    ) -> (tempfile::TempDir, Request) {
        let (dir, mut request) = chest();
        request.printer = Some((
            Printer {
                source: PrinterSource::Preset {
                    slicer,
                    preset: preset.into(),
                },
                name: preset.into(),
                bed: [200.0, 200.0],
                height: None,
                nozzles: vec![0.4],
                filaments: Vec::new(),
            },
            1,
        ));
        // the settings name another slicer and no printer
        request.slicer = Some("cura.desktop".into());
        request.printer_model = None;
        request.apps = Some(apps);
        (dir, request)
    }

    fn bambu() -> SlicerApp {
        app("com.bambulab.BambuStudio.desktop", "Bambu Studio")
    }

    #[test]
    fn the_projects_printer_decides_the_slicer_and_joins_even_one_plate() {
        let (_dir, request) = made_for(
            Slicer::BambuStudio,
            "Bambu Lab P1S 0.4 nozzle",
            vec![bambu()],
        );
        let opening = only(&request);
        assert_eq!(opening.notes, []);
        assert_eq!(opening.slicer, Some(bambu().id));
        assert_eq!(joined(&opening).len(), 3);

        one_plate(&request);
        let opening = only(&request);
        assert_ne!(opening.file, request.file);
        assert_eq!(joined(&opening).len(), 1);
    }

    #[test]
    fn a_missing_slicer_opens_the_plain_plate_with_the_settings_one_and_says_so() {
        let (_dir, request) = made_for(Slicer::OrcaSlicer, "Voron", vec![bambu()]);
        as_it_is(&request, Some(Note::SlicerMissing(Slicer::OrcaSlicer)));
        assert!(!folder::slicer_project_path(&request.project_root, None).exists());
    }

    #[test]
    fn a_preset_that_is_gone_is_told_and_a_typed_printer_changes_nothing() {
        let (_dir, mut request) = made_for(Slicer::BambuStudio, "gone", vec![bambu()]);
        let opening = only(&request);
        assert_eq!(opening.notes, [Note::PresetMissing]);
        assert_eq!(
            (opening.file, opening.slicer),
            (request.file.clone(), Some(bambu().id))
        );

        request.printer.as_mut().unwrap().0.source = PrinterSource::Manual;
        as_it_is(&request, None);
    }

    #[test]
    fn a_slicer_project_of_the_users_opens_as_itself() {
        let (_dir, request) = made_for(
            Slicer::BambuStudio,
            "Bambu Lab P1S 0.4 nozzle",
            vec![bambu()],
        );
        saved_project(&request.file);
        as_it_is(&request, None);
    }

    #[test]
    fn the_slicer_set_in_settings_wins_among_copies_of_the_wanted_one() {
        let apps = [
            app("orca.desktop", "Orca Screen Reader"),
            app("io.github.softfever.OrcaSlicer.desktop", "OrcaSlicer"),
            app("orca-slicer_2.desktop", "Orca-Slicer nightly"),
            bambu(),
        ];
        let wanted = |setting| app_for(Slicer::OrcaSlicer, &apps, setting);
        assert_eq!(wanted(None).as_deref(), Some(apps[1].id.as_str()));
        assert_eq!(
            wanted(Some("orca-slicer_2.desktop")).as_deref(),
            Some("orca-slicer_2.desktop")
        );
        assert_eq!(wanted(Some("orca.desktop")), wanted(None));
        assert_eq!(app_for(Slicer::OrcaSlicer, &apps[..1], None), None);
    }

    #[test]
    fn colors_beyond_the_filaments_are_told_and_it_opens_all_the_same() {
        let (_dir, mut request) = chest();
        let typed = typed();
        request.slicer = Some("cura.desktop".into());
        // two colors over the plates, one on each
        let output = folder::output_dir(&request.project_root);
        for (file, color) in [("plate.3mf", "#FF0000"), ("plate-2.3mf", "#0000FF")] {
            std::fs::write(output.join(file), colored_plate(color)).unwrap();
        }
        std::fs::remove_file(output.join("plate-10.3mf")).unwrap();
        // one color on each plate: a change of spools between them does it
        request.printer = Some((typed.clone(), 1));
        as_it_is(&request, Some(Note::FilamentChanges));
        // the largest plate is named, here one of two colors beside one of one
        std::fs::write(output.join("plate-10.3mf"), two_colored_plate()).unwrap();
        let excess = Excess {
            needed: 2,
            loads: 1,
        };
        as_it_is(&request, Some(Note::TooManyColors(excess)));
        request.printer = Some((typed, 2));
        as_it_is(&request, None);
        // without a printer of the project's there is nothing to compare
        request.printer = None;
        as_it_is(&request, None);
    }

    #[test]
    fn a_file_that_is_not_one_of_the_plates_is_counted_alone() {
        let (_dir, mut request) = chest();
        request.slicer = Some("cura.desktop".into());
        let output = folder::output_dir(&request.project_root);
        std::fs::remove_file(output.join("plate.3mf")).unwrap();
        request.file = output.join("model.3mf");
        std::fs::write(&request.file, two_colored_plate()).unwrap();
        request.printer = Some((typed(), 1));
        let excess = Excess {
            needed: 2,
            loads: 1,
        };
        as_it_is(&request, Some(Note::TooManyColors(excess)));
    }

    #[test]
    fn a_slicer_project_of_the_users_is_not_counted() {
        let (_dir, mut request) = chest();
        request.slicer = Some("cura.desktop".into());
        request.printer = Some((typed(), 1));
        // the project's own parts have two colors, and can be read
        let mut zip =
            zip::ZipWriter::new_append(std::io::Cursor::new(two_colored_plate())).unwrap();
        zip.start_file(
            "Metadata/model_settings.config",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"<config><plate></plate></config>").unwrap();
        std::fs::write(&request.file, zip.finish().unwrap().into_inner()).unwrap();
        as_it_is(&request, None);
    }

    #[test]
    fn presets_that_cannot_be_read_are_told_as_that() {
        let (_dir, request) = made_for(Slicer::BambuStudio, "gone", vec![bambu()]);
        let system = request.places.home.join(".config/BambuStudio/system");
        std::fs::create_dir_all(&system).unwrap();
        std::fs::write(system.join("Later.opc"), "a form of tomorrow").unwrap();
        assert_eq!(only(&request).notes, [Note::PresetsUnreadable]);
    }

    #[test]
    fn plates_of_two_printers_open_as_two_projects() {
        let (_dir, mut request) = made_for(
            Slicer::BambuStudio,
            "Bambu Lab P1S 0.4 nozzle",
            vec![bambu()],
        );
        let project = request.printer.clone().unwrap();
        // the same printer as another slicer has it, which is not installed
        let mut other = project.clone();
        other.0.source = PrinterSource::Preset {
            slicer: Slicer::OrcaSlicer,
            preset: other.0.name.clone(),
        };
        let own = |file: &str, printer: &(Printer, u8)| (file.to_string(), printer.clone());
        request.plate_printers = BTreeMap::from([own("plate-2.3mf", &other)]);
        let openings = prepare(&request);
        let share = |plates: &[(u32, &str)]| {
            Some(Share {
                printer: Some(project.0.name.clone()),
                plates: (plates.iter())
                    .map(|(number, title)| (*number, title.to_string()))
                    .collect(),
            })
        };
        assert_eq!(openings.len(), 2);
        assert_eq!(openings[0].share, share(&[(1, ""), (10, "")]));
        assert_eq!(openings[0].notes, []);
        assert_eq!(joined(&openings[0]).len(), 2);
        assert_eq!(openings[1].share, share(&[(2, "Lids")]));
        assert_eq!(openings[1].notes, [Note::SlicerMissing(Slicer::OrcaSlicer)]);
        assert_eq!(openings[1].file, request.file.with_file_name("plate-2.3mf"));

        // a typed printer has no project, and leaves its other plate behind
        let mut typed = project.clone();
        typed.0.source = PrinterSource::Manual;
        request.plate_printers =
            BTreeMap::from([own("plate-2.3mf", &typed), own("plate-10.3mf", &typed)]);
        let openings = prepare(&request);
        assert_eq!(openings[1].notes, [Note::PlatesLeft]);
        assert_eq!(openings[1].share, share(&[(2, "Lids")]));

        // the only plate there is goes to the project's printer
        for name in ["plate.3mf", "plate-10.3mf"] {
            std::fs::remove_file(request.file.with_file_name(name)).unwrap();
        }
        request.file = request.file.with_file_name("plate-2.3mf");
        let opening = only(&request);
        assert_eq!((opening.share.clone(), joined(&opening).len()), (None, 1));
    }

    #[test]
    fn projects_of_printers_with_one_name_are_two_files() {
        let (_dir, mut request) = made_for(
            Slicer::BambuStudio,
            "Bambu Lab P1S 0.4 nozzle",
            vec![bambu()],
        );
        let mut other = request.printer.clone().unwrap();
        request.printer.as_mut().unwrap().0.name = "P1S/2".to_string();
        other.0.name = "P1S:2".to_string();
        request.plate_printers = BTreeMap::from([("plate-2.3mf".to_string(), other)]);
        let openings = prepare(&request);
        assert_eq!(openings.len(), 2);
        assert_ne!(openings[0].file, openings[1].file);
        assert_eq!(joined(&openings[0]).len() + joined(&openings[1]).len(), 3);
    }

    /// The bed of a printer changes in the slicer after one plate got it.
    #[test]
    fn an_older_copy_of_a_preset_is_still_that_printer() {
        let (_dir, mut request) = made_for(
            Slicer::BambuStudio,
            "Bambu Lab P1S 0.4 nozzle",
            vec![bambu()],
        );
        let mut older = request.printer.clone().unwrap();
        older.0.bed = [199.0, 200.0];
        request.plate_printers = BTreeMap::from([("plate-2.3mf".to_string(), older)]);
        assert_eq!(joined(&only(&request)).len(), 3);
    }

    #[test]
    fn a_plate_for_a_printer_entered_by_hand_is_not_made_for_the_one_in_settings() {
        let (_dir, mut request) = chest();
        request.plate_printers = BTreeMap::from([("plate-2.3mf".to_string(), (typed(), 1))]);
        let openings = prepare(&request);
        assert_eq!(openings.len(), 2);
        let own = (openings.iter())
            .find(|one| one.share.as_ref().unwrap().printer.is_some())
            .unwrap();
        assert_eq!(own.file, request.file.with_file_name("plate-2.3mf"));
        assert_eq!(own.notes, []);
    }

    #[test]
    fn a_type_only_another_printers_plates_use_is_not_missed() {
        let (_dir, mut request) = made_for(
            Slicer::BambuStudio,
            "Bambu Lab P1S 0.4 nozzle",
            vec![bambu()],
        );
        std::fs::write(&request.file, colored_plate("#FF0000")).unwrap();
        request.materials.colors = BTreeMap::from([([0, 0, 255], "TPU".to_string())]);
        let missed = Note::FilamentMissing(vec!["TPU".into()]);
        assert!(!only(&request).notes.contains(&missed));
        std::fs::write(&request.file, colored_plate("#0000FF")).unwrap();
        assert!(only(&request).notes.contains(&missed));
    }

    #[test]
    fn the_colors_that_print_are_the_plates_or_the_models() {
        let (_dir, request) = chest();
        let output = folder::output_dir(&request.project_root);
        std::fs::write(output.join("model.3mf"), colored_plate("#0000FF")).unwrap();
        std::fs::write(output.join("plate.3mf"), colored_plate("#FF0000")).unwrap();
        let read = || -> Vec<[u8; 3]> {
            let colors = colors(&request.project_root).into_iter();
            colors.map(|(color, _)| color).collect()
        };
        assert!(read().contains(&[255, 0, 0]) && !read().contains(&[0, 0, 255]));
        for name in ["plate.3mf", "plate-2.3mf", "plate-10.3mf"] {
            std::fs::remove_file(output.join(name)).unwrap();
        }
        assert_eq!(read(), [[0, 0, 255]]);
    }

    #[test]
    fn a_printer_is_lacking_while_a_plate_has_none_from_anywhere() {
        let (_dir, mut request) = chest();
        assert!(
            !request.lacks_printer(),
            "Bambu Studio has the one in Settings"
        );
        request.slicer = None;
        assert!(request.lacks_printer());
        let own = |name: &str| (name.to_string(), (typed(), 1));
        let names = ["plate.3mf", "plate-2.3mf", "plate-10.3mf"];
        request.plate_printers = names[..2].iter().map(|name| own(name)).collect();
        assert!(request.lacks_printer());
        request.plate_printers = names.iter().map(|name| own(name)).collect();
        assert!(!request.lacks_printer());
        request.plate_printers.clear();
        request.printer = Some((typed(), 1));
        assert!(!request.lacks_printer());
        request.printer = None;
        request.file = request.file.with_file_name("model.3mf");
        assert!(!request.lacks_printer(), "nothing is made for a printer");
    }

    #[test]
    fn a_filament_type_the_printer_has_no_preset_for_is_told() {
        let (_dir, mut request) = made_for(
            Slicer::BambuStudio,
            "Bambu Lab P1S 0.4 nozzle",
            vec![bambu()],
        );
        request.materials.default = Some("TPU".into());
        let opening = only(&request);
        assert_eq!(opening.notes, [Note::FilamentMissing(vec!["TPU".into()])]);
        assert_eq!(joined(&opening).len(), 3);
    }

    #[tokio::test]
    async fn the_hand_over_opens_with_the_prepared_slicer_and_tells_all_of_it() {
        let opening = Opening {
            file: "a.3mf".into(),
            notes: vec![Note::PresetMissing],
            slicer: Some("orca.desktop".into()),
            share: None,
        };
        for (started, told) in [
            (true, vec![Note::PresetMissing]),
            (false, vec![Note::PresetMissing, Note::NotStarted]),
        ] {
            let mut asked = None;
            let notes = hand_over(vec![opening.clone()], |slicer, file| {
                asked = Some((slicer, file));
                std::future::ready(started)
            })
            .await;
            let share = None;
            assert_eq!(notes, [Told { share, notes: told }]);
            assert_eq!(asked, Some((opening.slicer.clone(), opening.file.clone())));
        }
    }
}
