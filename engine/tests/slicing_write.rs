//! Projects written from plates, read back with the slicer project reader
//! and opened as archives.

use engine::parsing::slicer::{Plate, parse_slicer_project};
use engine::parsing::{Part, TriangleColor};
use engine::printers::Slicer;
use engine::slicing::presets::{Preset, Target};
use engine::slicing::write::{WriteError, color_need, slot_colors, write_project};
use serde_json::{Value, json};
use std::io::Read as _;

mod orca_split;

const RED: TriangleColor = Some([0xff, 0x00, 0x00]);
const BLUE: TriangleColor = Some([0x00, 0x00, 0xff]);
const GRAY: TriangleColor = Some([0x80, 0x80, 0x80]);

fn preset(name: &str, settings: Value) -> Preset {
    Preset {
        name: name.into(),
        settings: settings.as_object().unwrap().clone(),
        filament_id: None,
        inherits: None,
        overrides: Vec::new(),
    }
}

fn target() -> Target {
    Target {
        slicer: Slicer::BambuStudio,
        printer: preset(
            "Printer 0.4 nozzle",
            // its tower is planned by the estimate alone, as Bambu's
            json!({"printable_area": ["0x0", "200x0", "200x100", "0x100"],
                   "nozzle_diameter": ["0.4"], "wipe_tower_type": "type1",
                   "shared": "printer"}),
        ),
        process: preset("Fine", json!({"layer_height": "0.2", "shared": "process"})),
        filament: Preset {
            filament_id: Some("GF1".into()),
            ..preset(
                "PLA",
                json!({"filament_extruder_variant": ["Standard", "High"],
                       "nozzle_temperature": ["220", "230"], "filament_type": ["PLA"],
                       "filament_contact_safe": "1"}),
            )
        },
        filaments: Default::default(),
        missing: Vec::new(),
        bed: [200.0, 100.0],
        origin: [0.0, 0.0],
        reach: [[0.0, 0.0], [200.0, 100.0]],
        bed_type: "Textured PEI Plate".into(),
    }
}

/// One triangle per color given, each 10 mm further along x.
fn part(name: &str, at: [f32; 3], colors: &[TriangleColor]) -> Part {
    let positions = (0..colors.len())
        .flat_map(|i| {
            let x = at[0] + 10.0 * i as f32;
            [
                [x, at[1], at[2]],
                [x + 5.0, at[1], at[2]],
                [x, at[1] + 5.0, at[2] + 2.5],
            ]
        })
        .collect();
    Part {
        name: name.into(),
        positions,
        triangle_colors: colors.to_vec(),
    }
}

fn plate(name: &str, parts: Vec<Part>) -> Plate {
    Plate {
        name: name.into(),
        parts,
    }
}

