//! Idle compaction: a large session left idle is compacted in the
//! background before its prompt cache expires, through the engine's own
//! compaction command, and the next turn resumes the compacted fork. The
//! fake agent (fixtures/fake-agent/fake_claude.py) plays both the
//! compaction and the turns in directory mode: `1.jsonl` is its first
//! invocation, `2.jsonl` its second.

use std::path::{Path, PathBuf};
use std::time::Duration;

use engine::agent::claude::TurnRequest;
use engine::agent::compact::CompactPolicy;
use engine::agent::session::{Session, TurnOutcome};
use engine::project::store::{ProjectMetadata, SessionContext, load_metadata, save_metadata};
use engine::settings::Settings;
use time::OffsetDateTime;

mod common;
use common::*;

/// The fake reads its env when it spawns, and a compaction spawns from a
/// background task, so each test holds this for its whole length.
static ENV_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

const OLD_SID: &str = "11111111-2222-4333-8444-555555555555";
const COMPACT_SID: &str = "5e551000-0000-4000-8000-000000000002";
const PONG_SID: &str = "5e551000-0000-4000-8000-000000000003";
/// pong.jsonl's last API call: 2 input + 12156 cache read + 5778 cache write.
const PONG_CONTEXT: i64 = 17_936;

/// A project whose stored session is `OLD_SID` with `tokens` of context,
/// last used `idle_for` ago.
fn project(tokens: i64, idle_for: Duration) -> PathBuf {
    let root = std::env::temp_dir().join(format!("cad-compact-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(root.join("output")).unwrap();
    let mut metadata = ProjectMetadata::new("test");
    metadata.session_id = Some(OLD_SID.into());
    metadata.session_context = Some(SessionContext {
        tokens,
        at: OffsetDateTime::now_utc() - idle_for,
    });
    save_metadata(&root, &metadata).unwrap();
    root
}

/// A directory-mode scenario: the fake's n-th invocation plays `files[n-1]`.
fn scenario_dir(root: &Path, files: &[&str]) -> PathBuf {
    let dir = root.join("scenario");
    std::fs::create_dir_all(&dir).unwrap();
    for (n, file) in files.iter().enumerate() {
        std::fs::copy(
            fixture_fake(&format!("scenarios/{file}")),
            dir.join(format!("{}.jsonl", n + 1)),
        )
        .unwrap();
    }
    dir
}

fn point_fake_at(root: &Path, scenario: &Path) -> PathBuf {
    let argv_out = root.join("argv.jsonl");
    // SAFETY: every test holds ENV_LOCK for its whole length.
    unsafe {
        std::env::set_var("CAD_TEST_CLAUDE", fixture_fake("fake_claude.py"));
        std::env::set_var("CAD_FAKE_SCENARIO", scenario);
        std::env::set_var("CAD_STUDIO_RUNNING_PROCESSES", root.join("registry"));
        std::env::set_var("CAD_FAKE_ARGV_OUT", &argv_out);
        std::env::remove_var("CAD_FAKE_STDERR");
    }
    argv_out
}

/// Every spawn's argv, in order.
fn spawns(argv_out: &Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(argv_out)
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).unwrap();
            value["argv"]
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap().to_string())
                .collect()
        })
        .collect()
}

fn value_after<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    argv.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

