//! Printers and their targets, over slicer settings folders built here.

use engine::parsing::slicer::{Plate, parse_slicer_project};
use engine::parsing::{Part, TriangleColor};
use engine::printers::{
    Places, Printer, PrinterSource, Slicer, Unreadable, find, installed, target,
};
use engine::slicing::presets::{PresetError, PresetLibrary, Target, VendorDir};
use engine::slicing::write::write_project;
use serde_json::{Value, json};
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// A home folder with slicer settings in it.
struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Home {
        Home(tempfile::tempdir().unwrap())
    }

    fn places(&self) -> Places {
        Places {
            home: self.0.path().to_path_buf(),
            system: self.0.path().join("root"),
            host_copy: None,
        }
    }

    fn config(&self, slicer: &str) -> PathBuf {
        self.0.path().join(".config").join(slicer)
    }

    fn write(&self, path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// The slicer's settings file, with the checksum line it ends with.
    fn conf(&self, slicer: &str, settings: Value) {
        let path = self.config(slicer).join(format!("{slicer}.conf"));
        self.write(&path, &format!("{settings}\n# MD5 checksum 0\n"));
    }

    /// A preset of a vendor the slicer keeps.
    fn stock(&self, slicer: &str, vendor: &str, kind: &str, preset: Value) {
        let system = self.config(slicer).join("system");
        self.write(
            &system.join(format!("{vendor}.json")),
            r#"{"version":"01.00.00.00"}"#,
        );
        let name = preset["name"].as_str().unwrap();
        let path = system.join(vendor).join(kind).join(format!("{name}.json"));
        self.write(&path, &preset.to_string());
    }

    fn own(&self, slicer: &str, folder: &str, kind: &str, preset: Value) {
        let name = preset["name"].as_str().unwrap();
        let path = self
            .config(slicer)
            .join("user")
            .join(folder)
            .join(kind)
            .join(format!("{name}.json"));
        self.write(&path, &preset.to_string());
    }

    /// A printer of `vendor` with the model it is of.
    fn printer(&self, slicer: &str, vendor: &str, model: &str, nozzle: &str, more: Value) {
        let mut preset = json!({
            "type": "machine", "instantiation": "true",
            "name": format!("{model} {nozzle} nozzle"),
            "printer_model": model, "printer_variant": nozzle,
            "nozzle_diameter": [nozzle],
            "printable_area": ["0x0", "200x0", "200x180", "0x180"],
            "printable_height": "150",
            "default_print_profile": format!("Fine @{vendor}"),
            "default_filament_profile": [format!("PLA @{vendor}")],
        });
        for (key, value) in more.as_object().unwrap() {
            preset[key.as_str()] = value.clone();
        }
        self.stock(slicer, vendor, "machine", preset);
    }

    /// A process and a PLA for the printers of `vendor` named.
    fn profiles(&self, slicer: &str, vendor: &str, printers: &[&str]) {
        self.stock(
            slicer,
            vendor,
            "process",
            json!({"name": format!("Fine @{vendor}"), "instantiation": "true",
                   "layer_height": "0.2", "compatible_printers": printers}),
        );
        self.stock(
            slicer,
            vendor,
            "filament",
            json!({"name": format!("PLA @{vendor}"), "instantiation": "true",
                   "filament_type": ["PLA"], "filament_id": "F1",
                   "compatible_printers": printers}),
        );
    }
}

fn names(printers: &[Printer]) -> Vec<&str> {
    printers
        .iter()
        .map(|printer| printer.name.as_str())
        .collect()
}

fn source(slicer: Slicer, preset: &str) -> PrinterSource {
    PrinterSource::Preset {
        slicer,
        preset: preset.to_string(),
    }
}

