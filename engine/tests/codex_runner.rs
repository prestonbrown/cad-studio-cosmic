//! Codex-runner integration tests: one fake-agent turn per
//! test, driven end to end through `Session::run_turn` — engine dispatch,
//! the codex argv, per-line translation onto the SAME StreamEvent pipeline
//! claude uses, metadata persistence, and the mid-conversation engine flip
//! (the engine is re-read per turn; the stored session id is
//! engine-blind). The fake codex is fixtures/fake-agent/fake_codex.py
//! (reached through the `CAD_TEST_CLAUDE` seam, never the locator, so no
//! `--version` probe runs against it); scenarios are recorded codex-JSON
//! lines.

use std::path::{Path, PathBuf};

use engine::agent::claude::TurnRequest;
use engine::agent::session::{EngineEvent, Session, TurnOutcome};
use engine::agent::tool_summary::{ToolAction, ToolTitle};
use engine::printers::{Printer, PrinterSource};
use engine::project::printer::choose;
use engine::project::store::load_metadata;
use engine::settings::Settings;

mod common;
use common::*;

/// The fake reads its env at spawn time and `Session::run_turn` snapshots
/// the login environment per turn, so every [set env → run_turn → turn
/// finished] window must be exclusive across the parallel test threads.
static ENV_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

const PONG_SID: &str = "5e551000-0000-4000-8000-000000000003";

/// A temp project with the real on-disk layout: empty output/, no model.py.
fn mk_project() -> PathBuf {
    let root = std::env::temp_dir().join(format!("cad-codex-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(root.join("output")).unwrap();
    root
}

fn codex_request() -> TurnRequest {
    TurnRequest {
        prompt: "please respond".into(),
        references: Vec::new(),
        images: Vec::new(),
    }
}

/// Point the CAD_* env at one fake invocation (fake_codex.py unless
/// overridden), then run a whole turn to its TurnFinished, returning every
/// EngineEvent in order. `settings_file` attaches the per-turn re-read seam
/// (None = the session's startup snapshot decides the engine).
#[allow(clippy::too_many_arguments)]
async fn run_turn(
    root: &Path,
    scenario: &Path,
    settings: &Settings,
    settings_file: Option<&Path>,
    argv_out: Option<&Path>,
    fake: Option<&Path>,
    request: &TurnRequest,
) -> Vec<EngineEvent> {
    let guard = ENV_LOCK.lock().await;
    // SAFETY: all setters and readers of the CAD_* variables hold ENV_LOCK.
    unsafe {
        std::env::set_var(
            "CAD_TEST_CLAUDE",
            fake.unwrap_or(&fixture_fake("fake_codex.py")),
        );
        std::env::set_var("CAD_FAKE_SCENARIO", scenario);
        std::env::set_var("CAD_STUDIO_RUNNING_PROCESSES", root.join("registry"));
        match argv_out {
            Some(path) => std::env::set_var("CAD_FAKE_ARGV_OUT", path),
            None => std::env::remove_var("CAD_FAKE_ARGV_OUT"),
        }
        std::env::remove_var("CAD_FAKE_STDERR");
    }
    let mut session = Session::new(settings.clone()).with_system_template(system_template());
    if let Some(file) = settings_file {
        session = session.with_settings_file(file.to_path_buf());
    }
    let mut handle = session.run_turn(root, request);
    let events = collect_until_finished(&mut handle).await;
    drop(guard);
    events
}

fn started_sid(event: &EngineEvent) -> Option<&str> {
    match event {
        EngineEvent::Started { session_id } => session_id.as_deref(),
        _ => None,
    }
}

fn finished<'a>(events: &'a [EngineEvent]) -> &'a TurnOutcome {
    match events.last() {
        Some(EngineEvent::TurnFinished(outcome)) => outcome,
        other => panic!("last event is TurnFinished, got {other:?}"),
    }
}

fn tool<'a>(events: &'a [EngineEvent], id: &str) -> &'a EngineEvent {
    events
        .iter()
        .find(|event| matches!(event, EngineEvent::ToolStarted { id: got, .. } if got == id))
        .unwrap_or_else(|| panic!("no ToolStarted for {id}: {events:?}"))
}

