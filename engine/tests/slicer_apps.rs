//! Installed slicers read from desktop files in throwaway data directories.

use engine::slicer_apps::{SlicerApp, data_dirs, discover, launch_command, stored};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn data_dir(entries: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cad apps {}", uuid::Uuid::new_v4()));
    for (name, body) in entries {
        let path = dir.join("applications").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    dir
}

fn entry(name: &str, mime: &str, extra: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nName[de]=Anders\nMimeType={mime}\n{extra}\n[Desktop Action new]\nName=Not this one\n"
    )
}

fn app(id: &str, name: &str) -> SlicerApp {
    SlicerApp {
        id: id.into(),
        name: name.into(),
    }
}

#[test]
fn applications_that_open_3mf_are_listed_by_name() {
    let orca = entry("Orca", "model/stl;model/3mf;", "");
    let bambu = entry("Bambu", "application/vnd.ms-3mfdocument;", "");
    let text = entry("Editor", "text/plain;", "");
    let hidden = entry("Gone", "model/3mf;", "Hidden=true");
    let quiet = entry("Handler", "model/3mf;", "NoDisplay=true");
    let dir = data_dir(&[
        ("orca.desktop", &orca),
        ("com.bambulab.Studio.desktop", &bambu),
        ("editor.desktop", &text),
        ("hidden.desktop", &hidden),
        ("handler.desktop", &quiet),
        ("vendor/nested.desktop", &entry("Zed", "model/3mf;", "")),
        ("notes.txt", &orca),
    ]);
    assert_eq!(
        discover(&[dir, PathBuf::from("/nonexistent")]),
        [
            app("com.bambulab.Studio.desktop", "Bambu"),
            app("orca.desktop", "Orca"),
            app("vendor-nested.desktop", "Zed"),
        ]
    );
}

#[test]
fn an_earlier_directory_overrides_a_later_one() {
    let user = data_dir(&[
        ("orca.desktop", &entry("My Orca", "model/3mf;", "")),
        (
            "bambu.desktop",
            &entry("Bambu", "model/3mf;", "Hidden=true"),
        ),
    ]);
    let system = data_dir(&[
        ("orca.desktop", &entry("Orca", "model/3mf;", "")),
        ("bambu.desktop", &entry("Bambu", "model/3mf;", "")),
    ]);
    assert_eq!(discover(&[user, system]), [app("orca.desktop", "My Orca")]);
}

#[cfg(unix)]
#[test]
fn flatpak_exports_are_symlinks() {
    let real = data_dir(&[("real.desktop", &entry("Linked", "model/3mf;", ""))]);
    let exports = data_dir(&[]);
    std::fs::create_dir_all(exports.join("applications")).unwrap();
    std::os::unix::fs::symlink(
        real.join("applications/real.desktop"),
        exports.join("applications/linked.desktop"),
    )
    .unwrap();
    assert_eq!(discover(&[exports]), [app("linked.desktop", "Linked")]);
}

#[test]
fn user_and_system_data_directories_include_flatpak_exports() {
    let env = HashMap::from([
        ("HOME".to_string(), "/home/u".to_string()),
        (
            "XDG_DATA_DIRS".to_string(),
            "/opt/share:/usr/share".to_string(),
        ),
    ]);
    let dirs = data_dirs(&env);
    let expected = [
        "/home/u/.local/share",
        "/home/u/.local/share/flatpak/exports/share",
        "/opt/share",
        "/usr/share",
        "/var/lib/flatpak/exports/share",
    ];
    assert_eq!(dirs, expected.map(PathBuf::from));
    // without XDG_DATA_DIRS the specification's default applies
    let bare = data_dirs(&HashMap::from([("HOME".to_string(), "/h".to_string())]));
    assert!(bare.contains(&PathBuf::from("/usr/local/share")));
    assert!(bare.contains(&PathBuf::from("/usr/share")));
}

#[test]
fn a_stored_slicer_that_is_gone_means_the_system_default() {
    let apps = [app("orca.desktop", "Orca")];
    assert_eq!(stored(Some("orca.desktop"), &apps), Some(&apps[0]));
    assert_eq!(stored(Some("gone.desktop"), &apps), None);
    assert_eq!(stored(None, &apps), None);
}

#[test]
fn launching_names_the_desktop_id_and_the_file() {
    let command = launch_command("orca.desktop", Path::new("/p/a b.3mf")).into_std();
    assert_eq!(command.get_program(), "gtk-launch");
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        ["orca.desktop", "/p/a b.3mf"]
    );
}
