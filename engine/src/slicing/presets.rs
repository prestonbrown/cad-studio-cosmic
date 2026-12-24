//! A slicer's presets: each vendor's, as `<vendor>/{machine,process,
//! filament}/*.json` or packed in `<vendor>.opc` ([`opc`](super::opc)), and
//! the user's own. A preset is named by its `name` field and is built from
//! others: what it `inherits`, then each template it lists under `include`,
//! then its own keys, the later winning.
//!
//! A name is looked up among the vendor's presets, then OrcaSlicer's shared
//! filament library. A user's preset builds on one of its own or of any
//! vendor's.
//!
//! What connects to a printer (its address and keys) is dropped as a file is
//! read, so it is in nothing this module gives out.

use std::cmp::Ordering as Order;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};

use super::opc;
use crate::host::HostCommand;
use crate::parsing::slicer::{BedOutline, bed_outline};
use crate::printers::Slicer;
use crate::project::materials::Materials;

const VENDOR: &str = "BBL";
/// The vendor whose filaments every other vendor's build on.
const LIBRARY: &str = "OrcaFilamentLibrary";
/// The longest `inherits` chain followed.
const DEPTH: usize = 32;
const FLATPAK_ID: &str = "com.bambulab.BambuStudio";
/// The nozzle a printer named without one has.
const DEFAULT_NOZZLE: f64 = 0.4;
const DEFAULT_BED_TYPE: &str = "Textured PEI Plate";
/// Keys that describe a preset file, not a print.
const FILE_KEYS: [&str; 15] = [
    "renamed_from",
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
/// Keys a user's preset file has beside its settings.
const USER_FILE_KEYS: [&str; 9] = [
    "version",
    "is_custom_defined",
    "printer_settings_id",
    "print_settings_id",
    "filament_settings_id",
    "base_id",
    "user_id",
    "updated_time",
    "sync_info",
];
/// The build plates, as OrcaSlicer numbers them from 1.
const ORCA_PLATES: [&str; 6] = [
    "Cool Plate",
    "Engineering Plate",
    "High Temp Plate",
    "Textured PEI Plate",
    "Textured Cool Plate",
    "Supertack Plate",
];

/// Settings that name the kind of connection, not the printer or a secret.
/// OrcaSlicer resets the ones a project leaves out to its defaults, and the
/// user could then not send a print while the project is open.
const CONNECTION_KINDS: [&str; 5] = [
    "bbl_use_printhost",
    "host_type",
    "printer_agent",
    "printhost_authorization_type",
    "printhost_ssl_ignore_revoke",
];

/// Whether a setting says where a printer is or how to be let in, or could:
/// the settings of its plugins are free text. OrcaSlicer keeps the user's own
/// values of most of these when it opens a project; the rest are left blank
/// while the project is open.
pub fn is_connection_key(key: &str) -> bool {
    !CONNECTION_KINDS.contains(&key)
        && [
            "print_host",
            "printhost",
            "apikey",
            "api_key",
            "password",
            "token",
            "access_code",
            "serial_number",
            "plugin_config",
        ]
        .iter()
        .any(|part| key.contains(part))
}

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
    #[error("a printer described by hand has no slicer presets")]
    Manual,
    #[error("the presets of {} could not be read", vendors.join(", "))]
    Unreadable { vendors: Vec<String> },
}

/// A preset with everything it is built from merged in.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub name: String,
    /// The print settings, without the keys that describe the preset file.
    pub settings: Map<String, Value>,
    /// The filament's id at Bambu; `None` for other kinds.
    pub filament_id: Option<String>,
    /// The vendor's preset a user's own is built on.
    pub inherits: Option<String>,
    /// The settings a user's own preset changes in `inherits`, sorted.
    pub overrides: Vec<String>,
}

impl Preset {
    /// The strings of a list setting; a lone string counts as a list of one.
    pub(crate) fn strings(&self, key: &str) -> Vec<&str> {
        strings(&self.settings, key)
    }

    /// The items of a list of numbers or points, which a file may also write
    /// as one string with commas.
    fn items(&self, key: &str) -> impl Iterator<Item = &str> {
        self.strings(key)
            .into_iter()
            .flat_map(|item| item.split(','))
            .map(str::trim)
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
    /// The slicer whose presets these are.
    pub slicer: Slicer,
    pub printer: Preset,
    pub process: Preset,
    /// The filament of every color `filaments` does not name.
    pub filament: Preset,
    /// The filaments of the colors that print in another.
    pub filaments: BTreeMap<[u8; 3], Preset>,
    /// The filament types asked for that no preset for the printer has. The
    /// printer's own filament takes their place.
    pub missing: Vec<String>,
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

impl Target {
    pub fn filament_of(&self, color: &[u8; 3]) -> &Preset {
        self.filaments.get(color).unwrap_or(&self.filament)
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Machine,
    Process,
    Filament,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Machine, Kind::Process, Kind::Filament];

    fn folder(self) -> &'static str {
        match self {
            Kind::Machine => "machine",
            Kind::Process => "process",
            Kind::Filament => "filament",
        }
    }

    /// The list of this kind in a vendor's index, `<vendor>.json`.
    fn lists(self) -> &'static [&'static str] {
        match self {
            Kind::Machine => &["machine_model_list", "machine_list"],
            Kind::Process => &["process_list"],
            Kind::Filament => &["filament_list"],
        }
    }
}