/// An Orca with one vendor, two of its printers set up, and the user's own
/// printer built on one of them.
fn orca() -> Home {
    let home = Home::new();
    home.conf(
        "OrcaSlicer",
        json!({"app": {"preset_folder": "42"},
               "models": [{"vendor": "Acme", "model": "Acme Big", "nozzle_diameter": "0.4;0.6"},
                          {"vendor": "Acme", "model": "Acme Ant", "nozzle_diameter": "0.4"}]}),
    );
    for (model, nozzle) in [
        ("Acme Big", "0.4"),
        ("Acme Big", "0.6"),
        ("Acme Big", "0.8"),
        ("Acme Ant", "0.4"),
        ("Acme Other", "0.4"),
    ] {
        home.printer("OrcaSlicer", "Acme", model, nozzle, json!({}));
    }
    home.profiles(
        "OrcaSlicer",
        "Acme",
        &[
            "Acme Big 0.4 nozzle",
            "Acme Big 0.6 nozzle",
            "Acme Ant 0.4 nozzle",
        ],
    );
    home.own(
        "OrcaSlicer",
        "42",
        "machine",
        json!({"name": "Zed's printer", "inherits": "Acme Big 0.4 nozzle",
               "printable_height": "140", "print_host": "10.9.8.7",
               "host_type": "moonraker", "printer_agent": "klipper",
               "print_host_webui": "SECRET-PAGE", "printhost_port": "SECRET-PORT",
               "flashforge_serial_number": "SECRET-SERIAL",
               "printhost_apikey": "SECRET-KEY", "printhost_password": "SECRET-WORD"}),
    );
    home
}

#[test]
fn the_users_printers_come_first_then_those_of_the_models_set_up() {
    let home = orca();
    let printers = installed(&home.places());
    assert_eq!(
        names(&printers),
        [
            "Zed's printer",
            "Acme Ant 0.4 nozzle",
            "Acme Big 0.4 nozzle",
            "Acme Big 0.6 nozzle",
        ]
    );
    let own = &printers[0];
    assert_eq!(own.source, source(Slicer::OrcaSlicer, "Zed's printer"));
    assert_eq!(own.bed, [200.0, 180.0]);
    assert_eq!(own.height, Some(140.0));
    assert_eq!(own.nozzles, [0.4]);
    assert_eq!(own.filaments, ["PLA"]);
}

#[test]
fn a_preset_folder_that_is_a_path_is_not_followed() {
    let home = orca();
    home.conf(
        "OrcaSlicer",
        json!({"app": {"preset_folder": "../user/42"}}),
    );
    assert_eq!(names(&installed(&home.places())), Vec::<&str>::new());
}

#[test]
fn a_user_preset_without_its_parent_or_under_a_stock_name_is_left_out() {
    let home = orca();
    home.own(
        "OrcaSlicer",
        "42",
        "machine",
        json!({"name": "Orphan", "inherits": "Gone 0.4 nozzle"}),
    );
    home.own(
        "OrcaSlicer",
        "42",
        "machine",
        json!({"name": "Acme Ant 0.4 nozzle", "inherits": "Acme Big 0.4 nozzle",
               "printable_height": "1"}),
    );
    let printers = installed(&home.places());
    assert!(!names(&printers).contains(&"Orphan"));
    let system = home.config("OrcaSlicer").join("system");
    let user = home.config("OrcaSlicer").join("user/42");
    let dirs = [VendorDir {
        dir: &system,
        only: None,
    }];
    let library = PresetLibrary::load(Slicer::OrcaSlicer, &dirs, Some(&user));
    assert!(!library.printers().contains(&"Orphan"));
    let ant: Vec<&Printer> = printers
        .iter()
        .filter(|printer| printer.name == "Acme Ant 0.4 nozzle")
        .collect();
    assert_eq!(ant.len(), 1);
    assert_eq!(ant[0].height, Some(150.0));
}

