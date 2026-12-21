//! Keeps tests away from real agents and the developer's own files.
//!
//! The guard is active in unit tests, in every integration test binary (they
//! live in a `deps` folder) and whenever `CAD_STUDIO_TEST_GUARD` is set. While
//! it is active:
//! - an agent launch must run one of the repo's fake agents under
//!   `fixtures/fake-agent/` ([`check_agent_launch`]);
//! - no process named after a real agent is spawned at all
//!   ([`check_program`], enforced in [`crate::processes`]);
//! - `claude`, `codex`, `gemini` and `npx` found by name resolve to stubs that
//!   exit 1 ([`stub_dir`]);
//! - the app's config and data folders move under the temp folder
//!   ([`crate::storage`]), so the developer's settings are never read.

use std::path::{Path, PathBuf};

/// Environment marker that turns the guard on outside test binaries.
pub const MARKER: &str = "CAD_STUDIO_TEST_GUARD";

/// Programs that are real agents or launch one.
pub const REAL_AGENTS: &[&str] = &[
    "claude", "codex", "gemini", "npx", "opencode", "aider", "goose", "qwen",
];

/// Whether this process is a test.
pub fn active() -> bool {
    if cfg!(test) || std::env::var_os(MARKER).is_some() {
        return true;
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.parent()
                .and_then(Path::file_name)
                .map(|dir| dir == "deps")
        })
        .unwrap_or(false)
}

/// Refuse a program named after a real agent while the guard is active.
pub fn check_program(program: &str) -> Result<(), String> {
    if !active() {
        return Ok(());
    }
    let name = Path::new(program)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if REAL_AGENTS.contains(&name.as_str()) {
        return Err(format!(
            "real agent called from a test: refusing to run \"{program}\""
        ));
    }
    Ok(())
}

/// Refuse an agent launch that is not one of the repo's fake agents: a
/// script under `fixtures/fake-agent/` or a copy of one (`fake_*.py`). The
/// fake is the program itself or the script an interpreter runs, so it must
/// be among the first three words.
pub fn check_agent_launch(argv: &[String]) -> Result<(), String> {
    if !active() {
        return Ok(());
    }
    if let Some(program) = argv.first() {
        check_program(program)?;
    }
    let fake = argv.iter().take(3).any(|word| {
        word.contains("fixtures/fake-agent/")
            || Path::new(word).file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                name.starts_with("fake_") && name.ends_with(".py")
            })
    });
    if fake {
        Ok(())
    } else {
        Err(format!(
            "real agent called from a test: \"{}\" is not a fake agent under fixtures/fake-agent",
            argv.first().map_or("", String::as_str)
        ))
    }
}

/// This process's private folder under the temp dir. Folders left by
/// processes that no longer run are removed the first time it is made.
fn process_dir() -> &'static Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let temp = std::env::temp_dir();
        if let Ok(entries) = std::fs::read_dir(&temp) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(pid) = name.strip_prefix("cad-studio-test-") else {
                    continue;
                };
                if let Ok(pid) = pid.parse::<u32>()
                    && !Path::new(&format!("/proc/{pid}")).exists()
                {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        let dir = temp.join(format!("cad-studio-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        dir
    })
}

/// A folder of stubs named after the real agents, each exiting 1 with
/// "real agent called from a test". Private to this process.
pub fn stub_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = process_dir().join("stubs");
        let _ = std::fs::create_dir_all(&dir);
        for name in REAL_AGENTS {
            let path = dir.join(name);
            let script = "#!/bin/sh\necho \"real agent called from a test\" >&2\nexit 1\n";
            if std::fs::write(&path, script).is_ok() {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
            }
        }
        dir
    })
    .clone()
}

/// The app's config, data and cache folders while the guard is active:
/// `<home>/cad-studio`, where `<home>` is also what tests see as HOME.
pub fn sandbox_dir() -> PathBuf {
    sandbox_home().join("cad-studio")
}

/// The HOME tests and the processes they spawn see.
pub fn sandbox_home() -> PathBuf {
    let home = process_dir().join("home");
    let _ = std::fs::create_dir_all(&home);
    home
}

/// The user's home for discovery: the real one, or the sandbox's while the
/// guard is active. A HOME a test points into the temp folder is kept.
pub fn home() -> String {
    let set = std::env::var("HOME").unwrap_or_default();
    if active() && !Path::new(&set).starts_with(std::env::temp_dir()) {
        sandbox_home().to_string_lossy().into_owned()
    } else {
        set
    }
}