type Files = HashMap<String, Map<String, Value>>;

struct Vendor {
    name: String,
    /// Indexed by [`Kind`].
    files: [Files; 3],
}

/// Where a preset was found.
#[derive(Debug, Clone, Copy, PartialEq)]
enum At {
    User,
    Vendor(usize),
}

/// A preset merged, before the keys that describe its file are taken out.
struct Merged {
    settings: Map<String, Value>,
    /// The vendor the preset is of, or is built on.
    vendor: Option<usize>,
    inherits: Option<String>,
    overrides: BTreeSet<String>,
}

/// A vendor to read presets of: a folder holding vendors, and which of them
/// are wanted from it (all, when `None`).
pub struct VendorDir<'a> {
    pub dir: &'a Path,
    pub only: Option<&'a [String]>,
}

/// What is looked up in a printer's own presets to choose one.
struct Choice {
    name: String,
    own: bool,
    vendor: Option<usize>,
    filament_type: String,
    compatible: Vec<String>,
    conditional: bool,
}

pub struct PresetLibrary {
    slicer: Slicer,
    /// By name.
    vendors: Vec<Vendor>,
    /// The vendors there are files of that could not be read.
    unreadable: BTreeSet<String>,
    /// The user's own, indexed by [`Kind`].
    user: [Files; 3],
}

fn same_type(filament: &Preset, kind: &str) -> bool {
    filament
        .first("filament_type")
        .is_ok_and(|of| of.eq_ignore_ascii_case(kind.trim()))
}

impl PresetLibrary {
    /// Read Bambu's presets under a Bambu Studio `profiles` directory.
    pub fn open(profiles_dir: &Path) -> Result<PresetLibrary, PresetError> {
        let read = |kind: Kind| read_folder(&profiles_dir.join(VENDOR).join(kind.folder()));
        Ok(PresetLibrary {
            slicer: Slicer::BambuStudio,
            vendors: vec![Vendor {
                name: VENDOR.to_string(),
                files: [
                    read(Kind::Machine)?,
                    read(Kind::Process)?,
                    read(Kind::Filament)?,
                ],
            }],
            user: Default::default(),
            unreadable: BTreeSet::new(),
        })
    }

    /// Read the presets of `slicer`: the vendors under `dirs`, each from the
    /// first that holds it, and the user's own under `user`. A vendor or a
    /// preset file that cannot be read is left out.
    pub fn load(slicer: Slicer, dirs: &[VendorDir], user: Option<&Path>) -> PresetLibrary {
        let mut vendors: Vec<Vendor> = Vec::new();
        let mut unreadable = BTreeSet::new();
        for VendorDir { dir, only } in dirs {
            for name in vendor_names(dir) {
                let wanted = only.is_none_or(|only| name == LIBRARY || only.contains(&name));
                if wanted && vendors.iter().all(|vendor| vendor.name != name) {
                    match read_vendor(dir, &name) {
                        Some(vendor) => vendors.push(vendor),
                        None if is_broken(dir, &name) => {
                            unreadable.insert(name);
                        }
                        None => {}
                    }
                }
            }
        }
        // another folder may hold the vendor too
        unreadable.retain(|name| vendors.iter().all(|vendor| vendor.name != *name));
        vendors.sort_by(|a, b| a.name.cmp(&b.name));
        let user = user.map_or_else(Default::default, |dir| {
            Kind::ALL.map(|kind| read_user(&dir.join(kind.folder())))
        });
        let mut library = PresetLibrary {
            slicer,
            vendors,
            unreadable,
            user,
        };
        // the slicer does not load a user's preset under a vendor's name
        for kind in Kind::ALL {
            let mut user = std::mem::take(&mut library.user[kind as usize]);
            user.retain(|name, _| library.stock(kind, name, None).is_none());
            library.user[kind as usize] = user;
        }
        library
    }

    /// The vendors whose presets are there and could not be read, by name.
    pub fn unreadable(&self) -> impl Iterator<Item = &str> {
        self.unreadable.iter().map(String::as_str)
    }

