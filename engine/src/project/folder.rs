//! The project folder layout (upstream ProjectFolder.swift): every path
//! under a project root that more than one module names. Callers join
//! through these instead of spelling `.cadstudio` or `output` themselves.
//!
//! ```text
//! <root>/model.py
//! <root>/references/<stamp>-<n>-<name>   (turn attachments)
//! <root>/output/{model.3mf, model.stl, plate.3mf, plate-2.3mf, manifest.json, …}
//! <root>/.cadstudio/{project.json, chat.json}
//! <root>/.cadstudio/logs/<timestamp>.jsonl
//! <root>/.cadstudio/versions/<n>/{model.py, output/, chat.json, version.json}
//! <root>/.cadstudio/slicer/<root's name>.3mf   (plates joined for the slicer)
//! ```
//!
//! A version snapshot dir mirrors the root for `model.py` and `output/`, so
//! [`model_script`] and [`output_dir`] accept either.

use std::path::{Path, PathBuf};

/// The agent-written build script.
pub const MODEL_SCRIPT: &str = "model.py";
/// Everything model.py produces sits under this directory.
pub const OUTPUT_DIR: &str = "output";
/// Turn attachments are copied in here; the prompt names them by
/// `references/<name>`.
pub const REFERENCES_DIR: &str = "references";
/// Hidden per-project support directory.
pub const SUPPORT_DIR: &str = ".cadstudio";
/// The chat transcript's file name, in the support dir and in a version dir.
pub const CHAT_FILE: &str = "chat.json";
/// The project metadata's file name, in the support dir.
pub const METADATA_FILE: &str = "project.json";

/// The output files the app and the reload watcher name, under [`OUTPUT_DIR`].
pub const MODEL_3MF: &str = "model.3mf";
pub const MODEL_STL: &str = "model.stl";
pub const MODEL_STEP: &str = "model.step";
pub const PLATE_3MF: &str = "plate.3mf";
pub const MANIFEST: &str = "manifest.json";
pub const ANIMATION: &str = "animation.json";
pub const SCHEMATIC_SVG: &str = "schematic.svg";
pub const SCHEMATIC_PNG: &str = "schematic.png";
pub const SCHEMATIC_PDF: &str = "schematic.pdf";

/// The number of a plain plate file: `plate.3mf` is 1, `plate-2.3mf` is 2,
/// and so on. `None` for any other name.
pub fn plate_number(name: &str) -> Option<u32> {
    if name == PLATE_3MF {
        return Some(1);
    }
    let digits = name.strip_prefix("plate-")?.strip_suffix(".3mf")?;
    if digits.starts_with(['0', '+']) {
        return None;
    }
    digits.parse().ok().filter(|number| *number >= 2)
}

/// Whether a file under `output/` can hold print plates: a plain plate or a
/// slicer project, so any 3MF but the model.
pub fn is_plate_file(name: &str) -> bool {
    !name.starts_with('.')
        && name != MODEL_3MF
        && Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("3mf"))
}

/// `<root>/model.py` (also valid for a version snapshot dir).
pub fn model_script(root: &Path) -> PathBuf {
    root.join(MODEL_SCRIPT)
}

/// `<root>/output` (also valid for a version snapshot dir).
pub fn output_dir(root: &Path) -> PathBuf {
    root.join(OUTPUT_DIR)
}

/// `<root>/references`.
pub fn references_dir(root: &Path) -> PathBuf {
    root.join(REFERENCES_DIR)
}

/// `<root>/.cadstudio`.
pub fn support_dir(root: &Path) -> PathBuf {
    root.join(SUPPORT_DIR)
}

/// `<root>/.cadstudio/project.json`.
pub fn metadata_path(root: &Path) -> PathBuf {
    support_dir(root).join(METADATA_FILE)
}

/// `<root>/.cadstudio/chat.json`.
pub fn chat_path(root: &Path) -> PathBuf {
    support_dir(root).join(CHAT_FILE)
}

/// The most of a folder's name the joined project takes.
const SLICER_NAME_BYTES: usize = 180;

/// `<root>/.cadstudio/slicer/<root's name>.3mf`: the plain plates as one
/// slicer project. It is outside `output/`, so the app never lists it as a
/// plate of its own. Of several, for different printers, each is named after
/// its printer too.
pub fn slicer_project_path(root: &Path, printer: Option<&str>) -> PathBuf {
    let folder = root.file_name().unwrap_or_default().to_string_lossy();
    let printer = printer.map(|name| {
        let plain = |c: char| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                ' '
            } else {
                c
            }
        };
        format!(" - {}", name.chars().map(plain).collect::<String>().trim())
    });
    let printer = cut(
        printer.as_deref().unwrap_or_default(),
        SLICER_NAME_BYTES / 2,
    );
    // the record beside the file and the temporary files add to the name
    let folder = cut(&folder, SLICER_NAME_BYTES - printer.len());
    support_dir(root)
        .join("slicer")
        .join(format!("{folder}{printer}.3mf"))
}

/// The longest start of `text` within `bytes`.
fn cut(text: &str, bytes: usize) -> &str {
    let mut end = text.len().min(bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `<root>/.cadstudio/logs`: one tee log per agent turn.
pub fn logs_dir(root: &Path) -> PathBuf {
    support_dir(root).join("logs")
}

/// `<root>/.cadstudio/versions`: one numbered snapshot dir per version.
pub fn versions_dir(root: &Path) -> PathBuf {
    support_dir(root).join("versions")
}

/// `<root>/.cadstudio/versions/<number>`.
pub fn version_dir(root: &Path, number: i64) -> PathBuf {
    versions_dir(root).join(number.to_string())
}
