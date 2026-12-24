//! The session turn state machine: one [`Session::run_turn`] call spawns one
//! agent process, translates its stream-json stdout into [`EngineEvent`]s,
//! tees every raw line to a project log, persists the session id the moment it
//! is learned, and classifies the terminal outcome — transcribed from the
//! vendored AgentSession.swift against the probe's one-content-block event
//! shapes.
//!
//! Event-translation semantics (AgentSession.swift:104-145, 225-262):
//! - `TextStreaming` carries the CURRENT text block's accumulated text; the
//!   accumulation resets at every `content_block_start`, matching upstream's
//!   `streamingID = nil` on block start.
//! - `TextConfirmed` carries one assistant text block verbatim. Reconciling it
//!   with the unconfirmed streaming row (replace the FIRST unconfirmed row,
//!   FIFO — upstream `unconfirmedTextIDs.removeFirst()`) is chat state, so it
//!   belongs to the app. A synthetic API-error assistant block is a text block
//!   like any other and confirms the same way; whether to display it is the
//!   app's call, not the engine's.
//! - Tool rows are keyed by the `tool_use` id present at
//!   `content_block_start`; the assistant snapshot that repeats the block
//!   carries the full input, which upstream uses only to refine the row's
//!   title/preview — the engine has no event for that refinement, so it is a
//!   no-op here. [`EngineEvent::ToolStarted`] carries the block's name
//!   alongside the live title; every `input_json_delta` is forwarded as
//!   [`EngineEvent::ToolInput`]; throttling is the app's job (upstream does
//!   it at 0.15 s).
//! - Thinking blocks open at their `content_block_start` and close at the
//!   matching `content_block_stop` (upstream `startBlock`/`stopBlock`),
//!   redacted thinking included; the token estimate still rides
//!   `system/thinking_tokens`, not `thinking_delta`.
//! - The session id is captured from `system/init` OR `result` and persisted
//!   immediately (upstream `project.save()` on both).
//!
//! Outcome classification (AgentSession.swift:264-303): `Success` only when
//! the result line says `is_error: false`; its text is the last confirmed
//! assistant text, or — only when no text was confirmed this turn — the
//! result text (upstream `finish()`'s `hasText` rule). Failures join the
//! result text, the FULL stderr, and the full stdout when the process exited
//! nonzero, and carry the child's exit code for the app's "(code N)" row.
//! Cancellation is requested-side, not exit-side: a turn whose
//! handle was cancelled ends [`TurnOutcome::Cancelled`] whatever exit code
//! the child reports (upstream `wasInterrupted` is `Task.isCancelled`).
//!
//! The lifecycle dance around single turns is [`Session::send`]
//! (AgentSession.swift:30-102): the argv resumes (with `--fork-session`)
//! only while a session id is stored, and only a RESUMED, uncancelled
//! attempt that errored or produced no result line is classified — over the
//! combined result text + stdout + stderr, case-insensitively. A busy
//! collision waits the retry delay and retries once with resume; a second
//! collision (or a missing session, immediately) clears the stored id,
//! explains itself through a [`EngineEvent::System`] row, and restarts
//! fresh. Auth failures and everything else end the turn where it stands
//! (no retry); a cancel during the retry wait ends the dance with no
//! further spawn.
//!
//! A turn's settings, the engine among them, are decided once when the turn
//! starts ([`Session::turn_settings`]) and every attempt of its dance runs
//! under them: the busy retry resumes the same engine's session even when
//! the picker flips during the wait. Upstream re-reads the engine on every
//! `run()`, the busy retry's included (AgentSession.swift:31, :76); the port
//! departs because the retry resumes a claude session id, which a codex
//! retry could not resume. The decision rides the handle
//! ([`TurnHandle::engine`]), so a caller names the turn by the engine that
//! actually runs it.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use time::OffsetDateTime;
use time::macros::format_description;
use tokio::sync::{mpsc, watch};

use crate::agent::acp;
use crate::agent::claude::{
    PromptCtx, TurnRequest, build_args, build_prompt, environment_bullets, render_system_prompt,
};
use crate::agent::codex::{self, CodexTranslator};
use crate::agent::compact::{CompactPolicy, Compactor, Job};
use crate::agent::guard;
use crate::agent::locator::{self, AgentKind, AgentPath};
use crate::agent::stream_event::{
    ContentBlock, Delta, InnerEvent, ResultEvent, StreamEvent, SystemKind, ToolResultContent,
    parse_line,
};
use crate::agent::tool_summary::{ToolTitle, live_title, summarize};
use crate::parsing::threemf::parse_3mf;
use crate::processes::{Line, RunningProcess, spawn_streaming, tool_environment};
use crate::project::folder;
use crate::project::manifest::Manifest;
use crate::project::materials;
use crate::project::outputs::MissingCtx;
use crate::project::printer;
use crate::project::store::{
    ProjectMetadata, SessionContext, TOLD_UNKNOWN, load_metadata, load_metadata_or_new,
    update_metadata,
};
use crate::settings::Settings;

/// Names an executable to spawn instead of discovering one — the test and
/// embedder seam (same pattern as the registry override in `processes`). The
/// path is never `--version`-validated: a scripted fake reads its scenario
/// from the environment and would treat a probe invocation as a turn. It is
/// still held to the locator's executable-file check, so an override whose
/// file is gone resolves to nothing, as a vanished install does.
pub const TEST_CLAUDE_ENV: &str = "CAD_TEST_CLAUDE";

/// The log-name timestamp (AgentSession.swift:325-333). Upstream formats local
/// time; the port pins UTC because a process-local offset is unavailable once
/// threads exist — the name only needs uniqueness and sortability. Appending
/// on a same-second name collision keeps both turns' lines, where upstream's
/// create-then-open clobbers from offset 0.
/// The agent's Bash timeout: 10 min, Claude Code's maximum.
const AGENT_BASH_TIMEOUT_MS: &str = "600000";

const LOG_TIMESTAMP: &[time::format_description::FormatItem] =
    format_description!("[year]-[month]-[day]T[hour]-[minute]-[second]");

/// How long a busy collision is left to clear before the resume retry
/// (AgentSession.swift:75's 5 s; injectable for tests).
const RETRY_DELAY: Duration = Duration::from_secs(5);

/// Which system chat row the lifecycle dance emits between attempts
/// (upstream appends localized `role: .system` rows, AgentSession.swift:81
/// and :91). The engine has no catalog, so it names the row and the app
/// localizes at its boundary — the ids are the stable contract chat.json
/// rows are keyed against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemRow {
    /// A busy collision escalated to a fresh context.
    BusyFreshContext,
    /// The stored session is gone; the turn restarted fresh.
    MissingSession,
    /// The ACP agent's process was replaced, so it may not remember the chat.
    AgentRestarted,
}

