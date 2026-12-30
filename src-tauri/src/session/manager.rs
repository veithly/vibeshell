use anyhow::{anyhow, Context, Result};
use log::{debug, error, info, warn};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

use crate::session::{Session, SessionInfo, SessionState};
use crate::ssh::{FingerprintStore, HostKeyCheck, PtyConfig, SshClient};
use crate::storage::{Database, Server};
use crate::teleport::TeleportTarget;

/// Restoring a layout is not consent to run a saved command. This is a
/// per-connection choice, never a persisted edit to the server profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostLogin {
    RunConfigured,
    Skip,
}

/// Credentials for SSH authentication
#[derive(Clone)]
pub enum SshCredential {
    Password(String),
    PrivateKey {
        key: String,
        passphrase: Option<String>,
    },
}

impl std::fmt::Debug for SshCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Password(_) => "Password(<redacted>)",
            Self::PrivateKey { .. } => "PrivateKey(<redacted>)",
        })
    }
}

impl SshCredential {
    /// Convert a device-local stored credential into the material required by
    /// the SSH engine. Imported profiles keep only a private-key path in the
    /// database; the key itself is read just before connecting.
    pub fn from_stored(credential: crate::storage::database::Credential) -> Result<Self> {
        match credential.auth_type.as_str() {
            "password" => Ok(Self::Password(credential.credential)),
            "key" | "key_with_passphrase" => {
                let key = if credential.credential.trim().is_empty() {
                    let key_path = credential.key_path.as_deref().ok_or_else(|| {
                        anyhow!(
                            "Private-key credential for '{}' has neither key data nor a key path",
                            credential.server_name
                        )
                    })?;
                    std::fs::read_to_string(key_path).with_context(|| {
                        format!(
                            "Failed to read private key for '{}' from {}",
                            credential.server_name, key_path
                        )
                    })?
                } else {
                    credential.credential
                };
                Ok(Self::PrivateKey {
                    key,
                    passphrase: credential.passphrase.filter(|value| !value.is_empty()),
                })
            }
            other => Err(anyhow!(
                "Unknown auth type '{}' for server '{}'",
                other,
                credential.server_name
            )),
        }
    }
}

/// Holds the spawned jump-host bridge task until the target session is fully
/// connected. If session setup fails, dropping the guard aborts the bridge
/// task (closing its listener); without this the task blocks in
/// `accept().await` forever and leaks the whole jump-host SSH connection
/// until process exit. On success, `keep_alive` disarms the guard: the live
/// session owns the bridge and the task ends by itself once the session's
/// TCP stream closes.
struct JumpBridgeGuard {
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl JumpBridgeGuard {
    fn new(handle: tokio::task::JoinHandle<()>) -> Self {
        Self {
            handle: Some(handle),
        }
    }

    fn keep_alive(mut self) {
        self.handle = None;
    }
}

impl Drop for JumpBridgeGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

fn echoed_command<'a>(
    line: &str,
    command: &'a crate::mcp::guard::TrackedAgentCommand,
    sensitive: bool,
) -> &'a str {
    if sensitive {
        "[sensitive input omitted]"
    } else if !command.is_verifiable {
        "[interactive input: final command unavailable]"
    } else if line.trim_end().ends_with(&command.command) {
        &command.command
    } else {
        "[input not echoed]"
    }
}

pub struct SessionManager {
    pub agent_input_tracker: Arc<crate::mcp::SharedAgentInputTracker>,
    pub(crate) local_shell_manager: std::sync::OnceLock<Arc<crate::local_shell::LocalShellManager>>,
    sessions: Arc<RwLock<HashMap<String, Arc<Session>>>>,
    // File-only connections are private to their IPC stream. They count for
    // deletion protection without becoming reusable or attachable terminals.
    file_sessions: std::sync::Mutex<Vec<std::sync::Weak<Session>>>,
    // Only opens for the same profile contend. Never lock the session
    // list across an SSH handshake or block connections to other servers.
    opening: std::sync::Mutex<HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>,
    database: Arc<Database>,
    /// Optional collaborators for backend lifecycle closure: every session
    /// teardown path (session_kill, session_kill_all, delete_server, idle
    /// reaper) routes through kill()/kill_all(), so tunnels and recordings
    /// are stopped there too. Injected once from lib.rs setup.
    tunnel_manager: std::sync::OnceLock<Arc<crate::tunnel::TunnelManager>>,
    session_logger: std::sync::OnceLock<Arc<crate::logging::SessionLogger>>,
    /// SSH host-key (TOFU) verification store. Injected from lib.rs so the
    /// manager shares one instance with the fingerprint UI commands; headless
    /// entry points (CLI daemon) fall back to a lazily-created default store.
    fingerprint_store: std::sync::OnceLock<Arc<FingerprintStore>>,
}

impl SessionManager {
    /// Human keyboard input shares tracker state with reviewed CLI input.
    pub async fn send_keyboard_input(&self, id: &str, data: &[u8]) -> Result<()> {
        let session = self
            .get(id)
            .await
            .ok_or_else(|| anyhow!("Session not found: {id}"))?;
        let _guard = self
            .agent_input_tracker
            .lock_for_input(id)
            .await
            .map_err(anyhow::Error::msg)?;
        self.send_locked_keyboard_input(&session, data).await
    }

    /// A busy input lane is not an SSH failure. Never queue native keystrokes
    /// behind an approval: they would be delivered in a different shell state.
    pub async fn try_send_keyboard_input(&self, session: &Session, data: &[u8]) -> Result<bool> {
        let Some(_guard) = self.agent_input_tracker.try_lock_session(&session.id) else {
            return Ok(false);
        };
        self.send_locked_keyboard_input(session, data).await?;
        Ok(true)
    }

    pub(crate) async fn send_locked_keyboard_input(
        &self,
        session: &Session,
        data: &[u8],
    ) -> Result<()> {
        let (checkpoint, commands, sensitive) =
            self.agent_input_tracker.observe_keyboard(&session.id, data);
        let pending = self.agent_input_tracker.pending(checkpoint);
        self.write_keyboard_input(session, data, commands, sensitive, false)
            .await?;
        pending.commit();
        Ok(())
    }

