//! One ACP turn: spawn the agent, handshake, open or load the session, send
//! the prompt, and fold what the agent reports into [`EngineEvent`]s until
//! the prompt answers. Permission requests surface as events and wait for the
//! app's answer.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt as _;
use tokio::process::ChildStdin;
use tokio::sync::{mpsc, watch};

use crate::agent::acp::rpc::{self, Incoming, METHOD_NOT_FOUND, RpcError, RpcId};
use crate::agent::acp::translate::UpdateTranslator;
use crate::agent::session::{
    EngineEvent, PermissionAnswer, SystemRow, TurnOutcome, is_authentication_error,
};
use crate::processes::{Line, RunningProcess, spawn_streaming_piped};

/// How long a cancelled prompt may take to answer before the process is
/// interrupted.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

/// How long the agent gets to exit after its input closes.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// How long an agent gets to start and open its session.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// The protocol version this client speaks.
const PROTOCOL_VERSION: i64 = 1;

/// Everything one ACP turn needs.
pub struct AcpTurn<'a> {
    pub root: &'a Path,
    /// The agent's argv, program first.
    pub argv: &'a [String],
    pub env: &'a [(String, String)],
    /// The agent's name for failure messages.
    pub agent_name: &'a str,
    /// The turn's prompt text.
    pub prompt: &'a str,
    /// The instructions that go ahead of the prompt in a new session.
    pub system_prompt: &'a str,
    /// Attachments the prompt names, sent as file links.
    pub images: &'a [PathBuf],
    /// The stored session to load, when the agent can.
    pub resume_sid: Option<&'a str>,
    pub events: &'a mpsc::Sender<EngineEvent>,
    pub cancel: &'a mut watch::Receiver<bool>,
    pub answers: &'a mut mpsc::Receiver<PermissionAnswer>,
    pub pid: &'a Mutex<Option<u32>>,
    /// How long `initialize` and `session/new` may take together.
    pub handshake_timeout: Duration,
    pub log: Option<std::fs::File>,
}

/// A running agent and the conversation open in it.
struct Connection {
    proc: RunningProcess,
    stdin: ChildStdin,
    next_id: i64,
    session_id: String,
    can_load: bool,
    /// What the process was started with; a different launch needs a new one.
    key: String,
}

/// The agent a chat keeps between turns.
#[derive(Default)]
pub struct Slot {
    conn: Option<Connection>,
    /// A process that was running is gone: the next turn says so.
    lost: bool,
}

impl Slot {
    /// Whether an agent process is being kept.
    pub fn is_open(&self) -> bool {
        self.conn.is_some()
    }
}

/// How the turn ended, and the session it ran in.
pub struct AcpResult {
    pub outcome: TurnOutcome,
    pub session_id: Option<String>,
    pub stderr: String,
}

enum Phase {
    /// Waiting for the `initialize` response.
    Initializing(i64),
    /// Waiting for `session/new` or `session/load`.
    Opening { id: i64, loading: bool },
    /// Waiting for the `session/prompt` response.
    Prompting(i64),
}

/// What the loop saw next.
enum Step {
    Line(Option<Line>),
    Cancel,
    CancelClosed,
    Answer(Option<PermissionAnswer>),
    Grace,
    Handshake,
}