/// One event of a running turn, in arrival order. Rows are identified by ids
/// the app keeps; see the module docs for the translation semantics.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    /// `system/init`: the turn's process is up and streaming.
    Started { session_id: Option<String> },
    /// `system/thinking_tokens`.
    Thinking { estimated_tokens: i64 },
    /// A thinking (or redacted thinking) block opened at
    /// `content_block_start`. One block is open at a time, keyed by the
    /// block index like a tool row.
    ThinkingStarted,
    /// The open thinking block's `content_block_stop` arrived; the duration
    /// the app reports is its own clock over the open interval.
    ThinkingFinished,
    /// A text delta, accumulated over the current text block.
    TextStreaming { text: String },
    /// One authoritative assistant text block.
    TextConfirmed { text: String },
    /// A tool row opened at `content_block_start` (or by an assistant
    /// snapshot the stream never announced). `name` is the `tool_use`
    /// block's tool name; `title` is a [`ToolTitle`] id the app localizes.
    ToolStarted {
        id: String,
        name: String,
        title: ToolTitle,
    },
    /// One `input_json_delta` for the row's accumulating input JSON.
    ToolInput { id: String, partial: String },
    /// A `user` tool result closed the row.
    ToolFinished {
        id: String,
        output: String,
        is_error: bool,
    },
    /// The agent asks the user to allow or refuse an action and waits. The
    /// answer goes back through [`TurnHandle::answer_permission`].
    PermissionRequested(PermissionRequest),
    /// A system chat row the lifecycle dance emits between attempts
    /// (upstream `role: .system`): the busy and missing-session fallback
    /// explanations, as stable [`SystemRow`] ids the app localizes on
    /// receipt. Nothing else in the engine produces one.
    System { row: SystemRow },
    /// The process ended; no further events follow.
    TurnFinished(TurnOutcome),
}

/// A question the agent puts to the user before it acts.
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    /// Names the request in [`TurnHandle::answer_permission`].
    pub request_id: String,
    /// The agent's own description of the action.
    pub title: String,
    /// The command or input in full, when the agent gave one.
    pub detail: String,
    pub choices: Vec<PermissionChoice>,
}

/// One answer the user may pick.
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionChoice {
    pub id: String,
    pub label: String,
    /// The choice lets the action run.
    pub allows: bool,
}

/// The user's reply to a [`PermissionRequest`]; `None` for no choice made
/// (the turn was canceled).
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionAnswer {
    pub request_id: String,
    pub option_id: Option<String>,
}

/// Sends the user's answers to a running turn
/// ([`TurnHandle::answerer`]).
#[derive(Debug, Clone)]
pub struct PermissionAnswerer(mpsc::Sender<PermissionAnswer>);

impl PermissionAnswerer {
    /// See [`TurnHandle::answer_permission`].
    pub fn answer(&self, request_id: &str, option_id: Option<String>) {
        let _ = self.0.try_send(PermissionAnswer {
            request_id: request_id.to_string(),
            option_id,
        });
    }
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq)]
pub enum TurnOutcome {
    Success {
        session_id: Option<String>,
        text: String,
    },
    /// The child's exit code — `None` when no process was ever spawned or
    /// it died without reporting one (signal), `Some(0)` when it exited
    /// clean but the turn still failed (an error result line).
    Failed {
        error: String,
        auth: bool,
        exit_code: Option<i32>,
    },
    /// The agent executable did not resolve for this turn (upstream's
    /// `locator.resolve()` guard, AgentSession.swift:40-50); nothing was
    /// spawned. Re-checked every turn, so an executable that vanishes
    /// mid-session ends the next turn here. Upstream answers with a
    /// `.configureClaude` system row, presents the agent-missing sheet, and
    /// reports the `non-trovato` activity.
    AgentMissing,
    /// The executable resolved but could not be spawned (upstream's
    /// `catch`, AgentSession.swift:98-100: the `impossibile-avviare` row
    /// with `error` as its detail, the `errore-di` activity). `error` is
    /// the OS error text, verbatim.
    StartFailed {
        error: String,
    },
    /// A resume collided with an active writer twice. [`Session::send`]'s
    /// dance absorbs this itself (retry, then a fresh run), so the engine
    /// never emits it; it names the classification for a caller that drives
    /// single [`Session::run_turn`]s and orchestrates its own retry.
    Busy,
    /// The stored session is gone. As [`TurnOutcome::Busy`]: the dance
    /// clears the id and restarts fresh itself, so the engine never emits
    /// it.
    MissingSession,
    Cancelled,
}

/// A running turn: its event stream plus the cancel switch. Dropping the
/// handle drops the event receiver; the turn itself runs to completion
/// either way (the child's pipes are drained by the spawner).
pub struct TurnHandle {
    pub events: mpsc::Receiver<EngineEvent>,
    cancel: watch::Sender<bool>,
    pid: Arc<Mutex<Option<u32>>>,
    engine: AgentKind,
    answers: mpsc::Sender<PermissionAnswer>,
}

impl TurnHandle {
    /// Answer a [`EngineEvent::PermissionRequested`]; `None` refuses to
    /// choose and cancels the request. An answer for a request that is gone
    /// is dropped.
    pub fn answer_permission(&self, request_id: &str, option_id: Option<String>) {
        self.answerer().answer(request_id, option_id);
    }

    /// A copy of the answering switch that outlives borrows of the handle.
    pub fn answerer(&self) -> PermissionAnswerer {
        PermissionAnswerer(self.answers.clone())
    }

    /// The engine every attempt of this turn runs, decided when the turn
    /// started.
    pub fn engine(&self) -> AgentKind {
        self.engine
    }

    /// Request interruption: SIGINT now, SIGTERM after 3 s. Idempotent; a
    /// cancel that races the spawn still lands once the pid is known.
    pub fn cancel(&self) {
        let _ = self.cancel.send(true);
    }

    /// The spawned child's pid, once the process is up.
    pub fn pid(&self) -> Option<u32> {
        *self.pid.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One agent session: the settings and system-prompt template every turn of
/// a project runs with. The turn itself is stateless across calls — resume
/// state lives in the project's metadata, re-read per turn.
#[derive(Clone)]
pub struct Session {
    settings: Settings,
    /// The settings file each turn re-reads when attached (upstream reads
    /// UserDefaults live); `None` = the startup snapshot decides, the
    /// embedder/test seam.
    settings_file: Option<PathBuf>,
    system_template: String,
    retry_delay: Duration,
    /// Idle compaction state, shared by every clone of this session.
    compactor: Arc<Compactor>,
    compact_policy: CompactPolicy,
    /// The ACP agent this session keeps running between turns, shared by
    /// every clone.
    acp: Arc<Mutex<acp::run::Slot>>,
    acp_handshake: Duration,
}

impl Session {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            settings_file: None,
            system_template: String::new(),
            retry_delay: RETRY_DELAY,
            compactor: Arc::default(),
            compact_policy: CompactPolicy::default(),
            acp: Arc::default(),
            acp_handshake: acp::run::HANDSHAKE_TIMEOUT,
        }
    }

