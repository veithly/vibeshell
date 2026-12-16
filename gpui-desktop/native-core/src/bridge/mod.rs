//! Explicit, one-session companion for the GPUI preview. Not a second session
//! manager and deliberately not a subset routed through the production socket.
//! The public operation is review of a frozen, bounded excerpt, never input.
pub mod companion;
mod transport;

use crate::{
    backend::runtime,
    mcp::{
        approval::ApprovalRequest,
        server::{AgentActivityEvent, AgentActivityStatus},
        AgentApprovalManager, ApprovalOutcome,
    },
    session::{Session, SessionState},
    Backend,
};
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, task::JoinHandle};
use uuid::Uuid;

const MAX_READ: usize = 4096;
const REVIEW_TIMEOUT: Duration = Duration::from_secs(45);
const ORIGIN: &str = "gpui-bridge";

pub struct Review {
    pub id: String,
    pub source: String,
    // Sensitive. Never persist this text or include it in Debug or AX labels.
    pub excerpt: String,
}

pub struct Bridge {
    ticket: transport::Ticket,
    reviews: Arc<AgentApprovalManager>,
    listener: JoinHandle<()>,
    session: String,
}

impl Bridge {
    /// A non-secret reference. The actual session and key stay in the private
    /// preview namespace. No key is passed in argv, stdout, MCP or a URL.
    pub fn link(&self) -> &str {
        &self.ticket.link
    }

    pub fn pending(&self) -> Option<Review> {
        let request = self.reviews.status().pending.into_iter().next()?;
        (request.session_id.as_deref() == Some(&self.session)).then(|| Review {
            id: request.id,
            source: request.tool,
            excerpt: request.command,
        })
    }

    pub fn decide(&self, id: &str, accept: bool) -> bool {
        self.reviews.resolve(
            id,
            if accept {
                ApprovalOutcome::Approved
            } else {
                ApprovalOutcome::Denied("Declined".to_owned())
            },
            None,
        )
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        // No detached per-client tasks. Cancelling this task cancels the gate
        // and closes both sockets, even when a review is still on screen.
        self.listener.abort();
    }
}

impl Backend {
    pub fn share_ssh_excerpt(&self, session: &str) -> Result<Bridge, String> {
        self.start_bridge(session, REVIEW_TIMEOUT)
    }

    fn start_bridge(&self, session: &str, timeout: Duration) -> Result<Bridge, String> {
        let rt = runtime()?;
        let _guard = rt.enter();
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .map_err(|_| "Cannot start the private session bridge.")?;
        let socket = listener
            .local_addr()
            .map_err(|_| "Cannot read the local endpoint.")?;
        listener
            .set_nonblocking(true)
            .map_err(|_| "Cannot configure the session bridge.")?;
        let listener =
            TcpListener::from_std(listener).map_err(|_| "Cannot bind the session bridge.")?;
        let (ticket, cipher) = transport::Ticket::create(&self.profile_root, socket.port())
            .map_err(|_| "Cannot create a private preview ticket.")?;
        let reviews = Arc::new(AgentApprovalManager::new(Arc::new(|_| {})));
        let context = Owner {
            backend: self.clone(),
            session: session.to_owned(),
            reviews: reviews.clone(),
            timeout,
        };
        let listener = rt.spawn(async move {
            while let Ok((stream, addr)) = listener.accept().await {
                if addr.ip().is_loopback() {
                    // Serialize reads so a second request cannot replace what
                    // the user is reviewing or open an unlimited set of prompts.
                    let _ = transport::serve(stream, &cipher, &context).await;
                }
            }
        });
        Ok(Bridge {
            ticket,
            reviews,
            listener,
            session: session.to_owned(),
        })
    }

    /// Never use other operations' summaries (which can include commands)
    /// in this view. Only display typed metadata from our own events.
    pub fn share_history(&self, before: Option<i64>) -> Result<(Vec<String>, Option<i64>), String> {
        self.share_history_page(None, before)
    }

    /// Filter by full live session ID, never the abbreviated label. Session IDs
    /// are inside encrypted records; page by the underlying sequence, not by
    /// matches, so sparse pages stay bounded and can still reach older reviews.
    pub fn share_history_page(
        &self,
        session_id: Option<&str>,
        before: Option<i64>,
    ) -> Result<(Vec<String>, Option<i64>), String> {
        const PAGE: usize = 40;
        let mut rows = self
            .database()
            .agent_activity_list(None, before, PAGE as u32 + 1)
            .map_err(|_| "Cannot read preview history.")?;
        let next = (rows.len() > PAGE).then(|| rows[PAGE - 1].sequence);
        rows.truncate(PAGE);
        let lines = rows
            .into_iter()
            .filter(|row| row.origin.as_deref() == Some(ORIGIN))
            .filter(|row| session_id.is_none() || row.event.session_id.as_deref() == session_id)
            .filter_map(|row| {
                let event = row.event;
                let label = match event.status {
                    AgentActivityStatus::Started => "Requested",
                    AgentActivityStatus::Failed => "Not shared",
                    AgentActivityStatus::Succeeded => "Approved",
                };
                let source = match event.tool.as_str() {
                    "cli.session_read" => "CLI",
                    "mcp.session_read" => "MCP",
                    _ => return None,
                };
                let when = chrono::DateTime::from_timestamp_millis(event.timestamp)
                    .map(|t| {
                        t.with_timezone(&chrono::Local)
                            .format("%m-%d %H:%M:%S")
                            .to_string()
                    })
                    .unwrap_or_default();
                let session = event
                    .session_id
                    .as_deref()
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .map(|id| id.to_string()[..8].to_owned())
                    .unwrap_or_default();
                Some(format!("{when}  {session} · {source} · {label}"))
            })
            .collect();
        Ok((lines, next))
    }
}

