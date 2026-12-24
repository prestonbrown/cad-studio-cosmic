//! The printers of the slicers installed here. Ignored by default:
//! `cargo test -p engine --test printers_installed -- --ignored --nocapture`.

use engine::parsing::slicer::{Plate, parse_slicer_project};
use engine::parsing::{Part, TriangleColor};
use engine::printers::{Places, Slicer, installed, target};
use engine::slicing::write::write_project;
use std::collections::BTreeSet;
use std::io::Read as _;

mod orca_split;

/// A plate of three colors, so a project of three filament slots.
fn three_colors() -> [Plate; 1] {
    let colors: [TriangleColor; 3] = [Some([255, 0, 0]), Some([0, 255, 0]), Some([0, 0, 255])];
    let positions = (0..colors.len())
        .flat_map(|at| {
            let x = 10.0 * at as f32;
            [[x, 0.0, 0.0], [x + 5.0, 0.0, 0.0], [x, 5.0, 2.5]]
        })
        .collect();
    [Plate {
        name: String::new(),
        parts: vec![Part {
            name: "a".into(),
            positions,
            triangle_colors: colors.to_vec(),
        }],
    }]
}

fn project_settings(bytes: &[u8]) -> serde_json::Value {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("an archive");
    let mut text = String::new();
    archive
        .by_name("Metadata/project_settings.config")
        .expect("settings")
        .read_to_string(&mut text)
        .expect("text");
    serde_json::from_str(&text).expect("JSON")
}

#[test]
#[ignore = "needs an installed slicer with printers set up"]
fn every_installed_printer_has_a_target() {
    let places = Places {
        home: std::env::var_os("HOME").expect("HOME").into(),
        system: "/".into(),
        host_copy: None,
    };
    let started = std::time::Instant::now();
    let printers = installed(&places);
    println!("{} printers in {:?}", printers.len(), started.elapsed());
    assert!(!printers.is_empty(), "no printer set up");
    let mut failed = Vec::new();
    for printer in &printers {
        let line = format!(
            "{} {:?}x{:?} nozzles {:?} {:?}",
            printer.name, printer.bed, printer.height, printer.nozzles, printer.filaments
        );
        match target(&printer.source, &places, &Default::default()) {
            Ok(target) => println!(
                "{line}\n    {:?} | {} | {} | {}",
                target.slicer, target.process.name, target.filament.name, target.bed_type
            ),
            Err(error) => failed.push(format!("{line}: {error}")),
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
#[ignore = "reads the projects under SLICER_PROJECTS"]
fn saved_projects_show_their_plates_parts_and_colors() {
    let root = std::env::var_os("SLICER_PROJECTS").expect("SLICER_PROJECTS");
    let mut folders = vec![std::path::PathBuf::from(root)];
    let (mut read, mut failed) = (0, Vec::new());
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).expect("a folder").flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "3mf") {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                match parse_slicer_project(&std::fs::read(&path).expect("a file")) {
                    Ok(Some(project)) => {
                        read += 1;
                        let plates: Vec<String> = project
                            .plates
                            .iter()
                            .map(|plate| {
                                let colors: BTreeSet<_> = plate
                                    .parts
                                    .iter()
                                    .flat_map(|part| &part.triangle_colors)
                                    .flatten()
                                    .collect();
                                format!("{} parts {} colors", plate.parts.len(), colors.len())
                            })
                            .collect();
                        println!("{name}: bed {:?}: {}", project.bed, plates.join(", "));
                    }
                    Ok(None) => {}
                    Err(error) => failed.push(format!("{name}: {error}")),
                }
            }
        }
    }
    assert!(read > 0, "no project found");
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Names and pass or fail only: the presets are the user's own.
#[test]
#[ignore = "needs an installed slicer with printers set up"]
fn every_slot_of_orca_gets_back_its_presets_values_on_every_installed_printer() {
    let places = Places {
        home: std::env::var_os("HOME").expect("HOME").into(),
        system: "/".into(),
        host_copy: None,
    };
    let (mut passed, mut failed) = (0, Vec::new());
    for printer in installed(&places) {
        let Ok(target) = target(&printer.source, &places, &Default::default()) else {
            continue;
        };
        // Bambu Studio shares the slots out by its own code, not this rule
        if target.slicer != Slicer::OrcaSlicer {
            continue;
        }
        let bytes = write_project(&three_colors(), &target).expect("a project");
        let wrong = orca_split::wrong(&project_settings(&bytes), &target.filament.settings);
        if wrong.is_empty() {
            passed += 1;
            println!("pass {:?} {}", target.slicer, printer.name);
        } else {
            // names of settings, never their values
            println!(
                "FAIL {:?} {}: {}",
                target.slicer,
                printer.name,
                wrong.join(", ")
            );
            failed.push(printer.name);
        }
    }
    println!("{passed} passed, {} failed", failed.len());
    assert!(passed > 0, "no printer set up");
    assert!(failed.is_empty(), "{failed:#?}");
}