    /// How long an ACP agent may take to start and open its session; the
    /// test seam for a silent agent.
    pub fn with_acp_handshake_timeout(mut self, limit: Duration) -> Self {
        self.acp_handshake = limit;
        self
    }

    /// Sets when idle sessions are compacted (production default:
    /// [`CompactPolicy::default`]) — the test seam for the idle timer.
    pub fn with_compact_policy(mut self, policy: CompactPolicy) -> Self {
        self.compact_policy = policy;
        self
    }

    /// Schedule `root`'s stored session for idle compaction
    /// ([`crate::agent::compact`]): every turn's end does this itself; the
    /// app calls it when it opens a project, so a session left large and
    /// idle while the app was closed is compacted before the first turn
    /// needs it. Must be called inside a tokio runtime.
    pub fn arm_idle_compaction(&self, root: &Path) {
        self.compactor.arm(Job {
            root: root.to_path_buf(),
            settings: self.turn_settings(),
            system_template: self.system_template.clone(),
            policy: self.compact_policy,
        });
    }

    /// Sets the `CADSystemPrompt.md` template substituted into
    /// `--append-system-prompt`. Upstream loads it from its app bundle and
    /// passes an empty string when the resource is missing; an engine
    /// `Session` starts in that empty state until the app supplies one.
    pub fn with_system_template(mut self, template: impl Into<String>) -> Self {
        self.system_template = template.into();
        self
    }

    /// Sets the busy-retry wait (production default 5 s) — the test seam for
    /// the one place the dance deliberately idles.
    pub fn with_retry_delay(mut self, delay: Duration) -> Self {
        self.retry_delay = delay;
        self
    }

    /// Attaches the settings file each turn re-reads its settings from (the
    /// production path — the bridge hands the engine settings path in).
    /// Without it the startup snapshot decides every turn, which is what
    /// embedders that own their settings want.
    pub fn with_settings_file(mut self, path: PathBuf) -> Self {
        self.settings_file = Some(path);
        self
    }

    /// The settings the next turn runs with: upstream's
    /// `run()` re-reads every setting live, so flipping the engine picker
    /// mid-conversation changes the engine of the NEXT turn while the
    /// stored session id stays engine-blind. With a settings file attached
    /// ([`Session::with_settings_file`]) this re-reads it, falling back to
    /// the startup snapshot when it cannot load; a missing file reads as a
    /// fresh install (`Settings::load`'s rule).
    pub fn turn_settings(&self) -> Settings {
        match &self.settings_file {
            Some(path) => Settings::load(path).unwrap_or_else(|_| self.settings.clone()),
            None => self.settings.clone(),
        }
    }

    /// Wire one turn's plumbing (event channel, cancel switch, pid cell) and
    /// hand the driver task everything it owns.
    fn launch(&self, root: &Path, req: &TurnRequest) -> (TurnHandle, TurnCtx) {
        let (events_tx, events) = mpsc::channel(256);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (answers_tx, answers_rx) = mpsc::channel(16);
        let pid = Arc::new(Mutex::new(None));
        let settings = self.turn_settings();
        let engine = settings.agent_kind();
        let ctx = TurnCtx {
            root: root.to_path_buf(),
            req: req.clone(),
            settings,
            system_template: self.system_template.clone(),
            retry_delay: self.retry_delay,
            compactor: Arc::clone(&self.compactor),
            compact_policy: self.compact_policy,
            acp: Arc::clone(&self.acp),
            acp_handshake: self.acp_handshake,
            events: events_tx,
            cancel: cancel_rx,
            answers: answers_rx,
            pid: Arc::clone(&pid),
        };
        (
            TurnHandle {
                events,
                cancel: cancel_tx,
                pid,
                engine,
                answers: answers_tx,
            },
            ctx,
        )
    }

    /// Runs one turn: spawn, translate, tee, persist, classify. Returns as
    /// soon as the turn is set up — must be called inside a tokio runtime,
    /// and the events arrive on the handle's channel.
    pub fn run_turn(&mut self, root: &Path, req: &TurnRequest) -> TurnHandle {
        let (handle, ctx) = self.launch(root, req);
        tokio::spawn(single_turn(ctx));
        handle
    }

    /// Runs one turn through the full lifecycle dance
    /// (AgentSession.swift:30-102): resume while a session id is stored,
    /// classify a resumed-and-errored attempt over its combined
    /// result+stdout+stderr text, and on busy/missing fall back to a fresh
    /// run — with the same handle semantics as [`Session::run_turn`]. This
    /// is the API the app drives.
    pub fn send(&mut self, root: &Path, req: &TurnRequest) -> TurnHandle {
        let (handle, ctx) = self.launch(root, req);
        tokio::spawn(full_dance(ctx));
        handle
    }
}

/// Everything one driver task owns; each attempt of the dance reuses the
/// plumbing and the turn's settings while re-reading the project state it
/// needs.
struct TurnCtx {
    root: PathBuf,
    req: TurnRequest,
    /// The turn's settings, decided at its start ([`Session::turn_settings`]).
    settings: Settings,
    system_template: String,
    retry_delay: Duration,
    compactor: Arc<Compactor>,
    compact_policy: CompactPolicy,
    acp: Arc<Mutex<acp::run::Slot>>,
    acp_handshake: Duration,
    events: mpsc::Sender<EngineEvent>,
    cancel: watch::Receiver<bool>,
    answers: mpsc::Receiver<PermissionAnswer>,
    pid: Arc<Mutex<Option<u32>>>,
}

impl TurnCtx {
    /// Schedule the idle compaction that follows this turn.
    fn arm_compaction(&self) {
        self.compactor.arm(Job {
            root: self.root.clone(),
            settings: self.settings.clone(),
            system_template: self.system_template.clone(),
            policy: self.compact_policy,
        });
    }
}

/// The per-attempt translation state plus the metadata base it persists
/// session ids into.
struct TurnDriver {
    root: PathBuf,
    state: TurnState,
    events: mpsc::Sender<EngineEvent>,
}