    /// The names of the printers there are to choose from, sorted.
    pub fn printers(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self
            .vendors
            .iter()
            .flat_map(|vendor| &vendor.files[Kind::Machine as usize])
            .filter(|(_, file)| is_printer(file))
            .map(|(name, _)| name.as_str())
            .chain(self.user_printers())
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// The names of the user's own printers, those whose parents are there.
    pub fn user_printers(&self) -> impl Iterator<Item = &str> {
        self.user[Kind::Machine as usize]
            .keys()
            .map(String::as_str)
            .filter(|name| self.merged(Kind::Machine, name).is_ok())
    }

    /// The vendor's printers of a model with one of the nozzle variants
    /// ("0.4"), by name.
    pub fn model_printers(&self, vendor: &str, model: &str, variants: &[&str]) -> Vec<&str> {
        let Some(at) = self.vendors.iter().position(|v| v.name == vendor) else {
            return Vec::new();
        };
        let mut names: Vec<&str> = self.vendors[at].files[Kind::Machine as usize]
            .iter()
            .filter(|(_, file)| is_printer(file))
            .filter(|(name, _)| {
                let Ok(merged) = self.merge(Kind::Machine, At::Vendor(at), name, &mut Vec::new())
                else {
                    return false;
                };
                let first = |key| strings(&merged.settings, key).first().copied();
                first("printer_model") == Some(model)
                    && first("printer_variant")
                        .or_else(|| first("nozzle_diameter"))
                        .is_some_and(|variant| variants.contains(&variant))
            })
            .map(|(name, _)| name.as_str())
            .collect();
        names.sort_unstable();
        names
    }

    /// The vendor a printer is of, or a user's own is built on.
    pub fn printer_vendor(&self, name: &str) -> Option<&str> {
        let vendor = self.merged(Kind::Machine, name).ok()?.vendor?;
        Some(&self.vendors[vendor].name)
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
        let (asked, nozzles) = model_and_nozzles(wanted);
        let nozzle = match nozzles[..] {
            [] => DEFAULT_NOZZLE,
            [only] => only,
            _ => return None,
        };
        let mut found = printers.into_iter().filter(|name| {
            let Ok(printer) = self.machine(name) else {
                return false;
            };
            let Some(size) = printer
                .items("nozzle_diameter")
                .next()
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

    /// A printer with a process and a filament: the ones it names as its
    /// defaults, the user's own preset of that name first. Where a default is
    /// not there, the first compatible by `compatible_printers`: the user's
    /// own that list the printer, then its vendor's, by name.
    pub fn target(&self, printer: &str) -> Result<Target, PresetError> {
        self.target_in(printer, &Materials::default())
    }

    /// [`Self::target`] with filaments of the types `materials` asks for. A
    /// type without a preset for the printer prints in its default filament,
    /// and is among the [`Target::missing`].
    pub fn target_in(&self, printer: &str, materials: &Materials) -> Result<Target, PresetError> {
        self.target_of_read(printer, materials)
            .map_err(|error| match error {
                // what is not there may be in what could not be read
                PresetError::Missing { .. } if !self.unreadable.is_empty() => {
                    PresetError::Unreadable {
                        vendors: self.unreadable.iter().cloned().collect(),
                    }
                }
                other => other,
            })
    }

    fn target_of_read(&self, printer: &str, materials: &Materials) -> Result<Target, PresetError> {
        let vendor = self.merged(Kind::Machine, printer)?.vendor;
        let mut printer = self.machine(printer)?;
        let process = self.default_process(&printer, vendor)?;
        let corners: Vec<String> = printer
            .items("printable_area")
            .map(str::to_string)
            .collect();
        let bed = bed_outline(corners.iter().map(String::as_str)).ok_or_else(|| {
            PresetError::Incomplete {
                name: printer.name.clone(),
                key: "printable_area",
            }
        })?;
        // a project lists the corners, where a preset may join them into one
        if matches!(
            printer.settings.get("printable_area"),
            Some(Value::String(_))
        ) {
            printer
                .settings
                .insert("printable_area".to_string(), Value::from(corners));
        }
        // the model file names the plate the printer ships with and the
        // filaments it is set up with
        let model = printer
            .strings("printer_model")
            .first()
            .and_then(|model| self.model(model, vendor));
        let own = self.default_filament(&printer, vendor, model)?;
        let mut missing = Vec::new();
        let mut of_type = |kind: &String| {
            if same_type(&own, kind) {
                return own.clone();
            }
            let found = self.filament_of_type(kind, &printer, vendor, model);
            if found.is_none() && !missing.contains(kind) {
                missing.push(kind.clone());
            }
            found.unwrap_or_else(|| own.clone())
        };
        let filament = (materials.default.as_ref()).map_or_else(|| own.clone(), &mut of_type);
        let filaments = (materials.colors.iter())
            .map(|(color, kind)| (*color, of_type(kind)))
            .collect();
        let bed_type = self.bed_type(&printer, model);
        let reach = reach(&printer, bed);
        Ok(Target {
            slicer: self.slicer,
            reach,
            printer,
            process,
            filament,
            filaments,
            missing,
            bed: bed.size,
            origin: bed.origin,
            bed_type,
        })
    }

    /// The filament types (PLA, PETG) there are presets for that fit the
    /// printer, sorted.
    pub fn filament_types(&self, printer: &str) -> Vec<String> {
        self.filament_types_of([printer]).pop().unwrap_or_default()
    }

    /// [`Self::filament_types`] of several printers, the filaments read once.
    pub fn filament_types_of<'a>(
        &self,
        printers: impl IntoIterator<Item = &'a str>,
    ) -> Vec<Vec<String>> {
        let filaments = self.choices(Kind::Filament);
        printers
            .into_iter()
            .map(|name| {
                let Ok(printer) = self.merged(Kind::Machine, name) else {
                    return Vec::new();
                };
                let names = printer_names(name, printer.inherits.as_deref());
                let types: BTreeSet<&str> = filaments
                    .iter()
                    .filter(|filament| {
                        self.of_printer(filament, printer.vendor)
                            && (filament.lists(&names)
                                || filament.compatible.is_empty() && !filament.conditional)
                    })
                    .map(|filament| filament.filament_type.as_str())
                    .filter(|kind| !kind.is_empty())
                    .collect();
                types.into_iter().map(str::to_string).collect()
            })
            .collect()
    }

    /// Whether the preset is the user's, the library's or the printer's
    /// vendor's.
    fn of_printer(&self, choice: &Choice, vendor: Option<usize>) -> bool {
        choice.own || choice.vendor == vendor || self.vendor_name(choice.vendor) == Some(LIBRARY)
    }

    fn vendor_name(&self, vendor: Option<usize>) -> Option<&str> {
        vendor.map(|at| self.vendors[at].name.as_str())
    }

    /// Every preset of a kind that can be chosen, the user's own first, each
    /// group by name.
    fn choices(&self, kind: Kind) -> Vec<Choice> {
        let stock = self.vendors.iter().enumerate().flat_map(|(at, vendor)| {
            vendor.files[kind as usize]
                .iter()
                .filter(|(_, file)| text(file, "instantiation") != Some("false"))
                .map(move |(name, _)| (At::Vendor(at), name))
        });
        let mut choices: Vec<Choice> = self.user[kind as usize]
            .keys()
            .map(|name| (At::User, name))
            .chain(stock)
            .filter_map(|(at, name)| {
                let merged = self.merge(kind, at, name, &mut Vec::new()).ok()?;
                let first = |key: &str| {
                    strings(&merged.settings, key)
                        .first()
                        .map(|value| value.to_string())
                };
                Some(Choice {
                    name: name.clone(),
                    own: at == At::User,
                    vendor: merged.vendor,
                    filament_type: first("filament_type").unwrap_or_default(),
                    compatible: strings(&merged.settings, "compatible_printers")
                        .into_iter()
                        .filter(|name| !name.is_empty())
                        .map(str::to_string)
                        .collect(),
                    conditional: first("compatible_printers_condition")
                        .is_some_and(|condition| !condition.is_empty()),
                })
            })
            .collect();
        choices.sort_by(|a, b| match b.own.cmp(&a.own) {
            Order::Equal => a.name.cmp(&b.name),
            other => other,
        });
        choices
    }

    /// The first preset of a kind that lists the printer as compatible and
    /// `wanted` takes.
    fn compatible(
        &self,
        kind: Kind,
        printer: &Preset,
        vendor: Option<usize>,
        wanted: impl Fn(&Choice) -> bool,
    ) -> Option<Preset> {
        let names = printer_names(&printer.name, printer.inherits.as_deref());
        self.choices(kind)
            .into_iter()
            .filter(|choice| {
                self.of_printer(choice, vendor) && choice.lists(&names) && wanted(choice)
            })
            .find_map(|choice| self.flatten_near(kind, &choice.name, choice.vendor).ok())
    }

    fn default_process(
        &self,
        printer: &Preset,
        vendor: Option<usize>,
    ) -> Result<Preset, PresetError> {
        let named = printer.first("default_print_profile");
        let failed = match named.and_then(|name| self.flatten_near(Kind::Process, name, vendor)) {
            Err(failed @ (PresetError::Missing { .. } | PresetError::Incomplete { .. })) => failed,
            found => return found,
        };
        self.compatible(Kind::Process, printer, vendor, |_| true)
            .ok_or(failed)
    }

    /// The printer's default filament. Where that names a preset the slicer
    /// does not install or one made for other printers, the first PLA its
    /// model lists that fits it, then the first compatible PLA. Where none
    /// fits: the default as named, a PLA the model lists, any compatible one.
    fn default_filament(
        &self,
        printer: &Preset,
        vendor: Option<usize>,
        model: Option<&Map<String, Value>>,
    ) -> Result<Preset, PresetError> {
        let near = |name: &str| self.flatten_near(Kind::Filament, name, vendor);
        let named = printer.first("default_filament_profile").and_then(near);
        let named = match named {
            Err(PresetError::Missing { .. } | PresetError::Incomplete { .. }) => named,
            Ok(ref filament) if !self.fits(filament, printer, vendor) => named,
            found => return found,
        };
        let listed: Vec<Preset> = model
            .and_then(|model| text(model, "default_materials"))
            .into_iter()
            .flat_map(|list| list.split(';'))
            .filter(|name| name.contains("PLA") && !name.contains("Support"))
            .filter_map(|name| near(name).ok())
            .collect();
        if let Some(fitting) = listed
            .iter()
            .find(|filament| self.fits(filament, printer, vendor))
        {
            return Ok(fitting.clone());
        }
        self.compatible(Kind::Filament, printer, vendor, |choice| {
            choice.filament_type == "PLA"
        })
        .map_or(named, Ok)
        .or_else(|failed| {
            listed
                .into_iter()
                .next()
                .or_else(|| self.compatible(Kind::Filament, printer, vendor, |_| true))
                .ok_or(failed)
        })
    }

    /// The filament of type `kind` for the printer: the first of the user's
    /// own, one its model is set up with, the generic one, any.
    fn filament_of_type(
        &self,
        kind: &str,
        printer: &Preset,
        vendor: Option<usize>,
        model: Option<&Map<String, Value>>,
    ) -> Option<Preset> {
        let listed: Vec<&str> = model
            .and_then(|model| text(model, "default_materials"))
            .into_iter()
            .flat_map(|list| list.split(';'))
            .collect();
        let rank = |choice: &Choice| {
            if choice.own {
                0
            } else if listed.contains(&choice.name.as_str()) {
                1
            } else if choice.name.contains("Generic") {
                2
            } else {
                3
            }
        };
        let names = printer_names(&printer.name, printer.inherits.as_deref());
        let mut choices: Vec<Choice> = (self.choices(Kind::Filament).into_iter())
            .filter(|choice| {
                choice.filament_type.eq_ignore_ascii_case(kind.trim())
                    && self.of_printer(choice, vendor)
                    && (choice.lists(&names) || choice.compatible.is_empty() && !choice.conditional)
            })
            .collect();
        choices.sort_by_key(rank);
        choices.into_iter().find_map(|choice| {
            self.flatten_near(Kind::Filament, &choice.name, choice.vendor)
                .ok()
        })
    }

    /// Whether a filament can be used on the printer: it lists it, or lists
    /// none. OrcaSlicer shows another filament's name for one that cannot.
    fn fits(&self, filament: &Preset, printer: &Preset, vendor: Option<usize>) -> bool {
        let names = printer_names(&printer.name, printer.inherits.as_deref());
        self.merged_near(Kind::Filament, &filament.name, vendor)
            .is_ok_and(|merged| {
                let mut listed = strings(&merged.settings, "compatible_printers")
                    .into_iter()
                    .filter(|name| !name.is_empty())
                    .peekable();
                listed.peek().is_none() || listed.any(|name| names.contains(&name))
            })
    }

    fn model(&self, name: &str, vendor: Option<usize>) -> Option<&Map<String, Value>> {
        let (at, name) = self.stock(Kind::Machine, name, vendor)?;
        self.vendors[at].files[Kind::Machine as usize].get(name)
    }

    fn bed_type(&self, printer: &Preset, model: Option<&Map<String, Value>>) -> String {
        match self.slicer {
            Slicer::BambuStudio => model
                .and_then(|model| text(model, "default_bed_type"))
                .unwrap_or(DEFAULT_BED_TYPE)
                .to_string(),
            // the rule of OrcaSlicer's `get_default_bed_type`
            Slicer::OrcaSlicer => {
                let named = printer
                    .strings("default_bed_type")
                    .first()
                    .and_then(|named| {
                        ORCA_PLATES
                            .iter()
                            .find(|plate| *plate == named)
                            .or_else(|| {
                                let number: usize = named.parse().ok()?;
                                ORCA_PLATES.get(number.checked_sub(1)?)
                            })
                    });
                let cool = model
                    .and_then(|model| text(model, "model_id"))
                    .is_some_and(|id| matches!(id, "BL-P001" | "BL-P002" | "C13"));
                named
                    .copied()
                    .unwrap_or(if cool {
                        "Cool Plate"
                    } else {
                        "High Temp Plate"
                    })
                    .to_string()
            }
        }
    }

    /// The vendor's preset of a name: `near`'s first, then the library's,
    /// then another vendor's, one that can be chosen before a template.
    fn stock<'a>(
        &'a self,
        kind: Kind,
        name: &str,
        near: Option<usize>,
    ) -> Option<(usize, &'a str)> {
        let in_vendor = |at: usize| {
            self.vendors[at].files[kind as usize]
                .get_key_value(name)
                .map(|(name, file)| (at, name.as_str(), file))
        };
        let library = self.vendors.iter().position(|v| v.name == LIBRARY);
        near.into_iter()
            .chain(library)
            .find_map(in_vendor)
            .or_else(|| {
                let all = || (0..self.vendors.len()).filter_map(in_vendor);
                all()
                    .find(|(_, _, file)| text(file, "instantiation") == Some("true"))
                    .or_else(|| all().next())
            })
            .map(|(at, name, _)| (at, name))
    }

    /// The vendor's preset that was once called `name`.
    fn renamed(&self, kind: Kind, name: &str) -> Option<(usize, &str)> {
        self.vendors.iter().enumerate().find_map(|(at, vendor)| {
            vendor.files[kind as usize]
                .iter()
                .filter(|(_, file)| {
                    text(file, "renamed_from")
                        .is_some_and(|old| old.split(';').any(|old| old.trim_matches('"') == name))
                })
                .map(|(new, _)| (at, new.as_str()))
                .min_by_key(|(_, new)| *new)
        })
    }

    /// The user's preset of a name, else the vendor's.
    fn locate<'a>(&'a self, kind: Kind, name: &str, near: Option<usize>) -> Option<(At, &'a str)> {
        if let Some((name, _)) = self.user[kind as usize].get_key_value(name) {
            return Some((At::User, name));
        }
        self.stock(kind, name, near)
            .or_else(|| self.renamed(kind, name))
            .map(|(at, name)| (At::Vendor(at), name))
    }

    fn merged(&self, kind: Kind, name: &str) -> Result<Merged, PresetError> {
        self.merged_near(kind, name, None)
    }

    fn merged_near(
        &self,
        kind: Kind,
        name: &str,
        near: Option<usize>,
    ) -> Result<Merged, PresetError> {
        let (at, name) = self
            .locate(kind, name, near)
            .ok_or_else(|| missing(kind, name))?;
        self.merge(kind, at, name, &mut Vec::new())
    }

    /// `chain` holds the presets that lead here.
    fn merge<'a>(
        &'a self,
        kind: Kind,
        at: At,
        name: &'a str,
        chain: &mut Vec<(At, &'a str)>,
    ) -> Result<Merged, PresetError> {
        if chain.contains(&(at, name)) || chain.len() >= DEPTH {
            return Err(PresetError::Cycle(name.to_string()));
        }
        let files = match at {
            At::User => &self.user,
            At::Vendor(vendor) => &self.vendors[vendor].files,
        };
        let file = files[kind as usize]
            .get(name)
            .ok_or_else(|| missing(kind, name))?;
        chain.push((at, name));
        let parent = text(file, "inherits").filter(|parent| !parent.is_empty());
        let included = file
            .get("include")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        let mut merged = Merged {
            settings: Map::new(),
            vendor: match at {
                At::User => None,
                At::Vendor(vendor) => Some(vendor),
            },
            inherits: None,
            overrides: BTreeSet::new(),
        };
        for (source, inherited) in parent
            .map(|parent| (parent, true))
            .into_iter()
            .chain(included.map(|source| (source, false)))
        {
            // the slicer keeps a preset whose template is not there
            if !inherited && self.locate(kind, source, None).is_none() {
                continue;
            }
            let (from, source) = match at {
                At::Vendor(vendor) => {
                    let has =
                        |at: &usize| self.vendors[*at].files[kind as usize].contains_key(source);
                    let library = self
                        .vendors
                        .iter()
                        .position(|v| v.name == LIBRARY)
                        .filter(|_| inherited);
                    let found = [Some(vendor), library].into_iter().flatten().find(has);
                    (At::Vendor(found.unwrap_or(vendor)), source)
                }
                At::User => {
                    let own = self.user[kind as usize].contains_key(source) && source != name;
                    if own {
                        (At::User, source)
                    } else {
                        let (vendor, source) = self
                            .stock(kind, source, None)
                            .or_else(|| self.renamed(kind, source))
                            .ok_or_else(|| missing(kind, source))?;
                        (At::Vendor(vendor), source)
                    }
                }
            };
            let parent = self.merge(kind, from, source, chain)?;
            merged.settings.extend(parent.settings);
            if at == At::User && inherited {
                merged.vendor = parent.vendor;
                merged.overrides = parent.overrides;
                merged.inherits = match from {
                    At::User => parent.inherits,
                    At::Vendor(_) => Some(source.to_string()),
                };
            }
        }
        let mut own = file.clone();
        if at == At::User {
            if merged.inherits.is_some() {
                merged.overrides.extend(
                    own.keys()
                        .filter(|key| !FILE_KEYS.contains(&key.as_str()))
                        .cloned(),
                );
            }
            fill_nils(&mut own, &merged.settings);
        }
        merged.settings.extend(own);
        chain.pop();
        Ok(merged)
    }

    fn flatten(&self, kind: Kind, name: &str) -> Result<Preset, PresetError> {
        self.flatten_near(kind, name, None)
    }

    fn flatten_near(
        &self,
        kind: Kind,
        name: &str,
        near: Option<usize>,
    ) -> Result<Preset, PresetError> {
        let mut merged = self.merged_near(kind, name, near)?;
        let filament_id = text(&merged.settings, "filament_id").map(str::to_string);
        for key in FILE_KEYS {
            merged.settings.remove(key);
        }
        Ok(Preset {
            name: name.to_string(),
            settings: merged.settings,
            filament_id,
            inherits: merged.inherits,
            overrides: merged.overrides.into_iter().collect(),
        })
    }
}

impl Choice {
    fn lists(&self, names: &[&str]) -> bool {
        self.compatible
            .iter()
            .any(|compatible| names.contains(&compatible.as_str()))
    }
}

/// The names a printer goes by in `compatible_printers`: its own, and the
/// vendor's preset it is built on.
fn printer_names<'a>(name: &'a str, inherits: Option<&'a str>) -> Vec<&'a str> {
    std::iter::once(name).chain(inherits).collect()
}

fn missing(kind: Kind, name: &str) -> PresetError {
    PresetError::Missing {
        kind: kind.folder(),
        name: name.to_string(),
    }
}

fn is_printer(file: &Map<String, Value>) -> bool {
    text(file, "type") == Some("machine") && text(file, "instantiation") == Some("true")
}

fn strings<'a>(settings: &'a Map<String, Value>, key: &str) -> Vec<&'a str> {
    match settings.get(key) {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(text)) => vec![text],
        _ => Vec::new(),
    }
}

