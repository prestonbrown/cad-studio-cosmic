//! Plate files found in an output folder, over small archives built here.

use engine::project::plates::{PlateFile, PlateKind, discover, list, plain_plates};
use std::io::Write as _;
use std::path::PathBuf;

fn archive(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn plain() -> Vec<u8> {
    archive(&[("3D/3dmodel.model", "<model/>")])
}

/// A slicer project listing one plate per name. It holds no geometry: names
/// come from the settings entry alone.
fn project(names: &[&str]) -> Vec<u8> {
    let plates: String = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            format!(
                r#"<plate><metadata key="plater_id" value="{}"/><metadata key="plater_name" value="{name}"/></plate>"#,
                i + 1
            )
        })
        .collect();
    archive(&[(
        "Metadata/model_settings.config",
        &format!("<config>{plates}</config>"),
    )])
}

fn output(files: &[(&str, Vec<u8>)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cad-plates-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, bytes) in files {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    dir
}

fn listed(files: &[PlateFile]) -> Vec<(&str, PlateKind)> {
    files.iter().map(|f| (f.file_name(), f.kind)).collect()
}

#[test]
fn plain_plates_come_first_in_numeric_order_then_slicer_projects_by_name() {
    let dir = output(&[
        ("zeta.3mf", project(&["", "Lids"])),
        ("plate-10.3mf", plain()),
        ("plate-2.3mf", plain()),
        ("alpha.3MF", project(&["One"])),
        ("plate.3mf", plain()),
    ]);
    let files = discover(&dir);
    assert_eq!(
        listed(&files),
        [
            ("plate.3mf", PlateKind::Plain),
            ("plate-2.3mf", PlateKind::Plain),
            ("plate-10.3mf", PlateKind::Plain),
            ("alpha.3MF", PlateKind::SlicerProject),
            ("zeta.3mf", PlateKind::SlicerProject),
        ]
    );
    assert_eq!(files[3].plates, ["One"]);
    assert_eq!(files[4].plates, ["", "Lids"]);
    assert_eq!(files[4].path, dir.join("zeta.3mf"));
}

#[test]
fn the_model_broken_files_and_other_3mfs_are_left_out() {
    let dir = output(&[
        ("model.3mf", project(&["not a plate file"])),
        ("plate.3mf", b"half written".to_vec()),
        ("broken.3mf", b"not a zip".to_vec()),
        ("part.3mf", plain()),
        ("empty.3mf", project(&[])),
        (".hidden.3mf", project(&["x"])),
        ("good.3mf", project(&["x"])),
        ("notes.txt", b"x".to_vec()),
    ]);
    assert_eq!(
        listed(&discover(&dir)),
        [("good.3mf", PlateKind::SlicerProject)]
    );
    assert!(discover(&dir.join("absent")).is_empty());
}

#[test]
fn the_manifest_titles_plain_plates() {
    let dir = output(&[
        ("plate.3mf", plain()),
        ("plate-2.3mf", plain()),
        (
            "manifest.json",
            br#"{"plates": [{"file": "plate-2.3mf", "title": "Lids"}, {"file": "plate.3mf"}, 7]}"#
                .to_vec(),
        ),
    ]);
    let names: Vec<_> = discover(&dir).into_iter().map(|f| f.plates).collect();
    assert_eq!(names, [vec![String::new()], vec!["Lids".to_string()]]);
}

#[test]
fn a_numbered_file_that_lists_plates_is_a_slicer_project() {
    let dir = output(&[
        ("plate.3mf", project(&["Lids", "Base"])),
        ("plate-2.3mf", plain()),
        ("plate-3.3mf", b"half written".to_vec()),
    ]);
    let listing = list(&dir);
    assert_eq!(
        listing
            .files
            .iter()
            .map(|file| (file.file_name(), file.kind, file.plates.len()))
            .collect::<Vec<_>>(),
        [
            ("plate.3mf", PlateKind::SlicerProject, 2),
            ("plate-2.3mf", PlateKind::Plain, 1),
        ]
    );
    assert_eq!(listing.unreadable, [dir.join("plate-3.3mf")]);
    let joinable: Vec<_> = plain_plates(&dir).into_iter().map(|(p, _)| p).collect();
    assert_eq!(joinable, [dir.join("plate-2.3mf"), dir.join("plate-3.3mf")]);
}

#[test]
fn a_project_that_lost_its_plates_is_neither_listed_nor_unreadable() {
    let dir = output(&[("print.3mf", plain())]);
    assert_eq!(list(&dir), Default::default());
}

#[test]
fn an_oversized_settings_entry_is_not_unpacked_whole() {
    let xml = format!("<config><plate></plate>{}</config>", " ".repeat(17 << 20));
    let dir = output(&[(
        "print.3mf",
        archive(&[("Metadata/model_settings.config", &xml)]),
    )]);
    assert_eq!(list(&dir).unreadable, [dir.join("print.3mf")]);
}

/// The first plain plate is `plate.3mf`, so no other name counts as it.
#[test]
fn a_plate_numbered_one_is_not_a_plain_plate() {
    let dir = output(&[("plate-1.3mf", plain()), ("plate.3mf", plain())]);
    let joinable: Vec<_> = plain_plates(&dir).into_iter().map(|(p, _)| p).collect();
    assert_eq!(joinable, [dir.join("plate.3mf")]);
}
