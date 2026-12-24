//! The presets installed with Bambu Studio: `<profiles>/BBL/{machine,
//! process,filament}/*.json`. A preset is named by its `name` field and is
//! built from others: what it `inherits`, then each template it lists under
//! `include`, then its own keys, the later winning.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};

use crate::host::HostCommand;
use crate::parsing::slicer::{BedOutline, bed_outline};

const VENDOR: &str = "BBL";
const FLATPAK_ID: &str = "com.bambulab.BambuStudio";
/// The nozzle a printer named without one has.
const DEFAULT_NOZZLE: f64 = 0.4;
const DEFAULT_BED_TYPE: &str = "Textured PEI Plate";
/// Keys that describe a preset file, not a print.
const FILE_KEYS: [&str; 14] = [
    "upward_compatible_machine",
    "name",
    "type",
    "from",
    "inherits",
    "include",
    "instantiation",
    "setting_id",
    "filament_id",
    "description",
    "compatible_printers",
    "compatible_printers_condition",
    "compatible_prints",
    "compatible_prints_condition",
];

#[derive(Debug, thiserror::Error)]
pub enum PresetError {
    #[error("preset file {path}: {reason}")]
    File { path: PathBuf, reason: String },
    #[error("no {kind} preset named {name:?}")]
    Missing { kind: &'static str, name: String },
    #[error("preset {0:?} is built from itself")]
    Cycle(String),
    #[error("preset {name:?} has no usable {key}")]
    Incomplete { name: String, key: &'static str },
}

/// A preset with everything it is built from merged in.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub name: String,
    /// The print settings, without the keys that describe the preset file.
    pub settings: Map<String, Value>,
    /// The filament's id at Bambu; `None` for other kinds.
    pub filament_id: Option<String>,
}

impl Preset {
    /// The strings of a list setting; a lone string counts as a list of one.
    pub(super) fn strings(&self, key: &str) -> Vec<&str> {
        match self.settings.get(key) {
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
            Some(Value::String(text)) => vec![text],
            _ => Vec::new(),
        }
    }

    fn first(&self, key: &'static str) -> Result<&str, PresetError> {
        self.strings(key)
            .first()
            .copied()
            .filter(|text| !text.is_empty())
            .ok_or_else(|| PresetError::Incomplete {
                name: self.name.clone(),
                key,
            })
    }
}

/// Everything a project says about how to print it.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub printer: Preset,
    pub process: Preset,
    pub filament: Preset,
    /// Width and depth of the bed, in mm.
    pub bed: [f64; 2],
    /// The low corner of the printer's bed outline.
    pub origin: [f64; 2],
    /// The low and high corners, in the outline's coordinates, of the part of
    /// the bed every nozzle reaches.
    pub reach: [[f64; 2]; 2],
    /// The build plate on the printer, as the slicer names it.
    pub bed_type: String,
}

#[derive(Clone, Copy)]
enum Kind {
    Machine,
    Process,
    Filament,
}

impl Kind {
    fn folder(self) -> &'static str {
        match self {
            Kind::Machine => "machine",
            Kind::Process => "process",
            Kind::Filament => "filament",
        }
    }
}

type Files = HashMap<String, Map<String, Value>>;

pub struct PresetLibrary {
    /// Indexed by [`Kind`].
    files: [Files; 3],
}

impl PresetLibrary {
    /// Read the presets under a slicer's `profiles` directory.
    pub fn open(profiles_dir: &Path) -> Result<PresetLibrary, PresetError> {
        let read = |kind: Kind| read_folder(&profiles_dir.join(VENDOR).join(kind.folder()));
        Ok(PresetLibrary {
            files: [
                read(Kind::Machine)?,
                read(Kind::Process)?,
                read(Kind::Filament)?,
            ],
        })
    }

    /// The names of the printers there are to choose from, sorted.
    pub fn printers(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.files[Kind::Machine as usize]
            .iter()
            .filter(|(_, file)| {
                text(file, "type") == Some("machine") && text(file, "instantiation") == Some("true")
            })
            .map(|(name, _)| name.as_str())
            .collect();
        names.sort_unstable();
        names
    }

    /// The printer `wanted` names: a preset name, or a model with or without
    /// its brand and nozzle size ("H3C", "Bambu Lab P1S 0.6 nozzle"). `None`
    /// when no printer or more than one fits.
    pub fn find_printer(&self, wanted: &str) -> Option<&str> {
        let printers = self.printers();
        if let Some(exact) = printers
            .iter()
            .find(|name| name.eq_ignore_ascii_case(wanted.trim()))
        {
            return Some(exact);
        }
        let (asked, nozzle) = model_and_nozzle(wanted);
        let nozzle = nozzle.unwrap_or(DEFAULT_NOZZLE);
        let mut found = printers.into_iter().filter(|name| {
            let Ok(printer) = self.machine(name) else {
                return false;
            };
            let Some(size) = printer
                .strings("nozzle_diameter")
                .first()
                .and_then(|size| size.parse::<f64>().ok())
            else {
                return false;
            };
            (size - nozzle).abs() < 1e-6
                && printer
                    .strings("printer_model")
                    .first()
                    .is_some_and(|model| names_model(&asked, model))
        });
        let only = found.next()?;
        found.next().is_none().then_some(only)
    }