/// Run one turn. `save_session` is called with each session id the moment it
/// is known.
pub async fn run(
    slot: &mut Slot,
    mut turn: AcpTurn<'_>,
    mut save_session: impl FnMut(&str),
) -> AcpResult {
    let key = format!("{}\u{0}{}", turn.argv.join("\u{1}"), turn.root.display());
    let mut reused = None;
    if let Some(mut conn) = slot.conn.take() {
        // a receiver that already has the exit status must not be polled again
        let exited = !matches!(
            conn.proc.exit_status.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        slot.lost = true;
        if exited {
            drop(conn);
        } else if conn.key == key {
            slot.lost = false;
            reused = Some(conn);
        } else {
            end_connection(conn).await;
        }
    }
    if reused.is_none() && std::mem::take(&mut slot.lost) {
        let _ = turn
            .events
            .send(EngineEvent::System {
                row: SystemRow::AgentRestarted,
            })
            .await;
    }
    let resumed = reused.is_some();
    let (mut proc, mut stdin, mut next_id, mut session_id, mut can_load) = match reused {
        Some(conn) => {
            let Connection {
                mut proc,
                stdin,
                next_id,
                session_id,
                can_load,
                ..
            } = conn;
            // anything the agent said between turns belongs to no prompt
            while proc.lines.try_recv().is_ok() {}
            (proc, stdin, next_id, Some(session_id), can_load)
        }
        None => match spawn_streaming_piped(turn.argv, turn.root, turn.env) {
            Ok((proc, stdin)) => (proc, stdin, 1, None, false),
            Err(error) => {
                return AcpResult {
                    outcome: TurnOutcome::StartFailed {
                        error: error.to_string(),
                    },
                    session_id: None,
                    stderr: String::new(),
                };
            }
        },
    };
    *turn.pid.lock().unwrap_or_else(|e| e.into_inner()) = Some(proc.pid);

    let mut translator = UpdateTranslator::default();
    // permission request id → the agent's rpc id
    let mut pending: HashMap<String, (RpcId, Vec<String>)> = HashMap::new();
    let mut cancel_requested = false;
    let mut cancel_alive = true;
    let mut grace: Option<tokio::time::Instant> = None;
    let mut outcome: Option<TurnOutcome> = None;
    let mut failure: Option<(String, bool)> = None;
    // the process is still fit for another prompt
    let mut healthy = true;

    let mut alive = true;
    let mut handshake: Option<tokio::time::Instant> = None;
    let mut phase;
    if resumed {
        let sid = session_id.clone().unwrap_or_default();
        let _ = turn
            .events
            .send(EngineEvent::Started {
                session_id: Some(sid.clone()),
            })
            .await;
        phase = Phase::Prompting(next_id);
        let line = rpc::request(
            next_id,
            "session/prompt",
            json!({"sessionId": sid, "prompt": prompt_blocks(&turn, false)}),
        );
        next_id += 1;
        alive = send(&mut stdin, &mut turn.log, &line).await;
        if *turn.cancel.borrow() {
            // the stop came before the prompt could go
            healthy = false;
            cancel_requested = true;
            proc.interrupt();
        }
    } else {
        let init = rpc::request(
            next_id,
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "clientCapabilities": {},
                "clientInfo": {"name": "cad-studio", "title": "CAD Studio", "version": env!("CARGO_PKG_VERSION")},
            }),
        );
        phase = Phase::Initializing(next_id);
        handshake = Some(tokio::time::Instant::now() + turn.handshake_timeout);
        next_id += 1;
        alive = send(&mut stdin, &mut turn.log, &init).await;
        if *turn.cancel.borrow() {
            healthy = false;
            cancel_requested = true;
            proc.interrupt();
        }
    }

    while alive {
        let step = tokio::select! {
            line = proc.lines.recv() => Step::Line(line),
            changed = turn.cancel.changed(), if cancel_alive => match changed {
                Ok(()) => Step::Cancel,
                Err(_) => Step::CancelClosed,
            },
            answer = turn.answers.recv(), if !pending.is_empty() => Step::Answer(answer),
            _ = sleep_until(grace), if grace.is_some() => Step::Grace,
            _ = sleep_until(handshake), if handshake.is_some() => Step::Handshake,
        };
        match step {
            Step::CancelClosed => cancel_alive = false,
            Step::Handshake => {
                let secs = turn.handshake_timeout.as_secs().max(1);
                let unit = if secs == 1 { "second" } else { "seconds" };
                failure = Some((
                    format!(
                        "{} did not finish starting within {secs} {unit}.",
                        turn.agent_name
                    ),
                    false,
                ));
                healthy = false;
                break;
            }
            Step::Grace => {
                grace = None;
                healthy = false;
                proc.interrupt();
            }
            Step::Cancel => {
                if !*turn.cancel.borrow_and_update() {
                    continue;
                }
                if cancel_requested {
                    // a second Stop: the agent had its chance
                    healthy = false;
                    proc.kill();
                    continue;
                }
                cancel_requested = true;
                match (&phase, &session_id) {
                    (Phase::Prompting(_), Some(sid)) => {
                        let note = rpc::notification("session/cancel", json!({"sessionId": sid}));
                        send(&mut stdin, &mut turn.log, &note).await;
                        for (_, (rpc_id, _)) in pending.drain() {
                            let reply = rpc::response(
                                &rpc_id,
                                json!({"outcome": {"outcome": "cancelled"}}),
                            );
                            send(&mut stdin, &mut turn.log, &reply).await;
                        }
                        grace = Some(tokio::time::Instant::now() + CANCEL_GRACE);
                    }
                    _ => {
                        healthy = false;
                        proc.interrupt();
                    }
                }
            }
            Step::Answer(None) => {}
            Step::Answer(Some(answer)) => {
                let Some((rpc_id, offered)) = pending.remove(&answer.request_id) else {
                    continue;
                };
                // only an option the agent offered can be selected
                let outcome = match answer.option_id.filter(|id| offered.contains(id)) {
                    Some(option) => json!({"outcome": "selected", "optionId": option}),
                    None => json!({"outcome": "cancelled"}),
                };
                let reply = rpc::response(&rpc_id, json!({ "outcome": outcome }));
                send(&mut stdin, &mut turn.log, &reply).await;
            }
            Step::Line(None) => break,
            Step::Line(Some(Line::Stderr(_))) => {}
            Step::Line(Some(Line::Stdout(line))) => {
                if let Some(log) = turn.log.as_mut() {
                    let _ = writeln!(log, "{line}");
                }
                let Some(message) = rpc::parse_line(&line) else {
                    continue;
                };
                match message {
                    Incoming::Notification { method, params } => {
                        // a loaded session replays its history first; the
                        // chat already holds it
                        let live = matches!(phase, Phase::Prompting(_));
                        if method == "session/update"
                            && live
                            && let Some(update) = params.get("update")
                        {
                            for event in translator.update(update) {
                                let _ = turn.events.send(event).await;
                            }
                        }
                    }
                    Incoming::Request { id, method, params } => {
                        if method == "session/request_permission" {
                            let key = id.to_string();
                            match translator.permission_request(&key, &params) {
                                Some(request) if !cancel_requested => {
                                    let offered =
                                        request.choices.iter().map(|c| c.id.clone()).collect();
                                    pending.insert(key, (id, offered));
                                    let _ = turn
                                        .events
                                        .send(EngineEvent::PermissionRequested(request))
                                        .await;
                                }
                                _ => {
                                    let reply = rpc::response(
                                        &id,
                                        json!({"outcome": {"outcome": "cancelled"}}),
                                    );
                                    send(&mut stdin, &mut turn.log, &reply).await;
                                }
                            }
                        } else {
                            let reply = rpc::error_response(
                                &id,
                                METHOD_NOT_FOUND,
                                "The client does not support this method.",
                            );
                            send(&mut stdin, &mut turn.log, &reply).await;
                        }
                    }
                    Incoming::Response { id, result } => {
                        let step = on_response(
                            &mut phase,
                            id,
                            result,
                            Context {
                                resume_sid: turn.resume_sid,
                                can_load: &mut can_load,
                                session_id: &mut session_id,
                            },
                        );
                        let mut to_send: Vec<(String, Value)> = Vec::new();
                        match step {
                            Response::Ignore => {}
                            Response::Open => {
                                let loading =
                                    can_load && turn.resume_sid.is_some() && session_id.is_none();
                                let (method, mut params) = (
                                    if loading {
                                        "session/load"
                                    } else {
                                        "session/new"
                                    },
                                    json!({"cwd": turn.root, "mcpServers": []}),
                                );
                                if loading {
                                    params["sessionId"] = json!(turn.resume_sid);
                                    session_id = turn.resume_sid.map(str::to_string);
                                }
                                phase = Phase::Opening {
                                    id: next_id,
                                    loading,
                                };
                                to_send.push((method.to_string(), params));
                            }
                            Response::Opened { fresh } => {
                                let sid = session_id.clone().unwrap_or_default();
                                save_session(&sid);
                                let _ = turn
                                    .events
                                    .send(EngineEvent::Started {
                                        session_id: Some(sid.clone()),
                                    })
                                    .await;
                                phase = Phase::Prompting(next_id);
                                handshake = None;
                                to_send.push((
                                    "session/prompt".to_string(),
                                    json!({
                                        "sessionId": sid,
                                        "prompt": prompt_blocks(&turn, fresh),
                                    }),
                                ));
                            }
                            Response::LoadFailed => {
                                session_id = None;
                                phase = Phase::Opening {
                                    id: next_id,
                                    loading: false,
                                };
                                to_send.push((
                                    "session/new".to_string(),
                                    json!({"cwd": turn.root, "mcpServers": []}),
                                ));
                            }
                            Response::Stopped(reason) => {
                                for event in translator.finish() {
                                    let _ = turn.events.send(event).await;
                                }
                                outcome = Some(stop_outcome(&reason, &session_id, &translator));
                                break;
                            }
                            Response::Failed { message, auth } => {
                                failure = Some((message, auth));
                                for event in translator.finish() {
                                    let _ = turn.events.send(event).await;
                                }
                                break;
                            }
                        }
                        for (method, params) in to_send {
                            let line = rpc::request(next_id, &method, params);
                            next_id += 1;
                            alive = send(&mut stdin, &mut turn.log, &line).await;
                        }
                    }
                }
            }
        }
    }

    let kept = healthy && alive && failure.is_none() && outcome.is_some() && session_id.is_some();
    let sid = session_id.clone();
    let (status, stderr) = if kept {
        slot.conn = Some(Connection {
            proc,
            stdin,
            next_id,
            session_id: sid.clone().unwrap_or_default(),
            can_load,
            key,
        });
        (None, String::new())
    } else {
        // a broken or interrupted conversation: reap the agent
        slot.lost = resumed || sid.is_some();
        reap(proc, stdin).await
    };

    let outcome = if cancel_requested || *turn.cancel.borrow() {
        TurnOutcome::Cancelled
    } else if let Some(outcome) = outcome {
        outcome
    } else if let Some((message, auth)) = failure {
        let detail = stderr.trim();
        let error = if message.is_empty() {
            detail.to_string()
        } else {
            message
        };
        TurnOutcome::Failed {
            auth: auth || is_authentication_error(&error),
            error,
            exit_code: None,
        }
    } else {
        // the agent went away before it answered the prompt
        let code = status.and_then(|status| status.code());
        let detail = stderr.trim();
        let error = if detail.is_empty() {
            format!("{} stopped before it answered.", turn.agent_name)
        } else {
            detail.to_string()
        };
        TurnOutcome::Failed {
            auth: is_authentication_error(&error),
            error,
            exit_code: code,
        }
    };
    AcpResult {
        outcome,
        session_id,
        stderr,
    }
}