#[test]
fn a_printer_both_slicers_have_is_listed_once() {
    let home = Home::new();
    for slicer in ["OrcaSlicer", "BambuStudio"] {
        home.conf(
            slicer,
            json!({"models": [{"vendor": "BBL", "model": "Bambu Lab P1S", "nozzle_diameter": "0.4"},
                              {"vendor": "Acme", "model": "Acme Big", "nozzle_diameter": "0.4"}]}),
        );
        home.printer(slicer, "BBL", "Bambu Lab P1S", "0.4", json!({}));
        home.printer(slicer, "Acme", "Acme Big", "0.4", json!({}));
    }
    let sources: Vec<PrinterSource> = installed(&home.places())
        .into_iter()
        .map(|printer| printer.source)
        .collect();
    assert_eq!(
        sources,
        [
            source(Slicer::OrcaSlicer, "Acme Big 0.4 nozzle"),
            source(Slicer::BambuStudio, "Bambu Lab P1S 0.4 nozzle"),
        ]
    );
}

#[test]
fn every_nozzle_and_every_filament_type_is_listed() {
    let home = orca();
    home.printer(
        "OrcaSlicer",
        "Acme",
        "Acme Ant",
        "0.4",
        json!({"nozzle_diameter": ["0.4", "0.6"]}),
    );
    for (name, kind, lists) in [
        ("TPU @Acme", "TPU", json!(["Acme Ant 0.4 nozzle"])),
        ("ASA @Acme", "ASA", json!(["Acme Other 0.4 nozzle"])),
        ("Any", "PETG", json!([])),
    ] {
        home.stock(
            "OrcaSlicer",
            "Acme",
            "filament",
            json!({"name": name, "instantiation": "true", "filament_type": [kind],
                   "compatible_printers": lists}),
        );
    }
    // another vendor's filament is not this printer's, the library's is
    for (vendor, kind) in [("Other", "PVA"), ("OrcaFilamentLibrary", "ABS")] {
        home.stock(
            "OrcaSlicer",
            vendor,
            "filament",
            json!({"name": format!("{kind} anywhere"), "instantiation": "true",
                   "filament_type": [kind]}),
        );
    }
    let printers = installed(&home.places());
    let ant = printers
        .iter()
        .find(|printer| printer.name == "Acme Ant 0.4 nozzle")
        .unwrap();
    assert_eq!(ant.nozzles, [0.4, 0.6]);
    assert_eq!(ant.filaments, ["ABS", "PETG", "PLA", "TPU"]);
}

#[test]
fn the_process_and_filament_are_the_printers_defaults_or_the_first_that_list_it() {
    let home = orca();
    let places = home.places();
    let printer = source(Slicer::OrcaSlicer, "Zed's printer");
    let chosen = |target: Target| (target.process.name, target.filament.name);
    assert_eq!(
        chosen(target(&printer, &places, &Default::default()).unwrap()),
        ("Fine @Acme".into(), "PLA @Acme".into())
    );

    // no default: the user's own that list the printer it is built on come
    // before the vendor's, and a PLA before other filaments
    home.printer(
        "OrcaSlicer",
        "Acme",
        "Acme Big",
        "0.4",
        json!({"default_print_profile": "Gone", "default_filament_profile": ["Gone"]}),
    );
    home.own(
        "OrcaSlicer",
        "42",
        "process",
        json!({"name": "My fine", "inherits": "Fine @Acme"}),
    );
    home.own(
        "OrcaSlicer",
        "42",
        "filament",
        json!({"name": "A PETG", "inherits": "PLA @Acme", "filament_type": ["PETG"]}),
    );
    assert_eq!(
        chosen(target(&printer, &places, &Default::default()).unwrap()),
        ("My fine".into(), "PLA @Acme".into())
    );
}

#[test]
fn a_manual_printer_has_no_target() {
    let home = Home::new();
    assert!(matches!(
        target(&PrinterSource::Manual, &home.places(), &Default::default()),
        Err(PresetError::Manual)
    ));
}