/// Per-turn translation state (the mutable half of AgentSession).
struct TurnState {
    /// The engine this attempt runs: the turn's ([`TurnHandle::engine`]).
    engine: AgentKind,
    /// The codex line translator, reset per attempt like upstream's
    /// (`translator = CodexTranslator()`); unused on claude attempts.
    translator: CodexTranslator,
    session_id: Option<String>,
    /// The current text block's accumulated stream text.
    streaming_text: String,
    /// `content_block_start`'s index → the tool_use id announced there.
    tool_ids: HashMap<i64, String>,
    /// The open thinking block's index (upstream `thinkingIndex`).
    thinking_index: Option<i64>,
    /// Tool ids a row exists for.
    seen_tools: HashSet<String>,
    has_confirmed_text: bool,
    last_confirmed_text: String,
    turn_result: Option<ResultEvent>,
    /// Every stdout line newline-joined, for failure details.
    stdout_text: String,
}

/// One finished attempt: its classified outcome plus the raw text the
/// dance's busy/missing guards read (upstream classifies over the result
/// line's text joined with the process's whole output).
struct Attempt {
    outcome: TurnOutcome,
    turn_result: Option<ResultEvent>,
    stdout: String,
    stderr: String,
}

impl Attempt {
    /// A turn that never produced a stream to classify.
    fn failed(error: impl Into<String>) -> Self {
        Self::ended(TurnOutcome::Failed {
            error: error.into(),
            auth: false,
            exit_code: None,
        })
    }

    /// A turn that ended with `outcome` before producing a stream.
    fn ended(outcome: TurnOutcome) -> Self {
        Self {
            outcome,
            turn_result: None,
            stdout: String::new(),
            stderr: String::new(),
        }
    }
}

/// [`Session::run_turn`]'s driver: one attempt, then its terminal event,
/// as the project's only session writer — any idle compaction is preempted
/// first, and the turn's end arms the next one.
async fn single_turn(mut ctx: TurnCtx) {
    let session = ctx.compactor.preempt(&ctx.root).await;
    single_attempt(&mut ctx).await;
    drop(session);
    ctx.arm_compaction();
}

async fn single_attempt(ctx: &mut TurnCtx) {
    let metadata = load_metadata_or_new(&ctx.root);
    let resume_sid = metadata.session_id.clone();
    let attempt = run_attempt(ctx, resume_sid.as_deref()).await;
    let _ = ctx
        .events
        .send(EngineEvent::TurnFinished(attempt.outcome))
        .await;
}

/// [`Session::send`]'s driver — the full turn dance
/// (AgentSession.swift:30-102). Each iteration is one `run()` invocation:
/// resume while allowed AND stored, classify a resumed, uncancelled,
/// errored-or-barren attempt, and either continue the dance or emit the
/// terminal outcome exactly once. Like [`single_turn`], the dance is the
/// project's only session writer while it runs.
async fn full_dance(mut ctx: TurnCtx) {
    let session = ctx.compactor.preempt(&ctx.root).await;
    dance(&mut ctx).await;
    drop(session);
    ctx.arm_compaction();
}

async fn dance(ctx: &mut TurnCtx) {
    let mut attempt_no = 0;
    let mut allows_resume = true;
    loop {
        let metadata = load_metadata_or_new(&ctx.root);
        let resume_sid = if allows_resume {
            metadata.session_id
        } else {
            None
        };
        let attempt = run_attempt(ctx, resume_sid.as_deref()).await;

        // the guards (AgentSession.swift:72/87 + 306/312): only an attempt
        // that actually resumed, was not cancelled, and errored or produced
        // no result line is classified — a successful turn's stderr noise is
        // carried unheard
        if resume_sid.is_some()
            && !matches!(attempt.outcome, TurnOutcome::Cancelled)
            && attempt
                .turn_result
                .as_ref()
                .is_none_or(|result| result.is_error)
        {
            let combined = combined_text(&attempt);
            if is_busy_session(&combined) {
                if attempt_no == 0 {
                    // leave the collision to clear, then retry once — but a
                    // cancel during the wait ends the dance with no further
                    // spawn
                    let cancelled = tokio::select! {
                        changed = ctx.cancel.changed() => match changed {
                            Ok(()) => *ctx.cancel.borrow_and_update(),
                            // the handle is gone: no cancel can arrive, so
                            // the wait simply runs out
                            Err(_) => {
                                tokio::time::sleep(ctx.retry_delay).await;
                                false
                            }
                        },
                        _ = tokio::time::sleep(ctx.retry_delay) => false,
                    };
                    if cancelled {
                        let _ = ctx
                            .events
                            .send(EngineEvent::TurnFinished(TurnOutcome::Cancelled))
                            .await;
                        return;
                    }
                    attempt_no = 1;
                    continue;
                }
                clear_session_id(&ctx.root);
                let _ = ctx
                    .events
                    .send(EngineEvent::System {
                        row: SystemRow::BusyFreshContext,
                    })
                    .await;
                allows_resume = false;
                continue;
            }
            if is_missing_session(&combined) {
                clear_session_id(&ctx.root);
                let _ = ctx
                    .events
                    .send(EngineEvent::System {
                        row: SystemRow::MissingSession,
                    })
                    .await;
                allows_resume = false;
                continue;
            }
        }

        let _ = ctx
            .events
            .send(EngineEvent::TurnFinished(attempt.outcome))
            .await;
        return;
    }
}

/// One attempt, keeping what the session has heard of the project's printer.
/// Only a turn that succeeds shows that the agent got what was sent, so from
/// the moment a printer line goes out until then it is stored as unknown, and
/// the next turn sends the news again.
async fn run_attempt(ctx: &mut TurnCtx, resume_sid: Option<&str>) -> Attempt {
    let metadata = load_metadata_or_new(&ctx.root);
    let told = told_now(&ctx.root, &metadata);
    // a new session reads the printer in its system prompt
    let news = resume_sid.and_then(|_| printer_news(&ctx.root, &ctx.settings, &metadata));
    let line = (!told.is_empty()).then_some(told);
    if news.is_some() || resume_sid.is_none() {
        let _ = update_metadata(&ctx.root, |metadata| {
            metadata.printer_told =
                (news.is_some() || line.is_some()).then(|| TOLD_UNKNOWN.to_string());
        });
    }
    let attempt = run_agent(ctx, resume_sid, news.as_deref()).await;
    if matches!(attempt.outcome, TurnOutcome::Success { .. }) {
        let _ = update_metadata(&ctx.root, |metadata| metadata.printer_told = line);
    }
    attempt
}

