//! Saving a written project where the user may since have saved changes of
//! their own from the slicer. Beside each file the app writes sits a record
//! of a hash of its bytes; a file that no longer matches its record is the
//! user's and stays as it is.

use std::hash::{DefaultHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};

use crate::storage::atomic_write;

/// Save `bytes` as `wanted`, or, where that file is not the app's to replace,
/// as the first of `<name> 2.3mf`, `<name> 3.3mf`, … that is. A file already
/// holding the bytes is left alone. Returns the file that holds them.
pub fn save_project(wanted: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let mut number = 1;
    loop {
        let path = numbered(wanted, number);
        let record = record_of(&path);
        match std::fs::read(&path) {
            Ok(present) if present == bytes => return Ok(path),
            Ok(present) => {
                if std::fs::read_to_string(&record).ok() != Some(hash(&present)) {
                    number += 1;
                    continue;
                }
            }
            Err(missing) if missing.kind() == io::ErrorKind::NotFound => {}
            Err(unreadable) => return Err(unreadable),
        }
        // the file first: cut off between the two, it no longer matches its
        // record and is kept
        atomic_write(&path, bytes)?;
        atomic_write(&record, hash(bytes).as_bytes())?;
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
