//! The pure half of the ACP client: line framing, update translation,
//! permission questions and command parsing. No process is spawned.

use engine::agent::acp::command::{self, Unavailable};
use engine::agent::acp::rpc::{self, Incoming};
use engine::agent::acp::translate::UpdateTranslator;
use engine::agent::session::{EngineEvent, PermissionChoice};
use engine::agent::tool_summary::ToolAction;
use engine::settings::Settings;
use serde_json::json;

fn chunk(text: &str) -> serde_json::Value {
    json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})
}

// ─── framing ────────────────────────────────────────────────────────────────

#[test]
fn a_response_with_an_error_object_keeps_its_code_and_message() {
    let parsed =
        rpc::parse_line(r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32000,"message":"sign in"}}"#);
    assert_eq!(
        parsed,
        Some(Incoming::Response {
            id: 4,
            result: Err(rpc::RpcError {
                code: -32000,
                message: "sign in".into()
            })
        })
    );
}

#[test]
fn a_message_with_method_and_id_is_a_request_and_without_id_a_notification() {
    assert_eq!(
        rpc::parse_line(r#"{"jsonrpc":"2.0","id":"a1","method":"x","params":{"k":1}}"#),
        Some(Incoming::Request {
            id: json!("a1"),
            method: "x".into(),
            params: json!({"k": 1})
        })
    );
    assert_eq!(
        rpc::parse_line(r#"{"jsonrpc":"2.0","method":"y"}"#),
        Some(Incoming::Notification {
            method: "y".into(),
            params: json!(null)
        })
    );
}

#[test]
fn log_noise_is_not_a_message() {
    assert_eq!(rpc::parse_line("starting up"), None);
    assert_eq!(rpc::parse_line("[1,2]"), None);
    assert_eq!(rpc::parse_line(""), None);
}

#[test]
fn outgoing_lines_end_in_a_newline_and_echo_the_request_id() {
    let line = rpc::response(&json!("a1"), json!({"ok": true}));
    assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line).unwrap(),
        json!({"jsonrpc": "2.0", "id": "a1", "result": {"ok": true}})
    );
    let line = rpc::request(7, "session/new", json!({}));
    assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line).unwrap(),
        json!({"jsonrpc": "2.0", "id": 7, "method": "session/new", "params": {}})
    );
}

// ─── updates ────────────────────────────────────────────────────────────────

#[test]
fn message_chunks_accumulate_and_confirm_when_the_turn_finishes() {
    let mut t = UpdateTranslator::default();
    assert_eq!(
        t.update(&chunk("Hel")),
        vec![EngineEvent::TextStreaming { text: "Hel".into() }]
    );
    assert_eq!(
        t.update(&chunk("lo")),
        vec![EngineEvent::TextStreaming {
            text: "Hello".into()
        }]
    );
    assert_eq!(
        t.finish(),
        vec![EngineEvent::TextConfirmed {
            text: "Hello".into()
        }]
    );
    assert_eq!(t.last_text(), "Hello");
    assert!(t.finish().is_empty(), "nothing left to confirm");
}

#[test]
fn a_tool_call_confirms_the_text_before_it_and_starts_the_next_message_fresh() {
    let mut t = UpdateTranslator::default();
    t.update(&chunk("Look. "));
    let events = t.update(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read model.py",
        "kind": "read", "status": "pending"}));
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0],
        EngineEvent::TextConfirmed {
            text: "Look. ".into()
        }
    );
    match &events[1] {
        EngineEvent::ToolStarted { id, name, title } => {
            assert_eq!(id, "t1");
            assert_eq!(name, "Read");
            assert_eq!(title.action, ToolAction::ReadFile);
        }
        other => panic!("expected ToolStarted, got {other:?}"),
    }
    assert_eq!(
        t.update(&chunk("Done")),
        vec![EngineEvent::TextStreaming {
            text: "Done".into()
        }]
    );
}

#[test]
fn a_tool_update_finishes_the_row_with_its_text_or_marks_it_failed() {
    let mut t = UpdateTranslator::default();
    t.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "kind": "read"}));
    assert!(
        t.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1",
                         "status": "in_progress"})
        )
        .is_empty(),
        "progress needs no event"
    );
    let done = t.update(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
        "content": [{"type": "content", "content": {"type": "text", "text": "a"}},
                    {"type": "diff", "path": "/p/m.py", "newText": "x"},
                    {"type": "content", "content": {"type": "text", "text": "b"}}]}));
    assert_eq!(
        done,
        vec![EngineEvent::ToolFinished {
            id: "t1".into(),
            output: "a\nChanged /p/m.py\nb".into(),
            is_error: false
        }]
    );
    let failed = t.update(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "failed",
        "rawOutput": "exit 1"}));
    assert_eq!(
        failed,
        vec![EngineEvent::ToolFinished {
            id: "t1".into(),
            output: "exit 1".into(),
            is_error: true
        }]
    );
}

