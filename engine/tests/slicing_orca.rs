//! Written projects sliced by OrcaSlicer. Ignored by default, since they need
//! the slicer and take minutes. `ORCA_SLICER` names its program (an unpacked
//! AppImage's `AppRun`), else `orca-slicer` on the path is taken:
//! `ORCA_SLICER=… cargo test -p engine --test slicing_orca -- --ignored --nocapture`.

use engine::parsing::slicer::{Plate, parse_slicer_project};
use engine::parsing::{Part, TriangleColor};
use engine::printers::{Places, PrinterSource, Slicer, installed, target};
use engine::slicing::presets::{PresetLibrary, Target, VendorDir};
use engine::slicing::write::write_project;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const DARK: TriangleColor = Some([0x20, 0x20, 0x20]);
const RED: TriangleColor = Some([0xe0, 0x30, 0x30]);
const BLUE: TriangleColor = Some([0x30, 0x60, 0xe0]);

fn program() -> PathBuf {
    if let Some(named) = std::env::var_os("ORCA_SLICER") {
        let named = PathBuf::from(named);
        assert!(named.is_file(), "ORCA_SLICER names no file");
        return named;
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("orca-slicer"))
        .find(|path| path.is_file())
        .expect("OrcaSlicer is not installed; name its program in ORCA_SLICER")
}

/// The stock presets the program ships with.
fn stock() -> PresetLibrary {
    let program = program().canonicalize().unwrap();
    let dir = program
        .ancestors()
        .skip(1)
        .take(3)
        .flat_map(|up| {
            [
                up.join("resources/profiles"),
                up.join("share/OrcaSlicer/profiles"),
            ]
        })
        .find(|dir| dir.is_dir())
        .expect("the program's profiles");
    let wanted: Vec<String> = [
        "BBL",
        "Voron",
        "Creality",
        "Qidi",
        "Snapmaker",
        "Elegoo",
        "Flashforge",
        "Prusa",
        "FLSun",
        "Sovol",
    ]
    .map(String::from)
    .to_vec();
    PresetLibrary::load(
        Slicer::OrcaSlicer,
        &[VendorDir {
            dir: &dir,
            only: Some(&wanted),
        }],
        None,
    )
}

/// A 20 mm cube of one color standing on the bed around `x`.
fn cube(x: f32, color: TriangleColor) -> Part {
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
    Part {
        name: format!("cube at {x}"),
        positions: faces
            .iter()
            .flat_map(|&[a, b, c, d]| [a, b, c, a, c, d].map(corner))
            .collect(),
        triangle_colors: vec![color; 12],
    }
}

/// `count` plates, each with three cubes in one color or in three.
fn plates(count: usize, colors: usize) -> Vec<Plate> {
    (0..count)
        .map(|number| Plate {
            name: format!("plate {}", number + 1),
            parts: [(-30.0, DARK), (0.0, RED), (30.0, BLUE)]
                .into_iter()
                .enumerate()
                .map(|(at, (x, color))| cube(x, if at < colors { color } else { DARK }))
                .collect(),
        })
        .collect()
}