    pub fn machine(&self, name: &str) -> Result<Preset, PresetError> {
        self.flatten(Kind::Machine, name)
    }

    pub fn process(&self, name: &str) -> Result<Preset, PresetError> {
        self.flatten(Kind::Process, name)
    }

    pub fn filament(&self, name: &str) -> Result<Preset, PresetError> {
        self.flatten(Kind::Filament, name)
    }

    /// A printer with its default process and filament.
    pub fn target(&self, printer: &str) -> Result<Target, PresetError> {
        let printer = self.machine(printer)?;
        let process = self.process(printer.first("default_print_profile")?)?;
        let bed = bed_outline(printer.strings("printable_area").into_iter()).ok_or_else(|| {
            PresetError::Incomplete {
                name: printer.name.clone(),
                key: "printable_area",
            }
        })?;
        // the model file names the plate the printer ships with and the
        // filaments it is set up with
        let model = printer
            .strings("printer_model")
            .first()
            .and_then(|model| self.files[Kind::Machine as usize].get(*model));
        let filament = self.default_filament(&printer, model)?;
        let bed_type = model
            .and_then(|model| text(model, "default_bed_type"))
            .unwrap_or(DEFAULT_BED_TYPE)
            .to_string();
        let reach = reach(&printer, bed);
        Ok(Target {
            reach,
            printer,
            process,
            filament,
            bed: bed.size,
            origin: bed.origin,
            bed_type,
        })
    }

    /// The printer's default filament. Where that names a preset the slicer
    /// does not install, the first PLA its model lists that there is.
    fn default_filament(
        &self,
        printer: &Preset,
        model: Option<&Map<String, Value>>,
    ) -> Result<Preset, PresetError> {
        let wanted = printer.first("default_filament_profile")?;
        let missing = match self.filament(wanted) {
            Err(missing @ PresetError::Missing { .. }) => missing,
            found => return found,
        };
        model
            .and_then(|model| text(model, "default_materials"))
            .into_iter()
            .flat_map(|list| list.split(';'))
            .filter(|name| name.contains("PLA") && !name.contains("Support"))
            .find_map(|name| self.filament(name).ok())
            .ok_or(missing)
    }

    fn flatten(&self, kind: Kind, name: &str) -> Result<Preset, PresetError> {
        let mut merged = self.merge(kind, name, &mut Vec::new())?;
        let filament_id = text(&merged, "filament_id").map(str::to_string);
        for key in FILE_KEYS {
            merged.remove(key);
        }
        Ok(Preset {
            name: name.to_string(),
            settings: merged,
            filament_id,
        })
    }

    /// `chain` holds the presets that lead here.
    fn merge<'a>(
        &'a self,
        kind: Kind,
        name: &'a str,
        chain: &mut Vec<&'a str>,
    ) -> Result<Map<String, Value>, PresetError> {
        if chain.contains(&name) {
            return Err(PresetError::Cycle(name.to_string()));
        }
        let file = self.files[kind as usize]
            .get(name)
            .ok_or_else(|| PresetError::Missing {
                kind: kind.folder(),
                name: name.to_string(),
            })?;
        chain.push(name);
        let parent = text(file, "inherits").filter(|parent| !parent.is_empty());
        let included = file
            .get("include")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        let mut merged = Map::new();
        for source in parent.into_iter().chain(included) {
            merged.extend(self.merge(kind, source, chain)?);
        }
        merged.extend(file.clone());
        chain.pop();
        Ok(merged)
    }
}

/// The bed's outline, narrowed by the area of each nozzle that has its own.
fn reach(printer: &Preset, bed: BedOutline) -> [[f64; 2]; 2] {
    let corners = |outline: BedOutline| {
        [
            outline.origin,
            [0, 1].map(|axis| outline.origin[axis] + outline.size[axis]),
        ]
    };
    let whole = corners(bed);
    let [low, high] = printer
        .strings("extruder_printable_area")
        .into_iter()
        .filter_map(|area| bed_outline(area.split(',')))
        .map(corners)
        .fold(whole, |[low, high], [from, to]| {
            [
                [0, 1].map(|axis| low[axis].max(from[axis])),
                [0, 1].map(|axis| high[axis].min(to[axis])),
            ]
        });
    // nozzles that share no ground leave nothing to narrow to
    if low[0] < high[0] && low[1] < high[1] {
        [low, high]
    } else {
        whole
    }
}

fn text<'a>(file: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    file.get(key).and_then(Value::as_str)
}

