//! The printers of the slicers installed here. Ignored by default:
//! `cargo test -p engine --test printers_installed -- --ignored --nocapture`.

use engine::parsing::slicer::parse_slicer_project;
use engine::printers::{Places, installed, target};
use std::collections::BTreeSet;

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
        match target(&printer.source, &places) {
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
