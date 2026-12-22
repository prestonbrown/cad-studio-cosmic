//! The binary answers `--help` and `--version`, and refuses unknown options,
//! without opening a window.

use std::process::Command;

#[test]
fn version_flags_print_name_and_version_and_exit_zero() {
    for flag in ["--version", "-V"] {
        let out = Command::new(env!("CARGO_BIN_EXE_cad-studio"))
            .arg(flag)
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .output()
            .expect("the cad-studio binary runs");
        assert!(out.status.success(), "{flag}: exit status {:?}", out.status);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            format!("cad-studio {}", env!("CARGO_PKG_VERSION"))
        );
    }
}

/// Runs the binary with no display and an empty home, so an argument that
/// falls through to the app cannot open anything.
fn run(args: &[&str]) -> std::process::Output {
    let home = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_cad-studio"))
        .args(args)
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .output()
        .expect("the cad-studio binary runs")
}

#[test]
fn help_flags_list_the_options_and_exit_zero() {
    for flag in ["--help", "-h"] {
        let out = run(&[flag]);
        assert!(out.status.success(), "{flag}: exit status {:?}", out.status);
        let text = String::from_utf8_lossy(&out.stdout);
        for wanted in ["Usage: cad-studio", "-h, --help", "-V, --version"] {
            assert!(text.contains(wanted), "{flag}: no `{wanted}` in {text}");
        }
    }
}

#[test]
fn an_unknown_option_is_named_on_stderr_and_exits_two() {
    for args in [&["--verbose"][..], &["-x"], &["some/folder", "--nope"]] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let unknown = args.last().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("cad-studio: unknown option '{unknown}'\nTry 'cad-studio --help'.\n")
        );
        assert!(out.stdout.is_empty());
    }
}
