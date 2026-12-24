//! ACP turns end to end through `Session::send`, against the scripted fake
//! agent (fixtures/fake-agent/fake_acp.py). No real agent or account is
//! ever contacted.

use std::path::{Path, PathBuf};
use std::time::Duration;

use engine::agent::claude::TurnRequest;
use engine::agent::session::{EngineEvent, Session, TurnHandle, TurnOutcome};
use engine::printers::{Printer, PrinterSource};
use engine::project::printer::{choose, clear};
use engine::project::store::{ProjectMetadata, load_metadata, save_metadata};
use engine::settings::Settings;
use serde_json::Value;

mod common;
use common::*;

/// A temp project folder that is removed when the test ends.
struct Project(tempfile::TempDir);

impl std::ops::Deref for Project {
    type Target = Path;
    fn deref(&self) -> &Path {
        self.0.path()
    }
}

fn mk_project() -> Project {
    let dir = tempfile::Builder::new()
        .prefix("cad-acp-")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(dir.path().join("output")).unwrap();
    Project(dir)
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

async fn run(scenario: &str) -> (Vec<EngineEvent>, Project, PathBuf) {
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
    let (_, _root, log) = run("text").await;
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

fn request(prompt: &str) -> TurnRequest {
    TurnRequest {
        prompt: prompt.into(),
        references: Vec::new(),
        images: Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_keeps_one_agent_and_one_session_across_turns() {
    let root = mk_project();
    let log = root.join("received.jsonl");
    let mut session =
        Session::new(fake_settings("text", &log)).with_system_template("SYSTEM RULES");
    let mut first = session.send(&root, &request("make a box"));
    collect_until_finished(&mut first).await;
    let first_pid = first.pid();
    let mut second = session.send(&root, &request("now a lid"));
    let events = collect_until_finished(&mut second).await;

    assert!(
        matches!(outcome(&events), TurnOutcome::Success { .. }),
        "{events:?}"
    );
    assert_eq!(second.pid(), first_pid, "the agent process is kept");
    let messages = received(&log);
    assert_eq!(method_of(&messages, "initialize").len(), 1);
    assert_eq!(method_of(&messages, "session/new").len(), 1);
    let prompts = method_of(&messages, "session/prompt");
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[1]["params"]["sessionId"], "fake-session-1");
    let text = prompts[1]["params"]["prompt"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("now a lid"), "{text}");
    assert!(
        !text.contains("SYSTEM RULES"),
        "rules go with the first prompt only"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EngineEvent::System { .. })),
        "nothing was restarted"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crashed_agent_is_replaced_and_the_chat_says_so() {
    let root = mk_project();
    let log = root.join("received.jsonl");
    let mut session = Session::new(fake_settings("crashlater", &log));
    let mut first = session.send(&root, &request("one"));
    let events = collect_until_finished(&mut first).await;
    assert!(
        matches!(outcome(&events), TurnOutcome::Success { .. }),
        "{events:?}"
    );
    // the fake exits right after answering the first prompt's turn
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut second = session.send(&root, &request("two"));
    let events = collect_until_finished(&mut second).await;
    assert!(
        events.contains(&EngineEvent::System {
            row: engine::agent::session::SystemRow::AgentRestarted
        }),
        "{events:?}"
    );
    assert!(
        matches!(outcome(&events), TurnOutcome::Success { .. }),
        "{events:?}"
    );
    assert_eq!(method_of(&received(&log), "initialize").len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_the_agent_command_replaces_the_process_and_says_so() {
    let root = mk_project();
    let log = root.join("received.jsonl");
    let file = root.join("settings.json");
    fake_settings("text", &log).save(&file).unwrap();
    let mut session = Session::new(Settings::default()).with_settings_file(file.clone());
    let mut first = session.send(&root, &request("one"));
    collect_until_finished(&mut first).await;
    let first_pid = first.pid();
    let other = root.join("other.jsonl");
    fake_settings("text", &other).save(&file).unwrap();
    let mut second = session.send(&root, &request("two"));
    let events = collect_until_finished(&mut second).await;
    assert!(
        events.contains(&EngineEvent::System {
            row: engine::agent::session::SystemRow::AgentRestarted
        }),
        "{events:?}"
    );
    assert_ne!(second.pid(), first_pid);
    assert_eq!(method_of(&received(&other), "initialize").len(), 1);
}

/// Collects a turn's events, running `on_event` on each so a test can answer
/// or cancel at the right moment.
async fn drive(
    scenario: &str,
    mut on_event: impl FnMut(&TurnHandle, &EngineEvent),
) -> (Vec<EngineEvent>, PathBuf, Project) {
    let root = mk_project();
    let log = root.join("received.jsonl");
    let mut handle = start(&root, &fake_settings(scenario, &log));
    let mut events = Vec::new();
    while let Some(event) = handle.events.recv().await {
        on_event(&handle, &event);
        let done = matches!(event, EngineEvent::TurnFinished(_));
        events.push(event);
        if done {
            break;
        }
    }
    (events, log, root)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_for_another_request_does_not_answer_the_open_one() {
    let (events, log, _root) = drive("permission", |handle, event| {
        if let EngineEvent::PermissionRequested(request) = event {
            handle.answer_permission("no-such-request", Some("allow-once".into()));
            handle.answer_permission(&request.request_id, Some("reject-once".into()));
        }
    })
    .await;
    assert!(events.contains(&EngineEvent::TextConfirmed {
        text: "permission: reject-once".into()
    }));
    let replies: Vec<_> = received(&log)
        .into_iter()
        .filter(|m| m["id"] == 100)
        .collect();
    assert_eq!(replies.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_option_the_agent_did_not_offer_is_sent_as_cancelled() {
    let (events, _, _root) = drive("permission", |handle, event| {
        if let EngineEvent::PermissionRequested(request) = event {
            handle.answer_permission(&request.request_id, Some("allow-always".into()));
        }
    })
    .await;
    assert!(events.contains(&EngineEvent::TextConfirmed {
        text: "permission: cancelled".into()
    }));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_that_arrives_after_a_cancel_is_never_shown() {
    let (events, log, _root) = drive("permafter", |handle, event| {
        if matches!(event, EngineEvent::TextStreaming { .. }) {
            handle.cancel();
        }
    })
    .await;
    assert_eq!(outcome(&events), &TurnOutcome::Cancelled);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EngineEvent::PermissionRequested(_))),
        "{events:?}"
    );
    let reply = received(&log)
        .into_iter()
        .find(|m| m["id"] == 100)
        .expect("answered");
    assert_eq!(reply["result"]["outcome"]["outcome"], "cancelled");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_ignores_cancel_is_interrupted_after_the_grace() {
    let started = std::time::Instant::now();
    let (events, _, _root) = drive("ignorecancel", |handle, event| {
        if matches!(event, EngineEvent::TextStreaming { .. }) {
            handle.cancel();
        }
    })
    .await;
    assert_eq!(outcome(&events), &TurnOutcome::Cancelled);
    let waited = started.elapsed();
    assert!(waited >= Duration::from_secs(4), "{waited:?}");
    assert!(waited < Duration::from_secs(12), "{waited:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_stop_ends_an_agent_that_ignores_the_first() {
    let root = mk_project();
    let log = root.join("received.jsonl");
    let mut handle = start(&root, &fake_settings("ignorecancel", &log));
    let mut events = Vec::new();
    let mut started = None;
    loop {
        let next = tokio::time::timeout(Duration::from_millis(400), handle.events.recv()).await;
        match next {
            Ok(Some(event)) => {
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
            Ok(None) => break,
            // quiet: the first stop is being ignored, press Stop again
            Err(_) if started.is_none() => {
                started = Some(std::time::Instant::now());
                handle.cancel();
            }
            Err(_) => {}
        }
    }
    assert_eq!(outcome(&events), &TurnOutcome::Cancelled);
    let took = started.expect("second stop").elapsed();
    assert!(took < Duration::from_secs(3), "{took:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_speaking_another_protocol_version_fails_with_a_sentence() {
    let (events, _, _) = run("badversion").await;
    match outcome(&events) {
        TurnOutcome::Failed { error, .. } => {
            assert_eq!(
                error,
                "The agent speaks protocol version 99, and this app speaks 1."
            )
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_never_answers_the_handshake_fails_with_a_plain_message() {
    let root = mk_project();
    let log = root.join("received.jsonl");
    let mut session = Session::new(fake_settings("silent", &log))
        .with_acp_handshake_timeout(Duration::from_millis(500));
    let started = std::time::Instant::now();
    let mut handle = session.send(&root, &request("hello"));
    let events = collect_until_finished(&mut handle).await;
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "{:?}",
        started.elapsed()
    );
    match outcome(&events) {
        TurnOutcome::Failed { error, auth, .. } => {
            assert_eq!(error, "python3 did not finish starting within 1 second.");
            assert!(!auth);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_connection_is_told_of_a_printer_once() {
    let root = mk_project();
    let log = root.join("received.jsonl");
    let mut session =
        Session::new(fake_settings("byprompt", &log)).with_system_template("SYSTEM RULES");
    let news = "the project's printer changed";

    // one turn on the kept connection: whether its prompt carried the news
    let mut turn = async |said: &str| {
        let mut handle = session.send(
            &root,
            &TurnRequest {
                prompt: said.into(),
                references: Vec::new(),
                images: Vec::new(),
            },
        );
        if said == "[cancel]" {
            loop {
                match handle.events.recv().await {
                    Some(EngineEvent::TextStreaming { .. }) => break,
                    Some(_) => {}
                    None => panic!("the turn never spoke"),
                }
            }
            handle.cancel();
        }
        let events = collect_until_finished(&mut handle).await;
        assert_eq!(
            matches!(outcome(&events), TurnOutcome::Success { .. }),
            !said.starts_with('['),
            "{events:?}"
        );
        let messages = received(&log);
        let prompts = method_of(&messages, "session/prompt");
        let text = prompts.last().unwrap()["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        (text.contains(news), text)
    };
    let printer = |side: f64| Printer {
        source: PrinterSource::Manual,
        name: format!("{side}"),
        bed: [side, side],
        height: None,
        nozzles: vec![0.4],
        filaments: Vec::new(),
    };

    turn("hello").await;
    choose(&root, &printer(350.0), 1).unwrap();
    assert!(turn("one").await.0);
    assert!(!turn("two").await.0);
    assert!(!turn("three").await.0);

    for (side, cut_off) in [(100.0, "[cancel]"), (200.0, "[refuse]")] {
        choose(&root, &printer(side), 1).unwrap();
        assert!(turn(cut_off).await.0, "{cut_off}");
        assert!(turn("again").await.0, "said again after {cut_off}");
        assert!(!turn("more").await.0, "said once after {cut_off}");
    }

    choose(&root, &printer(350.0), 1).unwrap();
    turn("[cancel]").await;
    clear(&root).unwrap();
    let text = turn("after").await.1;
    assert!(
        text.contains("the project has no printer of its own"),
        "{text}"
    );
}
