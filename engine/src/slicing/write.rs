//! Plates written as one Bambu Studio or OrcaSlicer project 3MF: the plates on
//! the grid [`plate_center`] places them on, each printed piece ([`pieces`]) one
//! object with a component per color of each of its parts (one painted
//! component for a part whose colors are not solids of their own), the filament
//! slot of every component, and the printer, process and filament settings. The
//! same input gives the same bytes.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::LazyLock;

use quick_xml::escape::escape;
use serde_json::{Map, Value};

use super::pieces::pieces;
use super::place::tower_spot;
use super::presets::{Preset, Target};
use super::tower::FLUSH;
use crate::parsing::slicer::{Plate, plate_center};
use crate::parsing::{Part, TriangleColor};
use crate::printers::Slicer;

/// The slicer version the file says it was saved by. Bambu Studio drops the
/// filaments of a project that names a much older one.
const BAMBU_VERSION: &str = "02.09.01.70";
/// What OrcaSlicer 2.5.4 writes: the Bambu Studio version it is compatible
/// with, under that name, and its own beside it.
const ORCA_COMPATIBLE_VERSION: &str = "02.08.01.55";
const ORCA_VERSION: &str = "2.5.4";
/// The highest filament slot a painted triangle can name.
const PAINT_SLOTS: usize = 17;
/// The color of the slot uncolored triangles print in.
pub const UNCOLORED: [u8; 3] = [0x80, 0x80, 0x80];
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("no plates to write")]
    NoPlates,
    #[error("plate {0} holds no parts")]
    EmptyPlate(usize),
    #[error("part {0:?} has no triangle with an area")]
    EmptyPart(String),
    #[error("part {0:?} has a coordinate that is not a number")]
    NotANumber(String),
    #[error("part {0:?} is painted in more colors than the slicer takes")]
    TooManyColors(String),
    #[error("zip: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("zip entry: {0}")]
    Io(#[from] std::io::Error),
    #[error("project settings: {0}")]
    Json(#[from] serde_json::Error),
}

/// How many filaments the plates print with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorNeed {
    /// The colors all the plates print between them.
    pub total: usize,
    /// The colors each plate prints, in the plates' order.
    pub plates: Vec<usize>,
}

/// The colors [`write_project`]'s plates print; uncolored counts as a color
/// of its own, [`UNCOLORED`]. A color only a triangle without area has is not
/// printed, though the project lists a filament for it.
pub fn color_need(plates: &[Plate]) -> ColorNeed {
    let colors: Vec<_> = plates.iter().map(plate_colors).collect();
    ColorNeed {
        total: colors.iter().flatten().collect::<BTreeSet<_>>().len(),
        plates: colors.iter().map(BTreeSet::len).collect(),
    }
}

/// The colors of the triangles of a plate that are written.
pub(super) fn plate_colors(plate: &Plate) -> BTreeSet<[u8; 3]> {
    plate
        .parts
        .iter()
        .flat_map(|part| part.positions.chunks_exact(3).zip(&part.triangle_colors))
        .filter(|(corners, _)| !flat(corners))
        .map(|(_, color)| color.unwrap_or(UNCOLORED))
        .collect()
}

/// The color of each filament slot, slot 1 first: [`UNCOLORED`] when anything
/// is uncolored, then the parts' colors in the order they first appear.
pub fn slot_colors(plates: &[Plate]) -> Vec<[u8; 3]> {
    let colors = || {
        plates
            .iter()
            .flat_map(|plate| &plate.parts)
            .flat_map(|part| &part.triangle_colors)
    };
    let mut slots: Vec<[u8; 3]> = Vec::new();
    if colors().any(Option::is_none) {
        slots.push(UNCOLORED);
    }
    for &color in colors().flatten() {
        if !slots.contains(&color) {
            slots.push(color);
        }
    }
    slots
}