/// The argv of dump line `n` (0-based) of an argv dump file.
fn argv_of(dump: &Path, n: usize) -> Vec<String> {
    let lines: Vec<String> = std::fs::read_to_string(dump)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect();
    let invocation: serde_json::Value = serde_json::from_str(
        lines
            .get(n)
            .unwrap_or_else(|| panic!("dump line {n}: {lines:?}")),
    )
    .unwrap();
    invocation["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

/// `argv` contains `flag` followed immediately by `value`.
fn has_pair(argv: &[String], flag: &str, value: &str) -> bool {
    argv.windows(2)
        .any(|pair| pair[0] == flag && pair[1] == value)
}

fn codex_settings() -> Settings {
    Settings {
        agent_engine: "codex".into(),
        ..Default::default()
    }
}

// ─── the full codex turn ─────────────────────────────────────────────────────

/// One scripted codex turn: thread started → thinking pair → Bash tool row
/// (command unwrapped) → file_change Write pair → agent message →
/// completed. Every row the claude pipeline produces has its codex twin.
#[tokio::test(flavor = "multi_thread")]
async fn codex_turn_translates_full_sequence() {
    let root = mk_project();
    let events = run_turn(
        &root,
        &fixture_fake("scenarios/codex-turn.jsonl"),
        &codex_settings(),
        None,
        None,
        None,
        &codex_request(),
    )
    .await;

    // thread.started is the Started event; the thread id persists as the
    // engine-blind session id
    assert_eq!(started_sid(&events[0]), Some("th_codex_1"), "{events:?}");
    assert_eq!(
        load_metadata(&root).unwrap().session_id.as_deref(),
        Some("th_codex_1")
    );

    // reasoning opens and closes a thinking pair
    let thinking = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                EngineEvent::ThinkingStarted | EngineEvent::ThinkingFinished
            )
        })
        .count();
    assert_eq!(thinking, 2, "one start/stop pair: {events:?}");

    // the command_execution row: Bash, title from the unwrapped command
    match tool(&events, "cmd_1") {
        EngineEvent::ToolStarted { name, title, .. } => {
            assert_eq!(name, "Bash");
            assert_eq!(
                title,
                &ToolTitle::from(ToolAction::BuildModel),
                "unwrapped `python model.py`"
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        events.iter().find(|e| matches!(e, EngineEvent::ToolFinished { id, .. } if id == "cmd_1")),
        Some(EngineEvent::ToolFinished { output, is_error, .. })
            if output == "built" && !is_error
    ));

    // the file_change synthesized pair: a Write row for model.py, closed
    // immediately, not failed
    match tool(&events, "fc_1-0") {
        EngineEvent::ToolStarted { name, .. } => assert_eq!(name, "Write"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        events
            .iter()
            .find(|e| matches!(e, EngineEvent::ToolFinished { id, .. } if id == "fc_1-0")),
        Some(EngineEvent::ToolFinished {
            is_error: false,
            ..
        })
    ));

    // the agent message confirms as assistant text and becomes the
    // outcome's text (the hasText rule)
    assert!(events.contains(&EngineEvent::TextConfirmed {
        text: "I created model.py.".into()
    }));
    assert_eq!(
        finished(&events),
        &TurnOutcome::Success {
            session_id: Some("th_codex_1".into()),
            text: "I created model.py.".into(),
        }
    );

    // the tee log carries every raw codex line (8 in the scenario)
    let logs_dir = root.join(".cadstudio/logs");
    let log: Vec<String> = std::fs::read_dir(&logs_dir)
        .expect("logs dir")
        .flatten()
        .flat_map(|entry| std::fs::read_to_string(entry.path()))
        .collect();
    assert_eq!(log.len(), 1, "one log per turn");
    assert_eq!(log[0].lines().count(), 8, "{}", log[0]);
}