/// One spawned attempt: setup, spawn, translate, tee, persist, classify —
/// everything a single upstream `run()` does short of emitting a terminal
/// event. `resume_sid` is the id the argv resumes (None = fresh); the
/// metadata the attempt persists into is re-read from disk here; the
/// settings, engine included, are the turn's.
async fn run_agent(ctx: &mut TurnCtx, resume_sid: Option<&str>, news: Option<&str>) -> Attempt {
    let settings = ctx.settings.clone();
    let engine = settings.agent_kind();
    let mut driver = TurnDriver::new(&ctx.root, engine, ctx.events.clone());

    if engine == AgentKind::Acp {
        return run_acp_attempt(ctx, &settings, resume_sid, news).await;
    }
    let Some(executable) = resolve_executable(engine, &settings) else {
        return Attempt::ended(TurnOutcome::AgentMissing);
    };

    let prompt = turn_prompt(ctx, &settings, news);
    let (argv, env) = command_line(
        &executable,
        &ctx.root,
        &settings,
        &ctx.system_template,
        &prompt,
        &ctx.req.images,
        resume_sid,
    );

    if let Err(error) = guard::check_agent_launch(&argv) {
        return Attempt::ended(TurnOutcome::StartFailed { error });
    }
    let mut proc = match spawn_streaming(&argv, &ctx.root, &env) {
        Ok(proc) => proc,
        Err(error) => {
            return Attempt::ended(TurnOutcome::StartFailed {
                error: error.to_string(),
            });
        }
    };
    *ctx.pid.lock().unwrap_or_else(|e| e.into_inner()) = Some(proc.pid);
    // a cancel that arrived before the pid was published still lands
    if *ctx.cancel.borrow() {
        proc.interrupt();
    }
    let mut log = open_log(&ctx.root);

    // One branch per source: a stdout line to translate, or a cancel signal.
    // The cancel arm only flags; proc is touched after the select's futures
    // are gone, so the borrows never overlap.
    enum Step {
        Line(Option<Line>),
        Cancel,
        CancelChannelClosed,
    }
    let mut cancel_alive = true;
    loop {
        let step = tokio::select! {
            line = proc.lines.recv() => Step::Line(line),
            changed = ctx.cancel.changed(), if cancel_alive => match changed {
                Ok(()) => Step::Cancel,
                Err(_) => Step::CancelChannelClosed,
            },
        };
        match step {
            Step::Cancel => {
                if *ctx.cancel.borrow_and_update() {
                    proc.interrupt();
                }
            }
            // the handle is gone: no further cancel can arrive, stop polling
            Step::CancelChannelClosed => cancel_alive = false,
            Step::Line(Some(Line::Stdout(line))) => {
                if let Some(log) = log.as_mut() {
                    let _ = writeln!(log, "{line}");
                }
                driver.state.stdout_text.push_str(&line);
                driver.state.stdout_text.push('\n');
                driver.on_stdout_line(&line).await;
            }
            Step::Line(Some(Line::Stderr(_))) => {}
            Step::Line(None) => break,
        }
    }

    let RunningProcess {
        stderr_text,
        exit_status,
        ..
    } = proc;
    let stderr = stderr_text.await.unwrap_or_default();
    let Ok(status) = exit_status.await else {
        // only reachable when the spawner's reader task itself died: no
        // detail to show, the app's code-less failure row says it all
        return Attempt::failed("");
    };
    let interrupted = *ctx.cancel.borrow();
    let outcome = if interrupted {
        TurnOutcome::Cancelled
    } else {
        outcome(&driver.state, &stderr, status.code())
    };
    Attempt {
        outcome,
        turn_result: driver.state.turn_result,
        stdout: driver.state.stdout_text,
        stderr,
    }
}

/// The turn's prompt as sent: the user's text plus the attachment list and
/// the notes about outputs a previous build left missing.
fn turn_prompt(ctx: &TurnCtx, settings: &Settings, news: Option<&str>) -> String {
    // the missing-output note needs the parts count from the parsed 3MF and
    // a manifest that only counts when it loads
    let output_dir = folder::output_dir(&ctx.root);
    let parts_count = std::fs::read(output_dir.join(folder::MODEL_3MF))
        .ok()
        .and_then(|bytes| parse_3mf(&bytes).ok())
        .map_or(0, |parts| parts.len());
    let manifest = Manifest::load(&output_dir.join(folder::MANIFEST)).ok();
    let metadata = load_metadata_or_new(&ctx.root);
    let missing = MissingCtx {
        project_root: &ctx.root,
        output_dir: &output_dir,
        parts_count,
        printer_model: (metadata.printer.as_ref())
            .map(|printer| printer.name.as_str())
            .or(settings.printer_model.as_deref()),
        manifest: manifest.as_ref(),
    };
    let python_display = crate::python::env::versions_display();
    let environment = environment_bullets(&ctx.root, &python_display);
    build_prompt(&ctx.req, &missing, news, &environment)
}

/// What a resumed session has yet to hear about the project's printer: it was
/// told `told`, and the printer now reads `now` (empty for none).
fn printer_news(root: &Path, settings: &Settings, metadata: &ProjectMetadata) -> Option<String> {
    let now = told_now(root, metadata);
    if now == metadata.printer_told.as_deref().unwrap_or_default() {
        return None;
    }
    let Some((_, slots)) = printer::of(metadata) else {
        let has = if metadata.printer_told.as_deref() == Some(TOLD_UNKNOWN) || !now.is_empty() {
            "has no"
        } else {
            "no longer has a"
        };
        let mut news = format!("the project {has} printer of its own.");
        if let Some(model) = settings.default_briefing() {
            news.push_str(&format!(
                " The default printer is {model}: design for it from here on."
            ));
        }
        if !now.is_empty() {
            news.push_str(&format!(" The user has set: {now}."));
        }
        if !printer::plates_briefing(root, metadata).is_empty() {
            news.push_str(&format!(" {OWN_PLATES}"));
        }
        news.push('\n');
        news.push_str(guidelines(settings, None));
        return Some(news);
    };
    let guidelines = guidelines(settings, Some(slots));
    let own = match printer::plates_briefing(root, metadata).is_empty() {
        true => String::new(),
        false => format!(" {OWN_PLATES}"),
    };
    Some(format!(
        "the project's printer changed. It is now {now}. Design and lay the plates out for it \
         from here on, and write its bed as `bed` in manifest.json.{own}\n{guidelines}"
    ))
}

/// The guidelines for a project whose own printer loads `slots` filaments, or
/// one without its own.
fn guidelines(settings: &Settings, slots: Option<u8>) -> &'static str {
    slots
        .or(settings.default_printer().map(|(_, slots)| slots))
        .map_or(settings.printer_type, |slots| {
            printer::printer_type(settings.printer_type, slots)
        })
        .prompt_guidelines()
}

/// What to do about the plates that have a printer of their own.
const OWN_PLATES: &str = "Lay out each plate with a printer of its own for that printer's bed, \
     height and filaments, and keep the parts on it there.";

/// The line a session is told about the project's printer as it is.
fn told_now(root: &Path, metadata: &ProjectMetadata) -> String {
    let project = printer::of(metadata).map(|(printer, slots)| printer::briefing(printer, slots));
    let told: Vec<String> = [
        printer::plates_briefing(root, metadata),
        materials::briefing(metadata),
    ]
    .into_iter()
    .filter(|line| !line.is_empty())
    .collect();
    let told: Vec<String> = project.into_iter().chain(told).collect();
    told.join("; ")
}

