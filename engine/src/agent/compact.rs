//! Idle compaction: a large agent session left idle is compacted in the
//! background shortly before its prompt cache expires, so the next turn
//! resumes a small conversation instead of re-sending the whole history
//! uncached.
//!
//! The rules:
//! - A turn records its session's size ([`SessionContext`]) when it ends.
//!   Once that session has been idle for [`CompactPolicy::idle`] and is at
//!   least [`CompactPolicy::min_tokens`] large, the engine runs the agent's
//!   own compaction command against it, with the turn's exact argv apart
//!   from the prompt, so the compaction reads the turn's prompt cache.
//! - The compaction resumes a FORK of the session: the original stays
//!   intact, so cancelling a compaction halfway loses nothing. Only a
//!   successful compaction stores the fork's id (and clears the recorded
//!   size, so the same session is never compacted twice).
//! - A turn preempts compaction: [`Compactor::preempt`] cancels a pending
//!   or running compaction for the project and holds the project's session
//!   until the turn ends, which arms the next idle timer.
//! - One attempt per idle stretch: a failed compaction is not retried until
//!   the next turn ends or the project is reopened.
//! - Engines without a compaction command ([`compaction_prompt`]) are never
//!   compacted.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use time::OffsetDateTime;
use tokio::sync::{OwnedMutexGuard, watch};

use crate::agent::locator::AgentKind;
use crate::agent::session::{open_log, spawn_plan};
use crate::agent::stream_event::{StreamEvent, parse_line};
use crate::processes::{Line, spawn_streaming};
use crate::project::store::{ProjectMetadata, load_metadata_or_new, save_metadata};
use crate::settings::Settings;

/// When a session is compacted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactPolicy {
    /// Idle time after a turn's end before compacting: just inside the
    /// agent's one-hour prompt cache, so the compaction reads the history
    /// at the cached price.
    pub idle: Duration,
    /// Sessions smaller than this are cheap to resume and stay as they are.
    pub min_tokens: i64,
}

impl Default for CompactPolicy {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(55 * 60),
            min_tokens: 150_000,
        }
    }
}

/// The prompt that compacts a resumed session of `engine`, or `None` when
/// the engine has no compaction command wired here.
pub fn compaction_prompt(engine: AgentKind) -> Option<&'static str> {
    match engine {
        AgentKind::Claude => Some(
            "/compact Keep the user's requirements, decisions and their reasons, \
             measurements taken from references, and open issues. model.py and \
             output/ hold the current design, so leave out code and run output.",
        ),
        AgentKind::Codex | AgentKind::Acp => None,
    }
}

/// How long until `metadata`'s session is due for compaction (zero when
/// overdue), or `None` when it is not a candidate at all.
pub fn due_in(
    metadata: &ProjectMetadata,
    now: OffsetDateTime,
    policy: &CompactPolicy,
) -> Option<Duration> {
    metadata.session_id.as_ref()?;
    let context = metadata.session_context?;
    if context.tokens < policy.min_tokens {
        return None;
    }
    let remaining = time::Duration::try_from(policy.idle).ok()? - (now - context.at);
    // a negative remainder (overdue) does not convert: due now
    Some(Duration::try_from(remaining).unwrap_or(Duration::ZERO))
}

/// The per-project compaction state a [`crate::agent::session::Session`]
/// and its clones share.
#[derive(Default)]
pub(crate) struct Compactor {
    projects: Mutex<HashMap<PathBuf, Slot>>,
}

#[derive(Default)]
struct Slot {
    /// Held by a running turn or compaction: one writer of the project's
    /// session at a time.
    session: Arc<tokio::sync::Mutex<()>>,
    /// The pending or running compaction's cancel switch.
    cancel: Option<watch::Sender<bool>>,
}

/// Everything one compaction needs, captured when it is armed.
pub(crate) struct Job {
    pub root: PathBuf,
    pub settings: Settings,
    pub system_template: String,
    pub policy: CompactPolicy,
}

impl Compactor {
    /// Cancel `root`'s pending or running compaction and replace its switch
    /// with `next`; returns the project's session lock.
    fn swap(&self, root: &Path, next: Option<watch::Sender<bool>>) -> Arc<tokio::sync::Mutex<()>> {
        let mut projects = self.projects.lock().unwrap_or_else(|e| e.into_inner());
        let slot = projects.entry(root.to_path_buf()).or_default();
        if let Some(cancel) = std::mem::replace(&mut slot.cancel, next) {
            let _ = cancel.send(true);
        }
        Arc::clone(&slot.session)
    }

    /// Cancel any compaction of `root` and hold its session for a turn. A
    /// running compaction is interrupted; the wait is its exit.
    pub(crate) async fn preempt(&self, root: &Path) -> OwnedMutexGuard<()> {
        self.swap(root, None).lock_owned().await
    }