#[test]
fn orcas_bed_type_is_the_presets_else_by_model() {
    let home = orca();
    let bed = |home: &Home| {
        target(
            &source(Slicer::OrcaSlicer, "Acme Ant 0.4 nozzle"),
            &home.places(),
            &Default::default(),
        )
        .unwrap()
        .bed_type
    };
    assert_eq!(bed(&home), "High Temp Plate");
    home.stock(
        "OrcaSlicer",
        "Acme",
        "machine",
        json!({"type": "machine_model", "name": "Acme Ant", "model_id": "C13"}),
    );
    assert_eq!(bed(&home), "Cool Plate");
    for (named, plate) in [
        ("4", "Textured PEI Plate"),
        ("Engineering Plate", "Engineering Plate"),
    ] {
        home.printer(
            "OrcaSlicer",
            "Acme",
            "Acme Ant",
            "0.4",
            json!({"default_bed_type": named}),
        );
        assert_eq!(bed(&home), plate);
    }
}

fn triangle() -> Plate {
    Plate {
        name: "one".into(),
        parts: vec![Part {
            name: "part".into(),
            positions: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 5.0]],
            triangle_colors: vec![TriangleColor::None],
        }],
    }
}

fn entries(bytes: &[u8]) -> Vec<(String, String)> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    (0..zip.len())
        .map(|at| {
            let mut file = zip.by_index(at).unwrap();
            let mut content = Vec::new();
            file.read_to_end(&mut content).unwrap();
            (
                file.name().to_string(),
                String::from_utf8_lossy(&content).into_owned(),
            )
        })
        .collect()
}

fn entry(bytes: &[u8], name: &str) -> String {
    entries(bytes)
        .into_iter()
        .find(|(entry, _)| entry == name)
        .unwrap()
        .1
}

