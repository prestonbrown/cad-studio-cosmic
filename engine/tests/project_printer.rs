//! The project's printer: what project.json and the settings keep of it.

use std::path::PathBuf;

use engine::parsing::Part;
use engine::printers::{Printer, PrinterSource, Slicer};
use engine::project::printer::{TooTall, choose, too_tall};
use engine::project::store::{create_project, load_metadata, update_metadata};
use engine::settings::Settings;

fn printer(name: &str, nozzles: &[f64]) -> Printer {
    Printer {
        source: PrinterSource::Preset {
            slicer: Slicer::OrcaSlicer,
            preset: name.to_string(),
        },
        name: name.to_string(),
        bed: [250.0, 210.0],
        height: Some(220.0),
        nozzles: nozzles.to_vec(),
        filaments: vec!["PLA".to_string()],
    }
}

fn project(dir: &tempfile::TempDir) -> PathBuf {
    create_project(dir.path(), "Box").unwrap()
}

fn write_json(root: &std::path::Path, json: &str) {
    std::fs::write(root.join(".cadstudio/project.json"), json).unwrap();
}

#[test]
fn a_project_without_a_printer_loads_and_a_chosen_one_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let root = project(&dir);
    write_json(
        &root,
        r#"{"session_id": "s", "created_at": "2025-01-01T00:00:00Z",
            "updated_at": "2025-01-01T00:00:00Z", "app_version": "1.0"}"#,
    );
    let old = load_metadata(&root).unwrap();
    assert_eq!((old.printer, old.filament_slots), (None, None));

    choose(&root, &printer("MK4", &[0.4]), 5).unwrap();
    let metadata = load_metadata(&root).unwrap();
    assert_eq!(metadata.printer, Some(printer("MK4", &[0.4])));
    assert_eq!(metadata.filament_slots, Some(5));
    assert_eq!(metadata.session_id.as_deref(), Some("s"));
    let text = std::fs::read_to_string(root.join(".cadstudio/project.json")).unwrap();
    assert!(text.contains("\"filamentSlots\": 5"), "{text}");
}

#[test]
fn an_unreadable_printer_reads_as_none_and_keeps_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let root = project(&dir);
    for bad in [
        r#""MK4""#,
        r#"{"name": "MK4"}"#,
        r#"{"source": {"kind": "manual"}, "name": "x", "bed": [0, 200], "height": null, "nozzles": []}"#,
    ] {
        write_json(
            &root,
            &format!(
                r#"{{"session_id": "s", "current_version": 3,
                    "created_at": "2025-01-01T00:00:00Z",
                    "updated_at": "2025-01-01T00:00:00Z", "app_version": "1.0",
                    "printer": {bad}, "filamentSlots": "four"}}"#
            ),
        );
        let metadata = load_metadata(&root).unwrap();
        assert_eq!(metadata.printer, None, "{bad}");
        assert_eq!(metadata.filament_slots, None);
        assert_eq!(metadata.current_version, Some(3));
        assert_eq!(metadata.session_id.as_deref(), Some("s"));
    }
}

#[test]
fn writers_of_different_fields_lose_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = project(&dir);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..25 {
                    update_metadata(&root, |metadata| {
                        metadata.current_version = Some(metadata.current_version.unwrap_or(0) + 1);
                    })
                    .unwrap();
                }
            });
        }
    });
    assert_eq!(load_metadata(&root).unwrap().current_version, Some(100));
}

#[test]
fn settings_remember_the_last_printer_and_each_ones_filaments() {
    let mut settings = Settings::default();
    let single = printer("A", &[0.4]);
    let dual = printer("B", &[0.4, 0.4]);
    assert_eq!(
        (settings.slots_for(&single), settings.slots_for(&dual)),
        (1, 2)
    );
    assert_eq!(settings.slots_for(&printer("none", &[])), 1);

    settings.remember_printer(&single, 4);
    settings.remember_printer(&dual, 8);
    assert_eq!(
        (settings.slots_for(&single), settings.slots_for(&dual)),
        (4, 8)
    );
    assert_eq!(settings.last_printer, Some(dual.clone()));
    // a number out of range is not one the printer can be set to
    settings.remember_printer(&dual, 40);
    assert_eq!(settings.slots_for(&dual), 2);

    let text = serde_json::to_string(&settings).unwrap();
    let back: Settings = serde_json::from_str(&text).unwrap();
    assert_eq!(back.slots_for(&single), 4);

    let spoiled: Settings =
        serde_json::from_str(r#"{"lastPrinter": 3, "printerSlots": [1], "agentEngine": "codex"}"#)
            .unwrap();
    assert_eq!(spoiled.last_printer, None);
    assert!(spoiled.printer_slots.is_empty());
    assert_eq!(spoiled.agent_engine, "codex");
}

#[test]
fn a_part_above_the_printable_height_says_by_how_much() {
    let part = |name: &str, top: f32| Part {
        name: name.to_string(),
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, top]],
        triangle_colors: Vec::new(),
    };
    let parts = [
        part("low", 100.0),
        part("exact", 220.0),
        part("mast", 232.5),
    ];
    assert_eq!(
        too_tall(&parts, 220.0),
        [TooTall {
            part: "mast".to_string(),
            by: 12.5
        }]
    );
}

#[test]
fn a_projects_count_leaves_the_default_printers_alone() {
    let mut settings = Settings::default();
    let single = printer("P", &[0.4]);
    settings.set_default_printer(Some((&single, 1)));
    settings.remember_printer(&single, 4);
    assert_eq!(settings.default_printer(), Some((&single, 1)));
    assert_eq!(settings.slots_for(&single), 4);
}
