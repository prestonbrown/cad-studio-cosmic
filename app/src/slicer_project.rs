//! What "Open in Slicer" hands over. Bambu Studio takes several plates in
//! one project file, so its plain plates are joined into one; anything else
//! opens as it is.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use engine::parsing::slicer::Plate;
use engine::parsing::threemf::parse_3mf;
use engine::project::{folder, plates};
use engine::slicing::presets::{PresetLibrary, copy_profiles, profile_dirs, system_profile_dirs};
use engine::slicing::save::save_project;
use engine::slicing::write::write_project;

/// The file picked to open and the settings that decide what becomes of it.
#[derive(Debug, Clone)]
pub struct Request {
    pub project_root: PathBuf,
    pub file: PathBuf,
    /// The desktop id of the slicer chosen in Settings.
    pub slicer: Option<String>,
    pub printer_model: Option<String>,
    /// The user's home, where their own Flatpak installs are.
    pub home: PathBuf,
    /// The root the system-wide installs are looked for under.
    pub system: PathBuf,
    /// Inside a Flatpak, where the host's system-wide presets are copied to
    /// be read: a folder the host sees at the same path.
    pub host_copy: Option<PathBuf>,
}

impl Request {
    /// The request for this user on this machine.
    pub fn new(
        project_root: PathBuf,
        file: PathBuf,
        slicer: Option<String>,
        printer_model: Option<String>,
    ) -> Request {
        Request {
            project_root,
            file,
            slicer,
            printer_model,
            home: std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default(),
            system: PathBuf::from("/"),
            host_copy: engine::host::through_portal()
                .then(|| engine::storage::cache_dir().join("slicer-profiles")),
        }
    }
}

/// What the user is told when not all plates reach the slicer.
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opening {
    pub file: PathBuf,
    pub note: Option<Note>,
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
    let (file, note) = match join(request) {
        Ok(project) => (project, None),
        Err(Skip::Quietly) => (request.file.clone(), None),
        Err(Skip::Tell(note)) => (request.file.clone(), Some(note)),
    };
    Opening { file, note }
}

/// [`prepare`] on a blocking thread.
pub async fn prepare_off_thread(request: Request) -> Opening {
    let file = request.file.clone();
    tokio::task::spawn_blocking(move || prepare(&request))
        .await
        .unwrap_or(Opening {
            file,
            note: Some(Note::NotJoined),
        })
}

fn join(request: &Request) -> Result<PathBuf, Skip> {
    let name = request.file.file_name().and_then(|name| name.to_str());
    if name.and_then(folder::plate_number).is_none() || plates::is_slicer_project(&request.file) {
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
    let library = {
        // the copy of the host's presets is shared by every window
        static COPY: Mutex<()> = Mutex::new(());
        let _copy = COPY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let profiles = profiles(request).ok_or_else(|| missed(Note::NoPresets))?;
        PresetLibrary::open(&profiles).map_err(failed)?
    };
    let model = request
        .printer_model
        .as_deref()
        .filter(|model| !model.trim().is_empty())
        .ok_or_else(|| missed(Note::PrinterNotSet))?;
    let printer = library
        .find_printer(model)
        .ok_or_else(|| missed(Note::PrinterUnknown))?;
    let target = library.target(printer).map_err(failed)?;
    let plates = files
        .into_iter()
        .map(|(path, name)| read_plate(&path, name))
        .collect::<Option<Vec<_>>>()
        .ok_or(Skip::Tell(Note::NotJoined))?;
    let bytes = write_project(&plates, &target).map_err(|_| Skip::Tell(Note::NotJoined))?;
    save_project(&folder::slicer_project_path(&request.project_root), &bytes)
        .map_err(|_| Skip::Tell(Note::NotJoined))
}

fn read_plate(path: &Path, name: String) -> Option<Plate> {
    let parts = parse_3mf(&std::fs::read(path).ok()?).ok()?;
    Some(Plate { name, parts })
}

fn profiles(request: &Request) -> Option<PathBuf> {
    if let Some(installed) = profile_dirs(&request.home, &request.system)
        .into_iter()
        .next()
    {
        return Some(installed);
    }
    let into = request.host_copy.as_ref()?;
    // a copy that cannot be refreshed still serves
    copy_profiles(&system_profile_dirs(&request.system), into);
    into.join("BBL").is_dir().then(|| into.clone())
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
            home,
            system: dir.path().join("system"),
            host_copy: None,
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
                note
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
        assert_eq!(opening.note, None);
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
        request.home = request.home.join("nobody");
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
        let home = std::mem::replace(&mut request.home, dir.path().join("nobody"));
        let copy = dir.path().join("cache/profiles");
        request.host_copy = Some(copy.clone());
        // nothing on the host and nothing copied before
        as_it_is(&request, Some(Note::NoPresets));
        // an earlier copy serves when the host's cannot be read again
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::rename(home.join(PROFILES), &copy).unwrap();
        let opening = prepare(&request);
        assert_eq!(opening.note, None);
        assert_ne!(opening.file, request.file);
    }

    #[test]
    fn a_failure_opens_the_plate_and_says_so() {
        let (_dir, request) = chest();
        std::fs::write(request.file.with_file_name("plate-2.3mf"), b"half").unwrap();
        as_it_is(&request, Some(Note::NotJoined));

        let (_dir, request) = chest();
        preset(&request.home.join(PROFILES), "process", "bad", "{");
        as_it_is(&request, Some(Note::NotJoined));

        let (_dir, request) = chest();
        // a file where the folder for the project belongs
        std::fs::create_dir_all(request.project_root.join(".cadstudio")).unwrap();
        std::fs::write(request.project_root.join(".cadstudio/slicer"), b"").unwrap();
        as_it_is(&request, Some(Note::NotJoined));
    }
}
