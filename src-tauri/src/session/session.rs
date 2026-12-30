use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, Mutex, RwLock};
use uuid::Uuid;

use crate::replay::OutputReplayBuffer;
use crate::ssh::{ClientHandler, SshClient};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Connecting,
    Connected,
    Disconnected,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<super::container::ContainerContext>,
    pub id: String,
    pub server_id: String,
    pub server_name: String,
    pub state: SessionState,
    pub created_at: i64,
    pub clients: usize,
}

/// Non-secret routing identity from the profile actually used by a connected
/// session, not a mutable profile lookup when a document is later recovered.
/// Never part of SessionInfo, IPC, or workspace autosave.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocumentEndpoint {
    pub profile_id: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub jump_host_id: Option<String>,
    pub teleport_proxy: Option<String>,
}

/// An MCP connection cannot decrement another client's attachment count.
/// A gateway owns at most one lease per session. Dropping the router releases
/// its leases without keeping the SSH transport or runtime alive.
pub(crate) struct AgentLease(Arc<AtomicUsize>);

impl Drop for AgentLease {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct Session {
    pub(crate) document_endpoint: Option<DocumentEndpoint>,
    // Immutable revision of the resolved server and jump used at connect
    // time. Not part of the public SessionInfo or the CLI wire protocol.
    pub(crate) document_route_revision: Option<[u8; 32]>,
    pub container: Option<super::container::ContainerContext>,
    teleport_target: Mutex<Option<crate::teleport::TeleportTarget>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    teleport_pty: Mutex<Option<Arc<crate::teleport::TeleportPty>>>,
    pub id: String,
    pub server_id: String,
    pub server_name: String,
    state: Arc<RwLock<SessionState>>,
    created_at: i64,

    // SSH client for this session
    ssh_client: Arc<Mutex<Option<SshClient>>>,

    // Channel for sending input to SSH
    input_tx: mpsc::Sender<Vec<u8>>,

    // Broadcast channel for output to all clients
    output_tx: broadcast::Sender<Vec<u8>>,

    cli_typing: broadcast::Sender<String>,

    // Buffered output replay so late listeners still receive the initial shell prompt.
    output_replay: Arc<Mutex<OutputReplayBuffer>>,

    // Ensure we only spawn one app output forwarder per session.
    output_forwarder_started: Arc<Mutex<bool>>,

    // Track connected clients
    client_count: Arc<RwLock<usize>>,
    agent_leases: Arc<AtomicUsize>,

    // Last observed activity (attach/input/output/resize/exec).
    last_activity: Arc<RwLock<Instant>>,
}

impl Session {
    pub fn new(
        server_id: String,
        server_name: String,
        input_tx: mpsc::Sender<Vec<u8>>,
        output_tx: broadcast::Sender<Vec<u8>>,
    ) -> Self {
        Self {
            document_endpoint: None,
            document_route_revision: None,
            container: None,
            teleport_target: Mutex::new(None),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            teleport_pty: Mutex::new(None),
            id: Uuid::new_v4().to_string(),
            server_id,
            server_name,
            state: Arc::new(RwLock::new(SessionState::Connecting)),
            created_at: Utc::now().timestamp(),
            ssh_client: Arc::new(Mutex::new(None)),
            input_tx,
            output_tx,
            cli_typing: broadcast::channel(128).0,
            output_replay: Arc::new(Mutex::new(OutputReplayBuffer::default())),
            output_forwarder_started: Arc::new(Mutex::new(false)),
            client_count: Arc::new(RwLock::new(0)),
            agent_leases: Arc::default(),
            last_activity: Arc::new(RwLock::new(Instant::now())),
        }
    }

    pub(crate) fn route_revision(
        server: &crate::storage::Server,
        jump: Option<&crate::storage::Server>,
    ) -> Result<[u8; 32]> {
        use sha2::{Digest, Sha256};
        Ok(Sha256::digest(serde_json::to_vec(&(server, jump))?).into())
    }