struct Owner {
    backend: Backend,
    session: String,
    reviews: Arc<AgentApprovalManager>,
    timeout: Duration,
}

impl Owner {
    async fn live(&self) -> Option<Arc<Session>> {
        let s = self.backend.sessions.get(&self.session).await?;
        if s.get_state().await != SessionState::Connected || s.client_count().await == 0 {
            return None;
        }
        Some(s)
    }

    async fn review(&self, source: &'static str, limit: usize) -> Option<String> {
        if !(1..=MAX_READ).contains(&limit) {
            return None;
        }
        let s = self.live().await?;
        let output = s.replay_output().await.concat();
        let start = output.len().saturating_sub(limit);
        // Show and return exactly the same printable text. Never let a remote
        // escape sequence affect the reviewing terminal or client.
        let excerpt = String::from_utf8_lossy(&output[start..])
            .escape_debug()
            .to_string();
        if excerpt.is_empty() {
            return None;
        }
        let mut audit = Audit::begin(&self.backend, source, &self.session)?;
        let request = ApprovalRequest {
            tool: source.to_owned(),
            command: excerpt.clone(),
            reasons: vec!["Read this exact escaped SSH transcript once".to_owned()],
            session_id: Some(self.session.clone()),
        };
        let outcome = tokio::time::timeout(self.timeout, self.reviews.gate(request)).await;
        if !matches!(outcome, Ok(ApprovalOutcome::Approved))
            || !Arc::ptr_eq(&s, &self.live().await?)
        {
            return None;
        }
        audit.approved()?;
        Some(excerpt)
    }
}

/// A dropped client, closing panel, timeout or stale session is audited like a
/// denial. The transcript is absent from both the started and final records.
struct Audit<'a> {
    backend: &'a Backend,
    event: AgentActivityEvent,
    finished: bool,
}

impl<'a> Audit<'a> {
    fn begin(backend: &'a Backend, source: &str, session: &str) -> Option<Self> {
        let event = AgentActivityEvent {
            id: Uuid::new_v4().to_string(),
            tool: source.to_owned(),
            summary: "One-time SSH output review".to_owned(),
            status: AgentActivityStatus::Started,
            session_id: Some(session.to_owned()),
            timestamp: chrono::Utc::now().timestamp_millis(),
        };
        backend
            .database()
            .activity_record_origin(&event, Some(ORIGIN))
            .ok()?;
        Some(Self {
            backend,
            event,
            finished: false,
        })
    }
    fn finish(&mut self, status: AgentActivityStatus) -> Option<()> {
        self.event.timestamp = chrono::Utc::now().timestamp_millis();
        self.event.status = status;
        self.backend
            .database()
            .activity_record_origin(&self.event, Some(ORIGIN))
            .ok()?;
        self.finished = true;
        Some(())
    }
    fn approved(&mut self) -> Option<()> {
        self.finish(AgentActivityStatus::Succeeded)
    }
}
impl Drop for Audit<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish(AgentActivityStatus::Failed);
        }
    }
}

// Exercise the real companion alongside the in-memory SSH peer without
// changing process-global HOME or ever opening the production database.
#[cfg(feature = "loopback-fixture")]
impl crate::SshFixture {
    pub fn bridge_test_profile(&self) -> &std::path::Path {
        &self.backend.profile_root
    }
    pub fn request_test_excerpt(&self, link: String) -> std::thread::JoinHandle<bool> {
        let root = self.backend.profile_root.clone();
        std::thread::spawn(move || {
            runtime()
                .unwrap()
                .block_on(transport::read(&root, &link, false, MAX_READ))
                .is_ok()
        })
    }
}

#[cfg(all(test, feature = "loopback-fixture"))]
mod tests {
    use super::*;
    use crate::{BackendEvent, SshFixture, Target};
    use std::{thread, time::Instant};

    #[test]
    fn timeout_revokes_the_original_approval() {
        let fixture = SshFixture::new();
        let term = fixture
            .backend
            .launch(Target::Saved(fixture.profile.id.clone()), 80, 24)
            .unwrap();
        let recv = || term.events.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(recv(), BackendEvent::HostKey { .. }));
        term.trust(true).unwrap();
        let BackendEvent::Connected { id } = recv() else {
            panic!("Missing SSH owner")
        };
        assert!(matches!(recv(), BackendEvent::Output(_)));
        let bridge = fixture
            .backend
            .start_bridge(&id, Duration::from_millis(450))
            .unwrap();
        let reader = fixture.request_test_excerpt(bridge.link().to_owned());
        let start = Instant::now();
        let review = loop {
            if let Some(review) = bridge.pending() {
                break review;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(5));
        };
        assert!(!reader.join().unwrap());
        assert!(bridge.pending().is_none());
        assert!(!bridge.decide(&review.id, true));
        assert!(fixture.backend.share_history(None).unwrap().0[0].contains("Not shared"));
    }
}
