use std::io::BufReader;

use anyhow::{bail, Context, Result};
use interprocess::local_socket::Stream;
use vibeshell_core::ipc::{socket::FileChannel, IpcClient, IpcMessage};

use crate::daemon;

fn connect_error_context(error: anyhow::Error) -> anyhow::Error {
    if crate::GPUI_PROFILE.get().is_some() {
        return error.context(
            "GPUI connection lost. Check CLI & MCP in the same desktop profile before continuing.",
        );
    }
    anyhow::anyhow!(
        "Failed to communicate with the VibeShell background service: {}.\nRun `vibeshell daemon status` to inspect service availability.",
        error
    )
}

pub fn ensure_ipc_ready() -> Result<()> {
    daemon::ensure_running()
}

pub fn send(message: &IpcMessage) -> Result<IpcMessage> {
    ensure_ipc_ready()?;
    // A lost reply does not prove the operation was not executed. Never replay
    // writes/commands/session creation without a server-side idempotency key.
    IpcClient::send_with_origin(message, true).map_err(connect_error_context)
}

pub fn profile_request<T: serde::de::DeserializeOwned>(message: IpcMessage) -> Result<T> {
    match send(&message)? {
        IpcMessage::ServiceResult { value } => Ok(serde_json::from_value(value)?),
        IpcMessage::Error { message } => bail!("{message}"),
        _ => bail!("The active GPUI desktop does not support this request."),
    }
}

pub fn connect_streaming(message: &IpcMessage) -> Result<BufReader<Stream>> {
    ensure_ipc_ready()?;
    match IpcClient::stream_with_origin(message, true) {
        Ok(stream) => Ok(stream),
        Err(_) => {
            ensure_ipc_ready()?;
            IpcClient::stream_with_origin(message, true).map_err(connect_error_context)
        }
    }
}

#[allow(dead_code)]
pub fn send_without_autostart(message: &IpcMessage) -> Result<IpcMessage> {
    IpcClient::send(message).context("IPC server is unavailable")
}

/// GPUI binds the route and the SFTP working directory to a private socket.
/// The legacy owner supports OpenSession but not the streaming file protocol.
pub enum FileSession {
    Desktop(FileChannel),
    Existing(String),
    LegacyTemporary(String),
}

impl FileSession {
    pub fn open(target: &str, by_id: bool) -> Result<Self> {
        if by_id {
            let id = crate::session_alias::resolve(target).unwrap_or_else(|| target.to_owned());
            return Ok(Self::Existing(id));
        }
        if crate::GPUI_PROFILE.get().is_some() {
            ensure_ipc_ready()?;
            return Ok(Self::Desktop(FileChannel::open(target)?));
        }
        match send(&IpcMessage::OpenSession {
            server_name: target.to_owned(),
        })? {
            IpcMessage::SessionReused { session_id } => Ok(Self::Existing(session_id)),
            IpcMessage::SessionCreated { session_id } => Ok(Self::LegacyTemporary(session_id)),
            IpcMessage::Error { message } => {
                bail!("Error connecting to server '{target}': {message}")
            }
            _ => bail!("Unexpected response from background service"),
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Desktop(channel) => channel.id(),
            Self::Existing(id) | Self::LegacyTemporary(id) => id,
        }
    }

    pub fn send(&mut self, message: &IpcMessage) -> Result<IpcMessage> {
        match self {
            Self::Desktop(channel) => channel.send(message),
            _ => send(message),
        }
    }

    /// Execute a command via SSH exec channel (separate from the shared PTY).
    ///
    /// This opens a dedicated SSH channel for the command, so the command text
    /// never appears in the interactive terminal that may be displayed by the GUI.
    pub fn exec_isolated(&mut self, command: &str) -> Result<String> {
        match self.send(&IpcMessage::ExecCommand {
            session_id: self.id().to_owned(),
            command: command.to_string(),
            stdin: None,
        })? {
            IpcMessage::CommandOutput { output } => Ok(output),
            IpcMessage::Error { message } => bail!("Command failed: {}", message),
            _ => bail!("Unexpected response from background service"),
        }
    }
}

impl Drop for FileSession {
    fn drop(&mut self) {
        if let Self::LegacyTemporary(id) = self {
            let _ = send(&IpcMessage::KillSession {
                session_id: id.clone(),
            });
            let _ = crate::session_alias::remove_by_session_id(id);
        }
    }
}