/// Each slot of [`slot_colors`] with the names of the parts that use it.
pub fn slots_with_parts(plates: &[Plate]) -> Vec<([u8; 3], Vec<String>)> {
    let mut slots: Vec<_> = slot_colors(plates)
        .into_iter()
        .map(|color| (color, Vec::new()))
        .collect();
    for part in plates.iter().flat_map(|plate| &plate.parts) {
        for (color, parts) in &mut slots {
            let uses = |one: &TriangleColor| one.unwrap_or(UNCOLORED) == *color;
            if !parts.contains(&part.name) && part.triangle_colors.iter().any(uses) {
                parts.push(part.name.clone());
            }
        }
    }
    slots
}

/// The triangles of one color of a part, corners shared.
#[derive(Default)]
struct Mesh {
    /// 1-based filament slot.
    slot: usize,
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[usize; 3]>,
    index: HashMap<[u32; 3], usize>,
    /// The slot each triangle prints in, where they are not all `slot`.
    paint: Vec<usize>,
}

impl Mesh {
    fn vertex(&mut self, p: [f32; 3]) -> usize {
        // adding zero turns -0.0 into 0.0, one corner with one key
        let p = p.map(|v| v + 0.0);
        *self.index.entry(p.map(f32::to_bits)).or_insert_with(|| {
            self.vertices.push(p);
            self.vertices.len() - 1
        })
    }

    /// Whether every edge is run as often one way as the other, so that the
    /// mesh bounds a solid the slicer can cut.
    fn closed(&self) -> bool {
        let mut edges: HashMap<(usize, usize), i32> = HashMap::new();
        for &[a, b, c] in &self.triangles {
            for (from, to) in [(a, b), (b, c), (c, a)] {
                *edges.entry((from.min(to), from.max(to))).or_default() +=
                    if from < to { 1 } else { -1 };
            }
        }
        edges.values().all(|&net| net == 0)
    }

    fn area(&self) -> f64 {
        self.triangles
            .iter()
            .map(|triangle| {
                let [a, b, c] = triangle.map(|i| self.vertices[i].map(f64::from));
                let u = [0, 1, 2].map(|i| b[i] - a[i]);
                let v = [0, 1, 2].map(|i| c[i] - a[i]);
                let cross = [
                    u[1] * v[2] - u[2] * v[1],
                    u[2] * v[0] - u[0] * v[2],
                    u[0] * v[1] - u[1] * v[0],
                ];
                cross.iter().map(|x| x * x).sum::<f64>().sqrt() / 2.0
            })
            .sum()
    }
}

/// A part as the meshes it is written as: one per color, in the order its
/// colors first appear, when each color is a solid of its own; else a single
/// mesh with the other colors painted on its triangles.
fn meshes(part: &Part, slots: &[[u8; 3]]) -> Result<Vec<Mesh>, WriteError> {
    if part.positions.iter().flatten().any(|v| !v.is_finite()) {
        return Err(WriteError::NotANumber(part.name.clone()));
    }
    let slot_of = |color: TriangleColor| {
        // `slot_colors` holds every color of every part
        slots
            .iter()
            .position(|&slot| slot == color.unwrap_or(UNCOLORED))
            .map_or(1, |at| at + 1)
    };
    let mut meshes: Vec<Mesh> = Vec::new();
    for (corners, &color) in part.positions.chunks_exact(3).zip(&part.triangle_colors) {
        if flat(corners) {
            continue;
        }
        let slot = slot_of(color);
        let at = meshes
            .iter()
            .position(|mesh| mesh.slot == slot)
            .unwrap_or_else(|| {
                meshes.push(Mesh {
                    slot,
                    ..Mesh::default()
                });
                meshes.len() - 1
            });
        let mesh = &mut meshes[at];
        let triangle = [0, 1, 2].map(|i| mesh.vertex(corners[i]));
        mesh.triangles.push(triangle);
    }
    if meshes.is_empty() {
        return Err(WriteError::EmptyPart(part.name.clone()));
    }
    if meshes.len() == 1 || meshes.iter().all(Mesh::closed) {
        return Ok(meshes);
    }
    painted(part, &meshes, &slot_of).map(|mesh| vec![mesh])
}