/// Slice the project of `plates` for `target`, with no display or network,
/// and give each plate's G-code.
fn sliced(plates: &[Plate], target: &Target) -> Result<Vec<String>, String> {
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project.3mf");
    let bytes = write_project(plates, target).unwrap();
    std::fs::write(&project, &bytes).unwrap();
    let read = parse_slicer_project(&bytes).unwrap().expect("a project");
    assert_eq!(read.plates.len(), plates.len());
    assert_eq!(read.bed, Some(target.bed));
    let home = work.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let mut command = Command::new("timeout");
    command
        .args(["600", "nice", "unshare", "-rn"])
        .arg(program())
        .arg("--datadir")
        .arg(work.path().join("data"))
        .args(["--slice", "0", "--outputdir"])
        .arg(work.path())
        .arg(&project)
        .env("HOME", &home)
        .current_dir(work.path());
    for variable in ["WAYLAND_DISPLAY", "DISPLAY", "DBUS_SESSION_BUS_ADDRESS"] {
        command.env_remove(variable);
    }
    let output = command.output().expect("the slicer runs");
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stdout);
        let errors: Vec<&str> = said
            .lines()
            .filter(|l| l.contains("error") || l.contains("rror:") || l.contains("warning"))
            .collect();
        return Err(format!("{}: {}", output.status, errors.join(" / ")));
    }
    (1..=plates.len())
        .map(|number| {
            let gcode = std::fs::read_to_string(work.path().join(format!("plate_{number}.gcode")))
                .map_err(|_| format!("no G-code for plate {number}"))?;
            // a tower the slicer moves means it was written off the bed, or
            // the project was taken for one to repair
            for (key, written) in ["wipe_tower_x", "wipe_tower_y"].map(|k| (k, spots(&bytes, k))) {
                let used = gcode
                    .lines()
                    .filter_map(|line| line.strip_prefix(&format!("; {key} = ")))
                    .find(|used| used.contains(','));
                if let Some(used) = used
                    && numbers(used.split(','))
                        .iter()
                        .zip(&written)
                        .any(|(used, written)| (used - written).abs() > 0.01)
                {
                    return Err(format!("{key} is {used}, written as {written:?}"));
                }
            }
            Ok(gcode)
        })
        .collect()
}

fn numbers<'a>(words: impl Iterator<Item = &'a str>) -> Vec<f64> {
    words.filter_map(|word| word.trim().parse().ok()).collect()
}

/// Where the written project puts the prime tower on each plate, along one
/// axis.
fn spots(project: &[u8], key: &str) -> Vec<f64> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(project)).unwrap();
    let settings: serde_json::Value =
        serde_json::from_reader(archive.by_name("Metadata/project_settings.config").unwrap())
            .unwrap();
    let values = settings[key].as_array().unwrap();
    numbers(values.iter().filter_map(|v| v.as_str()))
}

/// What a plate's G-code lays down: the tools that print walls, skins and
/// infill, where those run, and the corners of everything extruded in the
/// layers.
struct Laid {
    tools: BTreeSet<u32>,
    low: [f64; 2],
    high: [f64; 2],
    objects: Vec<[f64; 2]>,
}

fn laid(gcode: &str) -> Laid {
    let mut laid = Laid {
        tools: BTreeSet::new(),
        low: [f64::MAX; 2],
        high: [f64::MIN; 2],
        objects: Vec::new(),
    };
    let (mut tool, mut object, mut layers) = (0, false, false);
    let (mut relative, mut e_at) = (true, 0.0);
    let mut at = [0.0, 0.0];
    for line in gcode.lines() {
        if let Some(feature) = line
            .strip_prefix(";TYPE:")
            .or_else(|| line.strip_prefix("; FEATURE: "))
        {
            let feature = feature.to_lowercase();
            object = ["wall", "surface", "infill"]
                .iter()
                .any(|kind| feature.contains(kind));
        } else if line.starts_with(";LAYER_CHANGE") || line.starts_with("; CHANGE_LAYER") {
            layers = true;
        } else if line.starts_with("; EXECUTABLE_BLOCK_END") {
            break;
        }
        let code = line.split(';').next().unwrap_or_default().trim();
        let mut words = code.split_ascii_whitespace();
        let Some(command) = words.next() else {
            continue;
        };
        let word = |letter: char| {
            code.split_ascii_whitespace()
                .skip(1)
                .find_map(|w| w.strip_prefix(letter)?.parse::<f64>().ok())
        };
        match command {
            "M82" => relative = false,
            "M83" => relative = true,
            "G92" => e_at = word('E').unwrap_or(e_at),
            "M620" => {
                if let Some(s) = code.split_once(" S") {
                    let digits: String = s.1.chars().take_while(char::is_ascii_digit).collect();
                    let number: u32 = digits.parse().unwrap_or(tool);
                    if number < 64 {
                        tool = number;
                    }
                }
            }
            "G0" | "G1" | "G2" | "G3" => {
                let from = at;
                at = [word('X').unwrap_or(at[0]), word('Y').unwrap_or(at[1])];
                let Some(e) = word('E') else { continue };
                let extrudes = if relative { e > 0.0 } else { e > e_at };
                e_at = e;
                let moves = word('X').is_some() || word('Y').is_some();
                if extrudes && moves && layers {
                    for point in [from, at] {
                        for (axis, value) in point.into_iter().enumerate() {
                            laid.low[axis] = laid.low[axis].min(value);
                            laid.high[axis] = laid.high[axis].max(value);
                        }
                    }
                    if object {
                        laid.tools.insert(tool);
                        laid.objects.extend([from, at]);
                    }
                }
            }
            _ => {
                if let Some(number) = command.strip_prefix('T')
                    && let Ok(number) = number.parse::<u32>()
                    && number < 64
                {
                    tool = number;
                }
            }
        }
    }
    laid
}

