//! Installed slicer presets, over small preset trees built here.

use engine::printers::Slicer;
use engine::project::materials::Materials;
use engine::slicing::presets::{
    PresetError, PresetLibrary, VendorDir, copy_profiles, profile_dirs,
};
use serde_json::{Value, json};
use std::path::Path;

fn put(profiles: &Path, kind: &str, preset: Value) {
    let folder = profiles.join("BBL").join(kind);
    std::fs::create_dir_all(&folder).unwrap();
    let name = preset["name"].as_str().unwrap();
    std::fs::write(folder.join(format!("{name}.json")), preset.to_string()).unwrap();
}

fn printer(profiles: &Path, model: &str, nozzle: &str) {
    put(
        profiles,
        "machine",
        json!({"type": "machine", "name": format!("{model} {nozzle} nozzle"), "instantiation": "true",
               "printer_model": model, "nozzle_diameter": [nozzle]}),
    );
}

fn tree(build: impl FnOnce(&Path)) -> (tempfile::TempDir, Result<PresetLibrary, PresetError>) {
    let dir = tempfile::tempdir().unwrap();
    for kind in ["machine", "process", "filament"] {
        std::fs::create_dir_all(dir.path().join("BBL").join(kind)).unwrap();
    }
    build(dir.path());
    let library = PresetLibrary::open(dir.path());
    (dir, library)
}

fn library(build: impl FnOnce(&Path)) -> (tempfile::TempDir, PresetLibrary) {
    let (dir, library) = tree(build);
    (dir, library.unwrap())
}

#[test]
fn a_preset_is_its_parent_then_its_templates_then_itself() {
    let (_dir, library) = library(|at| {
        put(
            at,
            "filament",
            json!({"name": "base", "instantiation": "false", "filament_id": "F1",
                   "a": "base", "b": "base", "c": "base", "d": "base"}),
        );
        put(
            at,
            "filament",
            json!({"name": "middle", "inherits": "base", "b": "middle", "c": "middle", "d": "middle"}),
        );
        put(
            at,
            "filament",
            json!({"name": "one", "instantiation": "false", "c": "one", "d": "one", "e": "one"}),
        );
        put(at, "filament", json!({"name": "two", "e": "two"}));
        put(
            at,
            "filament",
            json!({"name": "leaf", "inherits": "middle", "include": ["one", "two"], "d": "leaf",
                   "type": "filament", "from": "system", "setting_id": "S",
                   "compatible_printers": ["x"]}),
        );
    });
    let leaf = library.filament("leaf").unwrap();
    assert_eq!(leaf.name, "leaf");
    assert_eq!(leaf.filament_id.as_deref(), Some("F1"));
    assert_eq!(
        Value::Object(leaf.settings),
        json!({"a": "base", "b": "middle", "c": "one", "d": "leaf", "e": "two"})
    );
}

#[test]
fn a_preset_built_from_itself_is_an_error() {
    let (_dir, library) = library(|at| {
        put(at, "process", json!({"name": "a", "inherits": "b"}));
        put(at, "process", json!({"name": "b", "include": ["a"]}));
    });
    assert!(matches!(library.process("a"), Err(PresetError::Cycle(_))));
}

#[test]
fn a_template_used_twice_is_not_a_cycle() {
    let (_dir, library) = library(|at| {
        put(at, "process", json!({"name": "t", "k": "v"}));
        put(at, "process", json!({"name": "p", "include": ["t"]}));
        put(
            at,
            "process",
            json!({"name": "c", "inherits": "p", "include": ["t"]}),
        );
    });
    assert_eq!(library.process("c").unwrap().settings["k"], "v");
}

