//! A written project sliced by the Bambu Studio installed here. Ignored by
//! default, since it needs the slicer and takes minutes:
//! `cargo test -p engine --test slicing_slicer -- --ignored`.

use engine::parsing::slicer::Plate;
use engine::parsing::{Part, TriangleColor};
use engine::project::materials::Materials;
use engine::slicing::presets::{PresetLibrary, profile_dirs};
use engine::slicing::write::write_project;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, PoisonError};

const APP: &str = "com.bambulab.BambuStudio";

/// A 20 mm cube standing on the bed around `x`, its top a second color.
fn cube(x: f32) -> Part {
    let corner = |i: usize| {
        [
            x + if i & 1 == 0 { -10.0 } else { 10.0 },
            if i & 2 == 0 { -10.0 } else { 10.0 },
            if i & 4 == 0 { 0.0 } else { 20.0 },
        ]
    };
    let faces = [
        [0, 2, 3, 1],
        [0, 1, 5, 4],
        [1, 3, 7, 5],
        [3, 2, 6, 7],
        [2, 0, 4, 6],
        [4, 5, 7, 6],
    ];
    let positions = faces
        .iter()
        .flat_map(|&[a, b, c, d]| [a, b, c, a, c, d].map(corner))
        .collect();
    let mut triangle_colors = vec![Some([0x20, 0x20, 0x20]); 10];
    triangle_colors.extend([Some([0xe0, 0x30, 0x30]); 2]);
    Part {
        name: "cube".into(),
        positions,
        triangle_colors,
    }
}

/// The slicer's command line, seeing `work` and no display or network.
fn slicer(work: &Path, native: bool) -> Command {
    let mut command = Command::new("timeout");
    command.arg("600").arg("nice");
    if native {
        command.arg("bambu-studio");
    } else {
        command
            .args(["flatpak", "run", "--command=bambu-studio"])
            .args(["--nosocket=x11", "--nosocket=wayland", "--unshare=network"])
            .arg(format!("--filesystem={}", work.display()))
            .arg(APP);
    }
    for variable in ["WAYLAND_DISPLAY", "DISPLAY", "DBUS_SESSION_BUS_ADDRESS"] {
        command.env_remove(variable);
    }
    command
}

const DARK: TriangleColor = Some([0x20, 0x20, 0x20]);
const RED: TriangleColor = Some([0xe0, 0x30, 0x30]);
const BLUE: TriangleColor = Some([0x30, 0x60, 0xe0]);

/// The cube around `x` in one color per face: bottom, front, right, back,
/// left, top.
fn faces(x: f32, colors: [TriangleColor; 6]) -> Part {
    let mut part = cube(x);
    part.triangle_colors = colors.iter().flat_map(|&color| [color, color]).collect();
    part
}

/// Held across a run of the slicer: it names its temporary folder by the
/// second and its process number, which every Flatpak run shares.
static SLICING: Mutex<()> = Mutex::new(());

/// Slice `plates` for `printer` and give each plate's G-code.
fn sliced(printer: &str, plates: &[Plate]) -> Vec<String> {
    sliced_in(&Materials::default(), printer, plates)
}

/// The same with filaments of the types `materials` asks for.
fn sliced_in(materials: &Materials, printer: &str, plates: &[Plate]) -> Vec<String> {
    let home = std::env::var_os("HOME").expect("HOME");
    let profiles = profile_dirs(Path::new(&home), Path::new("/"));
    let profiles = profiles.first().expect("Bambu Studio is not installed");
    let library = PresetLibrary::open(profiles).unwrap();
    let printer = library.find_printer(printer).expect("a preset");
    let target = library.target_in(printer, materials).unwrap();

    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project.3mf");
    std::fs::write(&project, write_project(plates, &target).unwrap()).unwrap();
    let native = !profiles.to_string_lossy().contains("flatpak");
    let running = SLICING.lock().unwrap_or_else(PoisonError::into_inner);
    let output = slicer(work.path(), native)
        .arg("--datadir")
        .arg(work.path().join("data"))
        .args(["--slice", "0", "--outputdir"])
        .arg(work.path())
        .arg(&project)
        .output()
        .expect("the slicer runs");
    drop(running);
    assert!(
        output.status.success(),
        "{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout)
    );
    (1..=plates.len())
        .map(|number| {
            std::fs::read_to_string(work.path().join(format!("plate_{number}.gcode")))
                .unwrap_or_else(|_| panic!("no G-code for plate {number}"))
        })
        .collect()
}