    /// Caller holds the tracker lock and rolls back on failure. CLI keystrokes
    /// reach this point only after review; keep no-echo input out of history.
    pub(crate) async fn write_keyboard_input(
        &self,
        session: &Session,
        data: &[u8],
        commands: Vec<crate::mcp::guard::TrackedAgentCommand>,
        sensitive: bool,
        cli: bool,
    ) -> Result<()> {
        // Never turn a password prompt / no-echo input into stored command text.
        // Only retain human-typed text corroborated by the PTY's own echo.
        let echo = if !commands.is_empty() && !sensitive {
            Some(session.subscribe_with_replay().await)
        } else {
            None
        };
        if cli && !sensitive {
            session.mark_cli_typing(data);
        }
        session.write_to_ssh(data).await?;
        if commands.is_empty() {
            return Ok(());
        }
        let db = self.database.clone();
        let id = session.id.clone();
        let endpoint =
            if !cli && session.container.is_none() && db.credentials.profile_root().is_some() {
                session.document_endpoint.clone()
            } else {
                None
            };
        let revision = endpoint.as_ref().and(session.document_route_revision);
        let submitted_at = chrono::Utc::now().timestamp_millis();
        tokio::spawn(async move {
            let mut line = Vec::new();
            if let Some((backlog, mut live)) = echo {
                let bytes = backlog.concat();
                line.extend_from_slice(bytes.rsplit(|b| *b == b'\n').next().unwrap_or_default());
                // Enter can arrive in the same batch as the last keystrokes.
                let _ = tokio::time::timeout(Duration::from_millis(750), async {
                    while line.len() < 256 * 1024
                        && line.iter().filter(|b| **b == b'\n').count() < commands.len()
                    {
                        match live.recv().await {
                            Ok(bytes) => line.extend(bytes),
                            Err(_) => break,
                        }
                    }
                })
                .await;
            }
            let text = String::from_utf8_lossy(&line);
            let mut echoed = text.lines();
            for command in commands {
                let summary =
                    echoed_command(echoed.next().unwrap_or_default(), &command, sensitive);
                let event = crate::mcp::server::AgentActivityEvent {
                    id: uuid::Uuid::new_v4().to_string(),
                    tool: "input".into(),
                    summary: summary.to_owned(),
                    session_id: Some(id.clone()),
                    status: crate::mcp::server::AgentActivityStatus::Succeeded,
                    timestamp: submitted_at,
                };
                if let Err(error) = db.record_input_activity(
                    &event,
                    Some(if cli { "cli" } else { "user" }),
                    endpoint.as_ref(),
                    revision,
                ) {
                    log::error!("Could not save submitted input history: {error}");
                }
            }
        });
        Ok(())
    }
    pub fn new(database: Arc<Database>) -> Self {
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            opening: Default::default(),
            file_sessions: Default::default(),
            agent_input_tracker: Arc::new(crate::mcp::SharedAgentInputTracker::default()),
            local_shell_manager: std::sync::OnceLock::new(),
            database,
            tunnel_manager: std::sync::OnceLock::new(),
            session_logger: std::sync::OnceLock::new(),
            fingerprint_store: std::sync::OnceLock::new(),
        }
    }

    /// Register the fingerprint store so every connect path verifies the
    /// server's host key (TOFU) against the same store the fingerprint UI
    /// commands use.
    pub fn set_fingerprint_store(&self, store: Arc<FingerprintStore>) {
        let _ = self.fingerprint_store.set(store);
    }

    /// Resolve the fingerprint store: the injected instance when running
    /// inside the GUI, or a lazily-created store at the default location for
    /// headless entry points (CLI daemon). Connection must fail closed when
    /// the store cannot be opened.
    fn fingerprint_store(&self) -> Result<Arc<FingerprintStore>> {
        if let Some(store) = self.fingerprint_store.get() {
            return Ok(store.clone());
        }
        let store = Arc::new(FingerprintStore::new()?);
        let _ = self.fingerprint_store.set(store.clone());
        Ok(self.fingerprint_store.get().cloned().unwrap_or(store))
    }

    /// Build the host-key verification context for a (host, port) target.
    fn host_key_check(&self, host: &str, port: u16) -> Result<HostKeyCheck> {
        Ok(HostKeyCheck::new(
            self.fingerprint_store()?,
            host.to_string(),
            port,
        ))
    }

    /// Register the tunnel manager so killing a session also stops its tunnels.
    pub fn set_tunnel_manager(&self, tunnel_manager: Arc<crate::tunnel::TunnelManager>) {
        let _ = self.tunnel_manager.set(tunnel_manager);
    }

    /// Register the session logger so killing a session also stops (and
    /// flushes) its recording.
    pub fn set_session_logger(&self, session_logger: Arc<crate::logging::SessionLogger>) {
        let _ = self.session_logger.set(session_logger);
    }

    pub(crate) fn tunnel_service(&self) -> Option<Arc<crate::tunnel::TunnelManager>> {
        self.tunnel_manager.get().cloned()
    }

    pub(crate) fn recording_service(&self) -> Option<Arc<crate::logging::SessionLogger>> {
        self.session_logger.get().cloned()
    }

    /// Stop tunnels and recording for a dying session, if collaborators were
    /// injected. Best-effort: session teardown must not fail because of them.
    async fn run_lifecycle_cleanup(&self, session_id: &str) {
        if let Some(tunnel_manager) = self.tunnel_manager.get() {
            tunnel_manager.stop_all_for_session(session_id).await;
        }
        if let Some(session_logger) = self.session_logger.get() {
            session_logger.stop_for_session(session_id).await;
        }
    }

    pub fn is_teleport_server(&self, server_name: &str) -> Result<bool> {
        Ok(self
            .database
            .server_get_by_name(server_name)?
            .map(|server| server.is_teleport())
            .unwrap_or(false))
    }

    /// One saved-profile entry point for CLI and MCP; Teleport authenticates
    /// through the user's tsh profile, never through VibeShell SSH secrets.
    pub async fn create_saved(
        &self,
        server_name: &str,
        pty: Option<PtyConfig>,
    ) -> Result<Arc<Session>> {
        self.create_saved_with_policy(server_name, pty, PostLogin::RunConfigured)
            .await
    }

    pub async fn create_saved_with_policy(
        &self,
        server_name: &str,
        pty: Option<PtyConfig>,
        post_login: PostLogin,
    ) -> Result<Arc<Session>> {
        // Preserve the saved-profile contract before entering the shared
        // route resolver: callers historically receive an actionable
        // credential error (rather than a phantom connecting session) when
        // no saved secret exists. The resolver repeats this check inside its
        // transaction to close the edit/connect race.
        if !self.is_teleport_server(server_name)? {
            self.database
                .credential_get(server_name)?
                .ok_or_else(|| {
                    anyhow!(
                        "No saved credentials for server '{server_name}'. Save credentials in VibeShell before connecting"
                    )
                })?;
        }
        let _guard = if self.database.credentials.profile_root().is_some() {
            Some(self.reserve_open(server_name).await?)
        } else {
            None
        };
        self.connect_with_policy(server_name, None, pty, post_login)
            .await
    }

    pub(crate) async fn reserve_open(
        &self,
        server_name: &str,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        let lock = {
            let mut opening = self.opening.lock().expect("session open locks poisoned");
            opening.retain(|_, lock| lock.strong_count() > 0);
            let entry = opening.entry(server_name.to_owned()).or_default();
            entry.upgrade().unwrap_or_else(|| {
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                *entry = Arc::downgrade(&lock);
                lock
            })
        };
        tokio::time::timeout(Duration::from_secs(5), lock.lock_owned()).await
            .context("A connection to this server is already in progress. Wait for it instead of opening another session")
    }

    /// Atomically reuse or open a persistent shell. UI and IPC share this gate.
    pub async fn open_saved(&self, server_name: &str) -> Result<(Arc<Session>, bool)> {
        let _guard = self.reserve_open(server_name).await?;
        if let Some(session) = self.find_reusable_by_server_name(server_name).await {
            return Ok((session, true));
        }
        Ok((
            self.connect_with_policy(
                server_name,
                None,
                Some(PtyConfig::default()),
                PostLogin::RunConfigured,
            )
            .await?,
            false,
        ))
    }

    /// Route selection and authentication happen once, in the desktop. No
    /// temporary connection is ever published to the terminal manager.
    pub(crate) async fn file_connection(
        self: &Arc<Self>,
        name: &str,
    ) -> Result<(Arc<Self>, Arc<Session>, bool)> {
        let _guard = self.reserve_open(name).await?;
        if let Some(session) = self.find_reusable_by_server_name(name).await {
            return Ok((self.clone(), session, true));
        }
        let trust = self
            .fingerprint_store
            .get()
            .context("Desktop trust store unavailable")?;
        let files = Arc::new(Self::new(self.database.clone()));
        files.set_fingerprint_store(trust.clone());
        let session = files
            .connect_with_policy(name, None, Some(PtyConfig::default()), PostLogin::Skip)
            .await?;
        let mut active = self.file_sessions.lock().unwrap();
        active.retain(|s| s.strong_count() > 0);
        active.push(Arc::downgrade(&session));
        Ok((files, session, false))
    }

    pub async fn list(&self) -> Vec<SessionInfo> {
        let sessions = self.sessions.read().await;
        let mut infos = Vec::new();
        for session in sessions.values() {
            infos.push(session.get_info().await);
        }
        infos
    }

    pub async fn get(&self, id: &str) -> Option<Arc<Session>> {
        let sessions = self.sessions.read().await;
        sessions.get(id).cloned()
    }

    /// Resolve a full session UUID or an unambiguous prefix for MCP callers.
    pub async fn resolve(&self, id: &str) -> Result<Arc<Session>> {
        if let Some(session) = self.sessions.read().await.get(id).cloned() {
            return Ok(session);
        }
        let needle = id.trim().to_ascii_lowercase();
        if needle.len() < 4 {
            return Err(anyhow::anyhow!("Session reference '{}' is too short", id));
        }
        let sessions = self.sessions.read().await;
        let matches: Vec<_> = sessions
            .values()
            .filter(|session| session.id.to_ascii_lowercase().starts_with(&needle))
            .cloned()
            .collect();
        match matches.as_slice() {
            [session] => Ok(session.clone()),
            [] => Err(anyhow::anyhow!("Session not found: {}", id)),
            _ => Err(anyhow::anyhow!("Ambiguous session reference: {}", id)),
        }
    }

    pub async fn find_reusable_by_server_name(&self, server_name: &str) -> Option<Arc<Session>> {
        let server = self.database.server_get_by_name(server_name).ok()??;
        let revision = self
            .database
            .with_server_route(
                &server.id,
                rusqlite::TransactionBehavior::Deferred,
                |record, jump, _| {
                    anyhow::ensure!(record.name == server_name, "Server name changed");
                    Session::route_revision(&record, jump.as_ref())
                },
            )
            .ok()?;
        self.reusable_route(&server.id, revision).await
    }

    pub(crate) async fn reusable_route(
        &self,
        server_id: &str,
        revision: [u8; 32],
    ) -> Option<Arc<Session>> {
        let sessions = {
            let sessions = self.sessions.read().await;
            sessions.values().cloned().collect::<Vec<_>>()
        };

        let mut reusable = Vec::new();
        for session in sessions {
            if session.server_id != server_id
                || session.container.is_some()
                || session.document_route_revision != Some(revision)
            {
                continue;
            }
            if matches!(session.get_state().await, SessionState::Connected) {
                reusable.push(session);
            }
        }

        reusable
            .into_iter()
            .min_by(|a, b| (a.created_at(), &a.id).cmp(&(b.created_at(), &b.id)))
    }

    /// A native delete never disconnects a user or silently converts a jump
    /// route into a direct connection. Serialize with opens, then let SQLite
    /// check the exact reviewed row and dependent routes in one transaction.
    pub async fn remove_reviewed_profile(&self, server: &Server) -> Result<()> {
        let _guard = self.reserve_open(&server.name).await?;
        let mut sessions: Vec<_> = self
            .sessions
            .read()
            .await
            .values()
            .filter(|s| s.server_id == server.id)
            .cloned()
            .collect();
        sessions.extend(
            self.file_sessions
                .lock()
                .unwrap()
                .iter()
                .filter_map(std::sync::Weak::upgrade)
                .filter(|s| s.server_id == server.id),
        );
        for session in sessions {
            anyhow::ensure!(
                !matches!(
                    session.get_state().await,
                    SessionState::Connected | SessionState::Connecting
                ),
                "Close the server’s active sessions before removing it."
            );
        }
        self.database.server_delete_reviewed(server)
    }

    pub(crate) async fn remove_saved_profile(&self, id: &str) -> Result<()> {
        let server = self
            .database
            .server_get(id)?
            .context("Profile no longer exists.")?;
        self.remove_reviewed_profile(&server).await
    }

    /// Kill all sessions belonging to a server. Returns the killed session ids
    /// so callers can clean up per-session state (e.g. SFTP caches).
    pub async fn kill_by_server_id(&self, server_id: &str) -> Result<Vec<String>> {
        let session_ids: Vec<String> = {
            let sessions = self.sessions.read().await;
            sessions
                .values()
                .filter(|session| session.server_id == server_id)
                .map(|session| session.id.clone())
                .collect()
        };

        for session_id in &session_ids {
            info!(
                "[SessionManager] Killing session {} for deleted server {}",
                session_id, server_id
            );
            self.kill(session_id).await?;
        }

        Ok(session_ids)
    }

    pub async fn reap_inactive_sessions(&self, max_idle: Duration) -> Result<Vec<String>> {
        let sessions = {
            let sessions = self.sessions.read().await;
            sessions.values().cloned().collect::<Vec<_>>()
        };

        let mut stale_ids = Vec::new();
        for session in &sessions {
            let mut has_child = false;
            for child in &sessions {
                if child
                    .container
                    .as_ref()
                    .is_some_and(|c| c.parent_session_id == session.id)
                    && child.get_state().await == SessionState::Connected
                {
                    has_child = true;
                    break;
                }
            }
            if has_child {
                continue;
            }
            if session.should_reap(max_idle).await {
                stale_ids.push(session.id.clone());
            }
        }

        for session_id in &stale_ids {
            info!(
                "[SessionManager] Reaping inactive session {} after {:?} idle",
                session_id, max_idle
            );
            self.kill(session_id).await?;
        }

        Ok(stale_ids)
    }

    pub async fn create(&self, server_id: &str) -> Result<Arc<Session>> {
        let server = self
            .database
            .server_get(server_id)?
            .ok_or_else(|| anyhow!("Server not found: {}", server_id))?;
        self.create_for_server(&server).await
    }

    pub async fn create_by_name(&self, server_name: &str) -> Result<Arc<Session>> {
        let server = self
            .database
            .server_get_by_name(server_name)?
            .ok_or_else(|| anyhow!("Server not found: {}", server_name))?;
        self.create_for_server(&server).await
    }

    pub async fn list_containers(
        &self,
        parent_id: &str,
    ) -> Result<Vec<super::container::ContainerInfo>> {
        let parent = self
            .get(parent_id)
            .await
            .ok_or_else(|| anyhow!("Parent session not found"))?;
        anyhow::ensure!(
            parent.container.is_none(),
            "Nested container discovery is not supported"
        );
        anyhow::ensure!(
            parent.get_state().await == SessionState::Connected,
            "Connect the parent SSH session first"
        );
        let output = parent
            .exec_quick_command("docker ps --all --no-trunc --format '{{json .}}'")
            .await?;
        anyhow::ensure!(output.exit_code == 0, "Docker inventory failed; check Docker installation and permissions (no automatic sudo)");
        output
            .output
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).map_err(Into::into))
            .collect()
    }

    pub async fn create_container(
        &self,
        request: super::container::ContainerOpenRequest,
    ) -> Result<Arc<Session>> {
        use super::container::{quote, validate_request, ContainerContext, Inspect};
        validate_request(&request)?;
        let parent = self
            .get(&request.parent_session_id)
            .await
            .ok_or_else(|| anyhow!("Parent session not found"))?;
        anyhow::ensure!(
            parent.container.is_none(),
            "Nested container sessions are not supported"
        );
        anyhow::ensure!(
            parent.get_state().await == SessionState::Connected,
            "Parent session is not connected"
        );
        let client = parent.get_ssh_client().await.ok_or_else(|| anyhow!("Container PTYs currently require a direct SSH parent; this transport cannot open an independent channel"))?;
        let inspect = format!(
            "docker inspect --type container --format '{}' -- {}",
            r#"{"id":{{json .Id}},"name":{{json .Name}},"running":{{json .State.Running}}}"#,
            quote(&request.container)
        );
        let result = parent.exec_quick_command(&inspect).await?;
        anyhow::ensure!(
            result.exit_code == 0,
            "Docker inspect failed; container was not opened"
        );
        let context = ContainerContext::from_inspect(
            request,
            serde_json::from_str::<Inspect>(&result.output)?,
        )?;
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let marker = format!("\x1b]999;vibeshell-container;{nonce}\x07");
        let start = format!(
            "printf '\\033]999;vibeshell-container;{nonce}\\007'; exec {} -il",
            quote(&context.shell)
        );
        let (input, mut inputs) = tokio::sync::mpsc::channel(256);
        let (output, _) = tokio::sync::broadcast::channel(256);
        let (terminal_output, mut bytes) = tokio::sync::mpsc::channel(256);
        let mut child_client = client.fork_terminal(terminal_output);
        child_client
            .open_exec_terminal(
                &context.command(&start, true),
                marker.as_bytes(),
                Some(PtyConfig::default()),
            )
            .await?;
        let mut child = Session::new(
            parent.server_id.clone(),
            format!(
                "{} / {} [{}]",
                parent.server_name,
                context.name,
                &context.container_id[..12]
            ),
            input,
            output,
        );
        child.container = Some(context);
        let child = Arc::new(child);
        child.set_ssh_client(child_client).await;
        child.set_state(SessionState::Connected).await;
        let weak = Arc::downgrade(&child);
        tokio::spawn(async move {
            while let Some(data) = inputs.recv().await {
                let Some(child) = weak.upgrade() else {
                    break;
                };
                if child.write_to_ssh(&data).await.is_err() {
                    break;
                }
            }
        });
        let weak = Arc::downgrade(&child);
        tokio::spawn(async move {
            while let Some(data) = bytes.recv().await {
                let Some(child) = weak.upgrade() else {
                    break;
                };
                child.publish_output(data).await;
            }
        });
        self.sessions
            .write()
            .await
            .insert(child.id.clone(), child.clone());
        Ok(child)
    }

    async fn create_for_server(&self, server: &Server) -> Result<Arc<Session>> {
        // For backward compatibility, create a session in connecting state
        // The actual SSH connection should be done via create_with_credentials
        let (input_tx, _input_rx) = tokio::sync::mpsc::channel(256);
        let (output_tx, _) = tokio::sync::broadcast::channel(256);

        let session = Arc::new(Session::new(
            server.id.clone(),
            server.name.clone(),
            input_tx,
            output_tx,
        ));

        // Session stays in Connecting state until connect_session is called
        let mut sessions = self.sessions.write().await;
        sessions.insert(session.id.clone(), session.clone());

        Ok(session)
    }

    /// Create a session and connect with provided credentials
    /// Supports jump host (ProxyJump) connections and post-login commands
    pub async fn create_with_credentials(
        &self,
        server_name: &str,
        credential: SshCredential,
        pty_config: Option<PtyConfig>,
    ) -> Result<Arc<Session>> {
        self.connect_with_policy(
            server_name,
            Some(credential),
            pty_config,
            PostLogin::RunConfigured,
        )
        .await
    }

    async fn connect_with_policy(
        &self,
        server_name: &str,
        credential: Option<SshCredential>,
        pty_config: Option<PtyConfig>,
        post_login: PostLogin,
    ) -> Result<Arc<Session>> {
        let selected = self
            .database
            .server_get_by_name(server_name)?
            .ok_or_else(|| anyhow!("Server not found: {server_name}"))?;
        // A concurrent rename, credential edit or jump change must not combine
        // a login from one profile with an endpoint from another.
        let (server, stored, jump) = self.database.with_server_route(
            &selected.id,
            rusqlite::TransactionBehavior::Deferred,
            |server, jump, conn| {
                anyhow::ensure!(selected == server, "Server changed. Review the route and reconnect.");
                let load = |s: &Server| {
                    self.database.credential_get_on(conn, &s.name)?.ok_or_else(|| anyhow!(
                        "No saved credentials for server '{}'. Save credentials in VibeShell before connecting",
                        s.name
                    ))
                };
                let stored = (credential.is_none() && !server.is_teleport())
                    .then(|| load(&server)).transpose()?;
                let jump = jump.map(|s| load(&s).map(|c| (s, c))).transpose()?;
                Ok((server, stored, jump))
            },
        )?;
        let credential = match (credential, stored) {
            (Some(c), _) => c,
            (_, Some(c)) => SshCredential::from_stored(c)?,
            _ => SshCredential::Password(String::new()), // tsh authenticates Teleport
        };
        self.connect_resolved(server, credential, jump, pty_config, post_login, None)
            .await
    }

    /// Connect only the resolved records. In particular, do not re-resolve a
    /// reviewed profile by a mutable name after its credentials are loaded.
    pub(crate) async fn connect_resolved(
        &self,
        mut server: Server,
        credential: SshCredential,
        jump: Option<(Server, crate::storage::database::Credential)>,
        pty_config: Option<PtyConfig>,
        post_login: PostLogin,
        timing: Option<crate::ssh::client::TransportTiming>,
    ) -> Result<Arc<Session>> {
        let revision = Session::route_revision(&server, jump.as_ref().map(|(host, _)| host))?;
        // Apply before branching into Teleport or SSH (including ProxyJump).
        if post_login == PostLogin::Skip {
            server.post_login_command = None;
        }

        info!(
            "[SessionManager] Found server: {}@{}:{}",
            server.username, server.host, server.port
        );

        if server.is_teleport() {
            return self
                .create_teleport_session(server, revision, pty_config)
                .await;
        }

        // Create channels for input/output
        let (input_tx, mut input_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(256);
        let (output_tx, _) = tokio::sync::broadcast::channel::<Vec<u8>>(256);

        // Create a channel for SSH output that will be bridged to broadcast
        let (ssh_output_tx, mut ssh_output_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(256);

        // Create the session
        let session = Arc::new(Session::for_profile(
            &server,
            revision,
            input_tx,
            output_tx.clone(),
        ));

        info!("[SessionManager] Session created with ID: {}", session.id);

        // === Jump Host Support ===
        anyhow::ensure!(
            server.jump_host_id.as_deref() == jump.as_ref().map(|(s, _)| s.id.as_str()),
            "Missing or mismatched SSH jump host"
        );
        if let Some((jump_server, jump_cred)) = jump {
            if jump_server.is_teleport() {
                anyhow::bail!("A Teleport profile cannot be used as a raw SSH jump host");
            }
            info!(
                "[SessionManager] Jump host: {}@{}:{}",
                jump_server.username, jump_server.host, jump_server.port
            );

            // Create a separate SSH client for the jump host (with a dummy output channel)
            let (jump_output_tx, _jump_output_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
            let mut jump_ssh = SshClient::with_timing(jump_output_tx, timing);
            // TOFU: the jump host's key must be verified too — its credentials
            // are sent during this handshake, so an untrusted/changed key must
            // abort before authentication.
            jump_ssh.set_host_key_check(self.host_key_check(&jump_server.host, jump_server.port)?);

            // Connect to jump host. Imported profiles may reference a local
            // key path instead of duplicating private-key contents in SQLite.
            match SshCredential::from_stored(jump_cred)? {
                SshCredential::Password(password) => {
                    info!("[SessionManager] Connecting to jump host with password...");
                    jump_ssh
                        .connect_password(
                            &jump_server.host,
                            jump_server.port,
                            &jump_server.username,
                            &password,
                        )
                        .await?;
                }
                SshCredential::PrivateKey { key, passphrase } => {
                    info!("[SessionManager] Connecting to jump host with key...");
                    jump_ssh
                        .connect_key(
                            &jump_server.host,
                            jump_server.port,
                            &jump_server.username,
                            &key,
                            passphrase.as_deref(),
                        )
                        .await?;
                }
            }

            info!("[SessionManager] Connected to jump host, opening tunnel to target...");

            // Open a direct-tcpip channel from jump host to the target server
            let jump_handle_arc = jump_ssh.session_arc();
            let forward_channel = {
                let handle_guard = jump_handle_arc.lock().await;
                let handle = handle_guard
                    .as_ref()
                    .ok_or_else(|| anyhow!("Jump host SSH session not available"))?;
                let open = handle.channel_open_direct_tcpip(
                    &server.host,
                    server.port as u32,
                    "127.0.0.1",
                    0,
                );
                match timing {
                    Some(t) => tokio::time::timeout(t.connect_timeout, open)
                        .await
                        .map_err(|_| {
                            anyhow!(
                                "SSH jump tunnel timed out after {}s",
                                t.connect_timeout.as_secs()
                            )
                        })?,
                    None => open.await,
                }
                .map_err(|e| anyhow!("Failed to open tunnel through jump host: {}", e))?
            };

            info!("[SessionManager] Tunnel through jump host established");

            // Create a local TCP listener bridge
            // The target SSH client will connect to this local port which bridges through the jump host
            let bridge_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let bridge_port = bridge_listener.local_addr()?.port();
            info!(
                "[SessionManager] Bridge listener on 127.0.0.1:{}",
                bridge_port
            );

            // Spawn bridge task
            let bridge_handle = tokio::spawn(async move {
                match bridge_listener.accept().await {
                    Ok((tcp_stream, _)) => {
                        // One cancellation scope, with correct half-close semantics.
                        let mut channel_stream = forward_channel.into_stream();
                        let mut tcp_stream = tcp_stream;
                        let _ = tokio::io::copy_bidirectional(&mut tcp_stream, &mut channel_stream)
                            .await;
                    }
                    Err(e) => {
                        error!("[SessionManager] Bridge accept error: {}", e);
                    }
                }
                // Keep jump_ssh alive as long as this task runs
                drop(jump_ssh);
            });

            // Drop-guard: if any step below fails, abort the bridge task so
            // its listener and the jump-host SSH connection do not leak.
            let bridge_guard = JumpBridgeGuard::new(bridge_handle);

            // Now connect the target SSH through our local bridge
            let mut ssh_client = SshClient::with_timing(ssh_output_tx, timing);
            ssh_client.use_internal_bridge();
            // TOFU: the SSH handshake traverses the jump tunnel, so the key
            // presented during this handshake belongs to the TARGET server.
            // Verify it under the target's real identity, not the local
            // bridge address.
            ssh_client.set_host_key_check(self.host_key_check(&server.host, server.port)?);
            info!(
                "[SessionManager] Connecting to target through bridge at 127.0.0.1:{}...",
                bridge_port
            );

            match credential {
                SshCredential::Password(password) => {
                    ssh_client
                        .connect_password("127.0.0.1", bridge_port, &server.username, &password)
                        .await?;
                }
                SshCredential::PrivateKey { key, passphrase } => {
                    ssh_client
                        .connect_key(
                            "127.0.0.1",
                            bridge_port,
                            &server.username,
                            &key,
                            passphrase.as_deref(),
                        )
                        .await?;
                }
            }

            info!("[SessionManager] Target SSH connected via jump host, opening shell...");
            ssh_client.open_shell(pty_config).await?;

            session.set_ssh_client(ssh_client).await;
            session.set_state(SessionState::Connected).await;

            // Session is live: the bridge task ends by itself when the
            // session's TCP stream closes, so disarm the drop-guard.
            bridge_guard.keep_alive();
        } else {
            // === Direct Connection (no jump host) ===
            let mut ssh_client = SshClient::with_timing(ssh_output_tx, timing);
            // TOFU: verify the server's host key before credentials are sent.
            ssh_client.set_host_key_check(self.host_key_check(&server.host, server.port)?);

            info!("[SessionManager] Connecting SSH client...");
            match &credential {
                SshCredential::Password(_) => {
                    info!("[SessionManager] Using password authentication");
                }
                SshCredential::PrivateKey { passphrase, .. } => {
                    info!(
                        "[SessionManager] Using key authentication (passphrase: {})",
                        if passphrase.is_some() { "yes" } else { "no" }
                    );
                }
            }

            match credential {
                SshCredential::Password(password) => {
                    ssh_client
                        .connect_password(&server.host, server.port, &server.username, &password)
                        .await?;
                }
                SshCredential::PrivateKey { key, passphrase } => {
                    ssh_client
                        .connect_key(
                            &server.host,
                            server.port,
                            &server.username,
                            &key,
                            passphrase.as_deref(),
                        )
                        .await?;
                }
            }

            info!("[SessionManager] SSH connected, opening shell...");
            ssh_client.open_shell(pty_config).await?;

            session.set_ssh_client(ssh_client).await;
            session.set_state(SessionState::Connected).await;
        }

        info!("[SessionManager] Shell opened successfully");

        // Spawn task to bridge SSH output to broadcast channel
        let session_for_output = Arc::downgrade(&session);
        let session_id_for_output = session.id.clone();
        tokio::spawn(async move {
            debug!(
                "[SessionManager] Output bridge task started for session {}",
                session_id_for_output
            );
            while let Some(data) = ssh_output_rx.recv().await {
                let Some(session) = session_for_output.upgrade() else {
                    break;
                };
                session.publish_output(data).await;
            }
            debug!(
                "[SessionManager] Output bridge task ended for session {}",
                session_id_for_output
            );
        });

        // Spawn task to bridge input channel to SSH stdin
        let session_clone = Arc::downgrade(&session);
        let session_id_for_input = session.id.clone();
        tokio::spawn(async move {
            debug!(
                "[SessionManager] Input bridge task started for session {}",
                session_id_for_input
            );
            while let Some(data) = input_rx.recv().await {
                let Some(session) = session_clone.upgrade() else {
                    break;
                };
                if let Err(e) = session.write_to_ssh(&data).await {
                    error!(
                        "[SessionManager] Error writing to SSH for session {}: {}",
                        session_id_for_input, e
                    );
                    break;
                }
            }
            debug!(
                "[SessionManager] Input bridge task ended for session {}",
                session_id_for_input
            );
        });

        // === Post-login Command ===
        if let Some(ref cmd) = server.post_login_command {
            if !cmd.trim().is_empty() {
                let session_for_cmd = session.clone();
                let cmd_str = cmd.clone();
                let sid = session.id.clone();
                tokio::spawn(async move {
                    // Small delay to let shell initialize
                    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                    let cmd_with_newline = format!("{}\n", cmd_str);
                    if let Err(e) = session_for_cmd
                        .write_to_ssh(cmd_with_newline.as_bytes())
                        .await
                    {
                        warn!(
                            "[SessionManager] Failed to send post-login command for session {}: {}",
                            sid, e
                        );
                    } else {
                        // Never log the command content: post-login commands
                        // may embed tokens. Session id + length are enough.
                        info!(
                            "[SessionManager] Sent post-login command for session {} ({} chars, content not logged)",
                            sid,
                            cmd_str.len()
                        );
                    }
                });
            }
        }

        // Store the session
        let mut sessions = self.sessions.write().await;
        sessions.insert(session.id.clone(), session.clone());

        info!(
            "[SessionManager] Session {} ready and connected",
            session.id
        );
        Ok(session)
    }

    async fn create_teleport_session(
        &self,
        server: Server,
        revision: [u8; 32],
        pty_config: Option<PtyConfig>,
    ) -> Result<Arc<Session>> {
        let (input_tx, mut input_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(256);
        let (output_tx, _) = tokio::sync::broadcast::channel::<Vec<u8>>(256);
        let session = Arc::new(Session::for_profile(&server, revision, input_tx, output_tx));

        self.attach_teleport(&session, &server, pty_config).await?;

        let session_clone = Arc::downgrade(&session);
        let session_id_for_input = session.id.clone();
        tokio::spawn(async move {
            while let Some(data) = input_rx.recv().await {
                let Some(session) = session_clone.upgrade() else {
                    break;
                };
                if let Err(e) = session.write_to_ssh(&data).await {
                    error!(
                        "[SessionManager] Error writing to Teleport PTY for session {}: {}",
                        session_id_for_input, e
                    );
                    break;
                }
            }
        });

        self.send_post_login_command(&session, &server).await?;

        let mut sessions = self.sessions.write().await;
        sessions.insert(session.id.clone(), session.clone());
        info!(
            "[SessionManager] Teleport session {} ready ({})",
            session.id, server.name
        );
        Ok(session)
    }

    async fn attach_teleport(
        &self,
        session: &Arc<Session>,
        server: &Server,
        pty_config: Option<PtyConfig>,
    ) -> Result<()> {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            let _ = (session, server, pty_config);
            anyhow::bail!("Teleport sessions are not supported on mobile");
        }

        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            let target = TeleportTarget::from_server(server)?;
            crate::services::server::validate_transport(server).map_err(|e| anyhow!(e))?;
            let cols = pty_config.as_ref().map(|config| config.cols).unwrap_or(80);
            let rows = pty_config.as_ref().map(|config| config.rows).unwrap_or(24);
            let (output_tx, mut output_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(256);
            session.disconnect().await?;
            session.set_state(SessionState::Connecting).await;
            let pty = match crate::teleport::spawn_tsh_ssh(&target, cols, rows, output_tx).await {
                Ok(pty) => pty,
                Err(error) => {
                    session.set_state(SessionState::Error).await;
                    return Err(error);
                }
            };
            session.set_teleport_target(target).await;
            session.set_teleport_pty(pty).await;
            session.set_state(SessionState::Connected).await;

            let session_for_output = Arc::downgrade(session);
            tokio::spawn(async move {
                while let Some(data) = output_rx.recv().await {
                    let Some(session) = session_for_output.upgrade() else {
                        break;
                    };
                    session.publish_output(data).await;
                }
            });
            Ok(())
        }
    }

    async fn send_post_login_command(&self, session: &Arc<Session>, server: &Server) -> Result<()> {
        if let Some(ref cmd) = server.post_login_command {
            if cmd.trim().is_empty() {
                return Ok(());
            }
            // The remote readiness handshake has completed, not a guessed sleep.
            session.write_to_ssh(format!("{cmd}\n").as_bytes()).await?;
        }
        Ok(())
    }

    /// Connect an existing session with credentials
    pub async fn connect_session(
        &self,
        session_id: &str,
        credential: SshCredential,
        pty_config: Option<PtyConfig>,
    ) -> Result<()> {
        info!(
            "[SessionManager] Connecting existing session {}",
            session_id
        );

        let session = {
            let sessions = self.sessions.read().await;
            sessions.get(session_id).cloned().ok_or_else(|| {
                error!("[SessionManager] Session not found: {}", session_id);
                anyhow!("Session not found: {}", session_id)
            })?
        };

        anyhow::ensure!(session.container.is_none(), "Container sessions cannot reconnect as a host shell; open a new container session from its connected parent");

        // Get server info
        let server = self
            .database
            .server_get(&session.server_id)?
            .ok_or_else(|| {
                error!(
                    "[SessionManager] Server not found for session {}",
                    session_id
                );
                anyhow!("Server not found for session")
            })?;

        info!(
            "[SessionManager] Connecting to {}@{}:{}",
            server.username, server.host, server.port
        );

        if server.is_teleport() {
            self.attach_teleport(&session, &server, pty_config).await?;
            self.send_post_login_command(&session, &server).await?;
            info!(
                "[SessionManager] Teleport session {} connected successfully",
                session_id
            );
            return Ok(());
        }

        // Create channel for SSH output
        let (ssh_output_tx, mut ssh_output_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(256);

        // Create and connect SSH client
        let mut ssh_client = SshClient::new(ssh_output_tx);
        // TOFU: verify the server's host key before credentials are sent
        // (reconnect path — same enforcement as a fresh connection).
        ssh_client.set_host_key_check(self.host_key_check(&server.host, server.port)?);

        info!("[SessionManager] Starting SSH connection...");
        match &credential {
            SshCredential::Password(_) => {
                info!("[SessionManager] Using password authentication");
            }
            SshCredential::PrivateKey { passphrase, .. } => {
                info!(
                    "[SessionManager] Using key authentication (passphrase: {})",
                    if passphrase.is_some() { "yes" } else { "no" }
                );
            }
        }

        match credential {
            SshCredential::Password(password) => {
                ssh_client
                    .connect_password(&server.host, server.port, &server.username, &password)
                    .await?;
            }
            SshCredential::PrivateKey { key, passphrase } => {
                ssh_client
                    .connect_key(
                        &server.host,
                        server.port,
                        &server.username,
                        &key,
                        passphrase.as_deref(),
                    )
                    .await?;
            }
        }

        info!("[SessionManager] SSH connected, opening shell...");

        // Open shell with PTY
        ssh_client.open_shell(pty_config).await?;

        info!(
            "[SessionManager] Shell opened successfully for session {}",
            session_id
        );

        // Store the SSH client in the session
        session.set_ssh_client(ssh_client).await;
        session.set_state(SessionState::Connected).await;

        // Bridge SSH output to session broadcast
        let session_for_output = Arc::downgrade(&session);
        let session_id_clone = session_id.to_string();
        tokio::spawn(async move {
            debug!(
                "[SessionManager] Output bridge task started for session {}",
                session_id_clone
            );
            while let Some(data) = ssh_output_rx.recv().await {
                let Some(session) = session_for_output.upgrade() else {
                    break;
                };
                session.publish_output(data).await;
            }
            debug!(
                "[SessionManager] Output bridge task ended for session {}",
                session_id_clone
            );
        });

        info!(
            "[SessionManager] Session {} connected successfully",
            session_id
        );
        Ok(())
    }

    pub async fn kill(&self, id: &str) -> Result<()> {
        info!("[SessionManager] Killing session {}", id);
        let session = self.sessions.write().await.remove(id);
        if let Some(session) = session {
            // Backend lifecycle closure: stop tunnels and recording that only
            // the frontend used to remember. Runs for every teardown path
            // (session_kill, session_kill_all, delete_server, reaper).
            self.run_lifecycle_cleanup(id).await;
            // Disconnect SSH gracefully
            if let Err(e) = session.disconnect().await {
                error!("[SessionManager] Error disconnecting session {}: {}", id, e);
            } else {
                info!("[SessionManager] Session {} disconnected successfully", id);
            }
        } else {
            warn!("[SessionManager] Session {} not found for kill", id);
        }
        Ok(())
    }

    pub async fn kill_all(&self) -> Result<()> {
        info!("[SessionManager] Killing all sessions");
        // Move ownership out before awaiting cleanup. Other sessions must
        // remain accessible while a slow peer is disconnecting.
        let sessions = std::mem::take(&mut *self.sessions.write().await);
        let count = sessions.len();
        for (id, session) in &sessions {
            self.run_lifecycle_cleanup(id).await;
            if let Err(e) = session.disconnect().await {
                error!("[SessionManager] Error disconnecting session {}: {}", id, e);
            }
        }
        info!("[SessionManager] Killed {} sessions", count);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Database;
    use tokio::sync::{broadcast, mpsc};

    async fn manager_with_ids(ids: &[&str]) -> SessionManager {
        let temp = tempfile::tempdir().unwrap();
        let database = Arc::new(Database::new_at(temp.path().join("sessions.db")).unwrap());
        let manager = SessionManager::new(database);
        let mut sessions = manager.sessions.write().await;
        for id in ids {
            let (input_tx, _) = mpsc::channel(1);
            let (output_tx, _) = broadcast::channel(1);
            let mut session = Session::new("server".into(), "server".into(), input_tx, output_tx);
            session.id = (*id).into();
            sessions.insert(session.id.clone(), Arc::new(session));
        }
        drop(sessions);
        manager
    }

    #[tokio::test]
    async fn resolve_accepts_full_and_unique_prefix() {
        let manager = manager_with_ids(&["abcdef01-0000-0000-0000-000000000001"]).await;
        assert_eq!(
            manager.resolve("abcdef01").await.unwrap().id,
            "abcdef01-0000-0000-0000-000000000001"
        );
        assert!(manager.resolve("abc").await.is_err());
    }

    #[tokio::test]
    async fn resolve_rejects_ambiguous_prefix() {
        let manager = manager_with_ids(&[
            "abcdef01-0000-0000-0000-000000000001",
            "abcdef01-0000-0000-0000-000000000002",
        ])
        .await;
        let error = match manager.resolve("abcdef01").await {
            Ok(_) => panic!("ambiguous prefix should fail"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("Ambiguous"));
    }

    #[test]
    fn stored_private_key_can_reference_a_local_file() {
        let temp = tempfile::tempdir().unwrap();
        let key_path = temp.path().join("id_ed25519");
        std::fs::write(&key_path, "private-key-material").unwrap();
        let credential = crate::storage::database::Credential {
            id: "credential-id".to_string(),
            server_name: "imported".to_string(),
            auth_type: "key_with_passphrase".to_string(),
            credential: String::new(),
            passphrase: Some(String::new()),
            key_path: Some(key_path.to_string_lossy().into_owned()),
            created_at: 0,
        };

        match SshCredential::from_stored(credential).unwrap() {
            SshCredential::PrivateKey { key, passphrase } => {
                assert_eq!(key, "private-key-material");
                assert!(passphrase.is_none());
            }
            SshCredential::Password(_) => panic!("expected private-key credential"),
        }
    }
}