/// Close the agent's input and wait for it, then end it if it lingers.
async fn reap(
    proc: RunningProcess,
    stdin: ChildStdin,
) -> (Option<std::process::ExitStatus>, String) {
    drop(stdin);
    let RunningProcess {
        pid,
        exit_status,
        stderr_text,
        ..
    } = proc;
    let status = match tokio::time::timeout(EXIT_GRACE, exit_status).await {
        Ok(Ok(status)) => Some(status),
        _ => {
            crate::processes::terminate_pid(pid);
            None
        }
    };
    let stderr = tokio::time::timeout(EXIT_GRACE, stderr_text)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    (status, stderr)
}

async fn end_connection(conn: Connection) {
    reap(conn.proc, conn.stdin).await;
}

async fn sleep_until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Write one line to the agent and to the log. `false` when the pipe broke.
async fn send(stdin: &mut ChildStdin, log: &mut Option<std::fs::File>, line: &str) -> bool {
    if let Some(log) = log.as_mut() {
        let _ = write!(log, "> {line}");
    }
    stdin.write_all(line.as_bytes()).await.is_ok() && stdin.flush().await.is_ok()
}

/// The prompt's content blocks: the text, then a link per attachment.
fn prompt_blocks(turn: &AcpTurn<'_>, fresh: bool) -> Value {
    let text = if fresh && !turn.system_prompt.trim().is_empty() {
        format!(
            "{}\n\n---\n\n{}",
            turn.system_prompt.trim_end(),
            turn.prompt
        )
    } else {
        turn.prompt.to_string()
    };
    let mut blocks = vec![json!({"type": "text", "text": text})];
    for image in turn.images {
        let name = image
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        blocks.push(json!({
            "type": "resource_link",
            "uri": format!("file://{}", image.display()),
            "name": name,
        }));
    }
    Value::Array(blocks)
}

