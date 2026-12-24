//! App-wide storage primitives: the atomic file writer every persisted
//! document goes through, and the per-user directories the app keeps its
//! settings, venv and process registry in.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use directories::ProjectDirs;

/// Write via temp-file + sync + rename so a reader never sees a torn file.
/// The temp file is `<name>.<process>.<number>.tmp` next to the target, so
/// writers of one file do not meet in it; missing parent directories are
/// created.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    atomic_write_if(path, bytes, || true).map(drop)
}

/// [`atomic_write`], asking `still_wanted` once the bytes are on disk and only
/// the rename is left; `false` leaves the target as it is.
pub fn atomic_write_if(
    path: &Path,
    bytes: &[u8],
    still_wanted: impl FnOnce() -> bool,
) -> std::io::Result<bool> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| std::io::Error::other("atomic_write: path has no file name"))?;
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!("{name}.{}.{number}.tmp", std::process::id()));
    let written = (|| {
        let mut file = std::fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut file, bytes)?;
        file.sync_all()?;
        if !still_wanted() {
            return Ok(false);
        }
        std::fs::rename(&tmp, path).map(|()| true)
    })();
    if !matches!(written, Ok(true)) {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// The `cad-studio` directories: `~/.config/cad-studio` and
/// `~/.local/share/cad-studio` on Linux, `~/Library/Application
/// Support/cad-studio` for both on macOS (upstream's own choice there).
fn app_dirs() -> ProjectDirs {
    // a test never sees the developer's own settings or venv
    if crate::agent::guard::active() {
        return ProjectDirs::from_path(crate::agent::guard::sandbox_dir())
            .expect("a temp folder path is a valid project path");
    }
    ProjectDirs::from("", "", "cad-studio")
        .expect("no home directory: cannot locate the cad-studio directories")
}

/// Where settings.json lives.
pub fn config_dir() -> PathBuf {
    app_dirs().config_dir().to_path_buf()
}

/// Where rebuildable caches live (`~/.cache/cad-studio` on Linux).
pub fn cache_dir() -> PathBuf {
    app_dirs().cache_dir().to_path_buf()
}

/// Where the shared venv and the process registry live.
pub fn data_dir() -> PathBuf {
    app_dirs().data_dir().to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_that_is_not_wanted_leaves_the_target_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kept");
        std::fs::write(&path, "before").unwrap();
        assert!(!atomic_write_if(&path, b"after", || false).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"before");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