fn read_folder(folder: &Path) -> Result<Files, PresetError> {
    let failed = |path: &Path, reason: String| PresetError::File {
        path: path.to_path_buf(),
        reason,
    };
    let mut files = Files::new();
    for entry in std::fs::read_dir(folder).map_err(|e| failed(folder, e.to_string()))? {
        let path = entry.map_err(|e| failed(folder, e.to_string()))?.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let json = std::fs::read(&path).map_err(|e| failed(&path, e.to_string()))?;
        let file: Map<String, Value> =
            serde_json::from_slice(&json).map_err(|e| failed(&path, e.to_string()))?;
        // a file without a name is not a preset anything can refer to
        if let Some(name) = text(&file, "name") {
            files.insert(name.to_string(), file);
        }
    }
    Ok(files)
}

/// A printer's name brought to one spelling (lowercase, no spaces or brand,
/// nothing about what it is sold with), and the nozzle size in it.
fn model_and_nozzle(wanted: &str) -> (String, Option<f64>) {
    let mut text: Vec<char> = wanted.to_lowercase().chars().collect();
    // a comma between digits is a decimal point
    for i in 1..text.len().saturating_sub(1) {
        if text[i] == ',' && text[i - 1].is_ascii_digit() && text[i + 1].is_ascii_digit() {
            text[i] = '.';
        }
    }
    let text: String = text.into_iter().collect();
    let mut name = String::new();
    let mut extras = false;
    let mut nozzle = None;
    for word in
        text.split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | '-' | '_' | '+'))
    {
        let number = word.strip_suffix("mm").unwrap_or(word);
        match number.parse::<f64>() {
            Ok(size) if number.contains('.') => nozzle = Some(size),
            _ if matches!(word, "with" | "ams" | "combo") => extras = true,
            _ if extras || matches!(word, "mm" | "nozzle") => {}
            _ => name += word,
        }
    }
    let model = name
        .strip_prefix("bambulab")
        .or_else(|| name.strip_prefix("bambu"))
        .unwrap_or(&name);
    let model = if model == "x1c" { "x1carbon" } else { model };
    (model.to_string(), nozzle)
}

/// Whether `asked` is `model`'s name.
fn names_model(asked: &str, model: &str) -> bool {
    !asked.is_empty() && asked == model_and_nozzle(model).0
}

/// The `profiles` directories of the Bambu Studios installed for the user
/// whose home is `home`, on the system rooted at `root`: the user's Flatpak,
/// the system's, then native packages.
pub fn profile_dirs(home: &Path, root: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![flatpak_profiles(home.join(".local/share/flatpak"))];
    dirs.extend(system_profile_dirs(root));
    dirs.retain(|profiles| profiles.join(VENDOR).is_dir());
    dirs
}

/// Where the system rooted at `root` can hold Bambu Studio's presets,
/// whether or not anything is there.
pub fn system_profile_dirs(root: &Path) -> Vec<PathBuf> {
    vec![
        flatpak_profiles(root.join("var/lib/flatpak")),
        root.join("usr/share/BambuStudio/profiles"),
        root.join("usr/local/share/BambuStudio/profiles"),
        root.join("opt/bambu-studio/resources/profiles"),
    ]
}

fn flatpak_profiles(installation: PathBuf) -> PathBuf {
    installation
        .join("app")
        .join(FLATPAK_ID)
        .join("current/active/files/share/BambuStudio/profiles")
}

/// Copies the preset folders of the first of `dirs` that holds any.
const COPY_SCRIPT: &str = r#"into=$1; shift
for dir do
  [ -d "$dir/BBL" ] || continue
  mkdir -p "$into/BBL" || exit 1
  for kind in machine process filament; do
    cp -R "$dir/BBL/$kind" "$into/BBL/" || exit 1
  done
  exit 0
done
exit 1"#;

/// Copy the presets of the first of `dirs` holding some into `into`, in
/// place of an earlier copy, which stays when this fails. `dirs` are the user's machine's (the host's,
/// inside a Flatpak, which `into` has to be visible to), so this is how the
/// app reads an install its sandbox hides. `false` when there is none, or it
/// cannot be copied.
pub fn copy_profiles(dirs: &[PathBuf], into: &Path) -> bool {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let beside = |what: &str| {
        let mut name = into.as_os_str().to_os_string();
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        name.push(format!(".{}.{number}.{what}", std::process::id()));
        PathBuf::from(name)
    };
    let fresh = beside("new");
    let copied = HostCommand::new("sh")
        .args(["-c", COPY_SCRIPT, "sh"])
        .arg(&fresh)
        .args(dirs)
        .into_std()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    let mut placed = false;
    if copied {
        let old = beside("old");
        let _ = std::fs::rename(into, &old);
        // refused when another copy got there first, which serves as well
        placed = std::fs::rename(&fresh, into).is_ok() || into.join(VENDOR).is_dir();
        let _ = std::fs::remove_dir_all(old);
    }
    let _ = std::fs::remove_dir_all(fresh);
    placed
}