#[test]
fn a_missing_parent_is_an_error_and_a_missing_template_is_skipped() {
    let (_dir, library) = library(|at| {
        put(at, "process", json!({"name": "orphan", "inherits": "gone"}));
        put(at, "process", json!({"name": "t", "kept": "v"}));
        put(
            at,
            "process",
            json!({"name": "short", "include": ["lost", "t"], "own": "o"}),
        );
    });
    match library.process("orphan") {
        Err(PresetError::Missing { name, .. }) => assert_eq!(name, "gone"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        Value::Object(library.process("short").unwrap().settings),
        json!({"kept": "v", "own": "o"})
    );
}

#[test]
fn a_broken_preset_file_is_an_error() {
    let (_dir, result) = tree(|at| {
        std::fs::write(at.join("BBL/process/bad.json"), "{").unwrap();
    });
    assert!(matches!(result, Err(PresetError::File { .. })));
}

fn printers(at: &Path) {
    printer(at, "Bambu Lab H3C", "0.4");
    printer(at, "Bambu Lab H3C", "0.6");
    printer(at, "Bambu Lab P1S", "0.4");
    printer(at, "Bambu Lab A1", "0.4");
    printer(at, "Bambu Lab A1 mini", "0.4");
    printer(at, "Bambu Lab X1", "0.4");
    printer(at, "Bambu Lab X1 Carbon", "0.4");
    printer(at, "Bambu Lab Q9", "0.6");
    // the same model under two spellings of the brand
    printer(at, "Bambu Lab Z1", "0.4");
    printer(at, "Bambu Z1", "0.4");
    put(
        at,
        "machine",
        json!({"type": "machine", "name": "common", "instantiation": "false",
               "printer_model": "Bambu Lab P1S", "nozzle_diameter": ["0.4"]}),
    );
    put(
        at,
        "machine",
        json!({"type": "machine_model", "name": "Bambu Lab P1S"}),
    );
}

#[test]
fn only_machines_that_can_be_instantiated_are_printers() {
    let (_dir, library) = library(printers);
    assert_eq!(
        library.printers(),
        [
            "Bambu Lab A1 0.4 nozzle",
            "Bambu Lab A1 mini 0.4 nozzle",
            "Bambu Lab H3C 0.4 nozzle",
            "Bambu Lab H3C 0.6 nozzle",
            "Bambu Lab P1S 0.4 nozzle",
            "Bambu Lab Q9 0.6 nozzle",
            "Bambu Lab X1 0.4 nozzle",
            "Bambu Lab X1 Carbon 0.4 nozzle",
            "Bambu Lab Z1 0.4 nozzle",
            "Bambu Z1 0.4 nozzle",
        ]
    );
}

#[test]
fn a_printer_is_found_from_the_words_people_write() {
    let (_dir, library) = library(printers);
    for (wanted, found) in [
        ("H3C", "Bambu Lab H3C 0.4 nozzle"),
        (" bambu lab h3c ", "Bambu Lab H3C 0.4 nozzle"),
        ("Bambu H3C", "Bambu Lab H3C 0.4 nozzle"),
        ("H3C 0.6 nozzle", "Bambu Lab H3C 0.6 nozzle"),
        ("H3C, 0.6mm", "Bambu Lab H3C 0.6 nozzle"),
        ("Bambu Lab P1S", "Bambu Lab P1S 0.4 nozzle"),
        ("X1", "Bambu Lab X1 0.4 nozzle"),
        ("X1 Carbon", "Bambu Lab X1 Carbon 0.4 nozzle"),
        ("Q9 0.6", "Bambu Lab Q9 0.6 nozzle"),
        ("bambu z1 0.4 nozzle", "Bambu Z1 0.4 nozzle"),
        ("X1C", "Bambu Lab X1 Carbon 0.4 nozzle"),
        ("Bambu X1C", "Bambu Lab X1 Carbon 0.4 nozzle"),
        ("X1-Carbon", "Bambu Lab X1 Carbon 0.4 nozzle"),
        ("BambuLab P1S", "Bambu Lab P1S 0.4 nozzle"),
        ("A1mini", "Bambu Lab A1 mini 0.4 nozzle"),
        ("A1 Mini Combo", "Bambu Lab A1 mini 0.4 nozzle"),
        ("Bambu Lab P1S with AMS", "Bambu Lab P1S 0.4 nozzle"),
        ("P1S + AMS", "Bambu Lab P1S 0.4 nozzle"),
        ("H3C with 0.6 nozzle", "Bambu Lab H3C 0.6 nozzle"),
        ("H3C 0,6", "Bambu Lab H3C 0.6 nozzle"),
        ("P1S with AMS 2 Pro", "Bambu Lab P1S 0.4 nozzle"),
        ("P1S AMS 2 Pro Combo", "Bambu Lab P1S 0.4 nozzle"),
        ("P1S AMS lite", "Bambu Lab P1S 0.4 nozzle"),
        ("P1S 0.4, 0.4mm", "Bambu Lab P1S 0.4 nozzle"),
        ("H3C with a spare hotend, 0.6", "Bambu Lab H3C 0.6 nozzle"),
    ] {
        assert_eq!(library.find_printer(wanted), Some(found), "{wanted:?}");
    }
}

#[test]
fn an_ambiguous_or_unknown_printer_is_not_guessed() {
    let (_dir, library) = library(printers);
    for wanted in [
        "Z1", // two presets fit
        "",
        "Bambu Lab",
        "H3",
        "Carbon",
        "Prusa MK4",
        "H3C 0.8 nozzle",
        "Q9", // no 0.4 nozzle
        "P1S or H3C",
        "P1S 0.4, 0.6",
        "H3C 0.6, 0.4",
        "X1 Combo Carbon Pro",
        "H3C Combo Pro",
        "H3C AMS Combo Pro",
        "printer not specified",
    ] {
        assert_eq!(library.find_printer(wanted), None, "{wanted:?}");
    }
}

#[test]
fn a_target_takes_the_printers_defaults_bed_and_build_plate() {
    let (_dir, library) = library(|at| {
        put(
            at,
            "machine",
            json!({"name": "common", "printable_area": ["0x0", "330x0", "330x320", "0x320"]}),
        );
        put(
            at,
            "machine",
            json!({"type": "machine", "name": "P 0.4 nozzle", "instantiation": "true",
                   "inherits": "common", "printer_model": "P",
                   "default_print_profile": "fine", "default_filament_profile": ["pla"]}),
        );
        put(
            at,
            "machine",
            json!({"type": "machine_model", "name": "P", "default_bed_type": "Cool Plate"}),
        );
        put(
            at,
            "process",
            json!({"name": "fine", "layer_height": "0.1"}),
        );
        put(
            at,
            "filament",
            json!({"name": "pla", "filament_type": ["PLA"]}),
        );
    });
    let target = library.target("P 0.4 nozzle").unwrap();
    assert_eq!(target.bed, [330.0, 320.0]);
    assert_eq!(target.bed_type, "Cool Plate");
    assert_eq!(target.process.name, "fine");
    assert_eq!(target.filament.name, "pla");
}

#[test]
fn a_printer_without_a_default_process_has_no_target() {
    let (_dir, library) = library(|at| printer(at, "P", "0.4"));
    assert!(matches!(
        library.target("P 0.4 nozzle"),
        Err(PresetError::Incomplete {
            key: "default_print_profile",
            ..
        })
    ));
}

#[test]
fn a_default_filament_that_is_not_installed_gives_way_to_the_models_pla() {
    let (_dir, library) = library(|at| {
        put(
            at,
            "machine",
            json!({"type": "machine", "name": "P 0.4 nozzle", "instantiation": "true",
                   "printer_model": "P", "printable_area": ["0x0", "100x100"],
                   "default_print_profile": "fine", "default_filament_profile": ["gone"]}),
        );
        put(
            at,
            "machine",
            json!({"type": "machine_model", "name": "P",
                   "default_materials": "ABS;PLA Support;lost PLA;Matte PLA;Silk PLA"}),
        );
        put(at, "process", json!({"name": "fine"}));
        for name in ["ABS", "PLA Support", "Matte PLA", "Silk PLA"] {
            put(at, "filament", json!({"name": name}));
        }
    });
    assert_eq!(
        library.target("P 0.4 nozzle").unwrap().filament.name,
        "Matte PLA"
    );
}

/// A printer whose named default filament is made for another one.
fn with_a_default_made_for_others(filaments: &[Value]) -> String {
    let (_dir, library) = library(|at| {
        put(
            at,
            "machine",
            json!({"type": "machine", "name": "P 0.4 nozzle", "instantiation": "true",
                   "printer_model": "P", "printable_area": ["0x0", "100x100"],
                   "default_print_profile": "fine", "default_filament_profile": ["PLA @Q"]}),
        );
        put(
            at,
            "machine",
            json!({"type": "machine_model", "name": "P",
                   "default_materials": "PLA @Q;PLA @P"}),
        );
        put(at, "process", json!({"name": "fine"}));
        put(
            at,
            "filament",
            json!({"name": "PLA @Q", "compatible_printers": ["Q 0.4 nozzle"]}),
        );
        for filament in filaments {
            put(at, "filament", filament.clone());
        }
    });
    library.target("P 0.4 nozzle").unwrap().filament.name
}

#[test]
fn a_default_filament_made_for_other_printers_gives_way_to_one_that_fits() {
    let listed = json!({"name": "PLA @P", "compatible_printers": ["P 0.4 nozzle"]});
    let unlisted = json!({"name": "Any PLA", "filament_type": ["PLA"],
                          "compatible_printers": ["P 0.4 nozzle"]});
    assert_eq!(
        with_a_default_made_for_others(&[listed, unlisted.clone()]),
        "PLA @P"
    );
    assert_eq!(with_a_default_made_for_others(&[unlisted]), "Any PLA");
}

#[test]
fn a_default_filament_made_for_other_printers_stays_where_no_pla_fits() {
    let abs = json!({"name": "ABS", "filament_type": ["ABS"],
                     "compatible_printers": ["P 0.4 nozzle"]});
    assert_eq!(with_a_default_made_for_others(&[abs]), "PLA @Q");
}

#[test]
fn installed_slicers_are_looked_for_under_the_given_roots() {
    let dir = tempfile::tempdir().unwrap();
    let (home, root) = (dir.path().join("home"), dir.path().join("root"));
    assert!(profile_dirs(&home, &root).is_empty());

    let flatpak = "app/com.bambulab.BambuStudio/current/active/files/share/BambuStudio/profiles";
    let user = home.join(".local/share/flatpak").join(flatpak);
    let system = root.join("var/lib/flatpak").join(flatpak);
    let native = root.join("usr/share/BambuStudio/profiles");
    for profiles in [&native, &system, &user] {
        std::fs::create_dir_all(profiles.join("BBL")).unwrap();
    }
    assert_eq!(profile_dirs(&home, &root), [user, system, native]);
}

#[test]
fn the_first_installed_presets_are_copied_where_the_app_can_read_them() {
    let dir = tempfile::tempdir().unwrap();
    let (absent, first, second) = (
        dir.path().join("absent"),
        dir.path().join("first"),
        dir.path().join("second"),
    );
    for (at, model) in [(&first, "One"), (&second, "Two")] {
        for kind in ["process", "filament"] {
            std::fs::create_dir_all(at.join("BBL").join(kind)).unwrap();
        }
        printer(at, model, "0.4");
    }
    let into = dir.path().join("copy");
    // what an earlier copy left behind
    printer(&into, "Old", "0.4");
    assert!(copy_profiles(&[absent.clone(), first, second], &into));
    assert_eq!(
        PresetLibrary::open(&into).unwrap().printers(),
        ["One 0.4 nozzle"]
    );
    assert!(!copy_profiles(&[absent], &into));
    // the earlier copy is still there, and nothing else
    assert_eq!(
        PresetLibrary::open(&into).unwrap().printers(),
        ["One 0.4 nozzle"]
    );
    let mut left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["copy", "first", "second"]);
}