/// One attempt through an ACP agent: the same prompt, the agent's own
/// conversation protocol, the same chat events out.
async fn run_acp_attempt(
    ctx: &mut TurnCtx,
    settings: &Settings,
    resume_sid: Option<&str>,
    news: Option<&str>,
) -> Attempt {
    let argv = match acp::command::resolve(settings) {
        Ok(argv) => argv,
        Err(unavailable) => {
            return Attempt::ended(TurnOutcome::StartFailed {
                error: unavailable.0,
            });
        }
    };
    if let Err(error) = guard::check_agent_launch(&argv) {
        return Attempt::ended(TurnOutcome::StartFailed { error });
    }
    let prompt = turn_prompt(ctx, settings, news);
    let system_prompt =
        render_system_prompt(&ctx.system_template, &prompt_ctx(&ctx.root, settings));
    let agent_name = acp::command::display_name(settings);
    let env = command_env();
    let root = ctx.root.clone();
    let mut slot = std::mem::take(&mut *ctx.acp.lock().unwrap_or_else(|e| e.into_inner()));
    let result = acp::run::run(
        &mut slot,
        acp::run::AcpTurn {
            root: &ctx.root,
            argv: &argv,
            env: &env,
            agent_name: &agent_name,
            prompt: &prompt,
            system_prompt: &system_prompt,
            images: &ctx.req.images,
            resume_sid,
            events: &ctx.events,
            cancel: &mut ctx.cancel,
            answers: &mut ctx.answers,
            pid: &ctx.pid,
            handshake_timeout: ctx.acp_handshake,
            log: open_log(&ctx.root),
        },
        |session_id| {
            let _ = update_metadata(&root, |metadata| {
                metadata.session_id = Some(session_id.to_string());
                metadata.session_context = None;
            });
        },
    )
    .await;
    *ctx.acp.lock().unwrap_or_else(|e| e.into_inner()) = slot;
    Attempt {
        outcome: result.outcome,
        turn_result: None,
        stdout: String::new(),
        stderr: String::new(),
    }
}

/// An agent invocation's argv (program first) and environment.
pub(crate) type CommandLine = (Vec<String>, Vec<(String, String)>);

/// The full argv and environment of one agent invocation: `prompt` is the
/// message as sent, `resume_sid` the session it resumes. Turns and idle
/// compactions share this, so a compaction's argv is a turn's with only the
/// prompt changed, and it reads the turn's prompt cache.
fn command_line(
    executable: &AgentPath,
    root: &Path,
    settings: &Settings,
    system_template: &str,
    prompt: &str,
    images: &[PathBuf],
    resume_sid: Option<&str>,
) -> CommandLine {
    let system_prompt = render_system_prompt(system_template, &prompt_ctx(root, settings));
    let venv_python = app_venv_python();
    let mut argv = vec![executable.path.to_string_lossy().into_owned()];
    match settings.agent_kind() {
        // the codex argv: same assembled prompt and rendered system prompt,
        // codex flags (CodexRunner.swift:19-40)
        AgentKind::Codex => argv.extend(codex::build_args(
            settings,
            prompt,
            images,
            root,
            &system_prompt,
            resume_sid,
        )),
        // ACP agents run through `acp::run`, never this argv
        AgentKind::Acp => {}
        AgentKind::Claude => argv.extend(build_args(
            executable,
            prompt,
            &system_prompt,
            settings,
            resume_sid,
            &venv_python,
        )),
    }
    // the agent runs under the same tool environment as a model.py build
    // (ClaudeRunner.swift:23), snapshotted per invocation
    (argv, command_env())
}

/// The environment every agent runs under.
fn command_env() -> Vec<(String, String)> {
    let mut env = tool_environment();
    // Claude Code moves a Bash call past its 2 min default timeout to the
    // background, and the agent then burns turns polling for it; a slow
    // model.py run has to finish in the foreground instead
    for var in ["BASH_DEFAULT_TIMEOUT_MS", "BASH_MAX_TIMEOUT_MS"] {
        env.push((var.to_string(), AGENT_BASH_TIMEOUT_MS.to_string()));
    }
    env
}

/// [`command_line`] for an invocation outside a turn (idle compaction):
/// `None` when the settings' agent executable does not resolve.
pub(crate) fn spawn_plan(
    root: &Path,
    settings: &Settings,
    system_template: &str,
    prompt: &str,
    images: &[PathBuf],
    resume_sid: Option<&str>,
) -> Option<CommandLine> {
    let executable = resolve_executable(settings.agent_kind(), settings)?;
    Some(command_line(
        &executable,
        root,
        settings,
        system_template,
        prompt,
        images,
        resume_sid,
    ))
}

/// Upstream's classification text: the result line's text joined with the
/// process's whole stdout and stderr (AgentSession.swift:307).
fn combined_text(attempt: &Attempt) -> String {
    let mut text = attempt
        .turn_result
        .as_ref()
        .map(|result| result.result.clone())
        .unwrap_or_default();
    text.push_str(&attempt.stdout);
    text.push_str(&attempt.stderr);
    text
}

/// Clear the stored session id and persist it (upstream
/// `project.metadata.sessionID = nil` before a fresh re-run).
fn clear_session_id(root: &Path) {
    if load_metadata(root).is_ok() {
        let _ = update_metadata(root, |metadata| metadata.session_id = None);
    }
}

/// The app-wide venv interpreter, routed through [`crate::python::env::venv_dir`]
/// so the session can never name a different venv than the one the
/// installer builds: `~/.local/share/cad-studio/venv/bin/python` on Linux
/// (spec §2/§6). `{{PYTHON}}` and the restricted-bash entry name it whether
/// or not the venv exists yet; installing it is the installer's job.
fn app_venv_python() -> PathBuf {
    crate::python::env::interpreter_path(&crate::python::env::venv_dir())
}

/// The system-prompt substitutions the session can derive on its own.
fn prompt_ctx(root: &Path, settings: &Settings) -> PromptCtx {
    let metadata = load_metadata_or_new(root);
    let made_for = printer::of(&metadata);
    PromptCtx {
        project_name: root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "project".to_string()),
        venv_python: app_venv_python(),
        units: settings.measurement_unit.prompt_name().to_string(),
        printer: match made_for {
            Some((printer, slots)) => printer::briefing(printer, slots),
            None => (settings.default_briefing()).unwrap_or_else(|| "not specified".to_string()),
        } + &match printer::plates_briefing(root, &metadata) {
            plates if plates.is_empty() => plates,
            plates => format!("; {plates}. {OWN_PLATES}"),
        } + &match materials::briefing(&metadata) {
            own if own.is_empty() => own,
            own => format!("; {own}"),
        },
        guidelines: guidelines(settings, made_for.map(|(_, slots)| slots)).to_string(),
    }
}

