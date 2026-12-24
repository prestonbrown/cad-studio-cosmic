//! Saving a written project where the user may since have saved changes of
//! their own from the slicer. Beside each file the app writes sits a record
//! of a hash of its bytes; a file that no longer matches its record is the
//! user's and stays as it is.

use std::hash::{DefaultHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};

use crate::storage::{atomic_write, atomic_write_if};

/// Save `bytes` as `wanted`, or, where that file is not the app's to replace,
/// as the first of `<name> 2.3mf`, `<name> 3.3mf`, … that is. A file already
/// holding the bytes is left alone. Returns the file that holds them.
pub fn save_project(wanted: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    save(wanted, bytes, &mut || {})
}

/// [`save_project`], calling `before_rename` when a new file is ready to take
/// its place.
fn save(wanted: &Path, bytes: &[u8], before_rename: &mut dyn FnMut()) -> io::Result<PathBuf> {
    let mut number = 1;
    loop {
        let path = numbered(wanted, number);
        let record = record_of(&path);
        let present = match std::fs::read(&path) {
            Ok(present) if present == bytes => return Ok(path),
            Ok(present) => {
                if std::fs::read_to_string(&record).ok() != Some(hash(&present)) {
                    number += 1;
                    continue;
                }
                Some(present)
            }
            Err(missing) if missing.kind() == io::ErrorKind::NotFound => None,
            Err(unreadable) => return Err(unreadable),
        };
        // writing takes long enough for the slicer to save in the meantime
        let replaced = atomic_write_if(&path, bytes, || {
            before_rename();
            std::fs::read(&path).ok() == present
        })?;
        if !replaced {
            continue;
        }
        // the file first: cut off between the two, it no longer matches its
        // record and is kept
        if let Err(failed) = atomic_write(&record, hash(bytes).as_bytes()) {
            // a file without a record is never replaced, so each save would
            // leave another one
            let _ = std::fs::remove_file(&path);
            return Err(failed);
        }
        return Ok(path);
    }
}

fn numbered(wanted: &Path, number: u32) -> PathBuf {
    if number == 1 {
        return wanted.to_path_buf();
    }
    let mut name = wanted.file_stem().unwrap_or_default().to_os_string();
    name.push(format!(" {number}.3mf"));
    wanted.with_file_name(name)
}

fn record_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".hash");
    PathBuf::from(name)
}

/// Not stable from one Rust version to the next, which is safe: a record that
/// stops matching only makes the app write beside the file.
fn hash(bytes: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    format!("{:016x}", hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_from_the_slicer_during_the_write_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let wanted = dir.path().join("C.3mf");
        save_project(&wanted, b"one").unwrap();
        let written = save(&wanted, b"two", &mut || {
            std::fs::write(&wanted, b"mine").unwrap();
        })
        .unwrap();
        assert_eq!(written, dir.path().join("C 2.3mf"));
        assert_eq!(std::fs::read(&wanted).unwrap(), b"mine");
        assert_eq!(std::fs::read(&written).unwrap(), b"two");
    }

    /// What a crash between the two writes leaves has to be the old record,
    /// so the file is in place while the record still names the last one.
    #[test]
    fn the_record_is_written_after_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let wanted = dir.path().join("C.3mf");
        save_project(&wanted, b"one").unwrap();
        save(&wanted, b"two", &mut || {
            assert_eq!(
                std::fs::read_to_string(record_of(&wanted)).unwrap(),
                hash(b"one")
            );
        })
        .unwrap();
    }
}