    pub(super) fn for_profile(
        server: &crate::storage::Server,
        route_revision: [u8; 32],
        input_tx: mpsc::Sender<Vec<u8>>,
        output_tx: broadcast::Sender<Vec<u8>>,
    ) -> Self {
        let mut session = Self::new(server.id.clone(), server.name.clone(), input_tx, output_tx);
        session.document_route_revision = Some(route_revision);
        if !server.id.is_empty()
            && !server.host.is_empty()
            && !server.username.is_empty()
            && (!server.is_teleport()
                || server
                    .teleport_proxy
                    .as_ref()
                    .is_some_and(|p| !p.is_empty()))
        {
            session.document_endpoint = Some(DocumentEndpoint {
                profile_id: server.id.clone(),
                host: server.host.clone(),
                port: server.port,
                username: server.username.clone(),
                jump_host_id: server.jump_host_id.clone(),
                teleport_proxy: server
                    .is_teleport()
                    .then(|| server.teleport_proxy.clone())
                    .flatten(),
            });
        }
        session
    }

    pub fn subscribe_cli_typing(&self) -> broadcast::Receiver<String> {
        self.cli_typing.subscribe()
    }

    /// Decoration only: transmit line shape, never input contents/escape codes.
    pub fn mark_cli_typing(&self, data: &[u8]) {
        let Ok(text) = std::str::from_utf8(data) else {
            return;
        };
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty()
            || text
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\r')
        {
            return;
        }
        let shape = text
            .chars()
            .map(|c| if c == '\r' || c == '\n' { c } else { ' ' })
            .collect();
        let _ = self.cli_typing.send(shape);
    }

    pub async fn mark_activity(&self) {
        let mut last_activity = self.last_activity.write().await;
        *last_activity = Instant::now();
    }

    pub async fn idle_for(&self) -> Duration {
        let last_activity = self.last_activity.read().await;
        last_activity.elapsed()
    }

    pub async fn should_reap(&self, max_idle: Duration) -> bool {
        self.client_count().await == 0 && self.idle_for().await >= max_idle
    }

    /// Set the SSH client for this session
    pub async fn set_ssh_client(&self, client: SshClient) {
        let mut ssh_guard = self.ssh_client.lock().await;
        *ssh_guard = Some(client);
    }

    pub async fn set_teleport_target(&self, target: crate::teleport::TeleportTarget) {
        *self.teleport_target.lock().await = Some(target);
    }