#[test]
fn an_orca_project_names_the_users_presets_and_no_way_to_reach_a_printer() {
    let home = orca();
    let target = target(
        &source(Slicer::OrcaSlicer, "Zed's printer"),
        &home.places(),
        &Default::default(),
    )
    .unwrap();
    let project = write_project(&[triangle()], &target).unwrap();

    for (name, content) in entries(&project) {
        for secret in ["SECRET", "10.9.8.7", "print_host", "printhost"] {
            assert!(!content.contains(secret), "{name} has {secret}");
        }
    }
    let model = entry(&project, "3D/3dmodel.model");
    assert!(model.contains(r#"<metadata name="OrcaSlicer">2.5.4</metadata>"#));
    assert!(model.contains("BambuStudio-02.08.01.55"));
    let settings: Value =
        serde_json::from_str(&entry(&project, "Metadata/project_settings.config")).unwrap();
    assert_eq!(settings["printer_settings_id"], "Zed's printer");
    // the slicer would reset these to its defaults if they were missing
    assert_eq!(settings["host_type"], "moonraker");
    assert_eq!(settings["printer_agent"], "klipper");
    assert_eq!(settings["print_settings_id"], "Fine @Acme");
    assert_eq!(settings["filament_settings_id"], json!(["PLA @Acme"]));
    // process, the one filament, printer
    assert_eq!(
        settings["inherits_group"],
        json!(["", "", "Acme Big 0.4 nozzle"])
    );
    assert_eq!(
        settings["different_settings_to_system"],
        json!(["", "", "host_type;printable_height;printer_agent"])
    );
    assert_eq!(
        settings["print_compatible_printers"],
        json!(["Zed's printer", "Acme Big 0.4 nozzle"])
    );
    assert!(parse_slicer_project(&project).unwrap().is_some());
}

#[test]
fn a_former_name_is_not_written_as_a_setting() {
    let home = orca();
    home.printer(
        "OrcaSlicer",
        "Acme",
        "Acme Ant",
        "0.4",
        json!({"renamed_from": "Old Ant"}),
    );
    let target = target(
        &source(Slicer::OrcaSlicer, "Acme Ant 0.4 nozzle"),
        &home.places(),
        &Default::default(),
    )
    .unwrap();
    let project = write_project(&[triangle()], &target).unwrap();
    assert!(!entry(&project, "Metadata/project_settings.config").contains("renamed_from"));
}

#[test]
fn the_prime_tower_stays_inside_a_round_bed() {
    let home = orca();
    let round: Vec<String> = (0..72)
        .map(|step| {
            let angle = f64::from(step) * std::f64::consts::TAU / 72.0;
            format!("{:.3}x{:.3}", 150.0 * angle.cos(), 150.0 * angle.sin())
        })
        .collect();
    home.printer(
        "OrcaSlicer",
        "Acme",
        "Acme Ant",
        "0.4",
        json!({"printable_area": round}),
    );
    let target = target(
        &source(Slicer::OrcaSlicer, "Acme Ant 0.4 nozzle"),
        &home.places(),
        &Default::default(),
    )
    .unwrap();
    let project = write_project(&[triangle()], &target).unwrap();
    let settings: Value =
        serde_json::from_str(&entry(&project, "Metadata/project_settings.config")).unwrap();
    let at = |key: &str| settings[key][0].as_str().unwrap().parse::<f64>().unwrap();
    let (x, y) = (at("wipe_tower_x"), at("wipe_tower_y"));
    // the room the writer keeps for the tower
    for corner in [[x, y], [x + 66.0, y], [x, y + 46.0], [x + 66.0, y + 46.0]] {
        assert!(corner[0].hypot(corner[1]) < 150.0, "{corner:?} is outside");
    }
}

#[test]
fn a_padded_bed_corner_does_not_move_the_prime_tower() {
    let home = orca();
    let spot = |home: &Home| {
        let target = target(
            &source(Slicer::OrcaSlicer, "Acme Ant 0.4 nozzle"),
            &home.places(),
            &Default::default(),
        )
        .unwrap();
        // a part over the front left corner sends the tower to another
        let plate = Plate {
            name: "one".into(),
            parts: vec![Part {
                name: "part".into(),
                positions: vec![[-100.0, -90.0, 0.0], [0.0, -90.0, 0.0], [-100.0, 0.0, 5.0]],
                triangle_colors: vec![TriangleColor::None],
            }],
        };
        let project = write_project(&[plate], &target).unwrap();
        let settings: Value =
            serde_json::from_str(&entry(&project, "Metadata/project_settings.config")).unwrap();
        settings["wipe_tower_x"][0].clone()
    };
    let tidy = spot(&home);
    home.printer(
        "OrcaSlicer",
        "Acme",
        "Acme Ant",
        "0.4",
        json!({"printable_area": ["0x0", "200x0", "200x180", "0x180 "]}),
    );
    assert_eq!(spot(&home), tidy);
}

/// Inside a Flatpak the system-wide install is read from a copy, which has to
/// hold all that finding a printer takes.
#[test]
fn a_printer_is_found_in_the_copy_of_a_system_wide_install() {
    let dir = tempfile::tempdir().unwrap();
    let hidden = dir.path().join("host");
    let profiles = hidden.join("usr/share/BambuStudio/profiles");
    for (kind, preset) in [
        (
            "machine",
            json!({"type": "machine", "name": "One 0.4 nozzle", "instantiation": "true",
                   "printer_model": "One", "nozzle_diameter": ["0.4"],
                   "printable_area": ["0x0", "200x0", "200x180", "0x180"],
                   "default_print_profile": "fine", "default_filament_profile": ["pla"]}),
        ),
        ("process", json!({"name": "fine"})),
        ("filament", json!({"name": "pla"})),
    ] {
        let folder = profiles.join("BBL").join(kind);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("preset.json"), preset.to_string()).unwrap();
    }
    std::fs::write(profiles.join("BBL.json"), r#"{"version": "2.0.0.0"}"#).unwrap();

    let copy = dir.path().join("copy");
    assert!(engine::slicing::presets::copy_profiles(&[profiles], &copy));
    let places = Places {
        home: dir.path().join("home"),
        system: dir.path().join("sandbox"),
        host_copy: Some(copy),
    };
    let source = PrinterSource::Preset {
        slicer: Slicer::BambuStudio,
        preset: "One 0.4 nozzle".into(),
    };
    assert_eq!(
        target(&source, &places, &Default::default()).unwrap().bed,
        [200.0, 180.0]
    );
}

#[test]
fn of_two_settings_folders_the_one_written_last_is_read() {
    let home = orca();
    let flatpak = home.0.path().join(".var/app/x.Orca/config/OrcaSlicer");
    let other = flatpak.join("system/Acme/machine/Flat.json");
    home.write(&flatpak.join("system/Acme.json"), "{}");
    home.write(
        &other,
        &json!({"type": "machine", "instantiation": "true", "name": "Flat printer",
                "printer_model": "Flat", "nozzle_diameter": ["0.4"],
                "printable_area": ["0x0", "100x100"]})
        .to_string(),
    );
    let conf = flatpak.join("OrcaSlicer.conf");
    home.write(
        &conf,
        &json!({"models": [{"vendor": "Acme", "model": "Flat", "nozzle_diameter": "0.4"}]})
            .to_string(),
    );
    let written = |path: &Path, seconds: u64| {
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(at).unwrap();
    };
    let native = home.config("OrcaSlicer").join("OrcaSlicer.conf");
    written(&native, 2_000);
    written(&conf, 1_000);
    assert_eq!(installed(&home.places()).len(), 4);
    written(&conf, 3_000);
    assert_eq!(names(&installed(&home.places())), ["Flat printer"]);
}

#[test]
fn a_look_for_printers_says_which_vendors_could_not_be_read() {
    let home = orca();
    assert_eq!(find(&home.places()).unreadable, []);
    home.write(&home.config("OrcaSlicer").join("system/Later.opc"), "new");
    home.conf(
        "OrcaSlicer",
        json!({"models": [{"vendor": "Later", "model": "Later One", "nozzle_diameter": "0.4"}]}),
    );
    let found = find(&home.places());
    assert_eq!(found.printers, []);
    assert_eq!(
        found.unreadable,
        [Unreadable {
            slicer: Slicer::OrcaSlicer,
            vendor: "Later".into(),
        }]
    );
    assert!(matches!(
        target(
            &source(Slicer::OrcaSlicer, "Later One 0.4 nozzle"),
            &home.places(),
            &Default::default()
        ),
        Err(PresetError::Unreadable { .. })
    ));
}

/// Each slot takes its own run of a filament's values, one per extruder
/// variant, only where the project names the printer's variants.
#[test]
fn an_orca_project_names_the_printers_extruder_variants() {
    let home = orca();
    let variants = |home: &Home| {
        let target = target(
            &source(Slicer::OrcaSlicer, "Acme Ant 0.4 nozzle"),
            &home.places(),
            &Default::default(),
        )
        .unwrap();
        let project = write_project(&[triangle()], &target).unwrap();
        let settings: Value =
            serde_json::from_str(&entry(&project, "Metadata/project_settings.config")).unwrap();
        settings["extruder_variant_list"].clone()
    };
    home.printer(
        "OrcaSlicer",
        "Acme",
        "Acme Ant",
        "0.4",
        json!({"nozzle_diameter": ["0.4", "0.4"]}),
    );
    assert_eq!(
        variants(&home),
        json!(["Direct Drive Standard", "Direct Drive Standard"])
    );
    let named = json!(["Bowden Standard,Bowden High Flow"]);
    home.printer(
        "OrcaSlicer",
        "Acme",
        "Acme Ant",
        "0.4",
        json!({"extruder_variant_list": named}),
    );
    assert_eq!(variants(&home), named);
}