/// A user's list may say "nil" for a variant it leaves as it was. Lists of one
/// keep it, where it is the value itself.
fn fill_nils(own: &mut Map<String, Value>, parent: &Map<String, Value>) {
    for (key, value) in own {
        let (Value::Array(items), Some(Value::Array(inherited))) = (value, parent.get(key)) else {
            continue;
        };
        if items.len() < 2 {
            continue;
        }
        for (item, inherited) in items.iter_mut().zip(inherited) {
            if item.as_str() == Some("nil") {
                *item = inherited.clone();
            }
        }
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

/// The preset a file holds, without anything that connects to a printer.
fn read_file(path: &Path) -> Result<Map<String, Value>, String> {
    let json = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut file: Map<String, Value> = serde_json::from_slice(&json).map_err(|e| e.to_string())?;
    file.retain(|key, _| !is_connection_key(key));
    Ok(file)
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
        let file = read_file(&path).map_err(|reason| failed(&path, reason))?;
        // a file without a name is not a preset anything can refer to
        if let Some(name) = text(&file, "name") {
            files.insert(name.to_string(), file);
        }
    }
    Ok(files)
}

/// The vendors a folder holds, as `<vendor>.json` or `<vendor>.opc`, by name.
fn vendor_names(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let extension = path.extension()?.to_str()?;
            if !matches!(extension, "json" | "opc") {
                return None;
            }
            Some(path.file_stem()?.to_str()?.to_string())
        })
        .collect()
}