    pub async fn teleport_target(&self) -> Option<crate::teleport::TeleportTarget> {
        self.teleport_target.lock().await.clone()
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub async fn set_teleport_pty(&self, pty: crate::teleport::TeleportPty) {
        *self.teleport_pty.lock().await = Some(Arc::new(pty));
    }

    /// Get a reference to the output broadcast sender
    pub fn output_sender(&self) -> broadcast::Sender<Vec<u8>> {
        self.output_tx.clone()
    }

    pub async fn set_state(&self, state: SessionState) {
        let mut s = self.state.write().await;
        *s = state;
    }

    pub async fn get_state(&self) -> SessionState {
        let state = self.state.read().await.clone();
        if state == SessionState::Connected {
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if let Some(pty) = self.teleport_pty.lock().await.as_ref() {
                if !pty.is_alive() {
                    return SessionState::Disconnected;
                }
            }
            let client = self.ssh_client.lock().await.clone();
            if let Some(client) = client {
                if !client.is_shell_open().await {
                    return SessionState::Disconnected;
                }
            }
        }
        state
    }

    pub async fn get_info(&self) -> SessionInfo {
        SessionInfo {
            container: self.container.clone(),
            id: self.id.clone(),
            server_id: self.server_id.clone(),
            server_name: self.server_name.clone(),
            state: self.get_state().await,
            created_at: self.created_at,
            clients: self.client_count().await,
        }
    }

    pub fn created_at(&self) -> i64 {
        self.created_at
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Vec<u8>> {
        self.output_tx.subscribe()
    }

    pub async fn replay_output(&self) -> Vec<Vec<u8>> {
        let replay = self.output_replay.lock().await;
        replay.snapshot()
    }

    /// Snapshot and subscribe under the publishing lock: no gap or duplicate
    /// between buffered and live bytes when a second client attaches.
    pub async fn subscribe_with_replay(&self) -> (Vec<Vec<u8>>, broadcast::Receiver<Vec<u8>>) {
        let replay = self.output_replay.lock().await;
        (replay.snapshot(), self.subscribe())
    }

    /// After Lagged(n), Tokio has advanced the receiver past n chunks. The
    /// unread tail may have grown again while the IPC socket was blocked.
    /// Sample it under the publishing lock so only the gap is copied, never
    /// the pre-attach history or bytes the receiver will still deliver.
    pub(crate) async fn recover_output_gap(
        &self,
        receiver: &broadcast::Receiver<Vec<u8>>,
        missed: u64,
    ) -> Option<Vec<u8>> {
        let replay = self.output_replay.lock().await;
        replay.gap_before(receiver.len(), usize::try_from(missed).ok()?)
    }

    pub async fn publish_output(&self, data: Vec<u8>) {
        // Keep a one-to-one correspondence between replay and broadcast chunks.
        if data.is_empty() {
            return;
        }
        {
            let mut replay = self.output_replay.lock().await;
            replay.push(&data);
            let _ = self.output_tx.send(data);
        }

        self.mark_activity().await;
    }

    pub async fn try_start_output_forwarder(&self) -> bool {
        let mut started = self.output_forwarder_started.lock().await;
        if *started {
            false
        } else {
            *started = true;
            true
        }
    }

    pub async fn send_input(&self, data: Vec<u8>) -> Result<()> {
        self.mark_activity().await;
        self.input_tx.send(data).await?;
        Ok(())
    }

    pub async fn attach(&self) {
        let mut count = self.client_count.write().await;
        *count += 1;
        drop(count);
        self.mark_activity().await;
    }

    pub async fn detach(&self) {
        let mut count = self.client_count.write().await;
        if *count > 0 {
            *count -= 1;
        }
        drop(count);
        self.mark_activity().await;
    }

    pub(crate) fn agent_lease(&self) -> AgentLease {
        self.agent_leases.fetch_add(1, Ordering::Relaxed);
        AgentLease(self.agent_leases.clone())
    }

    pub async fn client_count(&self) -> usize {
        *self.client_count.read().await + self.agent_leases.load(Ordering::Relaxed)
    }

    /// Send data to the SSH shell
    pub async fn write_to_ssh(&self, data: &[u8]) -> Result<()> {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            let pty = self.teleport_pty.lock().await.clone();
            if let Some(pty) = pty {
                pty.write(data).await?;
                self.mark_activity().await;
                return Ok(());
            }
        }
        let ssh_guard = self.ssh_client.lock().await;
        if let Some(ref client) = *ssh_guard {
            client.send_data(data).await?;
        } else {
            return Err(anyhow::anyhow!("SSH client not connected"));
        }
        drop(ssh_guard);
        self.mark_activity().await;
        Ok(())
    }

    /// Resize the PTY
    pub async fn resize_pty(&self, cols: u32, rows: u32) -> Result<()> {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let Some(pty) = self.teleport_pty.lock().await.as_ref() {
            pty.resize(cols, rows)?;
            self.mark_activity().await;
            return Ok(());
        }
        let ssh_guard = self.ssh_client.lock().await;
        if let Some(ref client) = *ssh_guard {
            client.resize_pty(cols, rows).await?;
        } else {
            return Err(anyhow::anyhow!("SSH client not connected"));
        }
        drop(ssh_guard);
        self.mark_activity().await;
        Ok(())
    }

    /// Disconnect the SSH session
    pub async fn disconnect(&self) -> Result<()> {
        if let Some(target) = self.teleport_target.lock().await.take() {
            target.cancel();
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let Some(pty) = self.teleport_pty.lock().await.take() {
            tokio::task::spawn_blocking(move || pty.kill()).await?;
        }
        // Always retire the client, including when the transport has already
        // failed. Do not hold the session lock during network teardown.
        let client = self.ssh_client.lock().await.take();
        self.set_state(SessionState::Disconnected).await;
        match client {
            Some(mut client) => client.disconnect().await,
            None => Ok(()),
        }
    }

    pub async fn get_ssh_client(&self) -> Option<SshClient> {
        // A host handle would bypass container scope for tunnels and probes.
        if self.container.is_some() {
            return None;
        }
        self.ssh_client.lock().await.clone()
    }

    /// Get the SSH session handle Arc for tunnel/forwarding operations
    pub async fn get_ssh_handle_arc(
        &self,
    ) -> Option<Arc<tokio::sync::Mutex<Option<russh::client::Handle<ClientHandler>>>>> {
        if self.container.is_some() {
            return None;
        }
        let ssh_guard = self.ssh_client.lock().await;
        (*ssh_guard).as_ref().map(|client| client.session_arc())
    }

    /// Execute a command via SSH exec channel (does not show in terminal)
    /// Returns the command output as a string
    pub async fn exec_command(&self, command: &str) -> Result<String> {
        self.exec_command_with_stdin(command, None).await
    }

    /// Execute a command with optional stdin data (e.g. a sudo password fed to
    /// `sudo -S` by elevated plugin actions).
    pub async fn exec_command_with_stdin(
        &self,
        command: &str,
        stdin: Option<&str>,
    ) -> Result<String> {
        self.exec_command_checked(command, stdin, &|| Ok(())).await
    }

    pub(crate) async fn exec_command_checked(
        &self,
        command: &str,
        stdin: Option<&str>,
        before_submit: &(dyn Fn() -> Result<()> + Sync),
    ) -> Result<String> {
        let wrapped = self
            .container
            .as_ref()
            .map(|context| context.command(command, false));
        let command = wrapped.as_deref().unwrap_or(command);
        if self.container.is_some() {
            anyhow::ensure!(
                self.get_state().await == SessionState::Connected,
                "Container session is closed; no host command was executed"
            );
        }
        if let Some(target) = self.teleport_target().await {
            before_submit()?;
            let result = target
                .exec(command, stdin, Duration::from_secs(60), 8 * 1024 * 1024)
                .await?;
            self.mark_activity().await;
            if result.exit_code != 0 {
                // Error/activity logs must not copy command output or stdin.
                anyhow::bail!(
                    "Teleport command failed with exit code {}",
                    result.exit_code
                );
            }
            return Ok(result.output);
        }
        let client = {
            let ssh_guard = self.ssh_client.lock().await;
            ssh_guard
                .as_ref()
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("SSH client not connected"))?
        };

        match client
            .exec_command_checked(command, stdin, before_submit)
            .await
        {
            Ok(output) => {
                self.mark_activity().await;
                Ok(output)
            }
            Err(error) => {
                if !client.is_connected().await {
                    self.set_state(SessionState::Error).await;
                }
                Err(error)
            }
        }
    }

    /// Both local GUI and daemon-backed GUI use the same quick-command limits.
    pub async fn exec_quick_command(
        &self,
        command: &str,
    ) -> Result<crate::ssh::client::CommandResult> {
        let wrapped = self
            .container
            .as_ref()
            .map(|context| context.command(command, false));
        let command = wrapped.as_deref().unwrap_or(command);
        if self.container.is_some() {
            anyhow::ensure!(
                self.get_state().await == SessionState::Connected,
                "Container session is closed; no host command was executed"
            );
        }
        if let Some(target) = self.teleport_target().await {
            let result = target
                .exec(command, None, Duration::from_secs(10), 1024 * 1024)
                .await;
            self.mark_activity().await;
            return result;
        }
        let client = self
            .ssh_client
            .lock()
            .await
            .clone()
            .ok_or_else(|| anyhow::anyhow!("SSH client not connected"))?;
        let result = client
            .exec_command_result_with_limits(command, None, Duration::from_secs(10), 1024 * 1024)
            .await;
        self.mark_activity().await;
        if result.is_err() && !client.is_connected().await {
            self.set_state(SessionState::Error).await;
        }
        result
    }

    /// Open an SFTP subsystem session on a new SSH channel.
    /// Returns an SftpSession for performing file operations via the SFTP protocol.
    pub async fn open_sftp_session(&self) -> Result<russh_sftp::client::SftpSession> {
        anyhow::ensure!(self.container.is_none(), "Container SFTP is not supported; the host filesystem is never substituted. Use commands inside the container session.");
        if let Some(target) = self.teleport_target().await {
            return target.open_sftp().await;
        }
        let client = {
            let ssh_guard = self.ssh_client.lock().await;
            ssh_guard
                .as_ref()
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("SSH client not connected"))?
        };

        match client.open_sftp_session().await {
            Ok(sftp) => Ok(sftp),
            Err(error) => {
                if !client.is_connected().await {
                    self.set_state(SessionState::Error).await;
                }
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lag_replays_only_missing_chunks_even_if_the_receiver_lags_again() {
        use broadcast::error::RecvError::Lagged;
        let (input, _) = mpsc::channel(1);
        let (output, _) = broadcast::channel(2);
        let session = Session::new("server".into(), "fixture".into(), input, output);
        session.publish_output(b"before attach".to_vec()).await;
        let mut live = session.subscribe();
        for n in 0..5 {
            session.publish_output(vec![n]).await;
        }
        assert_eq!(live.recv().await, Err(Lagged(3)));
        session.publish_output(Vec::new()).await;
        session.publish_output(vec![5]).await;
        assert_eq!(
            session.recover_output_gap(&live, 3).await,
            Some(vec![0, 1, 2])
        );
        assert_eq!(live.recv().await, Err(Lagged(1)));
        assert_eq!(session.recover_output_gap(&live, 1).await, Some(vec![3]));
        assert_eq!(live.recv().await.unwrap(), [4]);
        assert_eq!(live.recv().await.unwrap(), [5]);

        for _ in 0..3 {
            session.publish_output(vec![0; 32 * 1024]).await;
        }
        assert_eq!(live.recv().await, Err(Lagged(1)));
        assert!(session.recover_output_gap(&live, 1).await.is_none());
    }

    #[test]
    fn replay_output_preserves_initial_chunks_for_late_subscribers() {
        let runtime = tokio::runtime::Runtime::new().expect("create tokio runtime");

        runtime.block_on(async {
            let (input_tx, _input_rx) = mpsc::channel(1);
            let (output_tx, _output_rx) = broadcast::channel(8);
            let session = Session::new(
                "server-1".to_string(),
                "test-server".to_string(),
                input_tx,
                output_tx,
            );

            session.publish_output(b"root@test".to_vec()).await;
            session.publish_output(b":~# ".to_vec()).await;

            let replay = session.replay_output().await;
            assert_eq!(replay, vec![b"root@test".to_vec(), b":~# ".to_vec()]);

            let mut receiver = session.subscribe();
            session.publish_output(b"pwd\r\n".to_vec()).await;

            assert_eq!(receiver.recv().await.expect("broadcast output"), b"pwd\r\n");
        });
    }

    #[test]
    fn session_is_reapable_only_when_idle_and_detached() {
        let runtime = tokio::runtime::Runtime::new().expect("create tokio runtime");

        runtime.block_on(async {
            let (input_tx, _input_rx) = mpsc::channel(1);
            let (output_tx, _output_rx) = broadcast::channel(8);
            let session = Session::new(
                "server-1".to_string(),
                "test-server".to_string(),
                input_tx,
                output_tx,
            );

            session.attach().await;
            assert!(
                !session.should_reap(Duration::from_secs(0)).await,
                "attached sessions should not be reaped"
            );

            session.detach().await;
            assert!(
                session.should_reap(Duration::from_secs(0)).await,
                "detached idle sessions should be reapable"
            );
        });
    }
}