fn entry(bytes: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut text = String::new();
    zip.by_name(name)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

fn settings(bytes: &[u8]) -> Value {
    serde_json::from_str(&entry(bytes, "Metadata/project_settings.config")).unwrap()
}

#[test]
fn plates_read_back_as_they_were_written() {
    for count in [1usize, 2, 3, 5] {
        let plates: Vec<Plate> = (0..count)
            .map(|i| {
                let i_mm = i as f32;
                plate(
                    &format!("plate {i}"),
                    vec![
                        part("red", [-40.0 + i_mm, -20.0, 0.0], &[RED]),
                        part("two-tone", [-3.25, 7.5 + i_mm, 0.0], &[BLUE, RED]),
                    ],
                )
            })
            .collect();
        let bytes = write_project(&plates, &target()).unwrap();
        let read = parse_slicer_project(&bytes).unwrap().unwrap();
        assert_eq!(read.bed, Some([200.0, 100.0]));
        assert_eq!(read.plates.len(), count);
        for (wrote, read) in plates.iter().zip(&read.plates) {
            assert_eq!(read.name, wrote.name);
            assert_eq!(read.parts.len(), 2, "{count} plates");
            for (wrote, read) in wrote.parts.iter().zip(&read.parts) {
                assert_eq!(read.name, wrote.name);
                assert_eq!(read.triangle_colors, wrote.triangle_colors);
                assert_eq!(read.positions.len(), wrote.positions.len());
                for (a, b) in wrote.positions.iter().zip(&read.positions) {
                    for axis in 0..3 {
                        assert!(
                            (a[axis] - b[axis]).abs() < 1e-3,
                            "{count} plates: {a:?} {b:?}"
                        );
                    }
                }
            }
        }
    }
}

/// Four plates of a 200 x 100 bed: two columns 240 apart, rows 120 apart.
#[test]
fn items_stand_on_the_slicers_grid() {
    let plates: Vec<Plate> = (0..4)
        .map(|_| plate("", vec![part("p", [0.0; 3], &[RED])]))
        .collect();
    let model = entry(
        &write_project(&plates, &target()).unwrap(),
        "3D/3dmodel.model",
    );
    for spot in ["100 50 0", "340 50 0", "100 -70 0", "340 -70 0"] {
        assert!(
            model.contains(&format!(r#"transform="1 0 0 0 1 0 0 0 1 {spot}""#)),
            "{spot}"
        );
    }
    assert!(model.contains(r#"<metadata name="Application">BambuStudio-02.09.01.70</metadata>"#));
}

/// A closed tetrahedron of one color beside `x`, its sides `size` mm long.
fn solid(x: f32, size: f32, color: TriangleColor) -> Part {
    let corner = |i: usize| {
        [
            [x, 0.0, 0.0],
            [x + size, 0.0, 0.0],
            [x, size, 0.0],
            [x, 0.0, size],
        ][i]
    };
    Part {
        name: "solid".into(),
        positions: [[0, 2, 1], [0, 1, 3], [1, 2, 3], [0, 3, 2]]
            .iter()
            .flat_map(|face| face.map(corner))
            .collect(),
        triangle_colors: vec![color; 4],
    }
}

/// The parts' triangles in one part.
fn joined(parts: &[Part]) -> Part {
    let mut all = parts[0].clone();
    for part in &parts[1..] {
        all.positions.extend(&part.positions);
        all.triangle_colors.extend(&part.triangle_colors);
    }
    all
}

#[test]
fn a_part_of_solid_colors_is_one_object_with_a_mesh_each() {
    let part = joined(&[solid(0.0, 5.0, RED), solid(20.0, 5.0, BLUE)]);
    let bytes = write_project(&[plate("", vec![part])], &target()).unwrap();
    let model = entry(&bytes, "3D/3dmodel.model");
    assert_eq!(model.matches("<item ").count(), 1);
    assert_eq!(model.matches("<mesh>").count(), 2);
    assert_eq!(model.matches("<component ").count(), 2);
    assert!(!model.contains("paint_color"));
    let config = entry(&bytes, "Metadata/model_settings.config");
    assert_eq!(config.matches("<object ").count(), 1);
    assert!(config.contains(r#"<part id="1""#) && config.contains(r#"<part id="2""#));
    assert!(config.contains(r#"<metadata key="extruder" value="2"/></part>"#));
}

/// A closed solid with some faces in another color has no solid per color.
#[test]
fn colors_that_are_not_solids_are_painted_on_one_mesh() {
    let mut part = solid(0.0, 10.0, RED);
    // the slanted face, the largest, in a second color and another in a third
    part.triangle_colors = vec![RED, RED, BLUE, GRAY];
    let bytes = write_project(&[plate("", vec![part.clone()])], &target()).unwrap();
    let model = entry(&bytes, "3D/3dmodel.model");
    assert_eq!(model.matches("<mesh>").count(), 1);
    assert_eq!(model.matches("<vertex ").count(), 4);
    let paint: Vec<Option<&str>> = model
        .lines()
        .filter(|line| line.starts_with("<triangle "))
        .map(|line| {
            let (_, rest) = line.split_once(r#"paint_color=""#)?;
            rest.split('"').next()
        })
        .collect();
    // red covers the most, so the mesh prints in slot 1 and carries the rest
    assert_eq!(paint, [None, None, Some("8"), Some("0C")]);
    let config = entry(&bytes, "Metadata/model_settings.config");
    assert!(config.contains(r#"<metadata key="extruder" value="1"/></part>"#));
    let read = parse_slicer_project(&bytes).unwrap().unwrap();
    assert_eq!(
        read.plates[0].parts[0].triangle_colors,
        part.triangle_colors
    );
    assert_eq!(
        read.plates[0].parts[0].positions.len(),
        part.positions.len()
    );
}

#[test]
fn the_color_covering_most_is_the_meshs_own() {
    let mut part = solid(0.0, 10.0, RED);
    // one large face of the second color outweighs a small one of the first
    part.triangle_colors = vec![RED, BLUE, BLUE, BLUE];
    let bytes = write_project(&[plate("", vec![part])], &target()).unwrap();
    let config = entry(&bytes, "Metadata/model_settings.config");
    assert!(config.contains(r#"<metadata key="extruder" value="2"/></part>"#));
    assert!(entry(&bytes, "3D/3dmodel.model").contains(r#"paint_color="4""#));
}

/// The nozzles of this printer share only x 25 to 180.
#[test]
fn the_tower_stands_where_every_nozzle_reaches() {
    let target = Target {
        reach: [[25.0, 0.0], [180.0, 100.0]],
        ..target()
    };
    let front_left = Part {
        name: "p".into(),
        positions: vec![
            [-60.0, -40.0, 0.0],
            [-40.0, -40.0, 0.0],
            [-40.0, -30.0, 0.0],
        ],
        triangle_colors: vec![RED],
    };
    let plates = [
        plate("", vec![part("a", [30.0, 20.0, 0.0], &[RED])]),
        plate("", vec![front_left]),
    ];
    let settings = settings(&write_project(&plates, &target).unwrap());
    assert_eq!(settings["wipe_tower_x"], json!(["50", "50"]));
    assert_eq!(settings["wipe_tower_y"], json!(["12", "42"]));
}

#[test]
fn corners_in_one_place_are_one_vertex_and_empty_triangles_go() {
    let square = Part {
        name: "square".into(),
        positions: vec![
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [-0.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
            [1.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
            [2.0, 2.0, 0.0],
        ],
        triangle_colors: vec![None; 3],
    };
    let bytes = write_project(&[plate("", vec![square])], &target()).unwrap();
    let model = entry(&bytes, "3D/3dmodel.model");
    assert_eq!(model.matches("<vertex ").count(), 4);
    assert_eq!(model.matches("<triangle ").count(), 2);
}

#[test]
fn slots_follow_first_use_with_uncolored_first() {
    let colored = [plate(
        "",
        vec![
            part("a", [0.0; 3], &[BLUE]),
            part("b", [0.0; 3], &[RED, BLUE]),
        ],
    )];
    assert_eq!(slot_colors(&colored), [[0, 0, 255], [255, 0, 0]]);
    let mixed = [plate(
        "",
        vec![
            part("a", [0.0; 3], &[RED]),
            part("b", [0.0, 20.0, 0.0], &[None, BLUE]),
        ],
    )];
    assert_eq!(
        slot_colors(&mixed),
        [[128, 128, 128], [255, 0, 0], [0, 0, 255]]
    );
    let bytes = write_project(&mixed, &target()).unwrap();
    assert_eq!(
        settings(&bytes)["filament_colour"],
        json!(["#808080", "#FF0000", "#0000FF"])
    );
    let read = parse_slicer_project(&bytes).unwrap().unwrap();
    assert_eq!(read.plates[0].parts[0].triangle_colors, [RED]);
    assert_eq!(read.plates[0].parts[1].triangle_colors, [GRAY, BLUE]);
}

#[test]
fn settings_hold_the_presets_with_the_filament_once_per_slot() {
    let plates = [
        plate("", vec![part("a", [0.0; 3], &[RED])]),
        plate("", vec![part("b", [0.0; 3], &[BLUE])]),
        plate("", vec![part("c", [0.0; 3], &[RED])]),
    ];
    let bytes = write_project(&plates, &target()).unwrap();
    let text = entry(&bytes, "Metadata/project_settings.config");
    assert!(text.lines().count() > 20, "one long line is not readable");
    let settings = settings(&bytes);
    for (key, value) in [
        ("layer_height", json!("0.2")),
        ("shared", json!("process")),
        ("nozzle_temperature", json!(["220", "230", "220", "230"])),
        ("filament_type", json!(["PLA", "PLA"])),
        ("filament_contact_safe", json!(["1", "1"])),
        ("filament_settings_id", json!(["PLA", "PLA"])),
        ("filament_ids", json!(["GF1", "GF1"])),
        ("filament_self_index", json!(["1", "1", "2", "2"])),
        ("flush_volumes_matrix", json!(["0", "140", "140", "0"])),
        ("flush_volumes_vector", json!(["140", "140", "140", "140"])),
        ("inherits_group", json!(["", "", "", ""])),
        ("printer_settings_id", json!("Printer 0.4 nozzle")),
        ("print_settings_id", json!("Fine")),
        ("curr_bed_type", json!("Textured PEI Plate")),
        ("wipe_tower_x", json!(["25", "25", "25"])),
        ("from", json!("project")),
        ("version", json!("02.09.01.70")),
    ] {
        assert_eq!(settings[key], value, "{key}");
    }
}

/// On a 200 x 100 bed the tower's corners are x 25 or 109, y 12 or 42.
#[test]
fn each_plates_prime_tower_takes_a_corner_its_parts_leave_free() {
    // a part over the given rectangle, measured from the bed's middle
    let over = |x: [f32; 2], y: [f32; 2]| Part {
        name: "p".into(),
        positions: vec![[x[0], y[0], 0.0], [x[1], y[0], 0.0], [x[1], y[1], 0.0]],
        triangle_colors: vec![RED],
    };
    let front_left = over([-80.0, -70.0], [-40.0, -30.0]);
    let back_left = over([-80.0, -70.0], [30.0, 40.0]);
    let front_right = over([70.0, 80.0], [-40.0, -30.0]);
    let everywhere = over([-90.0, 90.0], [-45.0, 45.0]);
    let plates = [
        plate("", vec![over([-5.0, 5.0], [-5.0, 5.0])]),
        plate("", vec![front_left.clone()]),
        plate("", vec![front_left.clone(), back_left.clone()]),
        plate("", vec![front_left, back_left, front_right]),
        plate("", vec![everywhere]),
    ];
    let settings = settings(&write_project(&plates, &target()).unwrap());
    assert_eq!(
        settings["wipe_tower_x"],
        json!(["25", "25", "109", "109", "25"])
    );
    assert_eq!(
        settings["wipe_tower_y"],
        json!(["12", "42", "12", "42", "12"])
    );
}

#[test]
fn the_same_plates_give_the_same_bytes() {
    let plates = [plate("one", vec![part("a", [0.0; 3], &[RED, None, BLUE])])];
    let first = write_project(&plates, &target()).unwrap();
    // zip times count in steps of two seconds
    std::thread::sleep(std::time::Duration::from_millis(2100));
    assert!(first == write_project(&plates, &target()).unwrap());
}

#[test]
fn names_survive_whatever_they_hold() {
    let name = r#"Lid & "pin" <2> 'x' Ünïcode 蓋"#;
    let plates = [plate(name, vec![part(name, [0.0; 3], &[RED])])];
    let bytes = write_project(&plates, &target()).unwrap();
    let read = parse_slicer_project(&bytes).unwrap().unwrap();
    assert_eq!(read.plates[0].name, name);
    assert_eq!(read.plates[0].parts[0].name, name);

    let plates = [plate("", vec![part("a\u{1}b", [0.0; 3], &[RED])])];
    let bytes = write_project(&plates, &target()).unwrap();
    let read = parse_slicer_project(&bytes).unwrap().unwrap();
    assert_eq!(read.plates[0].parts[0].name, "a b");
}

#[test]
fn what_cannot_be_printed_is_refused() {
    let write = |plates: &[Plate]| write_project(plates, &target()).unwrap_err();
    let ok = || part("ok", [0.0; 3], &[RED]);
    assert!(matches!(write(&[]), WriteError::NoPlates));
    assert!(matches!(
        write(&[plate("", vec![ok()]), plate("", vec![])]),
        WriteError::EmptyPlate(2)
    ));
    let line = Part {
        name: "line".into(),
        positions: vec![[0.0; 3]; 3],
        triangle_colors: vec![None],
    };
    assert!(matches!(
        write(&[plate("", vec![ok(), line])]),
        WriteError::EmptyPart(name) if name == "line"
    ));
    let lost = part("lost", [f32::NAN, 0.0, 0.0], &[RED]);
    assert!(matches!(
        write(&[plate("", vec![lost])]),
        WriteError::NotANumber(name) if name == "lost"
    ));
}

/// One triangle over `x` and `y`, rising from height `z[0]` to `z[1]`.
fn sheet(name: &str, x: [f32; 2], y: [f32; 2], z: [f32; 2], color: TriangleColor) -> Part {
    Part {
        name: name.into(),
        positions: vec![[x[0], y[0], z[0]], [x[1], y[0], z[0]], [x[0], y[1], z[1]]],
        triangle_colors: vec![color],
    }
}

/// The names of the objects, in order, with the names of their volumes.
fn objects(bytes: &[u8]) -> Vec<(String, Vec<String>)> {
    let config = entry(bytes, "Metadata/model_settings.config");
    let name = |line: &str| {
        let (_, rest) = line.split_once(r#"key="name" value=""#).unwrap();
        rest.split_once('"').unwrap().0.to_string()
    };
    config
        .split("<object ")
        .skip(1)
        .map(|object| {
            let object = object.split("</object>").next().unwrap();
            let own = name(object.split("<part ").next().unwrap());
            (own, object.split("<part ").skip(1).map(name).collect())
        })
        .collect()
}

#[test]
fn the_parts_of_a_print_are_one_object_named_after_the_largest() {
    let parts = vec![
        sheet("letter", [0.0, 10.0], [0.0, 10.0], [1.6, 3.0], BLUE),
        sheet("alone", [60.0, 70.0], [0.0, 10.0], [0.0, 1.0], RED),
        sheet("backing", [-20.0, 40.0], [-10.0, 20.0], [0.0, 1.6], RED),
    ];
    let bytes = write_project(&[plate("", parts.clone())], &target()).unwrap();
    let names = |parts: &[&str]| parts.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    assert_eq!(
        objects(&bytes),
        [
            ("backing".into(), names(&["letter", "backing"])),
            ("alone".into(), names(&["alone"])),
        ]
    );
    assert_eq!(
        entry(&bytes, "3D/3dmodel.model").matches("<item ").count(),
        2
    );

    // every part keeps its place and color
    let read = parse_slicer_project(&bytes).unwrap().unwrap();
    let read: Vec<([f32; 3], TriangleColor)> = read.plates[0]
        .parts
        .iter()
        .flat_map(|part| {
            let corners = part.positions.chunks_exact(3);
            corners
                .zip(&part.triangle_colors)
                .flat_map(|(corners, &color)| corners.iter().map(move |&p| (p, color)))
        })
        .collect();
    let wrote = [&parts[0], &parts[2], &parts[1]];
    let wrote: Vec<([f32; 3], TriangleColor)> = wrote
        .iter()
        .flat_map(|part| {
            let color = part.triangle_colors[0];
            part.positions.iter().map(move |&p| (p, color))
        })
        .collect();
    assert_eq!(read.len(), wrote.len());
    for ((a, a_color), (b, b_color)) in read.iter().zip(&wrote) {
        assert_eq!(a_color, b_color);
        assert!((0..3).all(|i| (a[i] - b[i]).abs() < 1e-3), "{a:?} {b:?}");
    }
}

#[test]
fn equal_parts_of_a_print_name_it_by_the_first() {
    let parts = vec![
        sheet("first", [0.0, 10.0], [0.0, 10.0], [0.0, 1.0], RED),
        sheet("second", [0.0, 10.0], [0.0, 10.0], [1.0, 2.0], BLUE),
    ];
    let bytes = write_project(&[plate("", parts)], &target()).unwrap();
    assert_eq!(objects(&bytes)[0].0, "first");
    assert_eq!(objects(&bytes).len(), 1);
}

#[test]
fn parts_standing_partly_in_each_other_stay_two_objects() {
    let parts = vec![
        sheet("a", [0.0, 10.0], [0.0, 10.0], [0.0, 1.0], RED),
        sheet("b", [2.0, 12.0], [2.0, 12.0], [0.0, 1.0], BLUE),
    ];
    let bytes = write_project(&[plate("", parts)], &target()).unwrap();
    assert_eq!(objects(&bytes).len(), 2);
}

/// A bed outline starting off zero moves every plate with it.
#[test]
fn a_bed_that_does_not_start_at_zero_is_centered_where_it_lies() {
    let mut target = Target {
        origin: [-100.0, -50.0],
        reach: [[-100.0, -50.0], [100.0, 50.0]],
        ..target()
    };
    let area = json!(["-100x-50", "100x-50", "100x50", "-100x50"]);
    target
        .printer
        .settings
        .insert("printable_area".into(), area);
    let plates = [plate("", vec![part("p", [-20.0, 10.0, 0.0], &[RED])])];
    let bytes = write_project(&plates, &target).unwrap();
    assert!(entry(&bytes, "3D/3dmodel.model").contains(r#"transform="1 0 0 0 1 0 0 0 1 0 0 0""#));
    let settings = settings(&bytes);
    assert_eq!(settings["wipe_tower_x"], json!(["-75"]));
    assert_eq!(settings["wipe_tower_y"], json!(["-38"]));
}

#[test]
fn an_object_prints_in_its_own_parts_slot_and_is_identified_apart() {
    let plates = [plate(
        "",
        vec![
            part("first", [0.0; 3], &[RED]),
            part("second", [0.0, 20.0, 0.0], &[BLUE]),
        ],
    )];
    let bytes = write_project(&plates, &target()).unwrap();
    let config = entry(&bytes, "Metadata/model_settings.config");
    let values = |key: &str, of: &str| -> Vec<String> {
        let marker = format!(r#"key="{key}" value=""#);
        of.split(&marker)
            .skip(1)
            .map(|rest| rest.split('"').next().unwrap().to_string())
            .collect()
    };
    let objects: Vec<String> = config
        .split("<object ")
        .skip(1)
        .map(|object| values("extruder", object.split("<part ").next().unwrap()).concat())
        .collect();
    assert_eq!(objects, ["1", "2"]);
    assert_eq!(values("identify_id", &config), ["101", "102"]);
}

#[test]
fn two_nozzles_each_get_their_purge_volumes() {
    let mut target = target();
    target
        .printer
        .settings
        .insert("nozzle_diameter".into(), json!(["0.4", "0.4"]));
    let plates = [plate("", vec![part("a", [0.0; 3], &[RED, BLUE])])];
    let settings = settings(&write_project(&plates, &target).unwrap());
    assert_eq!(
        settings["flush_volumes_matrix"],
        json!(["0", "140", "140", "0", "0", "140", "140", "0"])
    );
    assert_eq!(settings["flush_multiplier"], json!(["1", "1"]));
}

#[test]
fn a_part_drawn_twice_stays_two_objects() {
    let parts = vec![
        sheet("a", [0.0, 10.0], [0.0, 10.0], [0.0, 1.0], RED),
        sheet("b", [0.0, 10.0], [0.0, 10.0], [0.0, 1.0], BLUE),
    ];
    let bytes = write_project(&[plate("", parts)], &target()).unwrap();
    assert_eq!(objects(&bytes).len(), 2);
}

/// Every edge of this solid is shared by two faces, one of them wound the
/// wrong way, so the slicer cannot cut it on its own.
#[test]
fn a_solid_with_a_face_wound_backwards_is_not_a_mesh_of_its_own() {
    let mut turned = solid(0.0, 5.0, RED);
    turned.positions.swap(1, 2);
    let part = joined(&[turned, solid(20.0, 5.0, BLUE)]);
    let bytes = write_project(&[plate("", vec![part])], &target()).unwrap();
    let model = entry(&bytes, "3D/3dmodel.model");
    assert_eq!(model.matches("<mesh>").count(), 1);
    assert!(model.contains("paint_color"));
}

#[test]
fn painting_reaches_seventeen_slots_and_no_further() {
    let write = |others: u8| {
        let mut parts: Vec<Part> = (0..others)
            .map(|at| part("one", [0.0, f32::from(at), 0.0], &[Some([at, 0, 0])]))
            .collect();
        // two colors on one sheet have to be painted
        parts.push(part("painted", [0.0; 3], &[Some([0, 0, 0]), BLUE]));
        write_project(&[plate("", parts)], &target())
    };
    assert!(write(16).is_ok());
    assert!(matches!(
        write(17),
        Err(WriteError::TooManyColors(name)) if name == "painted"
    ));
}

#[test]
fn a_part_over_a_corner_of_a_centered_bed_moves_the_tower() {
    let mut target = Target {
        origin: [-100.0, -50.0],
        reach: [[-100.0, -50.0], [100.0, 50.0]],
        ..target()
    };
    target.printer.settings["printable_area"] = json!(["-100x-50", "100x-50", "100x50", "-100x50"]);
    let front_left = Part {
        name: "p".into(),
        positions: vec![
            [-60.0, -40.0, 0.0],
            [-40.0, -40.0, 0.0],
            [-40.0, -30.0, 0.0],
        ],
        triangle_colors: vec![RED],
    };
    let settings = settings(&write_project(&[plate("", vec![front_left])], &target).unwrap());
    assert_eq!(settings["wipe_tower_x"], json!(["-75"]));
    assert_eq!(settings["wipe_tower_y"], json!(["-8"]));
}

#[test]
fn the_colors_the_plates_print_are_counted_by_plate_and_together() {
    // a color only a triangle without area has is on no plate
    let mut lost = part("b", [0.0; 3], &[None, Some([1, 2, 3])]);
    lost.positions[3] = lost.positions[4];
    let plates = [
        plate("", vec![part("a", [0.0; 3], &[RED, BLUE]), lost.clone()]),
        plate("", vec![part("c", [0.0; 3], &[RED])]),
    ];
    let need = color_need(&plates);
    assert_eq!(need.plates, [3, 1]);
    assert_eq!(need.total, 3);
    // the project lists a filament for the unprinted color all the same
    assert_eq!(slot_colors(&plates).len(), 4);
    let listed = settings(&write_project(&plates, &target()).unwrap());
    assert_eq!(listed["filament_colour"].as_array().unwrap().len(), 4);
}

#[test]
fn plates_of_a_bed_with_a_fraction_are_spaced_by_its_whole_mm() {
    let target = Target {
        bed: [152.4, 152.4],
        reach: [[0.0, 0.0], [152.4, 152.4]],
        ..target()
    };
    let one = || plate("", vec![part("p", [0.0; 3], &[RED])]);
    let bytes = write_project(&[one(), one(), one()], &target).unwrap();
    let model = entry(&bytes, "3D/3dmodel.model");
    let spots: Vec<[f64; 2]> = model
        .split("<item ")
        .skip(1)
        .map(|item| {
            let numbers: Vec<f64> = item
                .split('"')
                .nth(3)
                .unwrap()
                .split(' ')
                .map(|number| number.parse().unwrap())
                .collect();
            [numbers[9], numbers[10]]
        })
        .collect();
    // 152 * 1.2 further along x and back, from the real bed's center
    for (spot, wanted) in spots
        .iter()
        .zip([[76.2, 76.2], [258.6, 76.2], [76.2, -106.2]])
    {
        assert!(
            (0..2).all(|axis| (spot[axis] - wanted[axis]).abs() < 1e-9),
            "{spots:?}"
        );
    }
    assert_eq!(spots.len(), 3);
    let mut with_bed = target.clone();
    with_bed.printer.settings.insert(
        "printable_area".into(),
        json!(["0x0", "152.4x0", "152.4x152.4", "0x152.4"]),
    );
    let bytes = write_project(&[one(), one()], &with_bed).unwrap();
    let read = parse_slicer_project(&bytes).unwrap().unwrap();
    assert_eq!(read.plates[1].parts[0].positions[0], [0.0, 0.0, 0.0]);
}

#[test]
fn an_orca_printer_without_an_excluded_area_is_given_the_empty_one() {
    let plates = [plate("", vec![part("p", [0.0; 3], &[RED])])];
    let written = |target: &Target| settings(&write_project(&plates, target).unwrap());
    let mut orca = Target {
        slicer: Slicer::OrcaSlicer,
        ..target()
    };
    assert_eq!(written(&orca)["bed_exclude_area"], json!(["0x0"]));
    assert_eq!(written(&target()).get("bed_exclude_area"), None);
    let corner = json!(["0x0", "18x0", "18x28", "0x28"]);
    orca.printer
        .settings
        .insert("bed_exclude_area".into(), corner.clone());
    assert_eq!(written(&orca)["bed_exclude_area"], corner);
}

/// Where the prime tower of one plate of three colors goes, with `process`
/// and `printer` settings added.
fn tower_at(plate_parts: Vec<Part>, printer: Value, process: Value) -> [f64; 2] {
    let mut target = target();
    for (preset, more) in [
        (&mut target.printer, printer),
        (&mut target.process, process),
    ] {
        for (key, value) in more.as_object().unwrap() {
            preset.settings.insert(key.clone(), value.clone());
        }
    }
    let written = settings(&write_project(&[plate("", plate_parts)], &target).unwrap());
    ["wipe_tower_x", "wipe_tower_y"].map(|key| written[key][0].as_str().unwrap().parse().unwrap())
}

fn three_colors() -> Vec<Part> {
    vec![part("p", [0.0; 3], &[RED, BLUE, GRAY])]
}

#[test]
fn a_turned_tower_stays_on_the_bed() {
    // turned a quarter, the tower grows to the left of the corner it is
    // written by
    let at = tower_at(
        three_colors(),
        json!({"wipe_tower_rotation_angle": "90"}),
        json!({}),
    );
    assert_eq!(at, [71.0, 12.0]);
}

#[test]
fn a_wide_tower_is_kept_on_the_bed() {
    let [x, _] = tower_at(
        three_colors(),
        json!({}),
        json!({"prime_tower_width": "180", "prime_tower_brim_width": "0",
               "wipe_tower_wall_type": "rectangle"}),
    );
    assert!((1.0..=19.0).contains(&x), "{x}");
}

#[test]
fn the_tower_keeps_off_the_excluded_area() {
    let at = tower_at(
        three_colors(),
        json!({"bed_exclude_area": ["0x0", "60x0", "60x30", "0x30"]}),
        json!({}),
    );
    assert_eq!(at, [25.0, 42.0]);
}

/// A tower 3 mm of brim around it needs more room than the usual margin.
#[test]
fn a_wide_brim_stays_on_the_bed() {
    let [x, y] = tower_at(
        three_colors(),
        json!({}),
        json!({"prime_tower_brim_width": "20"}),
    );
    assert!(x >= 20.0 && y >= 20.0, "{x} {y}");
}

/// The bed's front left corner is cut off so that the tower would fit there
/// with nothing to spare.
#[test]
fn the_tower_keeps_a_margin_from_the_beds_edge() {
    let at = tower_at(
        three_colors(),
        json!({"printable_area":
               ["29x0", "200x0", "200x100", "0x100", "0x29"]}),
        json!({}),
    );
    assert_eq!(at, [25.0, 42.0]);
}

/// An OrcaSlicer target whose filament has `variants` values where Orca keeps
/// one per variant, as many different ones as the lists hold.
fn orca_target(variants: usize, nozzles: usize) -> Target {
    let numbered =
        |from: usize, count: usize| Value::from_iter((0..count).map(|at| (from + at).to_string()));
    let mut target = target();
    target.slicer = Slicer::OrcaSlicer;
    target
        .printer
        .settings
        .insert("nozzle_diameter".into(), Value::from(vec!["0.4"; nozzles]));
    target.filament.settings = json!({
        "filament_extruder_variant": vec!["Direct Drive Standard"; variants],
        "nozzle_temperature": numbered(200, variants),
        "filament_max_volumetric_speed": numbered(10, variants),
        // fewer values than variants, and more: Orca's own loading of a
        // preset fills up and cuts such a list
        "fan_max_speed": ["25"],
        "filament_flow_ratio": numbered(1, variants + 1),
        "filament_type": ["PLA"],
        "filament_cost": ["20", "30"],
        "filament_contact_safe": "1",
        "compatible_printers": ["Printer 0.4 nozzle", "Printer 0.6 nozzle"],
    })
    .as_object()
    .unwrap()
    .clone();
    target
}

#[test]
fn every_slot_of_orca_gets_back_its_presets_values() {
    for (variants, nozzles) in [(6, 1), (1, 1), (4, 2), (1, 2)] {
        for colors in [&[RED][..], &[RED, BLUE, GRAY]] {
            let mut target = orca_target(variants, nozzles);
            if colors.len() == 1 {
                // one slot takes the lists as they stand
                target.filament.settings.remove("compatible_printers");
            }
            let plates = [plate("", vec![part("a", [0.0; 3], colors)])];
            let project = settings(&write_project(&plates, &target).unwrap());
            let case = format!(
                "{variants} variants, {nozzles} nozzles, {} slots",
                colors.len()
            );
            assert_eq!(
                orca_split::wrong(&project, &target.filament.settings),
                Vec::<String>::new(),
                "{case}"
            );
            assert_eq!(
                project["extruder_variant_list"],
                Value::from(vec!["Direct Drive Standard"; nozzles]),
                "{case}"
            );
        }
    }
}

#[test]
fn a_printers_own_list_of_variants_is_kept() {
    let mut target = orca_target(1, 1);
    let own = json!(["Direct Drive Standard,Direct Drive High Flow"]);
    target
        .printer
        .settings
        .insert("extruder_variant_list".into(), own.clone());
    let plates = [plate("", vec![part("a", [0.0; 3], &[RED])])];
    let project = settings(&write_project(&plates, &target).unwrap());
    assert_eq!(project["extruder_variant_list"], own);
}

#[test]
fn an_orca_printer_with_absolute_extrusion_gets_no_tower() {
    let mut target = orca_target(1, 1);
    target
        .printer
        .settings
        .insert("use_relative_e_distances".into(), json!("0"));
    let written = |colors: &[TriangleColor], target: &Target| {
        let plates = [plate("", vec![part("a", [0.0; 3], colors)])];
        settings(&write_project(&plates, target).unwrap())
    };
    let project = written(&[RED, BLUE], &target);
    assert_eq!(project["enable_prime_tower"], "0");
    assert_eq!(
        project["different_settings_to_system"][0],
        "enable_prime_tower"
    );
    assert_eq!(project["use_relative_e_distances"], "0");
    // one color takes no tower anyway
    assert_eq!(written(&[RED], &target).get("enable_prime_tower"), None);
    target
        .printer
        .settings
        .insert("use_relative_e_distances".into(), json!("1"));
    assert_eq!(
        written(&[RED, BLUE], &target).get("enable_prime_tower"),
        None
    );
}

/// Several small spots listed as one outline, whose box is the whole bed.
#[test]
fn the_tower_is_tested_against_the_excluded_outline_not_its_box() {
    let spots = json!([
        "0x0", "5x0", "5x5", "0x5", "0x0", "195x95", "200x95", "200x100", "195x100", "195x95"
    ]);
    let at = tower_at(
        three_colors(),
        json!({"bed_exclude_area": spots}),
        json!({}),
    );
    assert_eq!(at, tower_at(three_colors(), json!({}), json!({})));
}

/// Slabs 20 mm tall over the given rectangles of the 200 x 100 bed.
fn slabs(rectangles: &[[f32; 4]]) -> Vec<Part> {
    rectangles
        .iter()
        .enumerate()
        .map(|(at, &[x0, x1, y0, y1])| {
            let [x0, x1, y0, y1] = [x0 - 100.0, x1 - 100.0, y0 - 50.0, y1 - 50.0];
            Part {
                name: "p".into(),
                positions: vec![[x0, y0, 0.0], [x1, y0, 0.0], [x1, y1, 20.0]],
                triangle_colors: vec![[RED, BLUE][at.min(1)]],
            }
        })
        .collect()
}

#[test]
fn the_brim_does_not_print_over_a_part() {
    // the part ends 1 mm short of the usual corner, the brim reaches 3 mm out
    let parts = slabs(&[[4.0, 12.0, 14.0, 20.0], [16.0, 24.0, 14.0, 20.0]]);
    let [x, y] = tower_at(parts, json!({}), json!({}));
    assert!(x - 3.0 >= 24.0 || y - 3.0 >= 20.0, "{x} {y}");
}

/// The only room left is not on the way from a corner to the middle.
#[test]
fn a_tower_is_found_room_anywhere_on_the_bed() {
    // all but x 150..198, y 25..75
    let parts = slabs(&[
        [0.0, 150.0, 0.0, 100.0],
        [150.0, 200.0, 0.0, 25.0],
        [150.0, 200.0, 75.0, 100.0],
        [198.0, 200.0, 25.0, 75.0],
    ]);
    let [x, y] = tower_at(parts, json!({}), json!({}));
    // with its 3.2 mm of brim and a millimeter to the parts
    assert!(
        (154.2..165.0).contains(&x) && (29.2..45.0).contains(&y),
        "{x} {y}"
    );
}

/// Room with nothing to spare is taken before the tower goes onto a part.
#[test]
fn a_tower_takes_room_that_just_fits_it() {
    // a 40 x 10.4 mm tower and a hole of 40.5 x 10.6 mm, off the search's grid
    let parts = slabs(&[
        [0.0, 150.0, 0.0, 100.0],
        [190.5, 200.0, 0.0, 100.0],
        [150.0, 190.5, 0.0, 40.2],
        [150.0, 190.5, 50.8, 100.0],
    ]);
    let process = json!({"prime_tower_width": "40", "prime_tower_brim_width": "0",
                         "wipe_tower_wall_type": "rectangle"});
    let [x, y] = tower_at(parts, json!({}), process);
    assert!(
        (150.0..=150.5).contains(&x) && (40.2..=40.6).contains(&y),
        "{x} {y}"
    );
}

/// Bambu Studio shares a project's lists out by its own code, so its filament
/// settings are written as the preset holds them.
#[test]
fn bambu_studios_filament_lists_are_left_uncut() {
    let mut target = orca_target(2, 1);
    target.slicer = Slicer::BambuStudio;
    let plates = [plate("", vec![part("a", [0.0; 3], &[RED, BLUE])])];
    let project = settings(&write_project(&plates, &target).unwrap());
    for (key, value) in [
        ("filament_cost", json!(["20", "30", "20", "30"])),
        ("fan_max_speed", json!(["25", "25"])),
        ("filament_flow_ratio", json!(["1", "2", "3", "1", "2", "3"])),
    ] {
        assert_eq!(project[key], value, "{key}");
    }
}

/// The plan of OrcaSlicer's own generator is larger than the slicer's estimate.
/// Where only the smaller has room, the tower goes there and not onto a part.
#[test]
fn room_for_the_slicers_estimate_is_taken_before_a_part() {
    // a hole of 46 x 46 mm: the estimate's tower is 41 wide, the plan 53
    let mut parts = slabs(&[
        [0.0, 144.0, 0.0, 100.0],
        [190.0, 200.0, 0.0, 100.0],
        [144.0, 190.0, 0.0, 30.0],
        [144.0, 190.0, 76.0, 100.0],
    ]);
    // three colors, for the plan to outgrow the estimate
    parts[2].triangle_colors = vec![GRAY];
    let [x, y] = tower_at(
        parts,
        json!({"wipe_tower_type": "type2"}),
        json!({"prime_tower_brim_width": "0"}),
    );
    assert!(
        (144.0..150.0).contains(&x) && (30.0..=36.0).contains(&y),
        "{x} {y}"
    );
}

#[test]
fn each_color_prints_in_its_own_filament() {
    let mut target = target();
    let petg = Preset {
        filament_id: Some("GF2".into()),
        ..preset(
            "PETG",
            json!({"filament_extruder_variant": ["Standard"], "nozzle_temperature": ["250"],
                   "filament_type": ["PETG"], "made_up_setting": ["50"]}),
        )
    };
    target.filaments.insert([0, 0, 255], petg);
    let plates = [plate(
        "",
        vec![
            part("a", [0.0; 3], &[RED]),
            part("b", [20.0, 0.0, 0.0], &[Some([0, 0, 255])]),
        ],
    )];
    let settings = settings(&write_project(&plates, &target).unwrap());
    assert_eq!(settings["filament_settings_id"], json!(["PLA", "PETG"]));
    assert_eq!(settings["filament_ids"], json!(["GF1", "GF2"]));
    assert_eq!(settings["filament_type"], json!(["PLA", "PETG"]));
    assert_eq!(settings["nozzle_temperature"], json!(["220", "230", "250"]));
    assert_eq!(settings["filament_self_index"], json!(["1", "1", "2"]));
    // a value for one alone would be read as the other's
    assert_eq!(settings.get("made_up_setting"), None);
}

/// A user's own filament beside one that does not mention what it changes.
#[test]
fn a_setting_only_one_filament_has_is_filled_up_with_the_slicers_default() {
    let plates = [plate(
        "",
        vec![
            part("a", [0.0; 3], &[RED]),
            part("b", [20.0, 0.0, 0.0], &[Some([0, 0, 255])]),
        ],
    )];
    for (slicer, outer_walls) in [
        (Slicer::OrcaSlicer, "dont_slow_down_outer_wall"),
        (Slicer::BambuStudio, "no_slow_down_for_cooling_on_outwalls"),
    ] {
        let mut target = target();
        target.slicer = slicer;
        target.filament.settings.remove("filament_wipe_distance");
        let asa = preset(
            "ASA",
            json!({"filament_extruder_variant": ["Standard"], "filament_type": ["ASA"],
                   outer_walls: ["1"], "filament_wipe_distance": ["2"]}),
        );
        target.filaments.insert([0, 0, 255], asa);
        let settings = settings(&write_project(&plates, &target).unwrap());
        assert_eq!(settings[outer_walls], json!(["0", "1"]));
        // the first has two extruder variants, with a value for each
        let distances = json!(["nil", "nil", "2"]);
        assert_eq!(settings["filament_wipe_distance"], distances, "{slicer:?}");
    }
}
