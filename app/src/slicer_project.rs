//! What "Open in Slicer" hands over, and to which slicer. A project made for
//! a printer of a slicer has its plain plates joined into a project for that
//! printer. Without one, Bambu Studio set as the slicer gets them joined for
//! the app-wide printer. Anything else opens as it is.

use std::future::Future;
use std::path::{Path, PathBuf};

use engine::parsing::slicer::Plate;
use engine::parsing::threemf::parse_3mf;
use engine::printers::{Printer, PrinterSource, Slicer};
use engine::project::{folder, plates};
use engine::slicer_apps::{self, SlicerApp};
use engine::slicing::presets::{PresetError, Target};
use engine::slicing::save::save_project;
use engine::slicing::write::{color_need, write_project};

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
    ) -> Request {
        Request {
            project_root,
            file,
            slicer,
            printer_model,
            printer,
            places: slicer_printers::here(),
            apps: None,
        }
    }
}

/// What the user is told about an opening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opening {
    pub file: PathBuf,
    pub notes: Vec<Note>,
    /// The desktop id of the application to open it with; `None` for the
    /// system default.
    pub slicer: Option<String>,
}

/// Why the file opens as it is.
enum Skip {
    /// There is nothing to join it with, or nothing to join it for.
    Quietly,
    Tell(Note),
}

/// The file to open for `request`, joining the plates when that applies.
/// Reads presets and plates and writes the project, so call it off the UI
/// thread.
pub fn prepare(request: &Request) -> Opening {
    let mut slicer = request.slicer.clone();
    let source = request.printer.as_ref().map(|(printer, _)| &printer.source);
    let joined = match source {
        // a slicer project of the user's opens as itself
        _ if plates::is_slicer_project(&request.file) => Err(Skip::Quietly),
        Some(source @ PrinterSource::Preset { slicer: wanted, .. }) => {
            let apps = match &request.apps {
                Some(apps) => apps.clone(),
                None => slicer_apps::installed(),
            };
            match app_for(*wanted, &apps, request.slicer.as_deref()) {
                Some(app) => {
                    slicer = Some(app);
                    join_for_printer(request, source)
                }
                None => Err(Skip::Tell(Note::SlicerMissing(*wanted))),
            }
        }
        Some(PrinterSource::Manual) | None => join_for_setting(request),
    };
    let (file, note) = match joined {
        Ok(project) => (project, None),
        Err(Skip::Quietly) => (request.file.clone(), None),
        Err(Skip::Tell(note)) => (request.file.clone(), Some(note)),
    };
    let notes = note.into_iter().chain(too_many_colors(request)).collect();
    Opening {
        file,
        notes,
        slicer,
    }
}

/// The note on colors the project's printer cannot load. A slicer project of
/// the user's carries filaments of its own.
fn too_many_colors(request: &Request) -> Option<Note> {
    let (_, slots) = request.printer.as_ref()?;
    if plates::is_slicer_project(&request.file) {
        return None;
    }
    // any other file is opened alone, and counts alone
    let mut files = plates::plain_plates(&folder::output_dir(&request.project_root));
    if files.iter().all(|(path, _)| *path != request.file) {
        files = vec![(request.file.clone(), String::new())];
    }
    let plates: Vec<Plate> = files
        .into_iter()
        .filter_map(|(path, name)| read_plate(&path, name))
        .collect();
    let need = color_need(&plates);
    let largest = need.plates.iter().copied().max().unwrap_or(0);
    filaments::excess(largest, *slots)
        .map(Note::TooManyColors)
        .or_else(|| filaments::excess(need.total, *slots).map(|_| Note::FilamentChanges))
}