/// A profile version as numbers, to compare: "02.04.00.02" is older than
/// "2.4.0.3".
fn version(text: &str) -> Option<Vec<u64>> {
    let numbers = text.split(['-', '+']).next()?;
    numbers.split('.').map(|part| part.parse().ok()).collect()
}

/// Whether a vendor that gave no presets has something that should have: a
/// packed file, or an index that is not JSON.
fn is_broken(dir: &Path, name: &str) -> bool {
    let index = dir.join(format!("{name}.json"));
    dir.join(format!("{name}.opc")).exists() || index.exists() && read_file(&index).is_err()
}

/// A vendor's presets: the packed file when it is at least as new as the
/// JSON beside it, else the JSON.
fn read_vendor(dir: &Path, name: &str) -> Option<Vendor> {
    let index = read_file(&dir.join(format!("{name}.json"))).ok();
    let folder = dir.join(name);
    let packed_path = dir.join(format!("{name}.opc"));
    let packed = std::fs::metadata(&packed_path)
        .ok()
        .filter(|file| file.len() <= opc::MAX_BYTES)
        .and_then(|_| opc::decode(&std::fs::read(&packed_path).ok()?).ok())
        .filter(|packed| {
            let has_json = dir.join(format!("{name}.json")).exists();
            packed.vendor == name
                && (!has_json
                    || index
                        .as_ref()
                        .and_then(|index| version(text(index, "version")?))
                        .zip(version(&packed.version))
                        .is_some_and(|(json, packed)| packed >= json))
        });
    if let Some(packed) = packed {
        let files = [packed.machines, packed.processes, packed.filaments].map(|presets| {
            presets
                .into_iter()
                .filter_map(|mut preset| {
                    preset.retain(|key, _| !is_connection_key(key));
                    Some((text(&preset, "name")?.to_string(), preset))
                })
                .collect()
        });
        return Some(Vendor {
            name: name.to_string(),
            files,
        });
    }
    let files = Kind::ALL.map(|kind| {
        let listed: Vec<PathBuf> = kind
            .lists()
            .iter()
            .filter_map(|list| index.as_ref()?.get(*list)?.as_array())
            .flatten()
            .filter_map(|entry| entry.get("sub_path")?.as_str())
            .map(Path::new)
            .filter(|path| {
                path.components()
                    .all(|part| matches!(part, std::path::Component::Normal(_)))
            })
            .map(|path| folder.join(path))
            .collect();
        let paths = if listed.is_empty() {
            json_files(&folder.join(kind.folder()))
        } else {
            listed
        };
        by_name(paths)
    });
    files.iter().any(|files| !files.is_empty()).then(|| Vendor {
        name: name.to_string(),
        files,
    })
}