/// Where the printed objects are not the plate's parts: every line of theirs
/// belongs within one part's outline, and the lines in an outline are centered
/// on it.
fn misplaced(plate: &Plate, objects: &[[f64; 2]], target: &Target) -> Option<String> {
    // parts are centered on the bed, and the G-code says where the nozzle is,
    // which its offset moves from where it prints
    let offset = target
        .printer
        .settings
        .get("extruder_offset")
        .and_then(|offsets| offsets[0].as_str()?.split_once('x'))
        .map_or([0.0; 2], |(x, y)| [x.parse().unwrap(), y.parse().unwrap()]);
    let middle = [0, 1].map(|axis| target.origin[axis] + target.bed[axis] / 2.0 - offset[axis]);
    let outlines: Vec<[[f64; 2]; 2]> = plate
        .parts
        .iter()
        .filter_map(Part::aabb)
        .map(|part| {
            [part.min, part.max].map(|end| [0, 1].map(|axis| f64::from(end[axis]) + middle[axis]))
        })
        .collect();
    let within = |point: &[f64; 2], [low, high]: &[[f64; 2]; 2]| {
        (0..2).all(|axis| point[axis] >= low[axis] - 0.5 && point[axis] <= high[axis] + 0.5)
    };
    if let Some(stray) = objects
        .iter()
        .find(|point| !outlines.iter().any(|outline| within(point, outline)))
    {
        return Some(format!(
            "a line at {stray:?} is on no part; parts {outlines:?}"
        ));
    }
    outlines.iter().find_map(|outline @ [low, high]| {
        let lines = objects.iter().filter(|point| within(point, outline));
        let (from, to) = lines.fold(([f64::MAX; 2], [f64::MIN; 2]), |(from, to), point| {
            (
                [0, 1].map(|axis| from[axis].min(point[axis])),
                [0, 1].map(|axis| to[axis].max(point[axis])),
            )
        });
        let off =
            (0..2).any(|axis| ((from[axis] + to[axis]) - (low[axis] + high[axis])).abs() > 1.0);
        off.then(|| format!("the part at {outline:?} printed over {from:?} to {to:?}"))
    })
}

/// Slice one and three plates in one and three colors; what went wrong.
fn check(name: &str, target: &Target) -> Vec<String> {
    let mut failures = Vec::new();
    let nozzles = target.printer.settings["nozzle_diameter"]
        .as_array()
        .map_or(1, Vec::len);
    for (count, colors) in [(1, 1), (1, 3), (3, 1), (3, 3)] {
        let what = format!("{name}: {count} plate(s), {colors} color(s)");
        let gcode = match sliced(&plates(count, colors), target) {
            Ok(gcode) => gcode,
            Err(failed) => {
                failures.push(format!("{what}: {failed}"));
                continue;
            }
        };
        for ((number, gcode), plate) in gcode.iter().enumerate().zip(&plates(count, colors)) {
            let laid = laid(gcode);
            if let Some(off) = misplaced(plate, &laid.objects, target) {
                failures.push(format!("{what}: plate {}: {off}", number + 1));
            }
            let inside = (0..2).all(|axis| {
                laid.low[axis] >= target.origin[axis] - 0.5
                    && laid.high[axis] <= target.origin[axis] + target.bed[axis] + 0.5
            });
            println!(
                "{what}, plate {}: tools {:?}, x/y {:?} to {:?}, bed {:?} at {:?}, nozzles {nozzles}",
                number + 1,
                laid.tools,
                laid.low,
                laid.high,
                target.bed,
                target.origin,
            );
            if !inside {
                failures.push(format!("{what}: plate {} leaves the bed", number + 1));
            }
            if laid.tools.len() != colors {
                failures.push(format!(
                    "{what}: plate {} printed with tools {:?}",
                    number + 1,
                    laid.tools
                ));
            }
        }
    }
    failures
}