/// The whole part as one mesh, in the slot that covers the most of its
/// surface, the first of equals.
fn painted(
    part: &Part,
    colors: &[Mesh],
    slot_of: &dyn Fn(TriangleColor) -> usize,
) -> Result<Mesh, WriteError> {
    let mut main = (colors[0].slot, colors[0].area());
    for color in &colors[1..] {
        let area = color.area();
        if area > main.1 {
            main = (color.slot, area);
        }
    }
    let mut mesh = Mesh {
        slot: main.0,
        ..Mesh::default()
    };
    for (corners, &color) in part.positions.chunks_exact(3).zip(&part.triangle_colors) {
        if flat(corners) {
            continue;
        }
        let slot = slot_of(color);
        if slot > PAINT_SLOTS {
            return Err(WriteError::TooManyColors(part.name.clone()));
        }
        let triangle = [0, 1, 2].map(|i| mesh.vertex(corners[i]));
        mesh.triangles.push(triangle);
        mesh.paint.push(slot);
    }
    Ok(mesh)
}

/// Two corners in one place make no surface, and 3MF forbids them.
fn flat(corners: &[[f32; 3]]) -> bool {
    corners[0] == corners[1] || corners[1] == corners[2] || corners[2] == corners[0]
}

/// How `paint_color` names a slot for a whole triangle.
fn paint_code(slot: usize) -> String {
    match slot {
        1 => "4".into(),
        2 => "8".into(),
        more => format!("{:X}C", more - 3),
    }
}

/// Which part covers the most bed by its bounding box, the first of equals.
fn largest(parts: &[&Part]) -> usize {
    let area = |part: &Part| {
        part.aabb()
            .map_or(0.0, |b| (b.max[0] - b.min[0]) * (b.max[1] - b.min[1]))
    };
    (1..parts.len()).fold(0, |best, at| {
        if area(parts[at]) > area(parts[best]) {
            at
        } else {
            best
        }
    })
}

/// Text as an XML attribute value. Control characters have no place in XML.
fn xml(text: &str) -> String {
    let plain: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    escape(plain.as_str()).into_owned()
}