#[test]
fn an_update_for_a_call_never_announced_opens_its_row_first() {
    let mut t = UpdateTranslator::default();
    let events = t.update(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "late", "status": "completed"}));
    assert_eq!(events.len(), 2);
    assert!(matches!(&events[0], EngineEvent::ToolStarted { id, .. } if id == "late"));
    assert!(matches!(&events[1], EngineEvent::ToolFinished { id, .. } if id == "late"));
}

#[test]
fn thinking_opens_once_and_closes_when_the_message_starts() {
    let mut t = UpdateTranslator::default();
    let thought = json!({"sessionUpdate": "agent_thought_chunk",
                         "content": {"type": "text", "text": "hm"}});
    assert_eq!(t.update(&thought), vec![EngineEvent::ThinkingStarted]);
    assert!(t.update(&thought).is_empty());
    assert_eq!(
        t.update(&chunk("A")),
        vec![
            EngineEvent::ThinkingFinished,
            EngineEvent::TextStreaming { text: "A".into() }
        ]
    );
}

#[test]
fn updates_the_chat_has_no_row_for_produce_no_events() {
    let mut t = UpdateTranslator::default();
    for kind in [
        "plan",
        "available_commands_update",
        "usage_update",
        "mystery",
    ] {
        assert!(
            t.update(&json!({"sessionUpdate": kind})).is_empty(),
            "{kind}"
        );
    }
}

// ─── permission questions ───────────────────────────────────────────────────

#[test]
fn a_permission_request_becomes_a_question_with_the_command_in_full() {
    let request = UpdateTranslator::default()
        .permission_request(
            "100",
            &json!({"sessionId": "s", "toolCall": {"toolCallId": "p1", "title": "Run it",
                 "rawInput": {"command": "rm -rf build"}},
                "options": [
                    {"optionId": "a", "name": "Allow once", "kind": "allow_once"},
                    {"optionId": "b", "name": "Always", "kind": "allow_always"},
                    {"optionId": "c", "name": "Reject", "kind": "reject_once"}]}),
        )
        .expect("a request with options");
    assert_eq!(request.request_id, "100");
    assert_eq!(request.title, "Run it");
    assert_eq!(request.detail, "rm -rf build");
    assert_eq!(
        request.choices,
        vec![
            PermissionChoice {
                id: "a".into(),
                label: "Allow once".into(),
                allows: true
            },
            PermissionChoice {
                id: "b".into(),
                label: "Always".into(),
                allows: true
            },
            PermissionChoice {
                id: "c".into(),
                label: "Reject".into(),
                allows: false
            },
        ]
    );
}

#[test]
fn a_permission_request_without_options_asks_nothing() {
    let t = UpdateTranslator::default();
    assert!(
        t.permission_request("1", &json!({"toolCall": {}, "options": []}))
            .is_none()
    );
    assert!(
        t.permission_request("1", &json!({"toolCall": {}}))
            .is_none()
    );
}

// ─── commands ───────────────────────────────────────────────────────────────