#[test]
#[ignore = "needs OrcaSlicer"]
fn stock_printers_slice_every_plate_in_every_color() {
    let library = stock();
    let only = std::env::var("ORCA_PRINTERS").ok();
    let mut failures = Vec::new();
    for name in [
        "Voron 2.4 300 0.4 nozzle",
        "Creality K2 Plus 0.4 nozzle",
        "Qidi Q2 0.4 nozzle",
        "Snapmaker U1 (0.4 nozzle)",
        "Elegoo Centauri Carbon 0.4 nozzle",
        "Flashforge AD5X 0.4 nozzle",
        "Prusa MK4S 0.4 nozzle",
        "Bambu Lab P1S 0.4 nozzle",
        // a delta, its bed's center at 0, 0
        "FLSun V400 0.4 nozzle",
        // a bed of a fraction of a mm
        "Sovol Zero 0.4 nozzle",
        // prime towers turned a quarter
        "Creality Hi 0.4 nozzle",
        "Snapmaker J1 (0.4 nozzle)",
        "Snapmaker A350 Dual (0.4 nozzle)",
        "Prusa XL 5T 0.4 nozzle",
        "Snapmaker Artisan (0.4 nozzle)",
        // a prime tower 180 mm wide
        "Creality K1 Max_CFS-C 0.4 nozzle",
        "Creality K1C_CFS-C 0.4 nozzle",
    ] {
        if only.as_ref().is_some_and(|only| !name.contains(only)) {
            continue;
        }
        match library.target(name) {
            Ok(target) => failures.extend(check(name, &target)),
            Err(error) => failures.push(format!("{name}: {error}")),
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Reads the user's own presets and writes nothing of theirs.
#[test]
#[ignore = "needs OrcaSlicer and presets of the user's own"]
fn every_own_printer_of_the_user_slices() {
    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
    let places = Places {
        home: home.clone(),
        system: Path::new("/").into(),
        host_copy: None,
    };
    let library = stock();
    let stock: BTreeSet<&str> = library.printers().into_iter().collect();
    let mut failures = Vec::new();
    let mut tried = 0;
    for printer in installed(&places) {
        // OrcaSlicer refuses a project of Bambu Studio's newer format, so the
        // user's Bambu Studio presets are not sliced here
        if stock.contains(printer.name.as_str())
            || !matches!(
                printer.source,
                PrinterSource::Preset {
                    slicer: Slicer::OrcaSlicer,
                    ..
                }
            )
        {
            continue;
        }
        let target = match target(&printer.source, &places, &Default::default()) {
            Ok(target) => target,
            Err(error) => {
                failures.push(format!("{}: {error}", printer.name));
                continue;
            }
        };
        if target.printer.inherits.is_none() {
            continue;
        }
        tried += 1;
        // three cubes and a prime tower do not fit on a tiny bed
        let colors = if target.bed[0] < 150.0 { 1 } else { 3 };
        match sliced(&plates(3, colors), &target) {
            Ok(_) => println!("pass {} ({colors} colors)", printer.name),
            Err(failed) => failures.push(format!("{}: {failed}", printer.name)),
        }
    }
    assert!(tried > 0, "no printer preset of the user's own");
    assert!(failures.is_empty(), "{failures:#?}");
}