fn metadata(key: &str, value: &str) -> String {
    format!(r#"<metadata key="{key}" value="{}"/>"#, xml(value))
}

/// The bytes of the project holding `plates`, to print as `target` says.
pub fn write_project(plates: &[Plate], target: &Target) -> Result<Vec<u8>, WriteError> {
    if plates.is_empty() {
        return Err(WriteError::NoPlates);
    }
    if let Some(empty) = plates.iter().position(|plate| plate.parts.is_empty()) {
        return Err(WriteError::EmptyPlate(empty + 1));
    }
    let slots = slot_colors(plates);

    let mut resources = String::new();
    let mut build = String::new();
    let mut objects = String::new();
    let mut sheets = String::new();
    let mut next_id = 1usize;
    let mut instance = 0usize;
    for (index, plate) in plates.iter().enumerate() {
        let center = plate_center(index, plates.len(), target.bed);
        let center = [0, 1].map(|axis| target.origin[axis] + center[axis]);
        sheets += "<plate>\n";
        sheets += &metadata("plater_id", &(index + 1).to_string());
        sheets += &metadata("plater_name", &plate.name);
        sheets += &metadata("locked", "false");
        let piece_of = pieces(&plate.parts);
        for first in 0..plate.parts.len() {
            if piece_of[first] != first {
                continue;
            }
            let members: Vec<&Part> = plate
                .parts
                .iter()
                .zip(&piece_of)
                .filter(|(_, piece)| **piece == first)
                .map(|(part, _)| part)
                .collect();
            let main = largest(&members);
            let mut components = String::new();
            let mut volumes = String::new();
            let mut main_slot = 1;
            for (member, part) in members.iter().enumerate() {
                let name = xml(&part.name);
                for (at, mesh) in meshes(part, &slots)?.iter().enumerate() {
                    if member == main && at == 0 {
                        main_slot = mesh.slot;
                    }
                    let id = next_id;
                    next_id += 1;
                    write_mesh(&mut resources, id, &name, mesh);
                    let _ = write!(components, r#"<component objectid="{id}"/>"#);
                    let _ = writeln!(
                        volumes,
                        r#"<part id="{id}" subtype="normal_part">{}{}{}</part>"#,
                        metadata("name", &part.name),
                        metadata("matrix", "1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1"),
                        metadata("extruder", &mesh.slot.to_string()),
                    );
                }
            }
            let object = next_id;
            next_id += 1;
            let _ = writeln!(
                resources,
                r#"<object id="{object}" name="{}" type="model"><components>{components}</components></object>"#,
                xml(&members[main].name)
            );
            let _ = writeln!(
                build,
                r#"<item objectid="{object}" transform="1 0 0 0 1 0 0 0 1 {} {} 0"/>"#,
                center[0], center[1]
            );
            let _ = write!(
                objects,
                "<object id=\"{object}\">{}{}\n{volumes}</object>\n",
                metadata("name", &members[main].name),
                metadata("extruder", &main_slot.to_string()),
            );
            instance += 1;
            let _ = writeln!(
                sheets,
                "<model_instance>{}{}{}</model_instance>",
                metadata("object_id", &object.to_string()),
                metadata("instance_id", "0"),
                metadata("identify_id", &(100 + instance).to_string()),
            );
        }
        sheets += "</plate>\n";
    }

    let version = version(target.slicer);
    let orca = match target.slicer {
        Slicer::OrcaSlicer => {
            format!("<metadata name=\"OrcaSlicer\">{ORCA_VERSION}</metadata>\n")
        }
        Slicer::BambuStudio => String::new(),
    };
    let model = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:BambuStudio="http://schemas.bambulab.com/package/2021">
<metadata name="Application">BambuStudio-{version}</metadata>
{orca}<metadata name="BambuStudio:3mfVersion">1</metadata>
<resources>
{resources}</resources>
<build>
{build}</build>
</model>
"#
    );
    let config = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n{objects}{sheets}</config>\n"
    );
    // Bambu Studio does not read this JSON when it is one long line.
    let towers: Vec<[f64; 2]> = plates
        .iter()
        .map(|plate| tower_spot(plate, target))
        .collect();
    let settings = serde_json::to_string_pretty(&project_settings(target, &slots, &towers))?;

    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().last_modified_time(zip::DateTime::default());
    for (name, text) in [
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", RELATIONSHIPS),
        ("3D/3dmodel.model", &model),
        ("Metadata/model_settings.config", &config),
        ("Metadata/project_settings.config", &settings),
    ] {
        zip.start_file(name, options)?;
        zip.write_all(text.as_bytes())?;
    }
    Ok(zip.finish()?.into_inner())
}

fn version(slicer: Slicer) -> &'static str {
    match slicer {
        Slicer::BambuStudio => BAMBU_VERSION,
        Slicer::OrcaSlicer => ORCA_COMPATIBLE_VERSION,
    }
}