/// The executable this session spawns: the test/embedder override, else the
/// locator's discovery for `engine` from that engine's custom path setting
/// (upstream `AgentLocator.current` picks the locator by engine).
fn resolve_executable(engine: AgentKind, settings: &Settings) -> Option<AgentPath> {
    if let Some(path) = std::env::var_os(TEST_CLAUDE_ENV) {
        let path = PathBuf::from(path);
        return locator::is_executable_file(&path).then_some(AgentPath {
            path,
            version: String::new(),
        });
    }
    locator::find_agent(engine, settings.agent_path(engine))
}

/// Create this turn's tee log under [`folder::logs_dir`]. A failure to open
/// is not a turn failure — upstream's `try?` simply drops the log too.
pub(crate) fn open_log(root: &Path) -> Option<std::fs::File> {
    let dir = folder::logs_dir(root);
    std::fs::create_dir_all(&dir).ok()?;
    let name = OffsetDateTime::now_utc().format(&LOG_TIMESTAMP).ok()?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(format!("{name}.jsonl")))
        .ok()
}

impl TurnDriver {
    fn new(root: &Path, engine: AgentKind, events: mpsc::Sender<EngineEvent>) -> Self {
        Self {
            root: root.to_path_buf(),
            state: TurnState {
                engine,
                translator: CodexTranslator::default(),
                session_id: None,
                streaming_text: String::new(),
                tool_ids: HashMap::new(),
                thinking_index: None,
                seen_tools: HashSet::new(),
                has_confirmed_text: false,
                last_confirmed_text: String::new(),
                turn_result: None,
                stdout_text: String::new(),
            },
            events,
        }
    }

    /// Translate one raw stdout line (AgentSession.swift:104-109's
    /// `handle`): the codex engine routes the line through the translator
    /// (one line → zero or more events), the claude engine decodes it
    /// directly — then each event goes through the same `process` below.
    async fn on_stdout_line(&mut self, line: &str) {
        let events: Vec<StreamEvent> = match self.state.engine {
            AgentKind::Codex => self.state.translator.events(line),
            AgentKind::Claude | AgentKind::Acp => parse_line(line).into_iter().collect(),
        };
        for event in events {
            self.process(event).await;
        }
    }

