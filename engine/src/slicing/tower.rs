//! How much of the bed a plate's prime tower takes, with OrcaSlicer's defaults
//! for what a preset leaves out. It has two tower generators: its own
//! (`WipeTower2.cpp`), and Bambu's (`WipeTower.cpp`), which Bambu Studio also
//! plans its rows by. Planned is the larger of the rows a generator reserves
//! and the purge volume laid out evenly, which OrcaSlicer places its own
//! generator's tower with (`WipeTowerEstimate.cpp`).

use std::collections::BTreeMap;
use std::f64::consts::{FRAC_PI_4, PI, SQRT_2};

use super::presets::{Preset, Target};
use super::write::plate_colors;
use crate::parsing::Part;
use crate::parsing::slicer::Plate;

/// What the slicer purges between two filaments of a single nozzle, in mm^3,
/// as the project's flush volumes say.
pub(super) const FLUSH: f64 = 140.0;

pub(super) struct Footprint {
    /// Width and depth of the tower before it is turned, in mm.
    pub size: [f64; 2],
    /// The smaller size OrcaSlicer's own estimate gives, for a plate with no
    /// room for `size`.
    pub estimate: [f64; 2],
    /// How far its first layer reaches around that, in mm.
    pub brim: f64,
    /// How far every layer of it reaches past `size` on each side, in mm:
    /// Bambu's generator draws the ribs out on both sides of where the tower
    /// is put.
    pub overhang: f64,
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

/// The ramming OrcaSlicer's default filament does, as its
/// `filament_ramming_parameters` has it: line width and row spacing in percent,
/// then the flow in mm^3/s of each quarter second.
const RAMMING: &str = "120 100 6.6 6.8 7.2 7.6 7.9 8.2 8.7 9.4 9.9 10.0";

/// A filament setting's first value as a number.
fn value(filament: &Preset, key: &str, unset: f64) -> f64 {
    filament
        .strings(key)
        .first()
        .and_then(|value| value.parse().ok())
        .filter(|value: &f64| value.is_finite())
        .unwrap_or(unset)
}

/// What OrcaSlicer's own generator (`WipeTower2.cpp`) reserves for each change
/// of filament on a tower `width` mm wide with layers `layer` mm high: the rows
/// that ram the old filament out, then those that wipe the new one. It takes
/// some of the last wipe back out of the walls, which is not counted here.
fn rows_of_a_change(target: &Target, filament: &Preset, width: f64, layer: f64) -> f64 {
    let line = largest(target.printer.strings("nozzle_diameter"), 0.4) * 1.25;
    let across = width - 3.0 * line;
    // the area of a line's section, so volume over length
    let section = |wide: f64| (layer * (wide - layer * (1.0 - FRAC_PI_4))).max(1e-6);
    let flow = setting(target, "wipe_tower_extra_flow", 100.0) / 100.0;
    let spacing = setting(target, "wipe_tower_extra_spacing", 100.0) / 100.0;
    let shared = yes(target, "single_extruder_multi_material", true);

    let mut ramming = 0.0;
    let mut first_wipe = 0.0;
    let (rams, volume, wide, step) = if shared {
        let parameters = filament.strings("filament_ramming_parameters");
        let parameters = parameters.first().copied().unwrap_or(RAMMING);
        let mut numbers = parameters
            .split('|')
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|number| number.parse::<f64>().ok());
        let wide = numbers.next().unwrap_or(120.0) / 100.0;
        let step = numbers.next().unwrap_or(100.0) / 100.0;
        (
            yes(target, "enable_filament_ramming", true),
            0.25 * numbers.sum::<f64>(),
            wide,
            step,
        )
    } else {
        let volume = value(filament, "filament_multitool_ramming_volume", 10.0);
        let rate = value(filament, "filament_multitool_ramming_flow", 10.0);
        let rams = filament.strings("filament_multitool_ramming").first() == Some(&"1")
            && volume > 0.0
            && rate > 0.0;
        (rams, volume, 2.0, 1.0)
    };
    if rams {
        let rows = volume / section(line * wide) / across;
        ramming = (rows.floor() + 1.0) * line * wide * step * spacing;
        // the wipe starts on what is left of the last ramming row, except
        // where the new filament is wiped beside a gap in the wall
        let gap = !shared
            && text(target, "prime_tower_skip_points") != Some("0")
            && text(target, "wipe_tower_wall_type") != Some("cone");
        if !gap {
            first_wipe = across * (1.0 - rows.fract());
        }
    }
    let purge = if shared && yes(target, "purge_in_prime_tower", true) {
        FLUSH
    } else {
        setting(target, "prime_volume", 45.0)
    };
    let purge = purge.max(value(
        filament,
        "filament_minimal_purge_on_wipe_tower",
        15.0,
    ));
    let left = (purge - first_wipe * section(line * flow)).max(0.0);
    let rows = left / section(line) / flow / across;
    ramming + (rows.floor() + 1.0) * line * flow.max(spacing * flow)
}