/// The codex argv through a real spawn (CodexRunner.swift:19-40): the exec
/// block with `-C <root>`, both `-c` overrides with the developer
/// instructions TOML-escaped, the isolation flag, `resume` while a session
/// id is stored, `-i` per IMAGE attachment only, and the prompt last.
#[tokio::test(flavor = "multi_thread")]
async fn codex_argv_carries_upstream_flags() {
    let root = mk_project();
    // a stored session id makes this a resume turn
    let mut metadata = engine::project::store::ProjectMetadata::new("test");
    metadata.session_id = Some("th_prev".into());
    engine::project::store::save_metadata(&root, &metadata).unwrap();

    let dump = root.join("argv-dump.jsonl");
    let request = TurnRequest {
        prompt: "please respond".into(),
        references: Vec::new(),
        images: vec![
            PathBuf::from("/references/1-shot.png"),
            PathBuf::from("/references/2-notes.txt"),
        ],
    };
    let events = run_turn(
        &root,
        &fixture_fake("scenarios/codex-turn.jsonl"),
        &codex_settings(),
        None,
        Some(&dump),
        None,
        &request,
    )
    .await;
    assert!(
        matches!(finished(&events), TurnOutcome::Success { .. }),
        "{events:?}"
    );

    let argv = argv_of(&dump, 0);
    assert_eq!(argv[0], "exec");
    assert!(argv.iter().any(|a| a == "--json"));
    assert!(argv.iter().any(|a| a == "--skip-git-repo-check"));
    assert!(has_pair(&argv, "--sandbox", "workspace-write"));
    // -C names the project root as the session resolved it (the raw path;
    // the fake's own cwd would be the symlink-resolved twin)
    let c_at = argv
        .iter()
        .position(|a| a == "-C")
        .expect("-C flag in argv");
    assert_eq!(Path::new(&argv[c_at + 1]), root, "{argv:?}");
    assert!(
        argv.iter().any(|a| a == "approval_policy=\"never\""),
        "the approval override carries its quotes: {argv:?}"
    );
    let dev_at = argv
        .iter()
        .position(|a| a.starts_with("developer_instructions="))
        .expect("developer_instructions override");
    let value = &argv[dev_at]["developer_instructions=".len()..];
    assert!(
        value.starts_with('"') && value.ends_with('"'),
        "TOML basic string: {value:?}"
    );
    assert!(
        !value.contains('\n') && value.contains("\\n"),
        "the multi-line system prompt rides escaped: {value:?}"
    );
    assert!(
        argv.iter().any(|a| a == "--ignore-user-config"),
        "default isolation"
    );
    assert!(has_pair(&argv, "resume", "th_prev"), "{argv:?}");
    // only the image rides -i; the txt attachment does not
    assert!(has_pair(&argv, "-i", "/references/1-shot.png"));
    assert!(
        !argv.windows(2).any(|w| w[1].contains("notes.txt")),
        "{argv:?}"
    );
    // the prompt (the user's text, then the environment note) is the LAST
    // argument
    let last = argv.last().map(String::as_str).unwrap_or_default();
    assert!(
        last.starts_with("please respond\n\nEnvironment (checked by CAD Studio"),
        "{last:?}"
    );
    // and none of claude's flags leak into a codex turn
    for claude_only in [
        "-p",
        "--append-system-prompt",
        "--permission-mode",
        "--allowedTools",
        "--fork-session",
    ] {
        assert!(!argv.contains(&claude_only.to_string()), "{argv:?}");
    }
}

/// Flipping the engine setting between
/// turns switches the runner mid-conversation — turn 2 spawns the CODEX
/// argv while resuming the session id turn 1's CLAUDE run stored (the sid
/// is engine-blind), and the codex lines translate through the codex
/// translator, not the claude one.
#[tokio::test(flavor = "multi_thread")]
async fn engine_flip_mid_conversation_resumes_engine_blind() {
    let root = mk_project();
    let settings_file = root.join("settings.json");
    Settings::default().save(&settings_file).unwrap();
    let dump = root.join("argv-dump.jsonl");

    // turn 1: claude (pong) — the session re-reads the settings file per
    // turn, so the file's engine decides
    let first = run_turn(
        &root,
        &fixture_fake("scenarios/pong.jsonl"),
        &Settings::default(),
        Some(&settings_file),
        Some(&dump),
        Some(&fixture_fake("fake_claude.py")),
        &codex_request(),
    )
    .await;
    assert_eq!(started_sid(&first[0]), Some(PONG_SID), "{first:?}");
    assert!(matches!(finished(&first), TurnOutcome::Success { .. }));

    // flip the setting on disk mid-conversation: run_turn builds a
    // fresh Session per turn (what persists is root/metadata + the
    // settings file), so the flip e2e proves the RE-READ is decisive
    let mut codex_settings = Settings::default();
    codex_settings.agent_engine = "codex".into();
    codex_settings.save(&settings_file).unwrap();

    // turn 2: codex, resuming the stored (claude-written) session id
    let second = run_turn(
        &root,
        &fixture_fake("scenarios/codex-turn.jsonl"),
        &Settings::default(),
        Some(&settings_file),
        Some(&dump),
        None,
        &codex_request(),
    )
    .await;
    assert_eq!(
        started_sid(&second[0]),
        Some("th_codex_1"),
        "codex lines translated: {second:?}"
    );
    assert!(matches!(
        finished(&second),
        TurnOutcome::Success { session_id: Some(sid), .. } if sid == "th_codex_1"
    ));
    assert_eq!(
        load_metadata(&root).unwrap().session_id.as_deref(),
        Some("th_codex_1"),
        "the codex thread id replaces the stored one"
    );

    // the two spawns: claude argv first (fresh — no sid stored yet), codex
    // argv second, resuming the sid turn 1 stored (engine-blind)
    let claude_argv = argv_of(&dump, 0);
    assert!(
        claude_argv[0] == "-p",
        "turn 1 is a claude spawn: {claude_argv:?}"
    );
    assert!(!claude_argv.contains(&"--resume".to_string()));
    let codex_argv = argv_of(&dump, 1);
    assert_eq!(
        codex_argv[0], "exec",
        "turn 2 is a codex spawn: {codex_argv:?}"
    );
    assert!(
        has_pair(&codex_argv, "resume", PONG_SID),
        "the codex run resumes the claude-stored sid: {codex_argv:?}"
    );
    assert!(!codex_argv.contains(&"--fork-session".to_string()));
}

