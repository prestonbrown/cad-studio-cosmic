//! Slicer projects: a 3MF saved for Bambu Studio or OrcaSlicer, holding
//! several plates. Beside the geometry, `Metadata/model_settings.config`
//! (XML) names each plate, the objects on it and the filament slot of every
//! component, and `Metadata/project_settings.config` (JSON) carries the bed
//! outline and the color of each slot.
//!
//! The slicers place all plates in one space: a grid of ceil(sqrt(n))
//! columns, 1.2 beds apart, rows running toward -Y, plate 1's front left
//! corner at the origin. Each [`Plate`] here is moved back so its bed is
//! centered on x = 0, y = 0, where `plate.3mf` is centered too.

use std::collections::HashMap;
use std::io::{Read, Seek};

use quick_xml::Reader;
use quick_xml::events::Event;

use super::Part;
use super::threemf::{
    Archive, MAX_SETTINGS_BYTES, Overrides, ThreemfError, attr, hex_color, parse_items, read_entry,
};

const MODEL_SETTINGS: &str = "Metadata/model_settings.config";
const PROJECT_SETTINGS: &str = "Metadata/project_settings.config";

/// The distance between neighboring plates' origins, in bed sizes.
pub const PLATE_PITCH: f64 = 1.2;

#[derive(Debug, Clone, PartialEq)]
pub struct Plate {
    /// The plate's name in the slicer; often empty.
    pub name: String,
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SlicerProject {
    /// Width and depth of the printer's bed, in mm.
    pub bed: Option<[f64; 2]>,
    /// In the slicer's order.
    pub plates: Vec<Plate>,
}

/// Where plate `index` of `count` has the center of its bed, on a bed whose
/// outline starts at 0, 0. One that starts elsewhere moves every plate by
/// that much.
pub fn plate_center(index: usize, count: usize, bed: [f64; 2]) -> [f64; 2] {
    let columns = (count as f64).sqrt().ceil().max(1.0) as usize;
    let (column, row) = ((index % columns) as f64, (index / columns) as f64);
    // the slicers space plates by the bed's size in whole mm
    let [width, depth] = bed.map(f64::trunc);
    [
        width * (0.5 + PLATE_PITCH * column) + (bed[0] - width) / 2.0,
        depth * (0.5 - PLATE_PITCH * row) + (bed[1] - depth) / 2.0,
    ]
}

/// The plates' names of a slicer project, in the slicer's order, read from
/// the settings entry alone; `None` for a 3MF that lists no plates.
pub fn slicer_plate_names<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
) -> Result<Option<Vec<String>>, ThreemfError> {
    let Some(xml) = read_entry(zip, MODEL_SETTINGS, MAX_SETTINGS_BYTES)? else {
        return Ok(None);
    };
    let plates = model_settings(&xml)?.plates;
    Ok((!plates.is_empty()).then(|| plates.into_iter().map(|plate| plate.name).collect()))
}

/// Read a slicer project; `None` for a 3MF that lists no plates.
pub fn parse_slicer_project(bytes: &[u8]) -> Result<Option<SlicerProject>, ThreemfError> {
    let mut zip: Archive<'_> = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    let Some(xml) = read_entry(&mut zip, MODEL_SETTINGS, MAX_SETTINGS_BYTES)? else {
        return Ok(None);
    };
    let settings = model_settings(&xml)?;
    if settings.plates.is_empty() {
        return Ok(None);
    }
    let (bed, slots) = match read_entry(&mut zip, PROJECT_SETTINGS, MAX_SETTINGS_BYTES)? {
        Some(json) => project_settings(&json)?,
        None => (None, Vec::new()),
    };

    let mut overrides = Overrides::default();
    for component in &settings.components {
        let key = (component.object, component.id);
        if !component.printed {
            overrides.skipped.insert(key);
        }
        // a component without a slot of its own prints in its object's
        let slot = component
            .slot
            .or_else(|| settings.objects.get(&component.object)?.slot)
            .unwrap_or(1);
        if let Some(color) = slot.checked_sub(1).and_then(|i| *slots.get(i)?) {
            overrides.colors.insert(key, color);
        }
    }

    overrides.slots = slots;

    let count = settings.plates.len();
    let mut plates: Vec<Plate> = settings
        .plates
        .iter()
        .map(|plate| Plate {
            name: plate.name.clone(),
            parts: Vec::new(),
        })
        .collect();
    // The n-th build item of an object is its instance n.
    let mut seen: HashMap<u32, u32> = HashMap::new();
    for item in parse_items(&mut zip, &overrides)? {
        let instance = seen.entry(item.object).or_default();
        let key = (item.object, *instance);
        *instance += 1;
        // An object parked beside the plates is on none of them.
        let Some(index) = settings
            .plates
            .iter()
            .position(|plate| plate.instances.contains(&key))
        else {
            continue;
        };
        let mut part = item.part;
        if let Some(name) = settings
            .objects
            .get(&item.object)
            .map(|object| &object.name)
            .filter(|name| !name.is_empty())
        {
            part.name = name.clone();
        }
        if let Some(bed) = bed {
            let center = plate_center(index, count, bed.size);
            for p in &mut part.positions {
                p[0] -= (bed.origin[0] + center[0]) as f32;
                p[1] -= (bed.origin[1] + center[1]) as f32;
            }
        }
        plates[index].parts.push(part);
    }
    if bed.is_none() {
        plates.iter_mut().for_each(center_on_its_parts);
    }
    Ok(Some(SlicerProject {
        bed: bed.map(|bed| bed.size),
        plates,
    }))
}

