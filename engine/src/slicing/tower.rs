//! How much of the bed a plate's prime tower takes, by the estimate
//! OrcaSlicer places it with (`WipeTowerEstimate.cpp`), with its defaults for
//! what a preset leaves out. Bambu's own planner is taken at a little more.

use std::f64::consts::{FRAC_PI_4, PI, SQRT_2};

use super::presets::Target;
use super::write::plate_colors;
use crate::parsing::Part;
use crate::parsing::slicer::Plate;

/// What the slicer purges between two filaments of a single nozzle, in mm^3,
/// as the project's flush volumes say.
pub(super) const FLUSH: f64 = 140.0;

pub(super) struct Footprint {
    /// Width and depth of the tower before it is turned, in mm.
    pub size: [f64; 2],
    /// How far its first layer reaches around that, in mm.
    pub brim: f64,
}

/// The first value of a setting of the process or else the printer.
fn text<'a>(target: &'a Target, key: &str) -> Option<&'a str> {
    [&target.process, &target.printer]
        .into_iter()
        .find_map(|preset| preset.strings(key).first().copied())
}

/// [`text`] as a number, a percent sign left off.
pub(super) fn setting(target: &Target, key: &str, unset: f64) -> f64 {
    text(target, key)
        .and_then(|value| value.trim_end_matches('%').parse().ok())
        .filter(|value: &f64| value.is_finite())
        .unwrap_or(unset)
}

