//! ACP turns end to end through `Session::send`, against the scripted fake
//! agent (fixtures/fake-agent/fake_acp.py). No real agent or account is
//! ever contacted.

use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::Duration;

use engine::agent::claude::TurnRequest;
use engine::agent::session::{EngineEvent, Session, TurnHandle, TurnOutcome};
use engine::project::store::{ProjectMetadata, load_metadata, save_metadata};
use engine::settings::Settings;
use serde_json::Value;

mod common;
use common::*;

static REGISTRY: Once = Once::new();

fn mk_project() -> PathBuf {
    REGISTRY.call_once(|| {
        // SAFETY: set once before any test spawns a child.
        unsafe {
            std::env::set_var(
                "CAD_STUDIO_RUNNING_PROCESSES",
                std::env::temp_dir().join(format!("acp-registry-{}", std::process::id())),
            );
        }
    });
    let root = std::env::temp_dir().join(format!("cad-acp-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(root.join("output")).unwrap();
    root
}

/// Settings that run the fake agent in `scenario`, logging what it receives
/// to `log`.
fn fake_settings(scenario: &str, log: &Path) -> Settings {
    Settings {
        agent_engine: "acp".into(),
        acp_agent: "custom".into(),
        acp_command: Some(format!(
            "python3 {} {scenario} --log {}",
            fixture_fake("fake_acp.py").display(),
            log.display()
        )),
        ..Settings::default()
    }
}

fn start(root: &Path, settings: &Settings) -> TurnHandle {
    let mut session = Session::new(settings.clone()).with_system_template("SYSTEM RULES");
    session.send(
        root,
        &TurnRequest {
            prompt: "make a box".into(),
            references: Vec::new(),
            images: Vec::new(),
        },
    )
}

/// What the fake received, one JSON message per line.
fn received(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn method_of<'a>(messages: &'a [Value], method: &str) -> Vec<&'a Value> {
    messages.iter().filter(|m| m["method"] == method).collect()
}

fn outcome(events: &[EngineEvent]) -> &TurnOutcome {
    match events.last() {
        Some(EngineEvent::TurnFinished(outcome)) => outcome,
        other => panic!("last event is TurnFinished, got {other:?}"),
    }
}

async fn run(scenario: &str) -> (Vec<EngineEvent>, PathBuf, PathBuf) {
    let root = mk_project();
    let log = root.join("received.jsonl");
    let mut handle = start(&root, &fake_settings(scenario, &log));
    let events = collect_until_finished(&mut handle).await;
    (events, root, log)
}

#[tokio::test(flavor = "multi_thread")]
async fn streamed_text_arrives_as_one_message_and_the_turn_succeeds() {
    let (events, root, _) = run("text").await;
    assert_eq!(
        events,
        vec![
            EngineEvent::Started {
                session_id: Some("fake-session-1".into())
            },
            EngineEvent::TextStreaming { text: "Hel".into() },
            EngineEvent::TextStreaming {
                text: "Hello".into()
            },
            EngineEvent::TextConfirmed {
                text: "Hello".into()
            },
            EngineEvent::TurnFinished(TurnOutcome::Success {
                session_id: Some("fake-session-1".into()),
                text: "Hello".into()
            }),
        ]
    );
    // the session is stored for the next turn
    assert_eq!(
        load_metadata(&root).unwrap().session_id.as_deref(),
        Some("fake-session-1")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_prompt_carries_the_system_rules_first_in_a_new_session() {
    let (_, _, log) = run("text").await;
    let messages = received(&log);
    let init = method_of(&messages, "initialize");
    assert_eq!(init[0]["params"]["protocolVersion"], 1);
    assert_eq!(
        init[0]["params"]["clientCapabilities"],
        serde_json::json!({}),
        "no file system or terminal is offered to the agent"
    );
    let new = method_of(&messages, "session/new");
    assert_eq!(new.len(), 1);
    let prompt = method_of(&messages, "session/prompt");
    let text = prompt[0]["params"]["prompt"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("SYSTEM RULES\n\n---\n\n"), "{text}");
    assert!(text.contains("\n\n---\n\nmake a box"), "{text}");
    assert_eq!(prompt[0]["params"]["sessionId"], "fake-session-1");
}

#[tokio::test(flavor = "multi_thread")]
async fn thinking_and_tool_calls_become_chat_rows_in_order() {
    let (events, _, _) = run("tools").await;
    let kinds: Vec<&str> = events
        .iter()
        .map(|event| match event {
            EngineEvent::Started { .. } => "started",
            EngineEvent::ThinkingStarted => "think+",
            EngineEvent::ThinkingFinished => "think-",
            EngineEvent::TextStreaming { .. } => "stream",
            EngineEvent::TextConfirmed { .. } => "text",
            EngineEvent::ToolStarted { .. } => "tool+",
            EngineEvent::ToolFinished { .. } => "tool-",
            EngineEvent::TurnFinished(_) => "end",
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "started", "think+", "think-", "stream", "text", "tool+", "tool-", "tool+", "tool-",
            "stream", "text", "end"
        ]
    );
    let finished: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            EngineEvent::ToolFinished {
                id,
                output,
                is_error,
            } => Some((id.as_str(), output.as_str(), *is_error)),
            _ => None,
        })
        .collect();
    assert_eq!(
        finished,
        [("t1", "file body", false), ("t2", "exit 1", true)]
    );
    assert_eq!(
        outcome(&events),
        &TurnOutcome::Success {
            session_id: Some("fake-session-1".into()),
            text: "Done.".into()
        }
    );
}

/// Drive a permission turn: wait for the request, answer it, finish.
async fn permission_turn(answer: Option<&str>) -> (Vec<EngineEvent>, PathBuf) {
    let root = mk_project();
    let log = root.join("received.jsonl");
    let mut handle = start(&root, &fake_settings("permission", &log));
    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let event = tokio::time::timeout_at(deadline, handle.events.recv())
            .await
            .expect("timed out")
            .expect("channel open");
        if let EngineEvent::PermissionRequested(request) = &event {
            handle.answer_permission(&request.request_id, answer.map(String::from));
        }
        let done = matches!(event, EngineEvent::TurnFinished(_));
        events.push(event);
        if done {
            return (events, log);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_granted_permission_reaches_the_agent_as_the_chosen_option() {
    let (events, _) = permission_turn(Some("allow-once")).await;
    let request = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::PermissionRequested(request) => Some(request),
            _ => None,
        })
        .expect("a permission request");
    assert_eq!(request.title, "Run rm -rf build");
    assert_eq!(request.detail, "rm -rf build");
    assert_eq!(request.choices.len(), 2);
    assert!(request.choices[0].allows && !request.choices[1].allows);
    assert!(events.contains(&EngineEvent::TextConfirmed {
        text: "permission: allow-once".into()
    }));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_permission_reaches_the_agent_as_the_reject_option() {
    let (events, _) = permission_turn(Some("reject-once")).await;
    assert!(events.contains(&EngineEvent::TextConfirmed {
        text: "permission: reject-once".into()
    }));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_permission_answered_with_no_choice_is_a_cancelled_outcome() {
    let (events, _) = permission_turn(None).await;
    assert!(events.contains(&EngineEvent::TextConfirmed {
        text: "permission: cancelled".into()
    }));
}

#[tokio::test(flavor = "multi_thread")]
async fn canceling_a_turn_tells_the_agent_and_ends_canceled() {
    let root = mk_project();
    let log = root.join("received.jsonl");
    let mut handle = start(&root, &fake_settings("cancel", &log));
    let mut events = Vec::new();
    while let Some(event) = handle.events.recv().await {
        let streaming = matches!(event, EngineEvent::TextStreaming { .. });
        let done = matches!(event, EngineEvent::TurnFinished(_));
        events.push(event);
        if streaming {
            handle.cancel();
        }
        if done {
            break;
        }
    }
    assert_eq!(outcome(&events), &TurnOutcome::Cancelled);
    assert_eq!(method_of(&received(&log), "session/cancel").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn canceling_while_a_permission_waits_answers_it_cancelled() {
    let root = mk_project();
    let log = root.join("received.jsonl");
    let mut handle = start(&root, &fake_settings("cancelperm", &log));
    let mut events = Vec::new();
    while let Some(event) = handle.events.recv().await {
        let asked = matches!(event, EngineEvent::PermissionRequested(_));
        let done = matches!(event, EngineEvent::TurnFinished(_));
        events.push(event);
        if asked {
            handle.cancel();
        }
        if done {
            break;
        }
    }
    assert_eq!(outcome(&events), &TurnOutcome::Cancelled);
    let reply = received(&log)
        .into_iter()
        .find(|m| m["id"] == 100)
        .expect("the agent got an answer to its request");
    assert_eq!(reply["result"]["outcome"]["outcome"], "cancelled");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_dies_mid_turn_fails_the_turn_with_its_error_and_exit_code() {
    let (events, _, _) = run("crash").await;
    assert_eq!(
        outcome(&events),
        &TurnOutcome::Failed {
            error: "boom: out of memory".into(),
            auth: false,
            exit_code: Some(3)
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_is_not_installed_fails_to_start_with_a_plain_message() {
    let root = mk_project();
    let settings = Settings {
        agent_engine: "acp".into(),
        acp_agent: "custom".into(),
        acp_command: Some("definitely-not-an-agent --acp".into()),
        ..Settings::default()
    };
    let mut handle = start(&root, &settings);
    let events = collect_until_finished(&mut handle).await;
    assert_eq!(
        events,
        vec![EngineEvent::TurnFinished(TurnOutcome::StartFailed {
            error: "definitely-not-an-agent is not installed: \"definitely-not-an-agent\" was not found."
                .into()
        })]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_error_from_the_agent_is_an_auth_failure() {
    let (events, _, _) = run("authreq").await;
    assert_eq!(
        outcome(&events),
        &TurnOutcome::Failed {
            error: "Sign in with the agent's own CLI first.".into(),
            auth: true,
            exit_code: None
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_and_a_reply_limit_fail_the_turn_with_a_sentence() {
    let (events, _, _) = run("refuse").await;
    assert_eq!(
        outcome(&events),
        &TurnOutcome::Failed {
            error: "The agent declined to continue.".into(),
            auth: false,
            exit_code: None
        }
    );
    let (events, _, _) = run("maxtokens").await;
    assert_eq!(
        outcome(&events),
        &TurnOutcome::Failed {
            error: "The agent stopped because it reached its limit for one reply.".into(),
            auth: false,
            exit_code: None
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_session_is_loaded_and_its_replayed_history_stays_out_of_the_chat() {
    let root = mk_project();
    let log = root.join("received.jsonl");
    save_metadata(
        &root,
        &ProjectMetadata {
            session_id: Some("known-session".into()),
            ..load_metadata(&root).unwrap_or_else(|_| ProjectMetadata::new("p"))
        },
    )
    .unwrap();
    let mut handle = start(&root, &fake_settings("load", &log));
    let events = collect_until_finished(&mut handle).await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EngineEvent::TextStreaming { text } if text.contains("OLD"))),
        "{events:?}"
    );
    let messages = received(&log);
    assert_eq!(method_of(&messages, "session/new").len(), 0);
    let load = method_of(&messages, "session/load");
    assert_eq!(load[0]["params"]["sessionId"], "known-session");
    let prompt = method_of(&messages, "session/prompt");
    let text = prompt[0]["params"]["prompt"][0]["text"].as_str().unwrap();
    assert!(
        !text.contains("SYSTEM RULES"),
        "a loaded session already has them"
    );
    assert_eq!(
        outcome(&events),
        &TurnOutcome::Success {
            session_id: Some("known-session".into()),
            text: "Hello".into()
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_session_the_agent_cannot_load_starts_a_new_one() {
    let root = mk_project();
    let log = root.join("received.jsonl");
    save_metadata(
        &root,
        &ProjectMetadata {
            session_id: Some("other-agents-session".into()),
            ..load_metadata(&root).unwrap_or_else(|_| ProjectMetadata::new("p"))
        },
    )
    .unwrap();
    let mut handle = start(&root, &fake_settings("load", &log));
    let events = collect_until_finished(&mut handle).await;
    let messages = received(&log);
    assert_eq!(method_of(&messages, "session/load").len(), 1);
    assert_eq!(method_of(&messages, "session/new").len(), 1);
    let prompt = method_of(&messages, "session/prompt");
    assert!(
        prompt[0]["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("SYSTEM RULES"),
        "a new session gets the rules"
    );
    assert_eq!(
        outcome(&events),
        &TurnOutcome::Success {
            session_id: Some("fake-session-1".into()),
            text: "Hello".into()
        }
    );
    assert_eq!(
        load_metadata(&root).unwrap().session_id.as_deref(),
        Some("fake-session-1")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_has_no_load_gets_a_new_session_without_a_load_attempt() {
    let root = mk_project();
    let log = root.join("received.jsonl");
    save_metadata(
        &root,
        &ProjectMetadata {
            session_id: Some("known-session".into()),
            ..load_metadata(&root).unwrap_or_else(|_| ProjectMetadata::new("p"))
        },
    )
    .unwrap();
    let mut handle = start(&root, &fake_settings("text", &log));
    collect_until_finished(&mut handle).await;
    assert_eq!(method_of(&received(&log), "session/load").len(), 0);
    assert_eq!(method_of(&received(&log), "session/new").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_for_files_and_terminals_are_refused_so_the_agent_uses_its_own() {
    let (events, _, _) = run("fsprobe").await;
    assert!(events.contains(&EngineEvent::TextConfirmed {
        text: "fs: error".into()
    }));
}

#[tokio::test(flavor = "multi_thread")]
async fn log_noise_on_stdout_does_not_disturb_the_turn() {
    let (events, _, _) = run("noise").await;
    assert!(matches!(outcome(&events), TurnOutcome::Success { text, .. } if text == "Hello"));
}