    /// Fold one decoded stream event into chat rows and metadata
    /// (AgentSession.swift:110-145's `process`), emitting EngineEvents and
    /// persisting session ids as they are learned.
    async fn process(&mut self, event: StreamEvent) {
        match event {
            StreamEvent::System(system) => match system.kind {
                SystemKind::Init => {
                    if let Some(session_id) = &system.session_id {
                        let _ = update_metadata(&self.root, |metadata| {
                            metadata.session_id = Some(session_id.clone());
                        });
                        self.state.session_id = Some(session_id.clone());
                    }
                    let _ = self
                        .events
                        .send(EngineEvent::Started {
                            session_id: system.session_id,
                        })
                        .await;
                }
                SystemKind::ThinkingTokens => {
                    if let Some(tokens) = system.estimated_tokens {
                        let _ = self
                            .events
                            .send(EngineEvent::Thinking {
                                estimated_tokens: tokens,
                            })
                            .await;
                    }
                }
                _ => {}
            },
            StreamEvent::Stream { event } => match event.event {
                InnerEvent::ContentStart { index, block } => {
                    // any block start closes the streaming text row
                    self.state.streaming_text.clear();
                    match block {
                        ContentBlock::ToolUse { id, name, .. } => {
                            self.state.tool_ids.insert(index, id.clone());
                            self.state.seen_tools.insert(id.clone());
                            let title = live_title(&name, "");
                            let _ = self
                                .events
                                .send(EngineEvent::ToolStarted { id, name, title })
                                .await;
                        }
                        // thinking and redacted thinking open the same row
                        // shape (upstream BlockKind maps both to .thinking)
                        ContentBlock::Thinking { .. } | ContentBlock::RedactedThinking => {
                            self.state.thinking_index = Some(index);
                            let _ = self.events.send(EngineEvent::ThinkingStarted).await;
                        }
                        ContentBlock::Text { .. } => {}
                    }
                }
                InnerEvent::ContentStop { index } => {
                    // only the open thinking block's stop closes the row
                    // (upstream stopBlock's `index == thinkingIndex` guard)
                    if self.state.thinking_index == Some(index) {
                        self.state.thinking_index = None;
                        let _ = self.events.send(EngineEvent::ThinkingFinished).await;
                    }
                }
                InnerEvent::ContentDelta { index, delta } => match delta {
                    Delta::Text { text } => {
                        self.state.streaming_text.push_str(&text);
                        let text = self.state.streaming_text.clone();
                        let _ = self.events.send(EngineEvent::TextStreaming { text }).await;
                    }
                    Delta::InputJson { partial_json } => {
                        if let Some(id) = self.state.tool_ids.get(&index) {
                            let _ = self
                                .events
                                .send(EngineEvent::ToolInput {
                                    id: id.clone(),
                                    partial: partial_json,
                                })
                                .await;
                        }
                    }
                    _ => {}
                },
                _ => {}
            },
            StreamEvent::Assistant(assistant) => match assistant.block {
                ContentBlock::Text { text } => {
                    self.state.has_confirmed_text = true;
                    self.state.last_confirmed_text = text.clone();
                    let _ = self.events.send(EngineEvent::TextConfirmed { text }).await;
                }
                ContentBlock::ToolUse { id, name, input } => {
                    self.state.streaming_text.clear();
                    // a row the stream never announced opens here; one it did
                    // only gets a title/input refinement upstream, which no
                    // EngineEvent carries
                    if self.state.seen_tools.insert(id.clone()) {
                        let title = summarize(&name, &input).into();
                        let _ = self
                            .events
                            .send(EngineEvent::ToolStarted { id, name, title })
                            .await;
                    }
                }
                _ => {}
            },
            StreamEvent::UserToolResult(result) => {
                let output = match result.content {
                    ToolResultContent::Text(text) => text,
                    ToolResultContent::Blocks(blocks) => blocks
                        .iter()
                        .map(|block| block.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n"),
                    ToolResultContent::Other => String::new(),
                };
                let is_error = result.is_error.unwrap_or(false);
                let _ = self
                    .events
                    .send(EngineEvent::ToolFinished {
                        id: result.tool_use_id,
                        output,
                        is_error,
                    })
                    .await;
            }
            StreamEvent::Result(result) => {
                if let Some(session_id) = &result.session_id {
                    self.state.session_id = Some(session_id.clone());
                }
                // the session's size for idle compaction; an engine that
                // reports none clears the previous turn's figure
                let context = result.context_tokens.map(|tokens| SessionContext {
                    tokens,
                    at: OffsetDateTime::now_utc(),
                });
                let _ = update_metadata(&self.root, |metadata| {
                    if let Some(session_id) = &result.session_id {
                        metadata.session_id = Some(session_id.clone());
                    }
                    metadata.session_context = context;
                });
                self.state.turn_result = Some(result);
            }
            // decoded enough to be skippable: rate limits, unknown shapes,
            // (the claude decode's None — process noise that is not a JSON
            // object at all — never reaches here; it becomes no events)
            StreamEvent::RateLimit | StreamEvent::Unknown(_) => {}
        }
    }
}

/// Classify the finished process (AgentSession.swift:264-303). `exit_code`
/// is the child's `ExitStatus::code()`.
fn outcome(state: &TurnState, stderr: &str, exit_code: Option<i32>) -> TurnOutcome {
    match state.turn_result.as_ref() {
        Some(result) if !result.is_error => TurnOutcome::Success {
            session_id: result
                .session_id
                .clone()
                .or_else(|| state.session_id.clone()),
            text: if state.has_confirmed_text {
                state.last_confirmed_text.clone()
            } else {
                result.result.clone()
            },
        },
        result => {
            let message = result
                .map(|result| result.result.clone())
                .unwrap_or_default();
            let stdout = if exit_code == Some(0) {
                ""
            } else {
                state.stdout_text.as_str()
            };
            let mut details: Vec<String> = [message, stderr.to_string(), stdout.to_string()]
                .into_iter()
                .map(|piece| piece.trim().to_string())
                .filter(|piece| !piece.is_empty())
                .collect();
            // the engine surfaces the API error status alongside the text,
            // as the language-neutral protocol code; upstream leaves it
            // implicit in the result line it never shows
            if let Some(status) = result.as_ref().and_then(|result| result.api_error_status) {
                details.push(format!("HTTP {status}"));
            }
            let details = details.join("\n");
            TurnOutcome::Failed {
                auth: is_authentication_error(&details),
                error: details,
                exit_code,
            }
        }
    }
}

/// Upstream `isBusySession`'s needle over the combined turn text.
pub fn is_busy_session(text: &str) -> bool {
    contains_any_ci(text, &["already has an active writer"])
}

/// Upstream `isMissingSession`'s needles.
pub fn is_missing_session(text: &str) -> bool {
    contains_any_ci(
        text,
        &[
            "no conversation found",
            "no rollout found",
            "session not found",
            "thread not found",
        ],
    )
}

/// Upstream `isAuthenticationError`'s needles, with one deliberate
/// difference: the bare `401` must stand as a whole word — "1401 tokens used" and "duration
/// 4.401s" are counts and latencies, not an auth status (upstream's plain
/// substring match mis-fires on both).
pub fn is_authentication_error(text: &str) -> bool {
    contains_any_ci(
        text,
        &[
            "invalid api key",
            "/login",
            "not logged in",
            "authentication",
            "oauth token",
            "unauthorized",
            "codex login",
        ],
    ) || contains_word(text, "401")
}

/// `\b<needle>\b` for an ASCII needle: some occurrence whose neighboring
/// characters are both non-word (alphanumeric or `_`), or absent at the
/// string's edges.
fn contains_word(haystack: &str, needle: &str) -> bool {
    fn is_word(edge: Option<char>) -> bool {
        matches!(edge, Some(c) if c.is_ascii_alphanumeric() || c == '_')
    }
    haystack.match_indices(needle).any(|(at, _)| {
        !is_word(haystack[..at].chars().next_back())
            && !is_word(haystack[at + needle.len()..].chars().next())
    })
}

/// `localizedCaseInsensitiveContains` for lowercase ASCII needles, any of
/// them. The haystack (a whole turn's stdout + stderr) is lowercased once.
fn contains_any_ci(haystack: &str, needles: &[&str]) -> bool {
    let haystack = haystack.to_ascii_lowercase();
    needles.iter().any(|needle| haystack.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::printers::{Printer, PrinterSource};
    use crate::project::printer::choose;

    #[tokio::test]
    async fn a_printer_chosen_during_a_turn_outlives_the_turns_writes() {
        let dir = tempfile::tempdir().unwrap();
        let (events, _received) = mpsc::channel(16);
        let mut driver = TurnDriver::new(dir.path(), AgentKind::Claude, events);
        let printer = Printer {
            source: PrinterSource::Manual,
            name: "Mine".into(),
            bed: [200.0, 200.0],
            height: None,
            nozzles: vec![0.4],
            filaments: Vec::new(),
        };

        driver
            .on_stdout_line(r#"{"type":"system","subtype":"init","session_id":"s1"}"#)
            .await;
        choose(dir.path(), &printer, 3).unwrap();
        driver
            .on_stdout_line(
                r#"{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"s2"}"#,
            )
            .await;

        let metadata = load_metadata_or_new(dir.path());
        assert_eq!(metadata.session_id.as_deref(), Some("s2"));
        assert_eq!(metadata.printer, Some(printer));
        assert_eq!(metadata.filament_slots, Some(3));
    }

    #[test]
    fn a_session_hears_which_plates_have_a_printer_of_their_own() {
        let dir = tempfile::tempdir().unwrap();
        let output = crate::project::folder::output_dir(dir.path());
        std::fs::create_dir_all(&output).unwrap();
        let small = Printer {
            source: PrinterSource::Manual,
            name: "Small one".into(),
            bed: [120.0, 120.0],
            height: None,
            nozzles: vec![0.4],
            filaments: Vec::new(),
        };
        let own = |file| printer::choose_for_plate(dir.path(), file, Some((&small, 2))).unwrap();
        own("plate-2.3mf");
        let news = || {
            printer_news(
                dir.path(),
                &Settings::default(),
                &load_metadata_or_new(dir.path()),
            )
        };
        std::fs::write(output.join("plate-2.3mf"), "").unwrap();
        assert_eq!(news(), None, "a plate that is alone has the project's");

        std::fs::write(output.join("plate.3mf"), "").unwrap();
        let told = news().unwrap();
        assert!(told.contains("plate-2.3mf is printed on Small one (bed 120 × 120 mm"));
        assert!(told.contains("the project has no printer of its own"));

        printer::choose(
            dir.path(),
            &Printer {
                name: "Big".into(),
                ..small.clone()
            },
            1,
        )
        .unwrap();
        let told = news().unwrap();
        assert!(told.contains("It is now Big ("), "{told}");
        assert!(told.contains("plate-2.3mf is printed on Small one"));
        assert!(!told.contains("plate.3mf is printed on"));

        printer::choose_for_plate(dir.path(), "plate-2.3mf", None).unwrap();
        assert!(!news().unwrap().contains("Small one"));
    }
}