/// The largest of a filament or printer setting's values.
fn largest(values: Vec<&str>, unset: f64) -> f64 {
    values
        .iter()
        .filter_map(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .reduce(f64::max)
        .unwrap_or(unset)
}

fn yes(target: &Target, key: &str, unset: bool) -> bool {
    text(target, key).map_or(unset, |value| value == "1")
}

/// The least depth of a tower `height` mm tall.
fn least_depth(height: f64) -> f64 {
    let steps = [(5.0, 5.0), (100.0, 20.0), (250.0, 40.0), (350.0, 60.0)];
    let mut below = steps[0];
    for (tall, depth) in steps {
        if height <= tall {
            let (from, least) = below;
            return if tall > from {
                least + (height - from) / (tall - from) * (depth - least)
            } else {
                depth
            };
        }
        below = (tall, depth);
    }
    below.1
}

/// The footprint of the tower of `plate`; nothing where one color prints,
/// which takes no tower.
pub(super) fn footprint(plate: &Plate, target: &Target) -> Footprint {
    let colors = plate_colors(plate).len() as f64;
    if colors < 2.0 {
        return Footprint {
            size: [0.0; 2],
            brim: 0.0,
        };
    }
    let height = plate
        .parts
        .iter()
        .filter_map(Part::aabb)
        .map(|part| f64::from(part.max[2] - part.min[2]))
        .fold(0.0, f64::max);
    let first_layer = setting(target, "initial_layer_print_height", 0.2);
    let layer = setting(target, "layer_height", 0.2)
        .min(first_layer)
        .max(0.01);
    let bambu = text(target, "printer_model").is_some_and(|model| model.starts_with("Bambu Lab"))
        || text(target, "wipe_tower_type") == Some("type1");
    let nozzle = largest(target.printer.strings("nozzle_diameter"), 0.4);
    let nozzles = target.printer.strings("nozzle_diameter").len();
    let spacing = if bambu {
        setting(target, "prime_tower_infill_gap", 150.0)
    } else {
        setting(target, "wipe_tower_extra_spacing", 100.0)
    } / 100.0;
    let width = setting(target, "prime_tower_width", 60.0).max(1.0);
    let prime = setting(target, "prime_volume", 45.0);
    let filament = &target.filament;
    let dual = nozzles == 2;
    let changes = if dual { colors } else { colors - 1.0 };
    let each = if bambu {
        largest(filament.strings("filament_prime_volume"), prime)
    } else {
        prime
    };
    let mut volume = each * changes;
    if dual {
        let length = largest(filament.strings("filament_change_length"), 0.0);
        let across = largest(filament.strings("filament_diameter"), 1.75);
        volume += length * PI * across * across / 4.0 * (colors / 2.0).floor();
    }
    let flushed = !bambu
        && yes(target, "purge_in_prime_tower", true)
        && yes(target, "single_extruder_multi_material", true);
    if flushed {
        volume = 0.6 * FLUSH * colors;
    }
    let least = least_depth(height);
    let wall = text(target, "wipe_tower_wall_type").unwrap_or("rib");
    let size = if wall == "rib" {
        // a square of the purge, its ribs drawn out to the least diagonal
        let side = (volume / layer * spacing).sqrt();
        let diagonal = side * SQRT_2;
        let rib = if side < least {
            diagonal.max(least * SQRT_2)
        } else {
            diagonal
        };
        let longer = diagonal.max(rib + setting(target, "wipe_tower_extra_rib_length", 0.0));
        let across = setting(target, "wipe_tower_rib_width", 8.0).min(side / 2.0);
        let beyond = ((longer - diagonal) / 2.0 + across / 2.0) / SQRT_2;
        [side + 2.0 * beyond; 2]
    } else {
        // the flush volumes hold the room between wipes themselves
        let depth = volume / (layer * width) * if flushed { 1.0 } else { spacing };
        // Bambu's planner fills whole lines
        let lines = if bambu { nozzle * 1.25 * colors } else { 0.0 };
        [width, (depth + lines).max(least)]
    };

    let mut brim = setting(target, "prime_tower_brim_width", 3.0);
    if brim < 0.0 {
        brim = (height / 100.0 * 8.0).min(8.0);
    }
    let line = nozzle * 1.25 - first_layer * (1.0 - FRAC_PI_4);
    if brim > 0.0 && line > 0.0 {
        let loops = ((brim + line / 2.0) / line).floor();
        brim = loops * line + if bambu { line / 2.0 } else { 0.0 };
    }
    if wall == "cone" && !bambu {
        let angle = setting(target, "wipe_tower_cone_angle", 30.0);
        brim += cone_bulge(size, height, angle);
    }
    Footprint { size, brim }
}

/// How far the ellipse under a cone-walled tower reaches past its body.
fn cone_bulge([width, depth]: [f64; 2], height: f64, angle: f64) -> f64 {
    let radius = (angle / 2.0).to_radians().tan() * height;
    let narrowed = 0.66 * width;
    let diagonal = (narrowed / 2.0).hypot(depth / 2.0);
    let mut flattened = 1.0;
    if radius > diagonal {
        let sin = 0.5 * depth / diagonal;
        let tan = depth / narrowed;
        let past = (radius - diagonal) * sin;
        flattened = (narrowed / 2.0 + past / tan + past * tan) / (narrowed / 2.0);
    }
    (radius / flattened - width / 2.0)
        .max(radius - depth / 2.0)
        .max(0.0)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::presets::Preset;
    use super::*;
    use crate::printers::Slicer;

    fn preset(settings: Value) -> Preset {
        Preset {
            name: "p".into(),
            settings: settings.as_object().unwrap().clone(),
            filament_id: None,
            inherits: None,
            overrides: Vec::new(),
        }
    }

    /// Width, depth and brim of the tower of a plate 20 mm tall in `colors`.
    fn of(colors: u8, printer: Value, process: Value) -> [f64; 3] {
        let target = Target {
            slicer: Slicer::OrcaSlicer,
            printer: preset(printer),
            process: preset(process),
            filament: preset(json!({"filament_change_length": ["10"]})),
            bed: [200.0; 2],
            origin: [0.0; 2],
            reach: [[0.0; 2], [200.0; 2]],
            bed_type: String::new(),
        };
        let parts = (0..colors)
            .map(|color| Part {
                name: "p".into(),
                positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 20.0]],
                triangle_colors: vec![Some([color, 0, 0])],
            })
            .collect();
        let tower = footprint(
            &Plate {
                name: String::new(),
                parts,
            },
            &target,
        );
        [tower.size[0], tower.size[1], tower.brim].map(|v| (v * 100.0).round() / 100.0)
    }

    /// One nozzle that does not flush into the tower.
    fn changer() -> Value {
        json!({"nozzle_diameter": ["0.4"], "single_extruder_multi_material": "0"})
    }

    fn rectangle() -> Value {
        json!({"wipe_tower_wall_type": "rectangle"})
    }

    // the expected numbers are OrcaSlicer's formulas worked by hand

    #[test]
    fn one_color_takes_no_tower() {
        assert_eq!(of(1, changer(), rectangle()), [0.0; 3]);
    }

    #[test]
    fn a_rectangle_is_as_deep_as_the_purge_of_its_colors() {
        // 7 changes of 45 mm^3 over 0.2 mm layers 60 mm wide
        assert_eq!(of(8, changer(), rectangle()), [60.0, 26.25, 3.2]);
        // and never less than a tower 20 mm tall needs
        assert_eq!(of(2, changer(), rectangle())[1], 7.37);
    }

    #[test]
    fn one_nozzle_that_flushes_takes_the_flush_volumes() {
        // 0.6 * 140 mm^3 for each of 4 filaments
        assert_eq!(
            of(4, json!({"nozzle_diameter": ["0.4"]}), rectangle())[1],
            28.0
        );
    }

    #[test]
    fn two_nozzles_also_purge_what_a_change_wastes() {
        let printer = json!({"nozzle_diameter": ["0.4", "0.4"],
                             "single_extruder_multi_material": "0"});
        // 4 changes of 45 mm^3 and two lengths of 10 mm of 1.75 mm filament
        assert_eq!(of(4, printer, rectangle())[1], 19.01);
    }

    #[test]
    fn a_ribbed_tower_is_a_square_with_its_ribs() {
        // 315 mm^3 over 0.2 mm layers is 39.69 mm square, ribs 8 mm wide
        assert_eq!(of(8, changer(), json!({})), [45.34, 45.34, 3.2]);
    }

    #[test]
    fn a_cone_reaches_past_the_tower() {
        let cone = json!({"wipe_tower_wall_type": "cone", "wipe_tower_cone_angle": "150",
                          "prime_tower_brim_width": "0"});
        // the ellipse under a 20 mm tower of 75 degrees each side
        let [_, depth, brim] = of(2, changer(), cone);
        assert_eq!(depth, 7.37);
        assert!(brim > 30.0, "{brim}");
    }
}