/// The filament slots that lay down the walls, skins and infill of the
/// objects, so neither the prime tower nor a purge counts.
fn printing_slots(gcode: &str) -> BTreeSet<u32> {
    let mut slots = BTreeSet::new();
    let (mut slot, mut object) = (0, false);
    for line in gcode.lines() {
        if let Some(feature) = line.strip_prefix("; FEATURE: ") {
            object = ["wall", "surface", "infill"]
                .iter()
                .any(|kind| feature.contains(kind));
        } else if let Some(change) = line.strip_prefix("M620 S") {
            let number: String = change.chars().take_while(char::is_ascii_digit).collect();
            slot = number.parse().unwrap_or(slot);
        } else if object && line.starts_with("G1 ") && line.contains(" X") {
            let extrudes = line
                .split_once(" E")
                .is_some_and(|(_, e)| !e.starts_with(['-', '0']) || e.starts_with("0."));
            if extrudes {
                slots.insert(slot + 1);
            }
        }
    }
    slots
}

fn alone(name: &str, parts: Vec<Part>) -> Plate {
    Plate {
        name: name.into(),
        parts,
    }
}

#[test]
#[ignore = "needs an installed Bambu Studio"]
fn the_installed_slicer_slices_every_plate() {
    let plates = [0.0, 40.0].map(|x| alone(&format!("cube at {x}"), vec![cube(x)]));
    sliced("H3C", &plates);
}

#[test]
#[ignore = "needs an installed Bambu Studio"]
fn a_painted_solid_prints_in_both_colors() {
    let side = faces(0.0, [DARK, DARK, RED, DARK, DARK, DARK]);
    let top = faces(0.0, [DARK, DARK, DARK, DARK, DARK, RED]);
    for (name, part) in [("side", side), ("top", top)] {
        let gcode = sliced("P1S", &[alone(name, vec![part])]);
        assert_eq!(printing_slots(&gcode[0]), BTreeSet::from([1, 2]), "{name}");
    }
    // a third color, whose code is of the longer kind
    let three = faces(0.0, [DARK, DARK, RED, DARK, BLUE, DARK]);
    let gcode = sliced("P1S", &[alone("three", vec![three])]);
    assert_eq!(printing_slots(&gcode[0]), BTreeSet::from([1, 2, 3]));
}

#[test]
#[ignore = "needs an installed Bambu Studio"]
fn three_colors_slice_for_two_nozzles() {
    let parts = [(-30.0, DARK), (0.0, RED), (30.0, BLUE)]
        .map(|(x, color)| faces(x, [color; 6]))
        .to_vec();
    let gcode = sliced("H2D", &[alone("three", parts)]);
    assert_eq!(printing_slots(&gcode[0]), BTreeSet::from([1, 2, 3]));
}

/// `heat::clash` stays silent for this slicer because it takes any mix.
#[test]
#[ignore = "needs an installed Bambu Studio"]
fn a_hot_and_a_cool_filament_slice_on_one_plate() {
    let color = |color: TriangleColor| color.expect("a color");
    let materials = Materials {
        default: None,
        colors: BTreeMap::from([(color(DARK), "ABS".into()), (color(RED), "PLA".into())]),
    };
    let part = faces(0.0, [DARK, DARK, RED, DARK, DARK, DARK]);
    let gcode = sliced_in(&materials, "P1S", &[alone("mix", vec![part])]);
    assert!(gcode[0].contains("; filament_type = ABS;PLA"));
}
