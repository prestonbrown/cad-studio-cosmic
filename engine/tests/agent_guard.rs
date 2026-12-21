//! Tests can never reach a real agent or the developer's own settings.

use std::path::Path;

use engine::agent::claude::TurnRequest;
use engine::agent::guard;
use engine::agent::session::{EngineEvent, Session, TurnOutcome};
use engine::settings::Settings;

mod common;
use common::*;

/// A script named `name` that records that it ran.
fn marker_script(dir: &Path, name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let marker = dir.join("ran");
    let script = dir.join(name);
    std::fs::write(
        &script,
        format!("#!/bin/sh\ntouch {}\nexit 0\n", marker.display()),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    (script, marker)
}

async fn one_turn(settings: Settings, root: &Path) -> Vec<EngineEvent> {
    let mut session = Session::new(settings);
    let mut handle = session.send(
        root,
        &TurnRequest {
            prompt: "hello".into(),
            references: Vec::new(),
            images: Vec::new(),
        },
    );
    collect_until_finished(&mut handle).await
}

fn refused(events: &[EngineEvent]) -> bool {
    matches!(
        events.last(),
        Some(EngineEvent::TurnFinished(TurnOutcome::StartFailed { error }))
            if error.contains("real agent called from a test")
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn launching_the_claude_engine_on_a_real_looking_agent_fails_before_it_runs() {
    let dir = tempfile::tempdir().unwrap();
    let (script, marker) = marker_script(dir.path(), "claude");
    // SAFETY: the only test in this binary that touches this variable.
    unsafe { std::env::set_var("CAD_TEST_CLAUDE", &script) };
    let events = one_turn(Settings::default(), dir.path()).await;
    assert!(refused(&events), "{events:?}");
    assert!(!marker.exists(), "the agent must never have started");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_acp_command_that_is_not_a_fake_agent_fails_before_it_runs() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["gemini", "my-own-agent"] {
        let (script, marker) = marker_script(dir.path(), name);
        let settings = Settings {
            agent_engine: "acp".into(),
            acp_agent: "custom".into(),
            acp_command: Some(format!("{} --acp", script.display())),
            ..Settings::default()
        };
        let events = one_turn(settings, dir.path()).await;
        assert!(refused(&events), "{name}: {events:?}");
        assert!(!marker.exists(), "{name} must never have started");
    }
}

#[test]
fn real_agent_names_and_non_fake_launches_are_refused() {
    for program in ["claude", "/usr/bin/codex", "gemini", "npx"] {
        assert!(guard::check_program(program).is_err(), "{program}");
    }
    assert!(guard::check_program("python3").is_ok());
    assert!(guard::check_agent_launch(&["python3".into(), "/x/other.py".into()]).is_err());
    assert!(
        guard::check_agent_launch(&[
            "python3".into(),
            "/r/fixtures/fake-agent/fake_acp.py".into(),
            "text".into()
        ])
        .is_ok()
    );
}

#[test]
fn spawning_a_process_named_after_a_real_agent_is_refused() {
    let result = engine::processes::spawn_streaming(
        &["claude".to_string(), "--version".to_string()],
        Path::new("/"),
        &[],
    );
    let error = result.err().expect("refused");
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("real agent called from a test"));
}

#[test]
fn the_stubs_exit_1_and_say_so() {
    let stubs = guard::stub_dir();
    for name in guard::REAL_AGENTS {
        let out = std::process::Command::new(stubs.join(name))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{name}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr).trim(),
            "real agent called from a test",
            "{name}"
        );
    }
}

#[test]
fn the_apps_own_folders_are_not_the_developers() {
    let config = engine::storage::config_dir();
    assert!(config.starts_with(std::env::temp_dir()), "{config:?}");
    assert!(engine::storage::data_dir().starts_with(std::env::temp_dir()));
    assert!(engine::storage::cache_dir().starts_with(std::env::temp_dir()));
}

#[test]
fn locating_a_real_agent_stops_at_the_stub_and_never_reaches_a_real_one() {
    // a "real" claude further down the PATH that records that it ran
    let dir = tempfile::tempdir().unwrap();
    let (_script, marker) = marker_script(dir.path(), "claude");
    // SAFETY: the only test in this binary that touches PATH.
    let old = std::env::var("PATH").unwrap_or_default();
    unsafe { std::env::set_var("PATH", format!("{}:{old}", dir.path().display())) };
    let found = engine::agent::locator::find_agent(engine::agent::locator::AgentKind::Claude, None);
    unsafe { std::env::set_var("PATH", old) };
    assert!(found.is_none(), "{found:?}");
    assert!(!marker.exists(), "the real candidate must never be probed");
}

#[test]
fn discovery_looks_in_a_sandbox_home_not_the_developers() {
    let env = engine::agent::locator::shell_env();
    let home = std::path::PathBuf::from(env.get("HOME").expect("HOME"));
    assert!(home.starts_with(std::env::temp_dir()), "{home:?}");
    assert_eq!(home, guard::sandbox_home());
}

#[test]
fn the_guard_folders_belong_to_this_process() {
    let stubs = guard::stub_dir();
    let pid = std::process::id().to_string();
    assert!(
        stubs
            .to_string_lossy()
            .contains(&format!("cad-studio-test-{pid}")),
        "{stubs:?}"
    );
    assert!(guard::sandbox_home().starts_with(stubs.parent().unwrap()));
}