#[test]
fn a_command_line_splits_on_spaces_and_honors_quotes() {
    assert_eq!(
        command::split(r#"gemini --flag  "two words" 'a b' c\ d"#),
        Some(
            ["gemini", "--flag", "two words", "a b", "c d"]
                .map(String::from)
                .to_vec()
        )
    );
    assert_eq!(command::split("   "), Some(vec![]));
    assert_eq!(command::split(r#"a "b"#), None, "an open quote is an error");
    assert_eq!(command::split(r#"a """#), Some(vec!["a".into(), "".into()]));
}

fn settings_with(agent: &str, command: Option<&str>) -> Settings {
    Settings {
        acp_agent: agent.into(),
        acp_command: command.map(String::from),
        ..Settings::default()
    }
}

#[test]
fn a_custom_command_that_is_not_installed_says_so_plainly() {
    let env = std::collections::HashMap::from([("PATH".to_string(), "/nonexistent".to_string())]);
    let result = command::resolve_in(&settings_with("custom", Some("no-such-agent --acp")), &env);
    assert_eq!(
        result,
        Err(Unavailable(
            "no-such-agent is not installed: \"no-such-agent\" was not found.".into()
        ))
    );
}

#[test]
fn an_empty_or_broken_custom_command_is_unavailable() {
    let env = std::collections::HashMap::new();
    assert!(command::resolve_in(&settings_with("custom", None), &env).is_err());
    assert!(command::resolve_in(&settings_with("custom", Some("   ")), &env).is_err());
    let quote = command::resolve_in(&settings_with("custom", Some("a \"b")), &env);
    assert_eq!(
        quote,
        Err(Unavailable(
            "The command has an unclosed quote. Check it and try again.".into()
        ))
    );
}

#[test]
fn a_preset_that_is_missing_names_its_install_step() {
    let env = std::collections::HashMap::from([("PATH".to_string(), "/nonexistent".to_string())]);
    let result = command::resolve_in(&settings_with("gemini", None), &env);
    assert_eq!(
        result,
        Err(Unavailable(
            "Gemini CLI is not installed: \"gemini\" was not found. Install it with npm install -g @google/gemini-cli.".into()
        ))
    );
}

/// A `gemini` stub whose `--help` prints `help`, on its own PATH.
fn gemini_with_help(
    help: &str,
) -> (
    tempfile::TempDir,
    std::path::PathBuf,
    std::collections::HashMap<String, String>,
) {
    let temp = tempfile::tempdir().unwrap();
    let program = temp.path().join("gemini");
    std::fs::write(&program, format!("#!/bin/sh\necho '{help}'\n")).unwrap();
    let mut perms = std::fs::metadata(&program).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&program, perms).unwrap();
    let env =
        std::collections::HashMap::from([("PATH".to_string(), temp.path().display().to_string())]);
    (temp, program, env)
}

#[test]
fn the_gemini_preset_uses_acp_when_help_lists_it() {
    let (_temp, program, env) =
        gemini_with_help("  --acp  Start in ACP mode  --experimental-acp  old");
    let argv = command::resolve_in(&settings_with("gemini", None), &env).unwrap();
    assert_eq!(
        argv,
        vec![program.display().to_string(), "--acp".to_string()]
    );
}

#[test]
fn the_gemini_preset_falls_back_to_the_experimental_flag_when_help_lacks_acp() {
    let (_temp, program, env) = gemini_with_help("  --experimental-acp  Start in ACP mode");
    let argv = command::resolve_in(&settings_with("gemini", None), &env).unwrap();
    assert_eq!(
        argv,
        vec![
            program.display().to_string(),
            "--experimental-acp".to_string()
        ]
    );
}

const ONE_OPTION: fn() -> serde_json::Value =
    || json!([{"optionId": "a", "name": "Allow once", "kind": "allow_once"}]);

#[test]
fn a_sparse_request_takes_its_title_and_command_from_the_tool_call_it_names() {
    let mut t = UpdateTranslator::default();
    t.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "t9",
        "title": "Run build", "kind": "execute",
        "rawInput": {"command": "make all"}}));
    let request = t
        .permission_request(
            "7",
            &json!({"toolCall": {"toolCallId": "t9"}, "options": ONE_OPTION()}),
        )
        .unwrap();
    assert_eq!(request.title, "Run build");
    assert_eq!(request.detail, "make all");
}

#[test]
fn a_request_with_no_title_shows_what_kind_of_action_it_is_and_its_input() {
    let t = UpdateTranslator::default();
    let request = t
        .permission_request(
            "7",
            &json!({"toolCall": {"toolCallId": "x", "kind": "delete",
                "rawInput": {"path": "/tmp/a"}}, "options": ONE_OPTION()}),
        )
        .unwrap();
    assert_eq!(request.title, "Delete files");
    assert_eq!(request.detail, r#"{"path":"/tmp/a"}"#);
}

#[test]
fn a_request_that_says_nothing_still_says_so_and_lists_the_files_it_names() {
    let t = UpdateTranslator::default();
    let bare = t
        .permission_request("7", &json!({"toolCall": {}, "options": ONE_OPTION()}))
        .unwrap();
    assert_eq!(bare.title, "An action the agent did not describe");
    let located = t
        .permission_request(
            "7",
            &json!({"toolCall": {"kind": "edit",
                "locations": [{"path": "/p/model.py"}, {"path": "/p/b.py"}]},
                "options": ONE_OPTION()}),
        )
        .unwrap();
    assert_eq!(located.title, "Change files");
    assert_eq!(located.detail, "/p/model.py\n/p/b.py");
}

#[test]
fn a_gemini_that_never_answers_help_ends_with_a_plain_message_and_is_killed() {
    let temp = tempfile::tempdir().unwrap();
    let program = temp.path().join("gemini");
    let started = temp.path().join("started");
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\n: > {}\nwhile :; do :; done\n",
            started.display()
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&program).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&program, perms).unwrap();
    let env =
        std::collections::HashMap::from([("PATH".to_string(), temp.path().display().to_string())]);
    let began = std::time::Instant::now();
    let error = command::resolve_with(
        &settings_with("gemini", None),
        &env,
        std::time::Duration::from_millis(400),
    )
    .unwrap_err();
    assert!(started.exists(), "the probe did run");
    assert!(began.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(
        error.0,
        "Gemini CLI did not answer \"gemini --help\" within 1 second."
    );
}
