//! Saving a written project without losing what the user saved into it.

use engine::slicing::save::save_project;
use std::path::{Path, PathBuf};

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".3mf"))
        .collect();
    names.sort();
    names
}

fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let wanted = dir.path().join("slicer/Chest.3mf");
    (dir, wanted)
}

#[test]
fn a_file_the_app_wrote_is_replaced() {
    let (_dir, wanted) = folder();
    assert_eq!(save_project(&wanted, b"one").unwrap(), wanted);
    assert_eq!(save_project(&wanted, b"two").unwrap(), wanted);
    assert_eq!(std::fs::read(&wanted).unwrap(), b"two");
    assert_eq!(names(wanted.parent().unwrap()), ["Chest.3mf"]);
}

#[test]
fn unchanged_bytes_leave_the_file_alone() {
    let (_dir, wanted) = folder();
    save_project(&wanted, b"one").unwrap();
    let before = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000);
    std::fs::File::options()
        .write(true)
        .open(&wanted)
        .unwrap()
        .set_modified(before)
        .unwrap();
    assert_eq!(save_project(&wanted, b"one").unwrap(), wanted);
    assert_eq!(
        std::fs::metadata(&wanted).unwrap().modified().unwrap(),
        before
    );
}

#[test]
fn an_edited_file_is_never_overwritten() {
    let (_dir, wanted) = folder();
    let second = wanted.with_file_name("Chest 2.3mf");
    let third = wanted.with_file_name("Chest 3.3mf");
    save_project(&wanted, b"one").unwrap();
    std::fs::write(&wanted, b"mine").unwrap();
    assert_eq!(save_project(&wanted, b"two").unwrap(), second);
    // the second file is the app's own until it is edited too
    assert_eq!(save_project(&wanted, b"three").unwrap(), second);
    std::fs::write(&second, b"also mine").unwrap();
    assert_eq!(save_project(&wanted, b"four").unwrap(), third);
    assert_eq!(std::fs::read(&wanted).unwrap(), b"mine");
    assert_eq!(std::fs::read(&second).unwrap(), b"also mine");
    assert_eq!(std::fs::read(&third).unwrap(), b"four");
}

#[test]
fn a_file_with_no_record_is_not_the_apps_to_replace() {
    let (_dir, wanted) = folder();
    std::fs::create_dir_all(wanted.parent().unwrap()).unwrap();
    std::fs::write(&wanted, b"found here").unwrap();
    let written = save_project(&wanted, b"new").unwrap();
    assert_eq!(written, wanted.with_file_name("Chest 2.3mf"));
    assert_eq!(std::fs::read(&wanted).unwrap(), b"found here");
}