    /// Schedule `job`'s project for compaction when it falls due,
    /// replacing any compaction already scheduled for it.
    pub(crate) fn arm(&self, job: Job) {
        let (cancel_tx, cancel) = watch::channel(false);
        let session = self.swap(&job.root, Some(cancel_tx));
        tokio::spawn(job.run(session, cancel));
    }
}

/// Resolves once `cancel` is set or its sender is gone (the session that
/// armed it was dropped).
async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    loop {
        if *cancel.borrow_and_update() {
            return;
        }
        if cancel.changed().await.is_err() {
            return;
        }
    }
}

impl Job {
    async fn run(self, session: Arc<tokio::sync::Mutex<()>>, mut cancel: watch::Receiver<bool>) {
        let engine = self.settings.agent_kind();
        let Some(prompt) = compaction_prompt(engine) else {
            return;
        };
        let metadata = load_metadata_or_new(&self.root);
        let Some(wait) = due_in(&metadata, OffsetDateTime::now_utc(), &self.policy) else {
            return;
        };
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = cancelled(&mut cancel) => return,
        }
        let _session = tokio::select! {
            guard = session.lock_owned() => guard,
            _ = cancelled(&mut cancel) => return,
        };
        // re-read under the lock: the session is the one on disk now
        let metadata = load_metadata_or_new(&self.root);
        let Some(session_id) = metadata.session_id.clone() else {
            return;
        };
        if due_in(&metadata, OffsetDateTime::now_utc(), &self.policy) != Some(Duration::ZERO) {
            return;
        }
        let Some((argv, env)) = spawn_plan(
            &self.root,
            &self.settings,
            &self.system_template,
            prompt,
            &[],
            Some(&session_id),
        ) else {
            return;
        };
        if crate::agent::guard::check_agent_launch(&argv).is_err() {
            return;
        }
        let Ok(mut proc) = spawn_streaming(&argv, &self.root, &env) else {
            return;
        };
        let mut log = open_log(&self.root);
        let mut result = None;
        let mut interrupted = false;
        loop {
            tokio::select! {
                line = proc.lines.recv() => match line {
                    Some(Line::Stdout(line)) => {
                        if let Some(log) = log.as_mut() {
                            use std::io::Write as _;
                            let _ = writeln!(log, "{line}");
                        }
                        if let Some(StreamEvent::Result(event)) = parse_line(&line) {
                            result = Some(event);
                        }
                    }
                    Some(Line::Stderr(_)) => {}
                    None => break,
                },
                _ = cancelled(&mut cancel), if !interrupted => {
                    proc.interrupt();
                    interrupted = true;
                }
            }
        }
        let exited_clean = proc.exit_status.await.is_ok_and(|status| status.success());
        let Some(result) = result else { return };
        if interrupted || !exited_clean || result.is_error {
            return;
        }
        let Some(compacted) = result.session_id else {
            return;
        };
        let mut metadata = load_metadata_or_new(&self.root);
        if metadata.session_id.as_deref() == Some(session_id.as_str()) {
            metadata.session_id = Some(compacted);
            metadata.session_context = None;
            let _ = save_metadata(&self.root, &metadata);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::store::SessionContext;

    fn metadata(tokens: i64, idle_for: Duration) -> ProjectMetadata {
        let mut metadata = ProjectMetadata::new("test");
        metadata.session_id = Some("sid".into());
        metadata.session_context = Some(SessionContext {
            tokens,
            at: OffsetDateTime::now_utc() - idle_for,
        });
        metadata
    }

    #[test]
    fn due_counts_down_from_the_turns_end_and_bottoms_out_at_zero() {
        let policy = CompactPolicy::default();
        let now = OffsetDateTime::now_utc();
        let fresh = due_in(
            &metadata(200_000, Duration::from_secs(5 * 60)),
            now,
            &policy,
        )
        .unwrap();
        assert!(
            fresh.abs_diff(Duration::from_secs(50 * 60)) < Duration::from_secs(2),
            "{fresh:?}"
        );
        let overdue = metadata(200_000, Duration::from_secs(9 * 3600));
        assert_eq!(due_in(&overdue, now, &policy), Some(Duration::ZERO));
    }

    #[test]
    fn small_unmeasured_or_sessionless_projects_are_never_due() {
        let policy = CompactPolicy::default();
        let now = OffsetDateTime::now_utc();
        assert_eq!(
            due_in(
                &metadata(149_999, Duration::from_secs(9 * 3600)),
                now,
                &policy
            ),
            None
        );
        let mut unmeasured = metadata(200_000, Duration::ZERO);
        unmeasured.session_context = None;
        assert_eq!(due_in(&unmeasured, now, &policy), None);
        let mut sessionless = metadata(200_000, Duration::ZERO);
        sessionless.session_id = None;
        assert_eq!(due_in(&sessionless, now, &policy), None);
    }
}