/// `name` is already escaped.
fn write_mesh(out: &mut String, id: usize, name: &str, mesh: &Mesh) {
    let _ = writeln!(
        out,
        "<object id=\"{id}\" name=\"{name}\" type=\"model\"><mesh><vertices>"
    );
    for [x, y, z] in &mesh.vertices {
        let _ = writeln!(out, r#"<vertex x="{x}" y="{y}" z="{z}"/>"#);
    }
    *out += "</vertices><triangles>\n";
    for (at, [a, b, c]) in mesh.triangles.iter().enumerate() {
        let _ = write!(out, r#"<triangle v1="{a}" v2="{b}" v3="{c}""#);
        if let Some(&slot) = mesh.paint.get(at).filter(|&&slot| slot != mesh.slot) {
            let _ = write!(out, r#" paint_color="{}""#, paint_code(slot));
        }
        *out += "/>\n";
    }
    *out += "</triangles></mesh></object>\n";
}

/// OrcaSlicer's filament settings with a value per extruder variant
/// (`filament_options_with_variant` in its PrintConfig.cpp).
const ORCA_VARIANT_KEYS: [&str; 63] = [
    "filament_flow_ratio",
    "filament_max_volumetric_speed",
    "filament_ramming_volumetric_speed",
    "filament_pre_cooling_temperature",
    "filament_ramming_travel_time",
    "filament_ramming_volumetric_speed_nc",
    "filament_pre_cooling_temperature_nc",
    "filament_ramming_travel_time_nc",
    "filament_retract_length_nc",
    "filament_preheat_temperature_delta",
    "filament_extruder_variant",
    "filament_retraction_length",
    "filament_z_hop",
    "filament_z_hop_types",
    "filament_retract_lift_above",
    "filament_retract_lift_below",
    "filament_retract_lift_enforce",
    "filament_retract_restart_extra",
    "filament_retract_length_toolchange",
    "filament_retract_restart_extra_toolchange",
    "filament_retraction_speed",
    "filament_deretraction_speed",
    "filament_retraction_minimum_travel",
    "filament_retract_when_changing_layer",
    "filament_wipe",
    "filament_wipe_distance",
    "filament_retract_before_wipe",
    "filament_retract_after_wipe",
    "filament_long_retractions_when_cut",
    "filament_retraction_distances_when_cut",
    "long_retractions_when_ec",
    "retraction_distances_when_ec",
    "nozzle_temperature_initial_layer",
    "nozzle_temperature",
    "filament_flush_volumetric_speed",
    "filament_flush_temp",
    "filament_cooling_before_tower",
    "volumetric_speed_coefficients",
    "filament_adaptive_volumetric_speed",
    "filament_ironing_flow",
    "filament_ironing_spacing",
    "filament_ironing_inset",
    "filament_ironing_speed",
    "enable_pressure_advance",
    "pressure_advance",
    "adaptive_pressure_advance",
    "adaptive_pressure_advance_model",
    "adaptive_pressure_advance_overhangs",
    "adaptive_pressure_advance_bridges",
    "fan_min_speed",
    "fan_max_speed",
    "additional_cooling_fan_speed",
    "filament_minimal_purge_on_wipe_tower",
    "filament_multitool_ramming",
    "filament_multitool_ramming_volume",
    "filament_multitool_ramming_flow",
    "nozzle_temperature_range_low",
    "nozzle_temperature_range_high",
    "activate_air_filtration",
    "activate_air_filtration_during_print",
    "activate_air_filtration_on_completion",
    "during_print_exhaust_fan_speed",
    "complete_print_exhaust_fan_speed",
];

/// Its filament settings with any number of values, which it shares out again
/// by the user's presets (`filament_dev_options`).
const ORCA_DEVICE_KEYS: [&str; 8] = [
    "filament_dev_ams_drying_ams_limitations",
    "filament_dev_ams_drying_temperature",
    "filament_dev_ams_drying_time",
    "filament_dev_ams_drying_heat_distortion_temperature",
    "filament_dev_chamber_drying_bed_temperature",
    "filament_dev_chamber_drying_time",
    "filament_dev_drying_softening_temperature",
    "filament_dev_drying_cooling_temperature",
];

/// The presets merged, each slot's filament settings one after the other (a
/// setting with a value per extruder variant contributes them all each time),
/// and what only a project says.
fn project_settings(target: &Target, slots: &[[u8; 3]], towers: &[[f64; 2]]) -> Value {
    let count = slots.len();
    let mut settings: Map<String, Value> = target.printer.settings.clone();
    settings.extend(target.process.settings.clone());
    let filaments: Vec<&Preset> = slots
        .iter()
        .map(|color| target.filament_of(color))
        .collect();
    let variants = |filament: &Preset| {
        let variants = filament.strings("filament_extruder_variant");
        variants.len().max(1)
    };
    for key in filaments.iter().flat_map(|one| one.settings.keys()) {
        // values are found by their place, so a filament without this setting
        // takes the slicer's default; with none known the setting is left out
        let default = filament_default(target.slicer, key);
        let per_variant = ORCA_VARIANT_KEYS.contains(&key.as_str())
            || (filaments.iter()).any(|one| one.strings(key).len() > 1);
        let filled = |filament: &Preset| {
            let times = if per_variant { variants(filament) } else { 1 };
            Some(Value::from(vec![default?; times]))
        };
        let Some(values) = (filaments.iter())
            .map(|filament| {
                let own = filament.settings.get(key).cloned();
                Some((*filament, own.or_else(|| filled(filament))?))
            })
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let items = values.into_iter().flat_map(|(filament, value)| {
            let mut items = match value {
                Value::Array(items) => items,
                one => vec![one],
            };
            if target.slicer == Slicer::OrcaSlicer {
                fit_to_slot(key, &mut items, variants(filament));
            }
            items
        });
        settings.insert(key.clone(), Value::Array(items.collect()));
    }

    let nozzles = target.printer.strings("nozzle_diameter").len().max(1);
    let colors: Vec<String> = slots
        .iter()
        .map(|[r, g, b]| format!("#{r:02X}{g:02X}{b:02X}"))
        .collect();
    let each = |value: &str, times: usize| Value::from(vec![value; times]);
    let tower = |axis: usize| Value::from_iter(towers.iter().map(|spot| spot[axis].to_string()));
    let printer = &target.printer.name;
    // For the slicer to choose a user's own preset again: the preset it is
    // built on and what it changes there. One entry for the process, one per
    // filament and one for the printer, empty for a vendor's preset.
    let chosen: Vec<&Preset> = std::iter::once(&target.process)
        .chain(filaments.iter().copied())
        .chain([&target.printer])
        .collect();
    let parents: Vec<&str> = chosen
        .iter()
        .map(|preset| preset.inherits.as_deref().unwrap_or_default())
        .collect();
    let mut changed: Vec<String> = chosen
        .iter()
        .map(|preset| preset.overrides.join(";"))
        .collect();
    // OrcaSlicer prints no tower with absolute extrusion and will not slice
    // until the tower is off, which it leaves to the user. How the printer
    // extrudes is its own business.
    let towerless = target.slicer == Slicer::OrcaSlicer
        && count > 1
        && target.printer.strings("use_relative_e_distances") == ["0"];
    if towerless {
        let process = &mut changed[0];
        if !process.split(';').any(|key| key == "enable_prime_tower") {
            if !process.is_empty() {
                process.push(';');
            }
            process.push_str("enable_prime_tower");
        }
        settings.insert("enable_prime_tower".to_string(), Value::from("0"));
    }
    // the purge between every two slots, for each nozzle
    let flush: Vec<String> = (0..nozzles * count * count)
        .map(|at| {
            let (from, to) = (at / count % count, at % count);
            if from == to {
                "0".to_string()
            } else {
                FLUSH.to_string()
            }
        })
        .collect();
    let self_index: Vec<String> = (1..)
        .zip(&filaments)
        .flat_map(|(slot, filament)| std::iter::repeat_n(i32::to_string(&slot), variants(filament)))
        .collect();

    for (key, value) in [
        ("name", Value::from("project_settings")),
        ("from", Value::from("project")),
        ("version", Value::from(version(target.slicer))),
        ("printer_settings_id", Value::from(printer.as_str())),
        (
            "print_settings_id",
            Value::from(target.process.name.as_str()),
        ),
        (
            "print_compatible_printers",
            // OrcaSlicer checks a user's own printer by the preset it is
            // built on
            Value::from_iter(
                std::iter::once(printer.as_str()).chain(target.printer.inherits.as_deref()),
            ),
        ),
        (
            "filament_settings_id",
            Value::from_iter(filaments.iter().map(|one| one.name.as_str())),
        ),
        (
            "filament_ids",
            Value::from_iter(
                (filaments.iter()).map(|one| one.filament_id.as_deref().unwrap_or_default()),
            ),
        ),
        ("filament_self_index", Value::from(self_index)),
        ("filament_colour", Value::from(colors.clone())),
        ("filament_multi_colour", Value::from(colors)),
        ("filament_colour_type", each("1", count)),
        ("filament_is_mixed", each("0", count)),
        ("filament_mixed_components", each("", count)),
        ("filament_mixed_sublayer_ratios", each("", count)),
        ("filament_mixed_gradient", each("0", count)),
        ("filament_mixed_gradient_range", each("", count)),
        ("filament_mixed_gradient_per_part", each("0", count)),
        ("filament_map", each("1", count)),
        ("filament_map_mode", Value::from("Auto For Flush")),
        ("flush_volumes_matrix", Value::from(flush)),
        ("flush_volumes_vector", each("140", 2 * count)),
        ("flush_multiplier", each("1", nozzles)),
        ("inherits_group", Value::from(parents)),
        ("different_settings_to_system", Value::from(changed)),
        ("curr_bed_type", Value::from(target.bed_type.as_str())),
        ("wipe_tower_x", tower(0)),
        ("wipe_tower_y", tower(1)),
    ] {
        settings.insert(key.to_string(), value);
    }
    // without it OrcaSlicer deals a list with a value per extruder variant
    // out to the slots one value each, not one filament's variants each
    if target.slicer == Slicer::OrcaSlicer {
        settings
            .entry("extruder_variant_list")
            .or_insert_with(|| Value::from(vec!["Direct Drive Standard"; nozzles]));
    }
    // OrcaSlicer's command line takes a printer that names no excluded area
    // for a changed one, and moves everything on the plate
    if target.slicer == Slicer::OrcaSlicer {
        settings
            .entry("bed_exclude_area")
            .or_insert_with(|| Value::from(vec!["0x0"]));
    }
    Value::Object(settings)
}

/// What `slicer` takes for a filament setting that a preset leaves out.
/// `None` for the settings that say which filament it is, or which printers
/// it is for, and for those the slicer does not know.
fn filament_default(slicer: Slicer, key: &str) -> Option<&'static str> {
    static DEFAULTS: LazyLock<HashMap<Slicer, HashMap<String, String>>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("filament_defaults.json")).expect("a table per slicer")
    });
    DEFAULTS.get(&slicer)?.get(key).map(String::as_str)
}

/// Gives a filament setting as many values as OrcaSlicer takes for one slot,
/// filling up with the first as it does on loading a preset. It finds a slot's
/// values by their place in the joined list, so one value too many or too few
/// moves every later slot's.
fn fit_to_slot(key: &str, items: &mut Vec<Value>, variants: usize) {
    // not shared out to the slots at all
    let lists_printers = matches!(key, "compatible_printers" | "compatible_prints");
    let Some(first) = items.first().cloned() else {
        return;
    };
    if ORCA_VARIANT_KEYS.contains(&key) {
        items.resize(variants, first);
    } else if !lists_printers && !ORCA_DEVICE_KEYS.contains(&key) {
        items.truncate(1);
    }
}

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>
<Default Extension="config" ContentType="application/xml"/>
</Types>
"#;

const RELATIONSHIPS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel" Target="/3D/3dmodel.model" Id="rel0"/>
</Relationships>
"#;