/// turn.failed after a top-level error line finishes the turn errored with
/// the STASHED message (CodexRunner.swift:86-91's fallback chain), the
/// outcome carrying the child's clean exit.
#[tokio::test(flavor = "multi_thread")]
async fn codex_turn_failed_reports_stashed_error_message() {
    let root = mk_project();
    let events = run_turn(
        &root,
        &fixture_fake("scenarios/codex-failed.jsonl"),
        &codex_settings(),
        None,
        None,
        None,
        &codex_request(),
    )
    .await;
    assert_eq!(started_sid(&events[0]), Some("th_codex_2"), "{events:?}");
    match finished(&events) {
        TurnOutcome::Failed {
            error,
            auth,
            exit_code,
        } => {
            assert_eq!(error, "experimental websocket", "{error}");
            assert!(!auth);
            assert_eq!(exit_code, &Some(0), "the child exited clean");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_session_hears_of_the_printer_until_a_turn_succeeds() {
    let root = mk_project();
    let dump = root.join("argv-dump.jsonl");
    let news = "the project's printer changed";
    // whether the turn's message carried the news, and how the turn ended
    let mut spawns = 0;
    let mut turn = async |scenario: PathBuf, cancel: bool| {
        let guard = ENV_LOCK.lock().await;
        // SAFETY: all setters and readers of the CAD_* variables hold ENV_LOCK.
        unsafe {
            std::env::set_var("CAD_TEST_CLAUDE", fixture_fake("fake_codex.py"));
            std::env::set_var("CAD_FAKE_SCENARIO", scenario);
            std::env::set_var("CAD_STUDIO_RUNNING_PROCESSES", root.join("registry"));
            std::env::set_var("CAD_FAKE_ARGV_OUT", &dump);
            std::env::remove_var("CAD_FAKE_STDERR");
        }
        let mut session = Session::new(codex_settings()).with_system_template(system_template());
        let mut handle = session.run_turn(&root, &codex_request());
        if cancel {
            loop {
                match handle.events.recv().await {
                    Some(EngineEvent::Started { .. }) => break,
                    Some(_) => {}
                    None => panic!("the turn never started"),
                }
            }
            handle.cancel();
        }
        let events = collect_until_finished(&mut handle).await;
        drop(guard);
        spawns += 1;
        let told = argv_of(&dump, spawns - 1)
            .iter()
            .any(|arg| arg.contains(news));
        (told, finished(&events).clone())
    };
    let good = fixture_fake("scenarios/codex-turn.jsonl");
    let bad = fixture_fake("scenarios/codex-failed.jsonl");
    let slow = root.join("slow.jsonl");
    std::fs::write(
        &slow,
        "{\"type\":\"thread.started\",\"thread_id\":\"th_codex_1\"}\n#sleep 5000\n",
    )
    .unwrap();
    let printer = |side: f64| Printer {
        source: PrinterSource::Manual,
        name: format!("{side}"),
        bed: [side, side],
        height: None,
        nozzles: vec![0.4],
        filaments: Vec::new(),
    };

    turn(good.clone(), false).await;
    for (side, cut_off, cancel) in [(350.0, &slow, true), (100.0, &bad, false)] {
        choose(&root, &printer(side), 1).unwrap();
        let (told, outcome) = turn(cut_off.clone(), cancel).await;
        assert!(told);
        assert!(
            !matches!(outcome, TurnOutcome::Success { .. }),
            "{outcome:?}"
        );
        assert!(turn(good.clone(), false).await.0, "said again");
        assert!(!turn(good.clone(), false).await.0, "said once");
    }
}