/// The `.json` files of a folder and its subfolders, sorted.
fn json_files(folder: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut folders = vec![(folder.to_path_buf(), 0)];
    while let Some((folder, depth)) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() && depth < 4 {
                folders.push((path, depth + 1));
            } else if path.extension().is_some_and(|e| e == "json") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// The presets of `paths` by name, those that cannot be read left out.
fn by_name(paths: Vec<PathBuf>) -> Files {
    paths
        .iter()
        .filter_map(|path| read_file(path).ok())
        .filter_map(|file| Some((text(&file, "name")?.to_string(), file)))
        .collect()
}

/// The user's own presets of one kind: those in the folder, and those in its
/// `base` folder, which inherit from nothing.
fn read_user(folder: &Path) -> Files {
    let mut paths = Vec::new();
    for folder in [folder.join("base"), folder.to_path_buf()] {
        let mut here: Vec<PathBuf> = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "json"))
            .collect();
        here.sort();
        paths.extend(here);
    }
    let mut files = by_name(paths);
    for file in files.values_mut() {
        file.retain(|key, _| !USER_FILE_KEYS.contains(&key.as_str()));
    }
    files
}

/// A printer's name brought to one spelling (lowercase, no spaces or brand,
/// nothing about what it is sold with), and the nozzle sizes it names.
fn model_and_nozzles(wanted: &str) -> (String, Vec<f64>) {
    let mut text: Vec<char> = wanted.to_lowercase().chars().collect();
    // a comma between digits is a decimal point
    for i in 1..text.len().saturating_sub(1) {
        if text[i] == ',' && text[i - 1].is_ascii_digit() && text[i + 1].is_ascii_digit() {
            text[i] = '.';
        }
    }
    let text: String = text.into_iter().collect();
    let mut name = String::new();
    // everything after "with" is extras; after "ams", the words naming which
    let (mut with, mut ams) = (false, false);
    let mut nozzles: Vec<f64> = Vec::new();
    for word in
        text.split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | '-' | '_' | '+'))
    {
        let number = word.strip_suffix("mm").unwrap_or(word);
        match number.parse::<f64>() {
            Ok(size) if number.contains('.') => {
                if !nozzles.contains(&size) {
                    nozzles.push(size);
                }
            }
            _ if with || matches!(word, "" | "mm" | "nozzle") => {}
            _ if word == "with" => with = true,
            _ if word == "ams" => ams = true,
            _ if word == "combo" => ams = false,
            _ if ams && matches!(word, "2" | "pro" | "lite" | "ht") => {}
            _ => {
                ams = false;
                name += word;
            }
        }
    }
    let model = name
        .strip_prefix("bambulab")
        .or_else(|| name.strip_prefix("bambu"))
        .unwrap_or(&name);
    let model = if model == "x1c" { "x1carbon" } else { model };
    (model.to_string(), nozzles)
}

