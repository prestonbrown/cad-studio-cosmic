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

/// A folder of stubs named after the real agents, each exiting 1 with
/// "real agent called from a test". Created once, shared by all tests.
pub fn stub_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("cad-studio-agent-stubs");
    for name in REAL_AGENTS {
        let path = dir.join(name);
        if path.exists() {
            continue;
        }
        let _ = std::fs::create_dir_all(&dir);
        let tmp = dir.join(format!(".{name}.{}", std::process::id()));
        let script = "#!/bin/sh\necho \"real agent called from a test\" >&2\nexit 1\n";
        if std::fs::write(&tmp, script).is_ok() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    dir
}

/// Where the app's folders live while the guard is active.
pub fn sandbox_dir() -> PathBuf {
    std::env::temp_dir()
        .join("cad-studio-test-home")
        .join("cad-studio")
}