/// Open what was prepared with `open`, which answers whether the launch came
/// back, and return everything there is to tell.
pub async fn hand_over<F: Future<Output = bool>>(
    opening: Opening,
    open: impl FnOnce(Option<String>, PathBuf) -> F,
) -> Vec<Note> {
    let mut notes = opening.notes;
    if !open(opening.slicer, opening.file).await {
        notes.push(Note::NotStarted);
    }
    notes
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
pub async fn prepare_off_thread(request: Request) -> Opening {
    let file = request.file.clone();
    let slicer = request.slicer.clone();
    tokio::task::spawn_blocking(move || prepare(&request))
        .await
        .unwrap_or(Opening {
            file,
            notes: vec![Note::NotJoined],
            slicer,
        })
}

/// Whether the file to open is one of the plain plates.
fn is_plain_plate(file: &Path) -> bool {
    let name = file.file_name().and_then(|name| name.to_str());
    name.and_then(folder::plate_number).is_some()
}

/// The plates for the project's printer, one plate or several, so that the
/// slicer opens with that printer chosen.
fn join_for_printer(request: &Request, source: &PrinterSource) -> Result<PathBuf, Skip> {
    if !is_plain_plate(&request.file) {
        return Err(Skip::Quietly);
    }
    let target = slicer_printers::target(source, &request.places).map_err(|error| {
        Skip::Tell(match error {
            PresetError::Unreadable { .. } => Note::PresetsUnreadable,
            _ => Note::PresetMissing,
        })
    })?;
    let files = plates::plain_plates(&folder::output_dir(&request.project_root));
    save_joined(request, files, &target)
}

/// The plates for the printer named in Settings, when Bambu Studio is the
/// slicer set there.
fn join_for_setting(request: &Request) -> Result<PathBuf, Skip> {
    if !is_plain_plate(&request.file) {
        return Err(Skip::Quietly);
    }
    let bambu = |id: &str| id.to_lowercase().contains("bambu");
    if !request.slicer.as_deref().is_some_and(bambu) {
        return Err(Skip::Quietly);
    }
    let files = plates::plain_plates(&folder::output_dir(&request.project_root));
    // with one plate nothing is left behind, so nothing needs saying
    let missed = |note| match files.len() {
        0 | 1 => Skip::Quietly,
        _ => Skip::Tell(note),
    };
    let failed = |_| Skip::Tell(Note::NotJoined);
    let library = slicer_printers::bambu_library(&request.places)
        .ok_or_else(|| missed(Note::NoPresets))?
        .map_err(failed)?;
    let model = request
        .printer_model
        .as_deref()
        .filter(|model| !model.trim().is_empty())
        .ok_or_else(|| missed(Note::PrinterNotSet))?;
    let printer = library
        .find_printer(model)
        .ok_or_else(|| missed(Note::PrinterUnknown))?;
    let target = library.target(printer).map_err(failed)?;
    save_joined(request, files, &target)
}

/// Write the plates as one project for `target`.
fn save_joined(
    request: &Request,
    files: Vec<(PathBuf, String)>,
    target: &Target,
) -> Result<PathBuf, Skip> {
    let plates = files
        .into_iter()
        .map(|(path, name)| read_plate(&path, name))
        .collect::<Option<Vec<_>>>()
        .ok_or(Skip::Tell(Note::NotJoined))?;
    let bytes = write_project(&plates, target).map_err(|_| Skip::Tell(Note::NotJoined))?;
    save_project(&folder::slicer_project_path(&request.project_root), &bytes)
        .map_err(|_| Skip::Tell(Note::NotJoined))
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
            prepare(request),
            Opening {
                file: request.file.clone(),
                notes: note.into_iter().collect(),
                slicer: request.slicer.clone(),
            }
        );
        assert!(!folder::slicer_project_path(&request.project_root).exists());
    }

    #[test]
    fn all_plain_plates_are_joined_in_order_with_their_titles() {
        let (_dir, mut request) = chest();
        // whichever plain plate is in view
        request.file = request.file.with_file_name("plate-2.3mf");
        let opening = prepare(&request);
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
        let names: Vec<_> = joined(&prepare(&request))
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
        assert_ne!(prepare(&request).file, request.file);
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
        let opening = prepare(&request);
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
        let opening = prepare(&request);
        assert_eq!(opening.notes, []);
        assert_eq!(opening.slicer, Some(bambu().id));
        assert_eq!(joined(&opening).len(), 3);

        one_plate(&request);
        let opening = prepare(&request);
        assert_ne!(opening.file, request.file);
        assert_eq!(joined(&opening).len(), 1);
    }

    #[test]
    fn a_missing_slicer_opens_the_plain_plate_with_the_settings_one_and_says_so() {
        let (_dir, request) = made_for(Slicer::OrcaSlicer, "Voron", vec![bambu()]);
        as_it_is(&request, Some(Note::SlicerMissing(Slicer::OrcaSlicer)));
        assert!(!folder::slicer_project_path(&request.project_root).exists());
    }

    #[test]
    fn a_preset_that_is_gone_is_told_and_a_typed_printer_changes_nothing() {
        let (_dir, mut request) = made_for(Slicer::BambuStudio, "gone", vec![bambu()]);
        let opening = prepare(&request);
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
        assert_eq!(prepare(&request).notes, [Note::PresetsUnreadable]);
    }

    #[tokio::test]
    async fn the_hand_over_opens_with_the_prepared_slicer_and_tells_all_of_it() {
        let opening = Opening {
            file: "a.3mf".into(),
            notes: vec![Note::PresetMissing],
            slicer: Some("orca.desktop".into()),
        };
        for (started, told) in [
            (true, vec![Note::PresetMissing]),
            (false, vec![Note::PresetMissing, Note::NotStarted]),
        ] {
            let mut asked = None;
            let notes = hand_over(opening.clone(), |slicer, file| {
                asked = Some((slicer, file));
                std::future::ready(started)
            })
            .await;
            assert_eq!(notes, told);
            assert_eq!(asked, Some((opening.slicer.clone(), opening.file.clone())));
        }
    }
}
