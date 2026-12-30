//! A suggestion is a conditional append, never a queued string of keystrokes.
//! Bind it to the view, its displayed output and the last verified user edit.
use super::*;
use crate::mcp::{guard::printable_command, SharedAgentInputTracker};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone)]
pub struct CompletionSource {
    session: String,
    origin: ShellOrigin,
    tracker: Arc<SharedAgentInputTracker>,
    emitted: Arc<AtomicU64>,
    remote: Option<Backend>,
}

#[derive(Clone)]
pub struct ReviewedLine {
    view: Arc<AtomicU64>,
    output: u64,
    revision: u64,
    prefix: String,
}

impl ReviewedLine {
    pub fn prefix(&self) -> &str {
        &self.prefix
    }
}

impl CompletionSource {
    pub(super) fn new(live: &Live, session: String) -> Self {
        let (remote, origin) = match live {
            Live::Local(..) => (None, ShellOrigin::Created),
            Live::Remote(view, _) => (Some(view.backend.clone()), view.origin),
        };
        let tracker = remote
            .as_ref()
            .map(|b| b.sessions.agent_input_tracker.clone())
            .unwrap_or_default();
        Self {
            session,
            origin,
            tracker,
            emitted: Arc::default(),
            remote,
        }
    }

    pub fn is_attachment(&self) -> bool {
        matches!(self.origin, ShellOrigin::Attached)
    }

    pub(super) fn output(&self) {
        self.emitted.fetch_add(1, Ordering::Release);
    }

    /// Called on a background executor at most once per enabled view. Local
    /// history is explicitly memory-only. No database work in the input path.
    pub fn history(&self) -> Result<Vec<String>, String> {
        match &self.remote {
            Some(backend) => backend.recent_commands(&self.session),
            None => Ok(Vec::new()),
        }
    }

    pub fn current(&self, line: &ReviewedLine) -> bool {
        Arc::ptr_eq(&line.view, &self.emitted)
            && self.emitted.load(Ordering::Acquire) == line.output
            && self.tracker.keyboard_revision(&self.session, &line.prefix) == Some(line.revision)
    }

    pub fn review(&self, displayed: u64, prefix: &str) -> Option<ReviewedLine> {
        if self.emitted.load(Ordering::Acquire) != displayed || !printable_command(prefix) {
            return None;
        }
        let _lane = self.tracker.try_lock_session(&self.session)?;
        let revision = self.tracker.keyboard_revision(&self.session, prefix)?;
        Some(ReviewedLine {
            view: self.emitted.clone(),
            output: displayed,
            revision,
            prefix: prefix.into(),
        })
    }

    pub(super) fn write_local(
        &self,
        session: &LocalShellSession,
        data: &[u8],
    ) -> anyhow::Result<()> {
        let (checkpoint, _, _) = self.tracker.observe_keyboard(&self.session, data);
        let pending = self.tracker.pending(checkpoint);
        session.write_input(data)?;
        pending.commit();
        Ok(())
    }

    pub(super) async fn apply(
        &self,
        live: &Live,
        line: &ReviewedLine,
        suffix: &str,
    ) -> anyhow::Result<bool> {
        let Some(_guard) = self.tracker.try_lock_session(&self.session) else {
            return Ok(false);
        };
        if !self.current(line)
            || line.prefix.len() + suffix.len() > 4096
            || !printable_command(suffix)
        {
            return Ok(false);
        }
        match live {
            Live::Local(_, session) => self.write_local(session, suffix.as_bytes())?,
            Live::Remote(view, session) => {
                view.backend
                    .sessions
                    .send_locked_keyboard_input(session, suffix.as_bytes())
                    .await?
            }
        }
        Ok(true)
    }
}