/// Width and depth OrcaSlicer's own generator gives a tower of `changes`
/// changes a layer. A ribbed one is replanned as near a square.
fn generated(
    target: &Target,
    filament: &Preset,
    changes: f64,
    width: f64,
    layer: f64,
    ribbed: bool,
) -> [f64; 2] {
    let line = largest(target.printer.strings("nozzle_diameter"), 0.4) * 1.25;
    let mut width = width.max(4.0 * line);
    let mut depth = changes * rows_of_a_change(target, filament, width, layer);
    if ribbed {
        width = ((depth * width).sqrt() / line).ceil() * line;
        depth = changes * rows_of_a_change(target, filament, width, layer);
    }
    [width, depth + line]
}

/// Width and depth Bambu's generator gives a tower for `colors` filaments of
/// one kind: whole rows for each change, and on two nozzles the rows that ram
/// the filament left behind. A ribbed one is replanned as near a square. As in
/// `WipeTower::estimate_tower_blocks_depth`.
fn blocks(
    target: &Target,
    filament: &Preset,
    colors: f64,
    width: f64,
    layer: f64,
    ribbed: bool,
) -> [f64; 2] {
    let nozzle = largest(target.printer.strings("nozzle_diameter"), 0.4);
    let line = nozzle * 1.25;
    // the generator's line width for ramming at each nozzle size it knows
    let ramming_line = [(0.2, 0.5), (0.4, 1.0), (0.6, 1.2), (0.8, 1.4)]
        .into_iter()
        .find(|(diameter, _)| (nozzle - diameter).abs() < 1e-6)
        .map_or(2.0 * line, |(_, wide)| wide);
    let extra = (setting(target, "prime_tower_infill_gap", 150.0) / 100.0 - 1.0) * line;
    let section = |wide: f64| (layer * (wide - layer * (1.0 - FRAC_PI_4))).max(1e-6);
    let saving = text(target, "prime_volume_mode") == Some("Saving");
    let volume = if saving {
        15.0
    } else {
        let prime = setting(target, "prime_volume", 45.0);
        largest(filament.strings("filament_prime_volume"), prime)
    };
    // Where a nozzle is swapped for another, as on a printer that keeps
    // several for one side, the filament left in it is rammed out at every
    // change; on two plain nozzles only where a layer crosses between them.
    let swaps = target
        .printer
        .strings("extruder_max_nozzle_count")
        .iter()
        .any(|count| count.parse::<u32>().is_ok_and(|count| count > 1));
    let two = target.printer.strings("nozzle_diameter").len() == 2;
    let crossings = if swaps {
        colors - 1.0
    } else {
        f64::from(u8::from(two))
    };
    let length = ["filament_change_length", "filament_change_length_nc"]
        .map(|key| largest(filament.strings(key), 10.0));
    let length = if swaps {
        length[0].max(length[1])
    } else {
        length[0]
    };
    let across = largest(filament.strings("filament_diameter"), 1.75);
    let ramming = length * PI * across * across / 4.0 / section(ramming_line);
    let depth = |width: f64| {
        let rows = (volume / section(line) / (width - 2.0 * line)).ceil();
        let each = (ramming / (width - ramming_line - line)).ceil();
        line + (colors - 1.0) * rows * (line + extra) + crossings * each * (ramming_line + extra)
    };
    let width = width.max(4.0 * line);
    if ribbed {
        let square = ((depth(width) * width).sqrt() / line).ceil() * line;
        [square, depth(square)]
    } else {
        [width, depth(width)]
    }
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

/// The footprint of the tower of `plate`, with room for whichever of its
/// filaments needs the most; nothing where one color prints, which takes no
/// tower.
pub(super) fn footprint(plate: &Plate, target: &Target) -> Footprint {
    let nothing = Footprint {
        size: [0.0; 2],
        estimate: [0.0; 2],
        brim: 0.0,
        overhang: 0.0,
    };
    let colors = plate_colors(plate);
    if colors.len() < 2 {
        return nothing;
    }
    let filaments: BTreeMap<&str, &Preset> = (colors.iter())
        .map(|color| target.filament_of(color))
        .map(|filament| (filament.name.as_str(), filament))
        .collect();
    let larger = |one: [f64; 2], other: [f64; 2]| [0, 1].map(|axis| one[axis].max(other[axis]));
    filaments.into_values().fold(nothing, |most, filament| {
        let one = footprint_of(plate, target, filament, colors.len() as f64);
        Footprint {
            size: larger(most.size, one.size),
            estimate: larger(most.estimate, one.estimate),
            brim: most.brim.max(one.brim),
            overhang: most.overhang.max(one.overhang),
        }
    })
}

/// The footprint of the tower of a plate that prints `colors` colors, all in
/// `filament`.
fn footprint_of(plate: &Plate, target: &Target, filament: &Preset, colors: f64) -> Footprint {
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
    let dual = nozzles == 2;
    let changes = if dual { colors } else { colors - 1.0 };
    let each = if bambu {
        largest(filament.strings("filament_prime_volume"), prime)
    } else {
        prime
    };
    let mut volume = each * changes;
    if dual {
        let length = largest(filament.strings("filament_change_length"), 10.0);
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
    let ribbed = wall == "rib";
    let rows = if bambu {
        blocks(target, filament, colors, width, layer, ribbed)
    } else {
        generated(target, filament, colors - 1.0, width, layer, ribbed)
    };
    // the purge volume laid out evenly: a ribbed tower's square, or the depth
    // of a rectangle, where the flush volumes hold the room between wipes
    let even = if ribbed {
        [(volume / layer * spacing).sqrt(); 2]
    } else {
        let depth = volume / (layer * width) * if flushed { 1.0 } else { spacing };
        [width, depth]
    };
    // the tower around a body of that width and depth
    let around = |body: [f64; 2]| {
        if !ribbed {
            // Bambu's generator starts its rows a line in
            let first = if bambu { nozzle * 1.25 } else { 0.0 };
            return [body[0], body[1].max(least + first)];
        }
        // ribs drawn out to the least diagonal
        let side = body[0].max(body[1]);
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
    };
    let size = around([0, 1].map(|axis| even[axis].max(rows[axis])));
    let estimate = around(if bambu { rows } else { even });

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
    // half a rib's width, across the diagonal it runs along
    let overhang = if bambu && ribbed {
        setting(target, "wipe_tower_rib_width", 8.0) / 2.0 / SQRT_2
    } else {
        0.0
    };
    Footprint {
        size,
        estimate,
        brim,
        overhang,
    }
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

    fn target(printer: Value, process: Value) -> Target {
        Target {
            slicer: Slicer::OrcaSlicer,
            printer: preset(printer),
            process: preset(process),
            filament: preset(json!({})),
            filaments: Default::default(),
            missing: Vec::new(),
            bed: [200.0; 2],
            origin: [0.0; 2],
            reach: [[0.0; 2], [200.0; 2]],
            bed_type: String::new(),
        }
    }

    /// A plate 20 mm tall in `colors`.
    fn plate(colors: u8) -> Plate {
        let parts = (0..colors)
            .map(|color| Part {
                name: "p".into(),
                positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 20.0]],
                triangle_colors: vec![Some([color, 0, 0])],
            })
            .collect();
        Plate {
            name: String::new(),
            parts,
        }
    }

    /// Width, depth and brim of the tower of such a plate.
    fn of(colors: u8, printer: Value, process: Value) -> [f64; 3] {
        let tower = footprint(&plate(colors), &target(printer, process));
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
    // 0.4 mm nozzles print 0.5 mm lines, so a 60 mm tower wipes rows of
    // 58.5 mm, and a line of 0.2 mm height holds 0.0914 mm^3 per mm

    #[test]
    fn one_color_takes_no_tower() {
        assert_eq!(of(1, changer(), rectangle()), [0.0; 3]);
    }

    #[test]
    fn a_rectangle_is_as_deep_as_the_purge_of_its_colors() {
        // 7 changes of 45 mm^3, the generator's 9 whole rows each, and a line
        assert_eq!(of(8, changer(), rectangle()), [60.0, 32.0, 3.2]);
        // and never less than a tower 20 mm tall needs
        assert_eq!(of(2, changer(), rectangle())[1], 7.37);
    }

    #[test]
    fn one_nozzle_that_flushes_takes_the_flush_volumes() {
        // 3 changes: 20.6 mm^3 of ramming in 4 rows of 0.6 mm, the rest of
        // 140 mm^3 in 26 rows of 0.5 mm; more than the estimate's 28 mm
        assert_eq!(
            of(4, json!({"nozzle_diameter": ["0.4"]}), rectangle())[1],
            46.7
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
        // 7 changes of 4.5 mm make 31.5 mm of 60: square, 43.5 mm, which is
        // more than the estimate's 39.69; ribs 8 mm wide
        assert_eq!(of(8, changer(), json!({})), [49.16, 49.16, 3.2]);
    }

    #[test]
    fn a_tool_changer_that_rams_plans_the_rows_for_it() {
        let mut target = target(changer(), rectangle());
        for (key, value) in [
            ("filament_multitool_ramming", "1"),
            ("filament_multitool_ramming_volume", "30"),
        ] {
            target.filament.settings.insert(key.into(), json!([value]));
        }
        // 30 mm^3 in 1 mm rows of 0.19 mm^3 per mm: 3 rows of 1 mm, and no
        // wipe row saved, the wipe starting beside the gap in the wall
        // then 45 mm^3 as 9 rows of 0.5 mm; 3 changes and a line
        assert_eq!(footprint(&plate(4), &target).size[1], 23.0);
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

    /// How deep, ribs included, OrcaSlicer 2.5.4 printed the tower of these
    /// presets (their settings the plan reads, as it ships them), in mm from
    /// the G-code. The plan must hold that much.
    #[test]
    fn the_plan_holds_what_was_printed() {
        let voron = json!({"nozzle_diameter": ["0.4"], "printer_model": "Voron 2.4 300",
                           "prime_tower_width": "60"});
        let voron_pla = json!({"filament_multitool_ramming": ["1"],
                               "filament_multitool_ramming_volume": ["5"],
                               "filament_multitool_ramming_flow": ["20"]});
        let q2 = json!({"nozzle_diameter": ["0.4"], "printer_model": "Qidi Q2",
                        "wipe_tower_type": "type1", "prime_tower_width": "35"});
        let h2c = json!({"nozzle_diameter": ["0.4", "0.4"], "printer_model": "Bambu Lab H2C",
                         "prime_tower_width": "60", "extruder_max_nozzle_count": ["1", "6"]});
        let h2c_pla = json!({"filament_prime_volume": ["30"], "filament_change_length": ["4"],
                             "filament_change_length_nc": ["4"]});
        let kobra = json!({"nozzle_diameter": ["0.4"], "printer_model": "Anycubic Kobra 3 Max",
                           "purge_in_prime_tower": "0", "enable_filament_ramming": "0",
                           "prime_volume": "30", "prime_tower_width": "30",
                           "wipe_tower_extra_spacing": "120%"});
        let kobra_pla = json!({"filament_minimal_purge_on_wipe_tower": ["41"]});
        for (colors, printer, filament, printed) in [
            (4, &voron, &voron_pla, 55.8),
            (8, &voron, &voron_pla, 84.7),
            (11, &voron, &voron_pla, 99.1),
            (6, &q2, &json!({}), 54.1),
            (8, &q2, &json!({}), 61.6),
            (6, &h2c, &h2c_pla, 51.7),
            (8, &kobra, &kobra_pla, 50.7),
        ] {
            let mut target = target(printer.clone(), json!({}));
            target.filament = preset(filament.clone());
            let tower = footprint(&plate(colors), &target);
            let planned = tower.size[1] + 2.0 * tower.overhang;
            // and not so much more that room is wasted
            assert!(
                (printed..printed + 7.0).contains(&planned),
                "{colors} colors, {printer}: {planned:.1} planned, {printed} printed"
            );
        }
    }

    #[test]
    fn a_tower_has_room_for_the_filament_that_purges_most() {
        let printer = json!({"nozzle_diameter": ["0.4"], "printer_model": "Bambu Lab X"});
        let mut target = target(printer, rectangle());
        let plate = plate(3);
        let usual = footprint(&plate, &target).size[1];
        let mut soft = preset(json!({"filament_prime_volume": ["90"]}));
        soft.name = "soft".into();
        target.filaments.insert([9, 0, 0], soft.clone());
        assert_eq!(
            footprint(&plate, &target).size[1],
            usual,
            "not on the plate"
        );
        target.filaments.insert([1, 0, 0], soft);
        assert!(footprint(&plate, &target).size[1] > usual * 1.5);
    }
}