struct Context<'a> {
    resume_sid: Option<&'a str>,
    can_load: &'a mut bool,
    session_id: &'a mut Option<String>,
}

/// What a response means for the conversation.
enum Response {
    Ignore,
    /// `initialize` is done: open the session.
    Open,
    /// The session is ready; `fresh` when it is new.
    Opened {
        fresh: bool,
    },
    /// `session/load` was refused: open a new one.
    LoadFailed,
    /// The prompt answered with this stop reason.
    Stopped(String),
    Failed {
        message: String,
        auth: bool,
    },
}

fn on_response(
    phase: &mut Phase,
    id: i64,
    result: Result<Value, RpcError>,
    ctx: Context<'_>,
) -> Response {
    match (&*phase, result) {
        (Phase::Initializing(expected), Ok(value)) if *expected == id => {
            let version = value.get("protocolVersion").and_then(Value::as_i64);
            if version.is_some_and(|version| version != PROTOCOL_VERSION) {
                return Response::Failed {
                    message: format!(
                        "The agent speaks protocol version {}, and this app speaks {PROTOCOL_VERSION}.",
                        version.unwrap_or_default()
                    ),
                    auth: false,
                };
            }
            *ctx.can_load = value
                .pointer("/agentCapabilities/loadSession")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Response::Open
        }
        (
            Phase::Opening {
                id: expected,
                loading,
            },
            Ok(value),
        ) if *expected == id => {
            if *loading {
                Response::Opened { fresh: false }
            } else {
                match value.get("sessionId").and_then(Value::as_str) {
                    Some(sid) => {
                        *ctx.session_id = Some(sid.to_string());
                        Response::Opened { fresh: true }
                    }
                    None => Response::Failed {
                        message: "The agent did not return a session.".into(),
                        auth: false,
                    },
                }
            }
        }
        (
            Phase::Opening {
                id: expected,
                loading: true,
            },
            Err(_),
        ) if *expected == id => {
            let _ = ctx.resume_sid;
            Response::LoadFailed
        }
        (Phase::Prompting(expected), Ok(value)) if *expected == id => Response::Stopped(
            value
                .get("stopReason")
                .and_then(Value::as_str)
                .unwrap_or("end_turn")
                .to_string(),
        ),
        (Phase::Initializing(expected) | Phase::Prompting(expected), Err(error))
            if *expected == id =>
        {
            failed(error)
        }
        (Phase::Opening { id: expected, .. }, Err(error)) if *expected == id => failed(error),
        _ => Response::Ignore,
    }
}

fn failed(error: RpcError) -> Response {
    Response::Failed {
        auth: error.code == -32000 || is_authentication_error(&error.message),
        message: error.message,
    }
}

/// The turn outcome for a prompt's stop reason.
fn stop_outcome(
    reason: &str,
    session_id: &Option<String>,
    translator: &UpdateTranslator,
) -> TurnOutcome {
    match reason {
        "cancelled" => TurnOutcome::Cancelled,
        "refusal" => TurnOutcome::Failed {
            error: "The agent declined to continue.".into(),
            auth: false,
            exit_code: None,
        },
        "max_tokens" | "max_turn_requests" => TurnOutcome::Failed {
            error: "The agent stopped because it reached its limit for one reply.".into(),
            auth: false,
            exit_code: None,
        },
        _ => TurnOutcome::Success {
            session_id: session_id.clone(),
            text: translator.last_text().to_string(),
        },
    }
}