/// Whether `asked` is `model`'s name.
fn names_model(asked: &str, model: &str) -> bool {
    !asked.is_empty() && asked == model_and_nozzles(model).0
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

/// Copies the preset folders of the first of `dirs` that holds any, and the
/// index beside them, without which the vendor is not found.
const COPY_SCRIPT: &str = r#"into=$1; shift
for dir do
  [ -d "$dir/BBL" ] || continue
  mkdir -p "$into/BBL" || exit 1
  for kind in machine process filament; do
    cp -R "$dir/BBL/$kind" "$into/BBL/" || exit 1
  done
  [ ! -f "$dir/BBL.json" ] || cp "$dir/BBL.json" "$into/" || exit 1
  exit 0
done
exit 1"#;

/// Copy the presets of the first of `dirs` holding some into `into`, in
/// place of an earlier copy, which stays when this fails. `dirs` are the
/// user's machine's (the host's, inside a Flatpak, which `into` has to be
/// visible to), so this is how the app reads an install its sandbox hides.
/// `false` when there is none, or it cannot be copied.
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
    let placed = copied && swap_in(&fresh, into, &beside("old"));
    let _ = std::fs::remove_dir_all(fresh);
    placed
}

/// Put the copy at `fresh` in place of the one at `into`, which goes by way of
/// `old`. Also `true` when another copy got there first, which serves as well.
fn swap_in(fresh: &Path, into: &Path, old: &Path) -> bool {
    let _ = std::fs::rename(into, old);
    // refused when `into` holds another copy
    let placed = std::fs::rename(fresh, into).is_ok() || into.join(VENDOR).is_dir();
    let _ = std::fs::remove_dir_all(old);
    placed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slicing::opc::tests::{one_string, options, packed};

    /// The printers of the packed vendor "Acme" (version 1.2.0.3), beside
    /// the JSON of the version given, and of a second vendor.
    fn printers(packed_file: &[u8], json_version: Option<&str>) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let put = |path: &str, content: &[u8]| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        put("Acme.opc", packed_file);
        let preset =
            |name: &str| format!(r#"{{"type":"machine","instantiation":"true","name":"{name}"}}"#);
        if let Some(version) = json_version {
            put(
                "Acme.json",
                format!(r#"{{"version":"{version}"}}"#).as_bytes(),
            );
            put("Acme/machine/j.json", preset("From JSON").as_bytes());
        }
        put("Other.json", br#"{"version":"1.0"}"#);
        put("Other/machine/o.json", preset("Other").as_bytes());
        let dirs = [VendorDir {
            dir: dir.path(),
            only: None,
        }];
        let library = PresetLibrary::load(Slicer::OrcaSlicer, &dirs, None);
        library.printers().into_iter().map(str::to_string).collect()
    }

    #[test]
    fn a_copy_that_loses_to_another_serves_as_well() {
        let dir = tempfile::tempdir().unwrap();
        let (fresh, into, old) = (
            dir.path().join("fresh"),
            dir.path().join("into"),
            dir.path().join("old"),
        );
        for copy in [&fresh, &into] {
            std::fs::create_dir_all(copy.join(VENDOR)).unwrap();
        }
        // the other copy arrived after the earlier one was moved away, which
        // a file where that would go stands in for
        std::fs::write(&old, "").unwrap();
        assert!(swap_in(&fresh, &into, &old));
        assert!(into.join(VENDOR).is_dir());
    }

    #[test]
    fn a_packed_vendor_wins_unless_the_json_is_newer() {
        let good = packed(options()).file();
        let from_packed = ["Acme One 0.4", "Other"];
        let from_json = ["From JSON", "Other"];
        assert_eq!(printers(&good, None), from_packed);
        assert_eq!(printers(&good, Some("01.02.00.02")), from_packed);
        assert_eq!(printers(&good, Some("01.02.00.03")), from_packed);
        assert_eq!(printers(&good, Some("01.02.00.04")), from_json);
    }

    #[test]
    fn a_packed_preset_keeps_no_way_to_reach_a_printer() {
        let dir = tempfile::tempdir().unwrap();
        let file = packed(one_string("print_host", "10.9.8.7")).file();
        std::fs::write(dir.path().join("Acme.opc"), file).unwrap();
        let dirs = [VendorDir {
            dir: dir.path(),
            only: None,
        }];
        let library = PresetLibrary::load(Slicer::OrcaSlicer, &dirs, None);
        let machine = &library.vendors[0].files[Kind::Machine as usize]["Acme One 0.4"];
        assert_eq!(machine.get("print_host"), None);
    }

    #[test]
    fn only_settings_that_name_no_printer_and_no_secret_are_kept() {
        for kept in CONNECTION_KINDS.into_iter().chain(["printable_area"]) {
            assert!(!is_connection_key(kept), "{kept}");
        }
        for dropped in [
            "print_host",
            "print_host_webui",
            "printhost_apikey",
            "printhost_cafile",
            "printhost_password",
            "printhost_port",
            "printhost_user",
            "flashforge_serial_number",
            "bambu_access_code",
            "printer_plugin_config_overrides",
        ] {
            assert!(is_connection_key(dropped), "{dropped}");
        }
    }

    #[test]
    fn a_packed_vendor_that_cannot_be_read_leaves_the_json_or_is_skipped() {
        let bad = &packed(options()).file()[..40];
        assert_eq!(printers(bad, Some("01.00.00.00")), ["From JSON", "Other"]);
        assert_eq!(printers(bad, None), ["Other"]);
    }
}
