//! The printers of the slicers installed here. Ignored by default:
//! `cargo test -p engine --test printers_installed -- --ignored --nocapture`.

use engine::printers::{Places, installed, target};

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
