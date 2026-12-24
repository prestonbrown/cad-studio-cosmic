//! A written project sliced by the Bambu Studio installed here. Ignored by
//! default, since it needs the slicer and takes minutes:
//! `cargo test -p engine --test slicing_slicer -- --ignored`.

use engine::parsing::Part;
use engine::parsing::slicer::Plate;
use engine::slicing::presets::{PresetLibrary, profile_dirs};
use engine::slicing::write::write_project;
use std::path::Path;
use std::process::Command;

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

#[test]
#[ignore = "needs an installed Bambu Studio"]
fn the_installed_slicer_slices_every_plate() {
    let home = std::env::var_os("HOME").expect("HOME");
    let profiles = profile_dirs(Path::new(&home), Path::new("/"));
    let profiles = profiles.first().expect("Bambu Studio is not installed");
    let library = PresetLibrary::open(profiles).unwrap();
    let printer = library.find_printer("H3C").expect("an H3C preset");
    let target = library.target(printer).unwrap();
    let plates: Vec<Plate> = [0.0, 40.0]
        .map(|x| Plate {
            name: format!("cube at {x}"),
            parts: vec![cube(x)],
        })
        .to_vec();

    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project.3mf");
    std::fs::write(&project, write_project(&plates, &target).unwrap()).unwrap();
    let native = !profiles.to_string_lossy().contains("flatpak");
    let output = slicer(work.path(), native)
        .arg("--datadir")
        .arg(work.path().join("data"))
        .args(["--slice", "0", "--outputdir"])
        .arg(work.path())
        .arg(&project)
        .output()
        .expect("the slicer runs");
    assert!(
        output.status.success(),
        "{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout)
    );
    for plate in ["plate_1.gcode", "plate_2.gcode"] {
        assert!(work.path().join(plate).is_file(), "no {plate}");
    }
}