/// Without a bed the grid is unknown: each plate is centered on what it holds.
fn center_on_its_parts(plate: &mut Plate) {
    let points = || plate.parts.iter().flat_map(|part| &part.positions);
    let middle = [0, 1].map(|axis| {
        let low = points().map(|p| p[axis]).reduce(f32::min).unwrap_or(0.0);
        let high = points().map(|p| p[axis]).reduce(f32::max).unwrap_or(0.0);
        (low + high) / 2.0
    });
    for p in plate.parts.iter_mut().flat_map(|part| &mut part.positions) {
        p[0] -= middle[0];
        p[1] -= middle[1];
    }
}

#[derive(Default)]
struct ObjectSettings {
    name: String,
    /// 1-based filament slot.
    slot: Option<usize>,
}

struct ComponentSettings {
    object: u32,
    id: u32,
    slot: Option<usize>,
    printed: bool,
}

#[derive(Default)]
struct PlateSettings {
    id: usize,
    name: String,
    /// (object id, instance id)
    instances: Vec<(u32, u32)>,
}

#[derive(Default)]
struct ModelSettings {
    objects: HashMap<u32, ObjectSettings>,
    components: Vec<ComponentSettings>,
    plates: Vec<PlateSettings>,
}

fn model_settings(xml: &str) -> Result<ModelSettings, ThreemfError> {
    let mut reader = Reader::from_str(xml);
    let mut settings = ModelSettings::default();
    let mut object: Option<u32> = None;
    let mut in_component = false;
    let mut in_instance = false;
    let number = |e: &_, key: &[u8]| attr(e, key).and_then(|v| v.parse::<u32>().ok());
    loop {
        let event = reader
            .read_event()
            .map_err(|e| ThreemfError::Settings(e.to_string()))?;
        match event {
            Event::Start(e) => match e.local_name().as_ref() {
                b"object" => {
                    object = number(&e, b"id");
                    if let Some(id) = object {
                        settings.objects.insert(id, ObjectSettings::default());
                    }
                }
                b"part" => {
                    if let (Some(object), Some(id)) = (object, number(&e, b"id")) {
                        in_component = true;
                        settings.components.push(ComponentSettings {
                            object,
                            id,
                            slot: None,
                            printed: attr(&e, b"subtype")
                                .is_none_or(|subtype| subtype == "normal_part"),
                        });
                    }
                }
                b"plate" => settings.plates.push(PlateSettings::default()),
                b"model_instance" => {
                    if let Some(plate) = settings.plates.last_mut() {
                        in_instance = true;
                        plate.instances.push((0, 0));
                    }
                }
                _ => {}
            },
            Event::Empty(e) if e.local_name().as_ref() == b"metadata" => {
                let (Some(key), Some(value)) = (attr(&e, b"key"), attr(&e, b"value")) else {
                    continue;
                };
                // slot 0 means "as the object prints"
                let slot = || value.parse().ok().filter(|slot| *slot > 0);
                if in_component {
                    if let (Some(component), "extruder") =
                        (settings.components.last_mut(), key.as_str())
                    {
                        component.slot = slot();
                    }
                } else if let Some(object) = object.and_then(|id| settings.objects.get_mut(&id)) {
                    match key.as_str() {
                        "name" => object.name = value,
                        "extruder" => object.slot = slot(),
                        _ => {}
                    }
                } else if let Some(plate) = settings.plates.last_mut() {
                    let instance = plate.instances.last_mut().filter(|_| in_instance);
                    match (key.as_str(), instance) {
                        ("object_id", Some(at)) => at.0 = value.parse().unwrap_or(0),
                        ("instance_id", Some(at)) => at.1 = value.parse().unwrap_or(0),
                        ("plater_id", None) => plate.id = value.parse().unwrap_or(0),
                        ("plater_name", None) => plate.name = value,
                        _ => {}
                    }
                }
            }
            Event::End(e) => match e.local_name().as_ref() {
                b"object" => object = None,
                b"part" => in_component = false,
                b"model_instance" => in_instance = false,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    settings.plates.sort_by_key(|plate| plate.id);
    Ok(settings)
}

/// The bed's outline, and the color of each filament slot.
type ProjectSettings = (Option<BedOutline>, Vec<Option<[u8; 3]>>);

fn project_settings(json: &str) -> Result<ProjectSettings, ThreemfError> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| ThreemfError::Settings(e.to_string()))?;
    let strings = |key: &str| {
        value
            .get(key)
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .map(|v| v.as_str().unwrap_or_default())
    };
    let bed = bed_outline(strings("printable_area"));
    Ok((bed, strings("filament_colour").map(hex_color).collect()))
}

/// The rectangle a `printable_area` outline spans: its low corner, and its
/// width and depth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BedOutline {
    pub origin: [f64; 2],
    pub size: [f64; 2],
}

/// The outline of corners written as "330x320".
pub(crate) fn bed_outline<'a>(corners: impl Iterator<Item = &'a str>) -> Option<BedOutline> {
    let corners: Vec<[f64; 2]> = corners
        .filter_map(|corner| {
            let (x, y) = corner.split_once('x')?;
            Some([x.parse().ok()?, y.parse().ok()?])
        })
        .collect();
    let span = |axis: usize| {
        let low = corners.iter().map(|c| c[axis]).reduce(f64::min)?;
        let high = corners.iter().map(|c| c[axis]).reduce(f64::max)?;
        (high > low).then_some((low, high - low))
    };
    let ((x, width), (y, depth)) = span(0).zip(span(1))?;
    Some(BedOutline {
        origin: [x, y],
        size: [width, depth],
    })
}