#[test]
fn a_copy_that_fails_leaves_nothing_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    // presets with no filaments stop the copy half way
    let half = dir.path().join("half");
    printer(&half, "One", "0.4");
    let into = dir.path().join("copy");
    assert!(!copy_profiles(&[half], &into));
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(left, ["half"]);
}

#[test]
fn a_printer_of_two_nozzles_reaches_what_both_do() {
    let (_dir, library) = library(|at| {
        put(
            at,
            "machine",
            json!({"type": "machine", "name": "Two 0.4 nozzle", "instantiation": "true",
                   "printer_model": "Two", "printable_area": ["0x0", "350x0", "350x320", "0x320"],
                   "extruder_printable_area": ["0x0,325x0,325x320,0x320", "25x0,350x0,350x320,25x320"],
                   "nozzle_diameter": ["0.4", "0.4"],
                   "default_print_profile": "fine", "default_filament_profile": ["pla"]}),
        );
        put(at, "process", json!({"name": "fine"}));
        put(at, "filament", json!({"name": "pla"}));
    });
    let target = library.target("Two 0.4 nozzle").unwrap();
    assert_eq!(target.bed, [350.0, 320.0]);
    assert_eq!(target.reach, [[25.0, 0.0], [325.0, 320.0]]);
}

/// Presets of vendors under one folder, each vendor with its index.
fn vendors(presets: &[(&str, &str, Value)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (vendor, kind, preset) in presets {
        let folder = dir.path().join(vendor).join(kind);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(dir.path().join(format!("{vendor}.json")), "{}").unwrap();
        let name = preset["name"].as_str().unwrap();
        std::fs::write(folder.join(format!("{name}.json")), preset.to_string()).unwrap();
    }
    dir
}

fn load(dir: &Path, only: Option<&[String]>, user: Option<&Path>) -> PresetLibrary {
    PresetLibrary::load(Slicer::OrcaSlicer, &[VendorDir { dir, only }], user)
}

fn machine(name: &str) -> Value {
    json!({"type": "machine", "instantiation": "true", "name": name,
           "printable_area": ["0x0", "100x0", "100x100", "0x100"],
           "default_print_profile": "Fine", "default_filament_profile": ["PLA"]})
}

#[test]
fn a_printers_own_vendor_is_looked_in_before_another_of_the_same_names() {
    let mut presets = Vec::new();
    for (vendor, layer) in [("Acme", "0.1"), ("Zed", "0.3")] {
        presets.extend([
            (vendor, "machine", machine(&format!("{vendor} printer"))),
            (
                vendor,
                "process",
                json!({"name": "Fine", "instantiation": "true", "layer_height": layer}),
            ),
            (vendor, "filament", json!({"name": "PLA"})),
        ]);
    }
    let dir = vendors(&presets);
    let library = load(dir.path(), None, None);
    for (printer, layer) in [("Acme printer", "0.1"), ("Zed printer", "0.3")] {
        let target = library.target(printer).unwrap();
        assert_eq!(target.process.settings["layer_height"], layer, "{printer}");
    }
}

#[test]
fn a_preset_is_found_by_the_name_it_had() {
    let dir = vendors(&[
        ("Acme", "machine", machine("Acme printer")),
        (
            "Acme",
            "process",
            json!({"name": "Finer", "renamed_from": "Old;Fine", "instantiation": "true"}),
        ),
        ("Acme", "filament", json!({"name": "PLA"})),
    ]);
    let target = load(dir.path(), None, None).target("Acme printer").unwrap();
    assert_eq!(target.process.name, "Fine");
    assert_eq!(target.process.settings.get("renamed_from"), None);
}

#[test]
fn a_nil_in_a_users_list_is_the_parents_value() {
    let dir = vendors(&[(
        "Acme",
        "filament",
        json!({"name": "PLA", "fan": ["1", "2"]}),
    )]);
    let user = tempfile::tempdir().unwrap();
    std::fs::create_dir(user.path().join("filament")).unwrap();
    std::fs::write(
        user.path().join("filament/mine.json"),
        json!({"name": "Mine", "inherits": "PLA", "fan": ["nil", "5"]}).to_string(),
    )
    .unwrap();
    let library = load(dir.path(), None, Some(user.path()));
    assert_eq!(
        library.filament("Mine").unwrap().settings["fan"],
        json!(["1", "5"])
    );
}

#[test]
fn the_filament_library_is_read_whichever_vendors_are_wanted() {
    let dir = vendors(&[
        ("Acme", "machine", machine("Acme printer")),
        ("OrcaFilamentLibrary", "filament", json!({"name": "Shared"})),
        ("Other", "filament", json!({"name": "Theirs"})),
    ]);
    let wanted = ["Acme".to_string()];
    let library = load(dir.path(), Some(&wanted), None);
    assert!(library.filament("Shared").is_ok());
    assert!(library.filament("Theirs").is_err());
}

#[test]
fn a_vendor_that_cannot_be_read_is_told_from_one_that_is_not_there() {
    let dir = vendors(&[("Acme", "machine", machine("Acme printer"))]);
    let missing = |library: &PresetLibrary| library.target("Gone printer").unwrap_err();
    let library = load(dir.path(), None, None);
    assert_eq!(library.unreadable().count(), 0);
    assert!(matches!(missing(&library), PresetError::Missing { .. }));

    // a packed file of a format from the future, with no JSON beside it, and
    // one beside JSON that reads
    for vendor in ["Later", "Acme"] {
        std::fs::write(dir.path().join(format!("{vendor}.opc")), "ORCZ new").unwrap();
    }
    std::fs::write(dir.path().join("Cut.json"), "{").unwrap();
    let library = load(dir.path(), None, None);
    assert_eq!(library.unreadable().collect::<Vec<_>>(), ["Cut", "Later"]);
    match missing(&library) {
        PresetError::Unreadable { vendors } => assert_eq!(vendors, ["Cut", "Later"]),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_filament_type_asked_for_finds_the_preset_that_fits_the_printer() {
    let (_dir, library) = library(|at| {
        put(
            at,
            "machine",
            json!({"type": "machine", "name": "P 0.4 nozzle", "instantiation": "true",
                   "printer_model": "P", "printable_area": ["0x0", "100x100"],
                   "default_print_profile": "fine", "default_filament_profile": ["Basic PLA"]}),
        );
        put(
            at,
            "machine",
            json!({"type": "machine_model", "name": "P", "default_materials": "Basic PLA;Zed PETG"}),
        );
        put(at, "process", json!({"name": "fine"}));
        for (name, kind, printer) in [
            ("Basic PLA", "PLA", "P 0.4 nozzle"),
            ("Another PETG", "PETG", "P 0.4 nozzle"),
            ("Generic PETG", "PETG", "P 0.4 nozzle"),
            ("Zed PETG", "PETG", "P 0.4 nozzle"),
            ("Another TPU", "TPU", "P 0.4 nozzle"),
            ("Generic TPU", "TPU", "P 0.4 nozzle"),
            ("Generic ABS", "ABS", "Q 0.4 nozzle"),
        ] {
            put(
                at,
                "filament",
                json!({"name": name, "filament_type": [kind], "compatible_printers": [printer]}),
            );
        }
    });
    let target = |default: Option<&str>, colors: &[&str]| {
        let materials = Materials {
            default: default.map(String::from),
            colors: (0u8..)
                .zip(colors)
                .map(|(at, kind)| ([at; 3], kind.to_string()))
                .collect(),
        };
        let target = library.target_in("P 0.4 nozzle", &materials).unwrap();
        let of = |at| target.filaments.get(&[at; 3]).map(|one| one.name.clone());
        (target.filament.name.clone(), of(0), of(1), target.missing)
    };
    let some = |name: &str| Some(name.to_string());
    assert_eq!(target(None, &[]), ("Basic PLA".into(), None, None, vec![]));
    assert_eq!(
        target(Some("petg"), &["TPU", "PLA"]),
        (
            "Zed PETG".into(),
            some("Generic TPU"),
            some("Basic PLA"),
            vec![]
        )
    );
    assert_eq!(
        target(Some("TPU"), &["ABS"]),
        (
            "Generic TPU".into(),
            some("Basic PLA"),
            None,
            vec!["ABS".into()]
        ),
        "the printer's own filament stands in"
    );
}