/// Poll `check` every 20 ms for up to `limit`.
async fn eventually(limit: Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < deadline {
        if check() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    check()
}

fn session(policy: CompactPolicy) -> Session {
    Session::new(Settings::default())
        .with_system_template(system_template())
        .with_compact_policy(policy)
}

fn policy(idle: Duration, min_tokens: i64) -> CompactPolicy {
    CompactPolicy { idle, min_tokens }
}

async fn turn(session: &mut Session, root: &Path) -> TurnOutcome {
    let mut handle = session.send(
        root,
        &TurnRequest {
            prompt: "please respond".into(),
            references: Vec::new(),
            images: Vec::new(),
        },
    );
    match collect_until_finished(&mut handle).await.pop() {
        Some(engine::agent::session::EngineEvent::TurnFinished(outcome)) => outcome,
        other => panic!("turn ended without TurnFinished: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_large_session_compacts_and_the_next_turn_resumes_the_fork() {
    let _env = ENV_LOCK.lock().await;
    let root = project(200_000, Duration::from_secs(2 * 3600));
    let argv_out = point_fake_at(
        &root,
        &scenario_dir(&root, &["compact.jsonl", "pong.jsonl"]),
    );
    let mut session = session(policy(Duration::from_secs(55 * 60), 150_000));

    session.arm_idle_compaction(&root);
    let compacted = eventually(Duration::from_secs(5), || {
        load_metadata(&root).unwrap().session_id.as_deref() == Some(COMPACT_SID)
    })
    .await;
    assert!(
        compacted,
        "the compacted fork's id is stored: {:?}",
        spawns(&argv_out)
    );
    assert_eq!(
        load_metadata(&root).unwrap().session_context,
        None,
        "a compacted session has no large context left to compact again"
    );

    assert!(matches!(
        turn(&mut session, &root).await,
        TurnOutcome::Success { .. }
    ));
    let argv = spawns(&argv_out);
    assert_eq!(argv.len(), 2, "one compaction, one turn: {argv:?}");
    let (compaction, next) = (&argv[0], &argv[1]);
    assert!(
        value_after(compaction, "-p").is_some_and(|prompt| prompt.starts_with("/compact")),
        "the compaction runs the agent's compact command: {compaction:?}"
    );
    assert_eq!(value_after(compaction, "--resume"), Some(OLD_SID));
    assert!(
        compaction.iter().any(|arg| arg == "--fork-session"),
        "the original stays intact"
    );
    assert_eq!(
        value_after(compaction, "--append-system-prompt"),
        value_after(next, "--append-system-prompt"),
        "the compaction sends the turn's system prompt, so it reads the turn's cache"
    );
    assert_eq!(value_after(next, "--resume"), Some(COMPACT_SID));
}

#[tokio::test(flavor = "multi_thread")]
async fn small_or_recent_sessions_are_left_alone() {
    let _env = ENV_LOCK.lock().await;
    for (tokens, idle_for) in [
        (1_000, Duration::from_secs(2 * 3600)),
        (200_000, Duration::from_secs(60)),
    ] {
        let root = project(tokens, idle_for);
        let argv_out = point_fake_at(&root, &scenario_dir(&root, &["compact.jsonl"]));
        let session = session(policy(Duration::from_secs(55 * 60), 150_000));
        session.arm_idle_compaction(&root);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            spawns(&argv_out).is_empty(),
            "{tokens} tokens idle {idle_for:?}: nothing runs"
        );
        assert_eq!(
            load_metadata(&root).unwrap().session_id.as_deref(),
            Some(OLD_SID)
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_preempts_a_running_compaction_and_resumes_the_original() {
    let _env = ENV_LOCK.lock().await;
    let root = project(200_000, Duration::from_secs(2 * 3600));
    let argv_out = point_fake_at(
        &root,
        &scenario_dir(&root, &["compact-slow.jsonl", "pong.jsonl"]),
    );
    let mut session = session(policy(Duration::from_secs(55 * 60), 150_000));

    session.arm_idle_compaction(&root);
    assert!(
        eventually(Duration::from_secs(5), || spawns(&argv_out).len() == 1).await,
        "the compaction started"
    );
    let started = std::time::Instant::now();
    assert!(matches!(
        turn(&mut session, &root).await,
        TurnOutcome::Success { .. }
    ));
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "the turn did not wait out the compaction"
    );

    let argv = spawns(&argv_out);
    assert_eq!(
        value_after(&argv[1], "--resume"),
        Some(OLD_SID),
        "the original session resumes"
    );
    let metadata = load_metadata(&root).unwrap();
    assert_eq!(
        metadata.session_id.as_deref(),
        Some(PONG_SID),
        "the turn's fork is stored"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_records_its_context_and_arms_the_idle_timer() {
    let _env = ENV_LOCK.lock().await;
    let root = project(0, Duration::ZERO);
    let argv_out = point_fake_at(
        &root,
        &scenario_dir(&root, &["pong.jsonl", "compact.jsonl"]),
    );
    let mut session = session(policy(Duration::from_millis(300), 10_000));

    let before = OffsetDateTime::now_utc();
    assert!(matches!(
        turn(&mut session, &root).await,
        TurnOutcome::Success { .. }
    ));
    let context = load_metadata(&root).unwrap().session_context;
    let context = context.expect("the turn records its context");
    assert_eq!(
        context.tokens, PONG_CONTEXT,
        "the last API call's whole input"
    );
    assert!(
        context.at >= before - Duration::from_secs(1),
        "stamped at the turn's end"
    );

    let compacted = eventually(Duration::from_secs(5), || {
        load_metadata(&root).unwrap().session_id.as_deref() == Some(COMPACT_SID)
    })
    .await;
    assert!(compacted, "the idle timer fired: {:?}", spawns(&argv_out));
    assert_eq!(
        value_after(&spawns(&argv_out)[1], "--resume"),
        Some(PONG_SID)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_compaction_keeps_the_session_and_does_not_retry() {
    let _env = ENV_LOCK.lock().await;
    let root = project(200_000, Duration::from_secs(2 * 3600));
    let argv_out = point_fake_at(
        &root,
        &scenario_dir(&root, &["compact-failed.jsonl", "compact.jsonl"]),
    );
    let session = session(policy(Duration::from_secs(55 * 60), 150_000));

    session.arm_idle_compaction(&root);
    assert!(eventually(Duration::from_secs(5), || spawns(&argv_out).len() == 1).await);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(spawns(&argv_out).len(), 1, "one attempt per idle stretch");
    assert_eq!(
        load_metadata(&root).unwrap().session_id.as_deref(),
        Some(OLD_SID)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn codex_sessions_are_never_compacted() {
    let _env = ENV_LOCK.lock().await;
    let root = project(200_000, Duration::from_secs(2 * 3600));
    let argv_out = point_fake_at(&root, &scenario_dir(&root, &["compact.jsonl"]));
    let settings = Settings {
        agent_engine: "codex".into(),
        ..Settings::default()
    };
    let session = Session::new(settings)
        .with_system_template(system_template())
        .with_compact_policy(policy(Duration::from_secs(55 * 60), 150_000));

    session.arm_idle_compaction(&root);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        spawns(&argv_out).is_empty(),
        "codex has no compaction entry point"
    );
    assert_eq!(
        load_metadata(&root).unwrap().session_id.as_deref(),
        Some(OLD_SID)
    );
}
