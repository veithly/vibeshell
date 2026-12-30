use anyhow::{Context, Result};
use log::info;
use serde::{Deserialize, Serialize};
#[cfg(not(windows))]
use std::fs;
use std::io;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::io::AsyncReadExt;

#[cfg(not(windows))]
use interprocess::local_socket::traits::Listener as ListenerTrait;
use interprocess::local_socket::traits::Stream as StreamTrait;
#[cfg(not(windows))]
use interprocess::local_socket::{GenericFilePath, ListenerOptions, ToFsName};
#[cfg(windows)]
use interprocess::local_socket::{GenericNamespaced, ToNsName};
#[cfg(windows)]
use interprocess::os::windows::named_pipe::{pipe_mode::Bytes, PipeListener, PipeListenerOptions};
#[cfg(windows)]
#[path = "windows_pipe.rs"]
pub(crate) mod windows_pipe;

use super::approval::ApprovalUi;
use crate::mcp::approval::ApprovalRequest;
use crate::services::sftp::{SftpEntry, SftpFileContent};
use crate::session::SessionManager;
use crate::sftp::helpers::{
    resolve_remote_path, resolve_remote_upload_path, sftp_delete_path, sftp_mkdir_recursive,
    write_remote_file, write_remote_file_with_options, WriteRemoteFileOptions,
};
use crate::sftp::{
    directory_options_for, transfer_directory_for, DirectoryTransferMode, DirectoryTransferSummary,
    TransferProgress,
};
use crate::storage::{AuthType, Database};

const DEFAULT_SOCKET_NAME: &str = "vibeshell.sock";
const SOCKET_NAME_ENV: &str = "VIBESHELL_IPC_NAME";
const SESSION_IDLE_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);
const SESSION_REAPER_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

// Attribution is presentation metadata, never authorization. Old clients keep
// their wire format and their requests are not guessed to be CLI operations.
#[derive(Serialize, Deserialize)]
struct WireRequest<T> {
    #[serde(default)]
    cli: bool,
    /// Only opted-in clients understand an interim response before the final one.
    #[serde(default)]
    approval_progress: bool,
    #[serde(flatten)]
    message: T,
}

/// Server metadata returned to CLI for `vibeshell servers`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcServerInfo {
    #[serde(default)]
    pub connection_kind: crate::storage::ConnectionKind,
    #[serde(default)]
    pub teleport_proxy: Option<String>,
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_type: String,
    pub group_id: Option<String>,
    pub jump_host_id: Option<String>,
    pub tags: Vec<String>,
}

/// Session metadata returned to CLI for `vibeshell sessions`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcSessionInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<crate::session::container::ContainerContext>,
    pub id: String,
    pub server_id: String,
    pub server_name: String,
    pub state: String,
    pub created_at: i64,
    pub clients: usize,
}

fn auth_type_to_string(auth_type: &AuthType) -> &'static str {
    match auth_type {
        AuthType::Password => "password",
        AuthType::Key => "key",
        AuthType::KeyWithPassphrase => "key_with_passphrase",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcEndpointStatus {
    Reachable,
    Occupied,
    NotRunning,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OwnerToolArguments(pub serde_json::Value);
impl From<serde_json::Value> for OwnerToolArguments {
    fn from(value: serde_json::Value) -> Self {
        Self(value)
    }
}
impl std::fmt::Debug for OwnerToolArguments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[derive(Debug)]
pub enum IpcServerRunError {
    ListenerSetup(anyhow::Error),
    ListenerBind(io::Error),
    Runtime(anyhow::Error),
}

impl std::fmt::Display for IpcServerRunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ListenerSetup(err) => write!(f, "IPC listener setup failed: {}", err),
            Self::ListenerBind(err) => write!(f, "IPC listener bind failed: {}", err),
            Self::Runtime(err) => write!(f, "IPC runtime failure: {}", err),
        }
    }
}

impl std::error::Error for IpcServerRunError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ListenerSetup(err) => Some(err.as_ref()),
            Self::ListenerBind(err) => Some(err),
            Self::Runtime(err) => Some(err.as_ref()),
        }
    }
}

/// IPC messages exchanged between CLI and GUI.
///
/// Messages are serialized as JSON for simplicity and debuggability.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload")]
pub enum IpcMessage {
    // Requests from CLI to GUI
    /// CLI access is governed by the same opt-in desktop listener as SSH.
    ProfileRoute {
        update: Option<crate::network::ProxySettingsInput>,
    },
    ProfileImport {
        preview: crate::ssh_import::ImportPreview,
    },
    /// List all configured servers
    ListServers,
    /// Add a profile through the current shared service (not the legacy CLI).
    AddServer {
        spec: crate::services::server::AddServerSpec,
    },
    /// Deletion always requires explicit confirmation, including direct IPC.
    DeleteServer {
        name: String,
        #[serde(default)]
        confirmed: bool,
    },
    /// List all active sessions
    ListSessions,
    /// Gateway-to-owner forwarding. The owner re-applies MCP guards; an IPC
    /// caller cannot claim that an agent command has already been approved.
    McpSessionCall {
        tool: String,
        arguments: OwnerToolArguments,
    },
    SessionService {
        request: super::runtime_services::RuntimeRequest,
    },
    ServiceResult {
        value: serde_json::Value,
    },
    PluginList {
        installed_only: bool,
    },
    PluginDescribe {
        plugin_id: String,
        reference: bool,
    },
    PluginExecute {
        request: crate::plugins::PluginExecuteRequest,
    },
    PluginData {
        data: serde_json::Value,
    },
    /// Reuse or create a persistent shell atomically in its owning process.
    OpenSession {
        server_name: String,
    },
    /// The native desktop pins file requests to one route and socket. The
    /// client cannot turn the private connection into a shared terminal.
    OpenFileSession {
        server_name: String,
    },
    /// Create a new session connecting to the specified server
    CreateSession {
        server_name: String,
    },
    /// Create and connect a new session with explicit credentials
    CreateSessionWithCredentials {
        server_name: String,
        auth_type: String,
        credential: String,
        passphrase: Option<String>,
        cols: Option<u32>,
        rows: Option<u32>,
    },
    /// Attach to an existing session (starts streaming output)
    AttachSession {
        session_id: String,
    },
    /// Command observer: subscribe before submitting, without printing historical output.
    AttachSessionLive {
        session_id: String,
    },
    /// Detach from a session (keeps it running)
    DetachSession {
        session_id: String,
    },
    /// Kill/terminate a session
    KillSession {
        session_id: String,
    },
    /// Send input data to a session
    SendInput {
        session_id: String,
        data: Vec<u8>,
    },
    /// Interactive CLI keystrokes: review submissions without logging no-echo input.
    SendKeyboardInput {
        session_id: String,
        data: Vec<u8>,
    },
    /// GUI keystrokes share input tracking, but are not Agent commands.
    SendUserInput {
        session_id: String,
        data: Vec<u8>,
    },
    /// Secret input is classified normally, but its contents never enter audit.
    SendSensitiveInput {
        session_id: String,
        data: Vec<u8>,
    },
    /// Resize the PTY for a session
    Resize {
        session_id: String,
        cols: u32,
        rows: u32,
    },
    /// Execute a single command on an existing SSH session
    ExecCommand {
        session_id: String,
        command: String,
        #[serde(default)]
        stdin: Option<String>,
    },
    /// Capture a quick command's actual exit status, with GUI execution limits.
    ExecQuickCommand {
        session_id: String,
        command: String,
    },
    /// Initialize SFTP context for a session
    SftpInit {
        session_id: String,
    },
    /// List directory contents
    SftpListDir {
        session_id: String,
        path: String,
        #[serde(default)]
        preserve_cwd: bool,
    },
    /// Download a remote file to a local path
    SftpDownloadFile {
        session_id: String,
        remote_path: String,
        local_path: String,
    },
    /// Upload a local file to a remote path
    SftpUploadFile {
        session_id: String,
        local_path: String,
        remote_path: String,
    },
    /// Upload or sync a local directory to a remote directory
    SftpUploadDirectory {
        session_id: String,
        local_path: String,
        remote_path: String,
        mode: DirectoryTransferMode,
        #[serde(default)]
        delete_extra: bool,
        #[serde(default)]
        respect_gitignore: Option<bool>,
        #[serde(default)]
        excluded_paths: Vec<String>,
    },
    /// Create a remote directory
    SftpMkdir {
        session_id: String,
        path: String,
    },
    /// Delete a remote file or directory
    SftpDelete {
        session_id: String,
        path: String,
        recursive: bool,
    },
    /// Rename or move a remote file or directory
    SftpRename {
        session_id: String,
        old_path: String,
        new_path: String,
    },
    /// Return the current SFTP working directory
    SftpPwd {
        session_id: String,
    },
    /// Stat a remote path
    SftpStat {
        session_id: String,
        path: String,
    },
    /// Read a remote file for preview
    SftpReadFile {
        session_id: String,
        path: String,
        max_size: Option<u64>,
        as_binary: Option<bool>,
    },
    /// Write text content to a remote file
    SftpWriteFile {
        session_id: String,
        path: String,
        content: String,
    },
    /// Create a remote text file, honoring add-file overwrite and parents semantics
    SftpAddFile {
        session_id: String,
        path: String,
        content: String,
        #[serde(default)]
        overwrite: bool,
        #[serde(default)]
        parents: bool,
    },

    // Responses from GUI to CLI
    /// List of configured servers
    ServerList {
        servers: Vec<IpcServerInfo>,
    },
    ServerAdded {
        server: IpcServerInfo,
    },
    /// List of active session IDs
    SessionList {
        sessions: Vec<IpcSessionInfo>,
    },
    SessionReused {
        session_id: String,
    },
    /// A new session was created
    SessionCreated {
        session_id: String,
    },
    /// Output data from a session (used in streaming mode)
    SessionOutput {
        session_id: String,
        data: Vec<u8>,
    },
    CliTyping {
        session_id: String,
        text: String,
    },
    /// Session has ended (sent during streaming attach)
    SessionEnded {
        reason: String,
    },
    /// Output for a single remote command
    CommandOutput {
        output: String,
    },
    CommandResult {
        output: String,
        exit_code: i32,
    },
    /// SFTP directory entries
    SftpEntries {
        entries: Vec<SftpEntry>,
    },
    /// SFTP path response
    SftpPath {
        path: String,
    },
    /// SFTP stat response
    SftpStatResult {
        entry: SftpEntry,
    },
    /// SFTP file preview response
    SftpFileContent {
        content: SftpFileContent,
    },
    /// SFTP transfer response
    SftpTransfer {
        progress: TransferProgress,
    },
    /// SFTP directory transfer response
    SftpDirectoryTransfer {
        summary: DirectoryTransferSummary,
    },
    /// Interim notice, never a decision or an acknowledgement of execution.
    ApprovalPending {
        timeout_secs: u64,
    },
    /// Error response
    Error {
        message: String,
    },
    /// Success acknowledgment
    Ok,
}

#[cfg(not(windows))]
use sha2::{Digest, Sha256};

/// Socket name type alias for platform-specific implementation.
#[cfg(windows)]
type SocketName = interprocess::local_socket::Name<'static>;
#[cfg(not(windows))]
type SocketName = interprocess::local_socket::Name<'static>;

/// Per-user private directory holding the IPC socket on unix.
///
/// A fixed location such as `/tmp/vibeshell.sock` lets any local user
/// pre-create or squat the path and would expose the endpoint to every
/// account on the machine. The endpoint therefore lives in a directory owned
/// by the current user (mode 0700): `$XDG_RUNTIME_DIR/vibeshell-ipc` when the
/// platform provides a runtime dir (Linux), otherwise
/// `$TMPDIR/vibeshell-ipc-<uid-tag>` keyed by a hash of `$HOME`.
#[cfg(not(windows))]
fn ipc_socket_dir() -> Result<PathBuf> {
    if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
        let runtime_dir = runtime_dir.trim();
        if !runtime_dir.is_empty() {
            let dir = Path::new(runtime_dir).join("vibeshell-ipc");
            ensure_private_directory(&dir)?;
            return Ok(dir);
        }
    }

    let dir = std::env::temp_dir().join(format!("vibeshell-ipc-{}", ipc_user_tag()));
    ensure_private_directory(&dir)?;
    Ok(dir)
}

#[cfg(not(windows))]
fn ensure_private_directory(path: &Path) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error).context("Cannot create private IPC directory"),
    }
    let metadata = fs::symlink_metadata(path)?;
    anyhow::ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "IPC directory must not be a symlink or file"
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .context("Cannot secure IPC directory; refusing to expose the service")?;
    Ok(())
}

/// Stable per-user token for the temp-dir fallback. `$HOME` identifies the
/// account; hashing keeps the path short and avoids embedding user names.
/// When `$HOME` is unset, callers share one 0700 directory (first creator
/// wins), which is fine for the same-user daemon/CLI deployment model.
#[cfg(not(windows))]
fn ipc_user_tag() -> String {
    let identity = std::env::var("HOME").unwrap_or_default();
    let digest = Sha256::digest(identity.as_bytes());
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Restrict a file or directory to its owner (no-op on failure so endpoint
/// setup never hard-fails on exotic filesystems).
#[cfg(not(windows))]
fn set_private_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(metadata) = fs::metadata(path) {
        let mut permissions = metadata.permissions();
        permissions.set_mode(mode);
        let _ = fs::set_permissions(path, permissions);
    }
}

/// Full filesystem path of the unix IPC socket.
#[cfg(not(windows))]
fn socket_file_path() -> Result<PathBuf> {
    bounded_socket_path(ipc_socket_dir()?, &socket_name_base())
}

#[cfg(not(windows))]
fn bounded_socket_path(mut directory: PathBuf, name: &str) -> Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    anyhow::ensure!(
        !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0']),
        "IPC name must be a single file name"
    );
    let path = directory.join(name);
    // Keep existing short endpoints unchanged for GUI/CLI compatibility.
    if path.as_os_str().as_bytes().len() <= 100 {
        return Ok(path);
    }
    let digest = Sha256::digest(path.as_os_str().as_bytes());
    let shortened: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if directory.join(&shortened).as_os_str().as_bytes().len() > 100 {
        directory = PathBuf::from("/tmp").join(format!("vibeshell-ipc-{}", ipc_user_tag()));
        match fs::create_dir(&directory) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error).context("Cannot create short IPC directory"),
        }
        let metadata = fs::symlink_metadata(&directory)?;
        anyhow::ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "IPC directory must not be a symlink or file"
        );
        // Failure is fatal: never expose an IPC endpoint in another user's directory.
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    }
    Ok(directory.join(shortened))
}

/// Get the platform-specific socket name/path.
///
/// On Windows, we use named pipes in the namespaced format.
/// On Unix, we use a Unix domain socket inside a per-user private directory.
fn get_socket_name() -> Result<SocketName> {
    named_socket(&socket_name_base())
}

fn named_socket(base: &str) -> Result<SocketName> {
    #[cfg(windows)]
    {
        let socket_name = base.to_owned();
        // On Windows, use namespaced name (named pipe)
        socket_name
            .to_ns_name::<GenericNamespaced>()
            .context("Failed to create namespaced socket name")
    }
    #[cfg(not(windows))]
    {
        // On Unix, use a socket file in a per-user private directory
        // (`VIBESHELL_IPC_NAME` still only names the file inside that dir).
        bounded_socket_path(ipc_socket_dir()?, base)?
            .to_string_lossy()
            .to_string()
            .to_fs_name::<GenericFilePath>()
            .context("Failed to create filesystem socket name")
    }
}

static CLIENT_PROFILE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn valid_profile_name(name: &str) -> bool {
    name.starts_with("gpui-") && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn socket_name_base() -> String {
    if let Some(name) = CLIENT_PROFILE.get() {
        return name.clone();
    }
    std::env::var(SOCKET_NAME_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_SOCKET_NAME.to_string())
}

fn socket_name_display() -> String {
    #[cfg(windows)]
    {
        format!("\\\\.\\pipe\\{}", socket_name_base())
    }
    #[cfg(not(windows))]
    {
        socket_file_path()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| format!("<unavailable>/{}", socket_name_base()))
    }
}

#[cfg(windows)]
fn is_recoverable_listener_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::WouldBlock
    ) || matches!(err.raw_os_error(), Some(109 | 232 | 233 | 234))
}

#[cfg(windows)]
fn windows_accept_retry_delay(
    err: &io::Error,
    consecutive_recoveries: &mut usize,
) -> Option<Duration> {
    if !is_recoverable_listener_error(err) {
        return None;
    }
    let delay = [10, 25, 50, 100, 200, 400].get(*consecutive_recoveries)?;
    *consecutive_recoveries += 1;
    Some(Duration::from_millis(*delay))
}

#[cfg(windows)]
fn accept_windows_pipe(
    listener: &PipeListener<Bytes, Bytes>,
) -> io::Result<interprocess::local_socket::Stream> {
    listener
        .accept()
        .map(|pipe| interprocess::local_socket::Stream::NamedPipe(pipe.into()))
}

#[cfg(windows)]
fn reset_pending_windows_pipe(listener: &PipeListener<Bytes, Bytes>) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::ERROR_PIPE_NOT_CONNECTED, System::Pipes::DisconnectNamedPipe,
    };

    // SAFETY: the owned listener outlives the call. This thread is the only
    // acceptor, and as_raw_handle returns the pending instance, not a previously
    // accepted connection handed to another thread.
    let disconnected = unsafe { DisconnectNamedPipe(listener.as_raw_handle()) };
    if disconnected != 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_PIPE_NOT_CONNECTED as i32) {
        Ok(())
    } else {
        Err(err)
    }
}

#[cfg(not(windows))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StaleSocketCleanup {
    Removed,
    BecameReachable,
    NotRemoved,
}

#[cfg(not(windows))]
fn is_stale_socket_bind_error(bind_kind: io::ErrorKind, endpoint_exists: bool) -> bool {
    endpoint_exists && matches!(bind_kind, io::ErrorKind::AddrInUse)
}

#[cfg(not(windows))]
fn cleanup_stale_socket_file(
    bind_kind: io::ErrorKind,
    endpoint_display: &str,
    endpoint_exists: bool,
) -> StaleSocketCleanup {
    use std::os::unix::fs::FileTypeExt;
    if !is_stale_socket_bind_error(bind_kind, endpoint_exists)
        || !fs::symlink_metadata(endpoint_display).is_ok_and(|meta| meta.file_type().is_socket())
    {
        return StaleSocketCleanup::NotRemoved;
    }

    let socket_name = match endpoint_display.to_owned().to_fs_name::<GenericFilePath>() {
        Ok(socket_name) => socket_name,
        Err(err) => {
            log::warn!(
                "[IPC] Could not re-check stale endpoint {} before cleanup: {}",
                endpoint_display,
                err
            );
            return StaleSocketCleanup::NotRemoved;
        }
    };

    match interprocess::local_socket::Stream::connect(socket_name) {
        Ok(_) => StaleSocketCleanup::BecameReachable,
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            match fs::remove_file(endpoint_display) {
                Ok(()) => {
                    log::warn!(
                        "[IPC] Removed stale IPC socket file at {} after failed reachability probe",
                        endpoint_display
                    );
                    StaleSocketCleanup::Removed
                }
                Err(remove_err) if remove_err.kind() == io::ErrorKind::NotFound => {
                    StaleSocketCleanup::Removed
                }
                Err(remove_err) => {
                    log::warn!(
                        "[IPC] Could not remove stale IPC socket file at {}: {}",
                        endpoint_display,
                        remove_err
                    );
                    StaleSocketCleanup::NotRemoved
                }
            }
        }
        Err(err) => {
            log::debug!(
                "[IPC] Stale endpoint re-check on {} failed with {:?}; leaving socket file in place",
                endpoint_display,
                err.kind()
            );
            StaleSocketCleanup::NotRemoved
        }
    }
}

#[cfg(not(windows))]
fn listener_options(socket_name: SocketName) -> ListenerOptions<'static> {
    ListenerOptions::new().name(socket_name)
}

#[cfg(windows)]
fn windows_listener_options(pipe_path: String) -> Result<PipeListenerOptions<'static>> {
    anyhow::ensure!(!pipe_path.contains('\0'), "Invalid Windows IPC pipe name");
    Ok(PipeListenerOptions::new()
        .path(pipe_path)
        .security_descriptor(Some(windows_pipe::descriptor()?)))
}

/// Copy of an IPC message that is safe to include in debug logs: the secret
/// fields of `CreateSessionWithCredentials` are replaced with placeholders so
/// credentials never reach the log output.
fn redact_for_log(message: &IpcMessage) -> IpcMessage {
    match message {
        IpcMessage::McpSessionCall { tool, .. } => IpcMessage::McpSessionCall {
            tool: tool.clone(),
            arguments: serde_json::Value::Null.into(),
        },
        IpcMessage::ProfileRoute { .. } | IpcMessage::ProfileImport { .. } => {
            IpcMessage::ProfileRoute { update: None }
        }
        IpcMessage::AddServer { .. } => IpcMessage::AddServer {
            spec: crate::services::server::AddServerSpec::default(),
        },
        IpcMessage::CreateSessionWithCredentials {
            server_name,
            auth_type,
            passphrase,
            cols,
            rows,
            ..
        } => IpcMessage::CreateSessionWithCredentials {
            server_name: server_name.clone(),
            auth_type: auth_type.clone(),
            credential: "[REDACTED]".to_string(),
            passphrase: passphrase.as_ref().map(|_| "[REDACTED]".to_string()),
            cols: *cols,
            rows: *rows,
        },
        IpcMessage::ExecCommand {
            session_id, stdin, ..
        } => IpcMessage::ExecCommand {
            session_id: session_id.clone(),
            command: "[REDACTED]".into(),
            stdin: stdin.as_ref().map(|_| "[REDACTED]".into()),
        },
        IpcMessage::ExecQuickCommand { session_id, .. } => IpcMessage::ExecQuickCommand {
            session_id: session_id.clone(),
            command: "[REDACTED]".into(),
        },
        IpcMessage::SendInput { session_id, .. }
        | IpcMessage::SendUserInput { session_id, .. }
        | IpcMessage::SendKeyboardInput { session_id, .. }
        | IpcMessage::SendSensitiveInput { session_id, .. } => IpcMessage::SendInput {
            session_id: session_id.clone(),
            data: Vec::new(),
        },
        IpcMessage::SftpWriteFile {
            session_id, path, ..
        } => IpcMessage::SftpWriteFile {
            session_id: session_id.clone(),
            path: path.clone(),
            content: "[REDACTED]".into(),
        },
        IpcMessage::SftpAddFile {
            session_id,
            path,
            overwrite,
            parents,
            ..
        } => IpcMessage::SftpAddFile {
            session_id: session_id.clone(),
            path: path.clone(),
            content: "[REDACTED]".into(),
            overwrite: *overwrite,
            parents: *parents,
        },
        other => other.clone(),
    }
}

/// IPC server that runs in the GUI application.
///
/// The GUI app starts this server on launch to accept connections
/// from CLI instances that want to interact with sessions.
///
/// Owns a persistent tokio runtime so that async tasks spawned by
/// IPC handlers (e.g. SSH I/O bridge tasks in `create_with_credentials`)
/// survive beyond the lifetime of a single IPC request.
pub struct IpcServer {
    approvals: ApprovalUi,
    database: Arc<Database>,
    session_manager: Arc<SessionManager>,
    sftp_contexts: Arc<Mutex<std::collections::HashMap<String, SftpContext>>>,
    /// A long-lived tokio runtime handle shared across all IPC connections.
    /// Tasks spawned via this handle persist until the IPC server shuts down.
    rt_handle: tokio::runtime::Handle,
    /// Owned runtime kept alive for the server's lifetime.
    _runtime: Option<tokio::runtime::Runtime>,
    reaper: tokio::task::JoinHandle<()>,
}

// Teleport may open another connection for exec, SFTP or a plugin long after
// the initial login. Every async dispatch must see the same outbound route.
struct ProfileRuntime<'a> {
    handle: &'a tokio::runtime::Handle,
    database: Arc<Database>,
}
impl ProfileRuntime<'_> {
    fn block_on<F: std::future::Future>(&self, task: F) -> F::Output {
        self.handle
            .block_on(crate::network::with_database(self.database.clone(), task))
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.reaper.abort();
    }
}

#[path = "profile_listener.rs"]
mod profile_listener;
pub use profile_listener::ProfileIpc;
use profile_listener::ProfileListener;

#[derive(Debug, Clone)]
struct SftpContext {
    home_dir: String,
    current_path: String,
}

impl IpcServer {
    /// Create a new IPC server instance.
    pub fn new(database: Arc<Database>, session_manager: Arc<SessionManager>) -> Self {
        let runtime =
            tokio::runtime::Runtime::new().expect("Failed to create tokio runtime for IPC server");
        Self::on_runtime(
            database,
            session_manager,
            runtime.handle().clone(),
            Some(runtime),
        )
    }

    // The native desktop owns its runtime. Closing the CLI listener must not
    // kill the SSH I/O tasks of sessions created by CLI clients.
    fn on_runtime(
        database: Arc<Database>,
        session_manager: Arc<SessionManager>,
        rt_handle: tokio::runtime::Handle,
        runtime: Option<tokio::runtime::Runtime>,
    ) -> Self {
        let sftp_contexts = Arc::new(Mutex::new(std::collections::HashMap::new()));

        let reaper = {
            let session_manager = session_manager.clone();
            let sftp_contexts = sftp_contexts.clone();
            rt_handle.spawn(async move {
                let mut interval = tokio::time::interval(SESSION_REAPER_INTERVAL);
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

                loop {
                    interval.tick().await;
                    match session_manager
                        .reap_inactive_sessions(SESSION_IDLE_TTL)
                        .await
                    {
                        Ok(reaped_ids) => {
                            if reaped_ids.is_empty() {
                                continue;
                            }

                            let mut contexts = sftp_contexts.lock().unwrap();
                            for session_id in reaped_ids {
                                contexts.remove(&session_id);
                            }
                        }
                        Err(err) => {
                            log::warn!("[IPC] Session reaper failed: {}", err);
                        }
                    }
                }
            })
        };

        Self {
            reaper,
            approvals: ApprovalUi::Unavailable,
            database,
            session_manager,
            sftp_contexts,
            rt_handle,
            _runtime: runtime,
        }
    }

    pub fn with_desktop_approvals(
        mut self,
        manager: Arc<crate::mcp::AgentApprovalManager>,
    ) -> Self {
        self.approvals = ApprovalUi::Local(manager);
        self
    }

    pub fn with_gateway_approvals(mut self, manifest: PathBuf) -> Self {
        self.approvals = ApprovalUi::Gateway(manifest);
        self
    }

    /// Get a human-readable description of the socket name for this server.
    #[allow(dead_code)]
    pub fn socket_name_display() -> String {
        socket_name_display()
    }

    /// Start the IPC server and listen for connections.
    /// This should be run in a separate thread.
    pub fn run(&self) -> std::result::Result<(), IpcServerRunError> {
        self.listen(&socket_name_base(), None)
    }

    fn listen(
        &self,
        base: &str,
        profile: Option<&ProfileListener>,
    ) -> std::result::Result<(), IpcServerRunError> {
        #[cfg(windows)]
        let endpoint = format!(r"\\.\pipe\{base}");
        #[cfg(not(windows))]
        let endpoint = bounded_socket_path(
            ipc_socket_dir().map_err(IpcServerRunError::ListenerSetup)?,
            base,
        )
        .map_err(IpcServerRunError::ListenerSetup)?
        .to_string_lossy()
        .into_owned();
        #[cfg(not(windows))]
        let options =
            listener_options(named_socket(base).map_err(IpcServerRunError::ListenerSetup)?);
        #[cfg(windows)]
        let options =
            windows_listener_options(endpoint.clone()).map_err(IpcServerRunError::ListenerSetup)?;

        log::debug!("[IPC] Creating listener on {}", endpoint);

        #[cfg(not(windows))]
        let bind = options.create_sync();
        #[cfg(windows)]
        let bind = options.create_duplex::<Bytes>();
        let listener = match bind {
            Ok(l) => l,
            Err(e) => {
                #[cfg(not(windows))]
                {
                    let endpoint_display = &endpoint;
                    match cleanup_stale_socket_file(
                        e.kind(),
                        endpoint_display,
                        Path::new(endpoint_display).exists(),
                    ) {
                        StaleSocketCleanup::Removed => {
                            let socket_name =
                                named_socket(base).map_err(IpcServerRunError::ListenerSetup)?;
                            let options = listener_options(socket_name);
                            match options.create_sync() {
                                Ok(listener) => listener,
                                Err(retry_err) => {
                                    log::error!(
                                        "[IPC] Listener creation failed on {} after stale socket cleanup: {:?}",
                                        endpoint,
                                        retry_err
                                    );
                                    return Err(IpcServerRunError::ListenerBind(retry_err));
                                }
                            }
                        }
                        StaleSocketCleanup::BecameReachable => {
                            return Err(IpcServerRunError::ListenerBind(e));
                        }
                        StaleSocketCleanup::NotRemoved => {
                            log::error!("[IPC] Listener creation failed on {}: {:?}", endpoint, e);
                            return Err(IpcServerRunError::ListenerBind(e));
                        }
                    }
                }
                #[cfg(windows)]
                {
                    log::error!("[IPC] Listener creation failed on {}: {:?}", endpoint, e);
                    return Err(IpcServerRunError::ListenerBind(e));
                }
            }
        };

        #[cfg(not(windows))]
        {
            // Restrict the socket file to its owner so other local accounts
            // cannot connect to (or tamper with) the IPC endpoint.
            set_private_mode(Path::new(&endpoint), 0o600);
        }

        log::info!("[IPC] Server listening on {}", endpoint);

        if let Some(profile) = profile {
            profile.ready()?;
        }
        #[cfg(windows)]
        let mut consecutive_recoveries = 0;
        loop {
            #[cfg(not(windows))]
            let conn = listener.accept();
            #[cfg(windows)]
            let conn = accept_windows_pipe(&listener);
            if profile.is_some_and(ProfileListener::stopped) {
                return Ok(());
            }
            match conn {
                Ok(stream) => {
                    #[cfg(windows)]
                    {
                        consecutive_recoveries = 0;
                    }
                    let stream = Arc::new(stream);
                    let access = profile.map(|profile| profile.register(&stream));
                    let db = self.database.clone();
                    let sm = self.session_manager.clone();
                    let sftp_contexts = self.sftp_contexts.clone();
                    let rt = self.rt_handle.clone();
                    let approvals = self.approvals.clone();

                    // Handle each connection in a thread
                    std::thread::spawn(move || {
                        if let Err(e) = Self::handle_connection(
                            stream,
                            db,
                            sm,
                            sftp_contexts,
                            rt,
                            approvals,
                            access,
                        ) {
                            log::error!("[IPC] Connection error: {}", e);
                        }
                    });
                }
                Err(e) => {
                    #[cfg(windows)]
                    if let Some(delay) = windows_accept_retry_delay(&e, &mut consecutive_recoveries)
                    {
                        reset_pending_windows_pipe(&listener).map_err(|reset_err| {
                            IpcServerRunError::Runtime(anyhow::anyhow!(
                                "IPC could not reset its pending pipe after {e}: {reset_err}"
                            ))
                        })?;
                        log::warn!("[IPC] Recovering pending pipe on {}: {}", endpoint, e);
                        std::thread::sleep(delay);
                        continue;
                    }

                    log::error!("[IPC] Accept error on {}: {}", endpoint, e);
                    return Err(IpcServerRunError::Runtime(anyhow::anyhow!(
                        "IPC accept loop aborted on {}: {}",
                        endpoint,
                        e
                    )));
                }
            }
        }
    }

    /// Handle a single IPC connection
    fn handle_connection(
        stream: Arc<interprocess::local_socket::Stream>,
        database: Arc<Database>,
        session_manager: Arc<SessionManager>,
        sftp_contexts: Arc<Mutex<std::collections::HashMap<String, SftpContext>>>,
        rt_handle: tokio::runtime::Handle,
        approvals: ApprovalUi,
        access: Option<Arc<profile_listener::Access>>,
    ) -> Result<()> {
        let mut reader = BufReader::new(stream.as_ref());
        let mut writer = stream.as_ref();

        // Read the request
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .context("Failed to read IPC message")?;

        if line.is_empty() {
            return Ok(());
        } // A reachability probe opens and closes the socket.
        let WireRequest {
            cli,
            approval_progress,
            message,
        }: WireRequest<IpcMessage> =
            serde_json::from_str(line.trim()).context("Failed to parse IPC message")?;

        // The isolated endpoint has no privileged desktop peer. Never trust
        // an origin bit from a socket to take the human-keyboard shortcut.
        let cli = cli || access.is_some();
        if let Some(access) = &access {
            if let Err(message) = access.check(&message) {
                writeln!(
                    writer,
                    "{}",
                    serde_json::to_string(&IpcMessage::Error { message })?
                )?;
                return Ok(());
            }
        }
        log::debug!("[IPC] Received: {:?}", redact_for_log(&message));

        if let (Some(grant), IpcMessage::OpenFileSession { server_name }) = (&access, &message) {
            return grant.serve_files(
                server_name,
                reader,
                database,
                session_manager,
                &rt_handle,
                &approvals,
            );
        }

        // Check for streaming attach — handled specially (keeps connection alive)
        let replay = matches!(&message, IpcMessage::AttachSession { .. });
        if let IpcMessage::AttachSession { ref session_id }
        | IpcMessage::AttachSessionLive { ref session_id } = message
        {
            let sid = session_id.clone();
            // Release borrows on `stream` so it can be moved into handle_streaming_attach
            drop(reader);
            let _ = writer;
            return Self::handle_streaming_attach(
                stream.as_ref(),
                sid,
                session_manager,
                &rt_handle,
                cli.then_some(&database),
                replay,
            );
        }

        // Handle normal request-response
        let response = Self::handle_message(
            message,
            cli,
            database,
            session_manager,
            sftp_contexts,
            &rt_handle,
            access.as_deref(),
            &|request| {
                Self::wait_for_approval(&stream, &rt_handle, &approvals, request, approval_progress)
            },
        );

        // Send response
        let mut json = serde_json::to_string(&response).context("Failed to serialize response")?;
        json.push('\n');
        writer
            .write_all(json.as_bytes())
            .context("Failed to send response")?;
        writer.flush()?;

        Ok(())
    }

    fn wait_for_approval(
        stream: &interprocess::local_socket::Stream,
        rt: &tokio::runtime::Handle,
        ui: &ApprovalUi,
        request: ApprovalRequest,
        progress: bool,
    ) -> Result<(), String> {
        let cancelled = "Approval cancelled: requesting client disconnected; no command was sent.";
        // Windows probes with PeekNamedPipe; changing wait mode while either
        // side still has I/O queued can fail with ERROR_PIPE_BUSY.
        #[cfg(not(windows))]
        stream.set_nonblocking(true).map_err(|_| cancelled)?;
        // The request is a single line. EOF (or any further input) withdraws it.
        // Check again after a decision so a departed requester cannot leave a
        // command behind for the next person who opens the dialog.
        #[cfg(windows)]
        let connected = || matches!(pipe_bytes_available(stream), Ok(0));
        #[cfg(not(windows))]
        let connected = || {
            std::io::Read::read(&mut &*stream, &mut [0u8]).is_err_and(|e| {
                matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                )
            })
        };
        let result = rt.block_on(async {
            let decision = ui.request(request);
            tokio::pin!(decision);
            let tick = Duration::from_millis(100);
            let mut check = tokio::time::interval_at(tokio::time::Instant::now() + tick, tick);
            let mut notify = progress;
            loop {
                tokio::select! { biased;
                    result = &mut decision => return if connected() { result } else { Err(cancelled.into()) },
                    _ = check.tick() => {
                        if !connected() { return Err(cancelled.into()); }
                        // Immediate decisions (no GUI, auto-confirm) need no waiting notice.
                        if notify {
                            let notice = IpcMessage::ApprovalPending { timeout_secs: super::approval::WAIT.as_secs() };
                            writeln!(&*stream, "{}", serde_json::to_string(&notice).unwrap()).map_err(|_| cancelled)?;
                            notify = false;
                        }
                    }
                }
            }
        });
        #[cfg(not(windows))]
        stream.set_nonblocking(false).map_err(|_| cancelled)?;
        result
    }

    /// Handle a streaming attach session.
    ///
    /// After verifying the session exists, the server streams `SessionOutput`
    /// messages over the persistent connection until the session ends or the
    /// CLI disconnects. Input is sent by the CLI via *separate* one-shot
    /// IPC connections using `SendInput`.
    fn handle_streaming_attach(
        mut stream: &interprocess::local_socket::Stream,
        session_id: String,
        session_manager: Arc<SessionManager>,
        rt_handle: &tokio::runtime::Handle,
        cli_database: Option<&Database>,
        replay: bool,
    ) -> Result<()> {
        let session = rt_handle.block_on(session_manager.get(&session_id));
        if let Some(db) = cli_database {
            db.record_history_action(
                "cli",
                "session_attach",
                &session_id,
                "Attach to session",
                session.is_some(),
            )?;
        }
        let Some(session) = session else {
            writeln!(
                stream,
                "{}",
                serde_json::to_string(&IpcMessage::Error {
                    message: format!("Session not found: {session_id}")
                })?
            )?;
            return Ok(());
        };
        let (backlog, mut receiver) = if replay {
            rt_handle.block_on(session.subscribe_with_replay())
        } else {
            (Vec::new(), session.subscribe())
        };
        let mut typing = session.subscribe_cli_typing();

        // Send initial Ok acknowledgment
        let mut writer = stream;
        let mut ok_json = serde_json::to_string(&IpcMessage::Ok)?;
        ok_json.push('\n');
        writer.write_all(ok_json.as_bytes())?;
        writer.flush()?;

        // An idle PTY may never write again. Detect the client closing the
        // socket, rather than leaking an attachment or detaching another client.
        #[cfg(not(windows))]
        let closed = {
            let mut peer = interprocess::TryClone::try_clone(stream)?;
            let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let _ = std::io::Read::read(&mut peer, &mut [0]);
                let _ = closed_tx.send(());
            });
            closed_rx
        };
        #[cfg(windows)]
        let closed = async {
            // A duplicate synchronous Windows handle still shares the pipe's
            // file object: a pending ReadFile can block its output writes.
            // Only this server thread probes/uses the handle; never leave a
            // blocking disconnect read outstanding while forwarding output.
            loop {
                tokio::time::sleep(Duration::from_millis(50)).await;
                if !matches!(pipe_bytes_available(stream), Ok(0)) {
                    break;
                }
            }
        };
        tokio::pin!(closed);
        rt_handle.block_on(session.attach());
        log::info!("[IPC] Streaming attach started for session {}", session_id);

        for data in backlog {
            let msg = IpcMessage::SessionOutput {
                session_id: session_id.clone(),
                data,
            };
            let mut json = serde_json::to_string(&msg)?;
            json.push('\n');
            if writer.write_all(json.as_bytes()).is_err() || writer.flush().is_err() {
                rt_handle.block_on(session.detach());
                return Ok(());
            }
        }

        // Stream output to the CLI until the session ends or the CLI disconnects
        loop {
            let message = rt_handle.block_on(async {
                tokio::select! { biased;
                    _ = &mut closed => None,
                    shape = typing.recv(), if cli_database.is_none() => Some(shape.map(|text| IpcMessage::CliTyping {session_id: session_id.clone(), text})),
                    bytes = receiver.recv() => {
                        // Writing the initial replay can take longer than filling
                        // the live ring. Recover only output, never typing events.
                        let bytes = match bytes {
                            Err(error @ tokio::sync::broadcast::error::RecvError::Lagged(n)) =>
                                session.recover_output_gap(&receiver, n).await.ok_or(error),
                            other => other,
                        };
                        Some(bytes.map(|data| IpcMessage::SessionOutput {session_id: session_id.clone(), data}))
                    },
                    _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                        if session_manager.get(&session_id).await.is_none() {Some(Err(tokio::sync::broadcast::error::RecvError::Closed))} else {Some(Ok(IpcMessage::Ok))}
                    }
                }
            });
            let Some(message) = message else { break };
            match message {
                Ok(IpcMessage::Ok) => continue,
                std::result::Result::Ok(msg) => {
                    let mut json = match serde_json::to_string(&msg) {
                        std::result::Result::Ok(j) => j,
                        Err(e) => {
                            log::error!("[IPC] Failed to serialize output: {}", e);
                            break;
                        }
                    };
                    json.push('\n');
                    if writer.write_all(json.as_bytes()).is_err() {
                        // CLI disconnected
                        log::info!(
                            "[IPC] CLI disconnected from streaming session {}",
                            session_id
                        );
                        break;
                    }
                    if writer.flush().is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    // Session ended — notify CLI
                    let end_msg = IpcMessage::SessionEnded {
                        reason: "Session closed".to_string(),
                    };
                    if let std::result::Result::Ok(mut json) = serde_json::to_string(&end_msg) {
                        json.push('\n');
                        let _ = writer.write_all(json.as_bytes());
                        let _ = writer.flush();
                    }
                    log::info!("[IPC] Session {} ended, closing stream", session_id);
                    break;
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    log::warn!("[IPC] Streaming lagged by {} messages", n);
                    // Continue receiving
                }
            }
        }

        rt_handle.block_on(session.detach());

        Ok(())
    }

    fn get_sftp_context(
        sftp_contexts: &Arc<Mutex<std::collections::HashMap<String, SftpContext>>>,
        session_id: &str,
    ) -> std::result::Result<SftpContext, String> {
        sftp_contexts
            .lock()
            .unwrap()
            .get(session_id)
            .cloned()
            .ok_or_else(|| format!("SFTP not initialized for session {}", session_id))
    }

    fn set_sftp_context(
        sftp_contexts: &Arc<Mutex<std::collections::HashMap<String, SftpContext>>>,
        session_id: &str,
        context: SftpContext,
    ) {
        sftp_contexts
            .lock()
            .unwrap()
            .insert(session_id.to_string(), context);
    }

    fn clear_sftp_context(
        sftp_contexts: &Arc<Mutex<std::collections::HashMap<String, SftpContext>>>,
        session_id: &str,
    ) {
        sftp_contexts.lock().unwrap().remove(session_id);
    }

    /// Handle an IPC message and return a response
    fn handle_message(
        message: IpcMessage,
        cli: bool,
        database: Arc<Database>,
        session_manager: Arc<SessionManager>,
        sftp_contexts: Arc<Mutex<std::collections::HashMap<String, SftpContext>>>,
        rt: &tokio::runtime::Handle,
        access: Option<&profile_listener::Access>,
        review: &dyn Fn(ApprovalRequest) -> Result<(), String>,
    ) -> IpcMessage {
        use crate::mcp::server::{AgentActivityEvent, AgentActivityStatus};
        let ensure_active = || access.map_or(Ok(()), profile_listener::Access::ensure_active);
        let keyboard = matches!(&message, IpcMessage::SendKeyboardInput { .. })
            || (cli && matches!(&message, IpcMessage::SendUserInput { .. })); // older interactive CLI
        if let IpcMessage::SendUserInput { session_id, data } = &message {
            if !keyboard {
                return match rt.block_on(session_manager.send_keyboard_input(session_id, data)) {
                    Ok(()) => IpcMessage::Ok,
                    Err(error) => IpcMessage::Error {
                        message: error.to_string(),
                    },
                };
            }
        }
        let sensitive = matches!(&message, IpcMessage::SendSensitiveInput { .. });
        let message = match message {
            IpcMessage::SendKeyboardInput { session_id, data }
            | IpcMessage::SendUserInput { session_id, data }
            | IpcMessage::SendSensitiveInput { session_id, data } => {
                IpcMessage::SendInput { session_id, data }
            }
            other => other,
        };
        if database.credentials.profile_root().is_some() {
            if let IpcMessage::PluginExecute { mut request } = message {
                let result = (|| {
                    request.confirmed = false;
                    if rt
                        .block_on(session_manager.get(&request.session_id))
                        .is_none()
                    {
                        return Err("An active remote session is required".into());
                    }
                    let prepared = crate::plugins::agent::prepare(&database, &request, false)?;
                    if prepared.requires_confirmation {
                        review(ApprovalRequest {
                            tool: "cli.plugin".into(),
                            session_id: Some(request.session_id.clone()),
                            command: prepared.command.clone(),
                            reasons: vec![format!(
                                "Plugin {}/{}",
                                request.plugin_id, request.action_id
                            )],
                        })?;
                        request.confirmed = true;
                    }
                    ensure_active()?;
                    rt.block_on(crate::network::with_database(
                        database.clone(),
                        crate::plugins::agent::execute(
                            &database,
                            &session_manager,
                            request,
                            "cli.plugin",
                            Some(&prepared.command),
                        ),
                    ))
                })();
                return match result {
                    Ok(data) => IpcMessage::PluginData {
                        data: serde_json::json!(data),
                    },
                    Err(message) => IpcMessage::Error { message },
                };
            }
        }
        let mut input_guard = None;
        let mut checkpoint = None;
        let mut approval = None;
        let mut decorate = false;
        let mut keyboard_write = None;
        let mut descriptions: Vec<(String, Option<String>, String)> = Vec::new();
        match &message {
            IpcMessage::SendInput { session_id, data } => {
                let keyboard_session = if keyboard {
                    let Some(session) = rt.block_on(session_manager.get(session_id)) else {
                        return IpcMessage::Error { message: format!("Session not found: {session_id}") };
                    };
                    Some(session)
                } else { None };
                let tracker = &session_manager.agent_input_tracker;
                let lane = if access.is_some() {
                    tracker.try_lock_session(session_id)
                        .ok_or("Session input is busy or awaiting approval. No input was sent.")
                } else {
                    rt.block_on(tracker.lock_for_input(session_id))
                };
                input_guard = match lane {
                    Ok(guard) => Some(guard),
                    Err(error) => return IpcMessage::Error { message: error.to_string() },
                };
                let (saved, commands, redact) = rt.block_on(
                    session_manager
                        .agent_input_tracker
                        .checkpoint_and_observe_sensitive(
                            session_id,
                            &String::from_utf8_lossy(data),
                            &[],
                            false,
                            sensitive,
                        ),
                );
                decorate = cli && !redact;
                checkpoint = Some(saved);
                {
                    let config = crate::mcp::GuardConfig::from_stored_json(
                        database
                            .get_setting(crate::mcp::guard::GUARD_CONFIG_KEY)
                            .ok()
                            .flatten()
                            .as_deref(),
                    );
                    if !keyboard && commands.is_empty() && !data.is_empty() {
                        descriptions.push(("cli.input_pending".into(), Some(session_id.clone()),
                            if redact { "[sensitive input omitted]".into() } else {
                                String::from_utf8_lossy(data).chars().flat_map(|ch| ch.escape_debug()).collect()
                            }));
                    }
                    // Preserve the original whitespace/newlines of a CLI submission when
                    // all tracked lines agree. A mixed/edited/sensitive line must instead
                    // use the guard's reconstruction or its explicit placeholder.
                    let raw = String::from_utf8_lossy(data);
                    let submitted = raw.strip_suffix('\n').or_else(||raw.strip_suffix('\r'));
                    let complete = !redact && !commands.is_empty() && commands.iter().all(|c| c.is_verifiable)
                        && submitted.is_some_and(|text| text.lines().map(str::trim).filter(|s| !s.is_empty()).eq(commands.iter().map(|c| c.command.as_str())));
                    if let Some(text) = submitted.filter(|_| !keyboard && complete) {
                        descriptions.push(("cli.input".into(), Some(session_id.clone()), text.to_owned()));
                    }
                    let reasons = super::approval::input_reasons(&config, &commands, redact || keyboard);
                    if !reasons.is_empty() {
                        let echo = keyboard_session.as_ref().map(|session| rt.block_on(session.replay_output()).concat());
                        let preview = super::approval::input_preview(&commands, &raw, submitted.filter(|_| complete), redact, echo.as_deref());
                        if keyboard {
                            descriptions.push(("cli.input_review".into(), Some(session_id.clone()), preview.clone()));
                        }
                        approval = Some(ApprovalRequest {
                            tool: if cli { "cli.input" } else { "ipc.input" }.into(),
                            session_id: Some(session_id.clone()), command: preview, reasons,
                        });
                    }
                    if let Some(session) = keyboard_session {
                        keyboard_write = Some((session, commands, redact));
                    } else if !complete {
                        for command in commands {
                            let summary = if redact { "[sensitive input omitted]".into() }
                                else if !command.is_verifiable { "Interactive input (final command unavailable)".into() }
                                else { command.command };
                            descriptions.push(("cli.input".into(), Some(session_id.clone()), summary));
                        }
                    }
                }
            }
            IpcMessage::ExecCommand {
                session_id,
                command,
                ..
            } | IpcMessage::ExecQuickCommand {session_id, command} => {
                let config = crate::mcp::GuardConfig::from_stored_json(database.get_setting(crate::mcp::guard::GUARD_CONFIG_KEY).ok().flatten().as_deref());
                if config.enabled && config.require_for_exec {
                    let risk = crate::mcp::guard::classify_command(command, &config);
                    if risk.requires_approval {
                        approval = Some(ApprovalRequest { tool: if cli { "cli.exec" } else { "ipc.exec" }.into(), session_id: Some(session_id.clone()), command: command.clone(), reasons: risk.reasons });
                    }
                }
                descriptions.push(("cli.exec".into(), Some(session_id.clone()), command.clone()));
            },
            IpcMessage::ListSessions if cli => descriptions.push(("cli.sessions".into(), None, "List sessions".into())),
            IpcMessage::SessionService { request: crate::ipc::runtime_services::RuntimeRequest::ContainerList { parent_session_id } } if cli => descriptions.push(("cli.container_list".into(), Some(parent_session_id.clone()), "List Docker containers".into())),
            IpcMessage::SessionService { request: crate::ipc::runtime_services::RuntimeRequest::ContainerOpen { request } } if cli => descriptions.push(("cli.container_open".into(), Some(request.parent_session_id.clone()), format!("Open container {}", request.container))),
            IpcMessage::ProfileRoute { update } if cli => descriptions.push(("cli.proxy".into(), None, if update.is_some() { "Update network route" } else { "Read network route" }.into())),
            IpcMessage::ProfileImport { preview } if cli => descriptions.push(("cli.import".into(), None, format!("Import {} SSH profiles", preview.servers.len()))),
            IpcMessage::ListServers if cli => descriptions.push(("cli.servers".into(), None, "List servers".into())),
            IpcMessage::AddServer { .. } if cli => descriptions.push(("cli.server_add".into(), None, "Add saved server (credentials omitted)".into())),
            IpcMessage::DeleteServer { .. } if cli => descriptions.push(("cli.server_delete".into(), None, "Delete saved server".into())),
            IpcMessage::PluginList { .. } if cli => descriptions.push(("cli.plugin_list".into(), None, "List plugins".into())),
            IpcMessage::PluginDescribe { plugin_id, .. } if cli => descriptions.push(("cli.plugin_describe".into(), None, plugin_id.clone())),
            IpcMessage::DetachSession {session_id} if cli => descriptions.push(("cli.session_detach".into(), Some(session_id.clone()), "Detach from session".into())),
            IpcMessage::Resize {session_id, cols, rows} if cli => descriptions.push(("cli.resize".into(), Some(session_id.clone()), format!("{cols} × {rows}"))),
            IpcMessage::SftpInit { session_id } if cli => descriptions.push(("cli.sftp_init".into(), Some(session_id.clone()), "Open SFTP".into())),
            IpcMessage::SftpPwd { session_id } if cli => descriptions.push(("cli.sftp_pwd".into(), Some(session_id.clone()), "Print working directory".into())),
            IpcMessage::SftpStat { session_id, path } if cli => descriptions.push(("cli.sftp_stat".into(), Some(session_id.clone()), path.clone())),
            IpcMessage::OpenSession { server_name }
            | IpcMessage::CreateSession { server_name }
            | IpcMessage::CreateSessionWithCredentials { server_name, .. } => {
                descriptions.push(("cli.session_create".into(), None, server_name.clone()))
            }
            IpcMessage::SftpWriteFile { session_id, path, .. } | IpcMessage::SftpAddFile { session_id, path, .. } =>
                descriptions.push(("cli.sftp_write".into(), Some(session_id.clone()), format!("Write {path} (contents omitted)"))),
            IpcMessage::SftpReadFile { session_id, path, .. } =>
                descriptions.push(("cli.sftp_read".into(), Some(session_id.clone()), path.clone())),
            IpcMessage::SftpListDir { session_id, path, .. } =>
                descriptions.push(("cli.sftp_list".into(), Some(session_id.clone()), path.clone())),
            IpcMessage::SftpMkdir { session_id, path } =>
                descriptions.push(("cli.sftp_mkdir".into(), Some(session_id.clone()), path.clone())),
            IpcMessage::SftpDelete { session_id, path, recursive } =>
                descriptions.push(("cli.sftp_delete".into(), Some(session_id.clone()), format!("{path} (recursive={recursive})"))),
            IpcMessage::SftpRename { session_id, old_path, new_path } =>
                descriptions.push(("cli.sftp_rename".into(), Some(session_id.clone()), format!("{old_path} → {new_path}"))),
            IpcMessage::SftpDownloadFile { session_id, remote_path, local_path } =>
                descriptions.push(("cli.sftp_download".into(), Some(session_id.clone()), format!("{remote_path} → {local_path}"))),
            IpcMessage::SftpUploadFile { session_id, local_path, remote_path } =>
                descriptions.push(("cli.sftp_upload".into(), Some(session_id.clone()), format!("{local_path} → {remote_path}"))),
            IpcMessage::SftpUploadDirectory { session_id, local_path, remote_path, mode, delete_extra, excluded_paths, .. } =>
                descriptions.push(("cli.sftp_directory".into(), Some(session_id.clone()), format!("{mode:?}: {local_path} → {remote_path}; delete_extra={delete_extra}; excludes={excluded_paths:?}"))),
            IpcMessage::PluginExecute { request } => descriptions.push(("cli.plugin_request".into(), Some(request.session_id.clone()), format!("{}/{}", request.plugin_id, request.action_id))),
            IpcMessage::KillSession { session_id } => descriptions.push((
                "cli.session_kill".into(),
                Some(session_id.clone()),
                "Close session".into(),
            )),
            _ => {}
        }
        let mut events: Vec<_> = descriptions
            .into_iter()
            .map(|(tool, session_id, summary)| AgentActivityEvent {
                id: uuid::Uuid::new_v4().to_string(),
                tool: if cli {
                    tool
                } else {
                    tool.replacen("cli.", "ipc.", 1)
                },
                session_id,
                summary,
                status: AgentActivityStatus::Started,
                timestamp: chrono::Utc::now().timestamp_millis(),
            })
            .collect();
        for event in &events {
            if let Err(error) = database.activity_record_origin(event, cli.then_some("cli")) {
                if let Some(saved) = checkpoint {
                    rt.block_on(session_manager.agent_input_tracker.restore(saved));
                }
                return IpcMessage::Error { message: format!("Operation was not executed because its audit record could not be saved: {error}") };
            }
        }
        let response = if let Err(message) = approval
            .map(|request| {
                if request
                    .session_id
                    .as_ref()
                    .is_some_and(|id| rt.block_on(session_manager.get(id)).is_none())
                {
                    return Err("Session no longer exists; no command was sent.".into());
                }
                review(request)
            })
            .transpose()
            .and_then(|_| ensure_active())
        {
            IpcMessage::Error { message }
        } else if let Some((session, commands, sensitive)) = keyboard_write {
            let IpcMessage::SendInput { data, .. } = &message else {
                unreachable!()
            };
            match rt.block_on(
                session_manager.write_keyboard_input(&session, data, commands, sensitive, true),
            ) {
                Ok(()) => IpcMessage::Ok,
                Err(error) => IpcMessage::Error {
                    message: error.to_string(),
                },
            }
        } else {
            if decorate {
                if let IpcMessage::SendInput { session_id, data } = &message {
                    if let Some(session) = rt.block_on(session_manager.get(session_id)) {
                        session.mark_cli_typing(data);
                    }
                }
            }
            Self::dispatch_message(
                message,
                database.clone(),
                session_manager.clone(),
                sftp_contexts,
                rt,
            )
        };
        if matches!(&response, IpcMessage::Error { .. }) {
            if let Some(saved) = checkpoint {
                rt.block_on(session_manager.agent_input_tracker.restore(saved));
            }
        }
        drop(input_guard);
        for event in &mut events {
            event.status = if matches!(&response, IpcMessage::Error { .. }) {
                AgentActivityStatus::Failed
            } else {
                AgentActivityStatus::Succeeded
            };
            event.timestamp = chrono::Utc::now().timestamp_millis();
            if let IpcMessage::SessionReused { session_id } = &response {
                event.tool = if cli {
                    "cli.session_reuse"
                } else {
                    "ipc.session_reuse"
                }
                .into();
                event.session_id = Some(session_id.clone());
            } else if let IpcMessage::SessionCreated { session_id } = &response {
                event.session_id = Some(session_id.clone());
            }
            if let Err(error) = database.activity_record_origin(event, cli.then_some("cli")) {
                log::error!("Operation completed but completion audit could not be saved: {error}");
            }
        }
        response
    }

    fn dispatch_message(
        message: IpcMessage,
        database: Arc<Database>,
        session_manager: Arc<SessionManager>,
        sftp_contexts: Arc<Mutex<std::collections::HashMap<String, SftpContext>>>,
        rt: &tokio::runtime::Handle,
    ) -> IpcMessage {
        let rt = ProfileRuntime {
            handle: rt,
            database: database.clone(),
        };
        // Both exec entry points have already passed the same gate in handle_message.
        let quick = matches!(&message, IpcMessage::ExecQuickCommand { .. });
        let message = match message {
            IpcMessage::ExecQuickCommand {
                session_id,
                command,
            } => IpcMessage::ExecCommand {
                session_id,
                command,
                stdin: None,
            },
            other => other,
        };
        match message {
            IpcMessage::McpSessionCall { tool, arguments } => {
                let tracker = session_manager.agent_input_tracker.clone();
                let state = crate::mcp::server::McpState::new(database, session_manager)
                    .with_agent_input_tracker(tracker);
                match rt.block_on(crate::mcp::server::execute_owner_tool(
                    &state,
                    &tool,
                    &arguments.0,
                )) {
                    Ok(content) => IpcMessage::ServiceResult {
                        value: serde_json::json!(content),
                    },
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SessionService { request } => {
                match rt.block_on(super::runtime_services::dispatch(&session_manager, request)) {
                    Ok(value) => IpcMessage::ServiceResult { value },
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::ProfileRoute { update }
                if database.credentials.profile_root().is_some() =>
            {
                use crate::network::ProxySettings;
                let result = match update {
                    Some(input) => ProxySettings::save(&database, input),
                    None => ProxySettings::load(&database),
                };
                match result {
                    Ok(settings) => IpcMessage::ServiceResult {
                        value: serde_json::json!(settings.view()),
                    },
                    Err(error) => IpcMessage::Error {
                        message: error.to_string(),
                    },
                }
            }
            IpcMessage::ProfileImport { preview }
                if database.credentials.profile_root().is_some() =>
            {
                match crate::ssh_import::import_preview(&database, &preview) {
                    Ok(report) => IpcMessage::ServiceResult {
                        value: serde_json::json!(report),
                    },
                    Err(error) => IpcMessage::Error {
                        message: error.to_string(),
                    },
                }
            }
            IpcMessage::AddServer { spec } => {
                match crate::services::server::add_server_spec(&database, spec) {
                    Ok(server) => IpcMessage::ServerAdded {
                        server: IpcServerInfo {
                            connection_kind: server.connection_kind,
                            teleport_proxy: server.teleport_proxy,
                            id: server.id,
                            name: server.name,
                            host: server.host,
                            port: server.port,
                            username: server.username,
                            auth_type: auth_type_to_string(&server.auth_type).into(),
                            group_id: server.group_id,
                            jump_host_id: server.jump_host_id,
                            tags: server.tags,
                        },
                    },
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::DeleteServer { name, confirmed } => {
                if !confirmed {
                    return IpcMessage::Error {
                        message: "Server deletion requires explicit confirmation".into(),
                    };
                }
                let id = match crate::services::server::resolve_server_id(&database, &name) {
                    Ok(id) => id,
                    Err(message) => return IpcMessage::Error { message },
                };
                if database.credentials.profile_root().is_some() {
                    return match rt.block_on(session_manager.remove_saved_profile(&id)) {
                        Ok(()) => IpcMessage::Ok,
                        Err(error) => IpcMessage::Error {
                            message: error.to_string(),
                        },
                    };
                }
                match rt.block_on(session_manager.kill_by_server_id(&id)) {
                    Ok(ids) => {
                        for id in ids {
                            Self::clear_sftp_context(&sftp_contexts, &id);
                        }
                    }
                    Err(error) => {
                        return IpcMessage::Error {
                            message: format!("Failed to close sessions: {error}"),
                        }
                    }
                }
                match database.server_delete(&id) {
                    Ok(()) => IpcMessage::Ok,
                    Err(error) => IpcMessage::Error {
                        message: format!("Failed to delete server: {error}"),
                    },
                }
            }
            IpcMessage::PluginList { installed_only } => {
                match crate::plugins::agent::list(&database, installed_only) {
                    Ok(data) => IpcMessage::PluginData {
                        data: serde_json::json!(data),
                    },
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::PluginDescribe {
                plugin_id,
                reference,
            } => match crate::plugins::agent::describe(&database, &plugin_id, reference) {
                Ok(data) => IpcMessage::PluginData { data },
                Err(message) => IpcMessage::Error { message },
            },
            IpcMessage::PluginExecute { request } => {
                match rt.block_on(crate::plugins::agent::execute(
                    &database,
                    &session_manager,
                    request,
                    "cli.plugin",
                    None,
                )) {
                    Ok(data) => IpcMessage::PluginData {
                        data: serde_json::json!(data),
                    },
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::ListServers => match database.server_list(None, None) {
                std::result::Result::Ok(servers) => {
                    let servers = servers
                        .into_iter()
                        .map(|server| IpcServerInfo {
                            connection_kind: server.connection_kind,
                            teleport_proxy: server.teleport_proxy,
                            id: server.id,
                            name: server.name,
                            host: server.host,
                            port: server.port,
                            username: server.username,
                            auth_type: auth_type_to_string(&server.auth_type).to_string(),
                            group_id: server.group_id,
                            jump_host_id: server.jump_host_id,
                            tags: server.tags,
                        })
                        .collect();

                    IpcMessage::ServerList { servers }
                }
                Err(e) => IpcMessage::Error {
                    message: format!("Failed to list servers: {}", e),
                },
            },
            IpcMessage::ListSessions => {
                let sessions = rt.block_on(async {
                    session_manager
                        .list()
                        .await
                        .into_iter()
                        .map(|s| IpcSessionInfo {
                            container: s.container.clone(),
                            id: s.id.clone(),
                            server_id: s.server_id.clone(),
                            server_name: s.server_name.clone(),
                            state: format!("{:?}", s.state).to_lowercase(),
                            created_at: s.created_at,
                            clients: s.clients,
                        })
                        .collect::<Vec<_>>()
                });
                IpcMessage::SessionList { sessions }
            }
            IpcMessage::OpenSession { server_name } => {
                match rt.block_on(session_manager.open_saved(&server_name)) {
                    Ok((session, true)) => IpcMessage::SessionReused {
                        session_id: session.id.clone(),
                    },
                    Ok((session, false)) => IpcMessage::SessionCreated {
                        session_id: session.id.clone(),
                    },
                    Err(error) => IpcMessage::Error {
                        message: format!("Failed to connect: {error}"),
                    },
                }
            }
            IpcMessage::CreateSession { server_name } => {
                match rt.block_on(
                    session_manager
                        .create_saved(&server_name, Some(crate::ssh::PtyConfig::default())),
                ) {
                    Ok(session) => IpcMessage::SessionCreated {
                        session_id: session.id.clone(),
                    },
                    Err(error) => IpcMessage::Error {
                        message: format!("Failed to connect: {error}"),
                    },
                }
            }
            IpcMessage::CreateSessionWithCredentials {
                server_name,
                auth_type,
                credential,
                passphrase,
                cols,
                rows,
            } => {
                let ssh_cred = match auth_type.as_str() {
                    "password" => crate::session::SshCredential::Password(credential),
                    "key" | "key_with_passphrase" => crate::session::SshCredential::PrivateKey {
                        key: credential,
                        passphrase,
                    },
                    other => {
                        return IpcMessage::Error {
                            message: format!(
                                "Unknown auth type '{}' for server '{}'",
                                other, server_name
                            ),
                        };
                    }
                };

                let pty_config = Some(crate::ssh::PtyConfig {
                    term: "xterm-256color".to_string(),
                    cols: cols.unwrap_or(80),
                    rows: rows.unwrap_or(24),
                    pix_width: 0,
                    pix_height: 0,
                });

                match rt.block_on(session_manager.create_with_credentials(
                    &server_name,
                    ssh_cred,
                    pty_config,
                )) {
                    std::result::Result::Ok(session) => IpcMessage::SessionCreated {
                        session_id: session.id.clone(),
                    },
                    Err(e) => IpcMessage::Error {
                        message: format!("Failed to connect to '{}': {}", server_name, e),
                    },
                }
            }
            IpcMessage::KillSession { session_id } => {
                Self::clear_sftp_context(&sftp_contexts, &session_id);
                match rt.block_on(session_manager.kill(&session_id)) {
                    std::result::Result::Ok(_) => IpcMessage::Ok,
                    Err(e) => IpcMessage::Error {
                        message: format!("Failed to kill session: {}", e),
                    },
                }
            }
            IpcMessage::DetachSession { session_id } => {
                match rt.block_on(session_manager.get(&session_id)) {
                    Some(session) => {
                        rt.block_on(session.detach());
                        IpcMessage::Ok
                    }
                    None => IpcMessage::Error {
                        message: format!("Session not found: {}", session_id),
                    },
                }
            }
            IpcMessage::SendInput { session_id, data } => {
                log::debug!("[IPC] SendInput to {}: {} bytes", session_id, data.len());
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    session
                        .write_to_ssh(&data)
                        .await
                        .map_err(|e| format!("Failed to send input: {}", e))
                }) {
                    std::result::Result::Ok(_) => IpcMessage::Ok,
                    Err(msg) => IpcMessage::Error { message: msg },
                }
            }
            IpcMessage::Resize {
                session_id,
                cols,
                rows,
            } => {
                log::debug!("[IPC] Resize {} to {}x{}", session_id, cols, rows);
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    session
                        .resize_pty(cols, rows)
                        .await
                        .map_err(|e| format!("Failed to resize: {}", e))
                }) {
                    std::result::Result::Ok(_) => IpcMessage::Ok,
                    Err(msg) => IpcMessage::Error { message: msg },
                }
            }
            IpcMessage::ExecCommand {
                session_id,
                command,
                stdin,
            } => {
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    if quick {
                        session
                            .exec_quick_command(&command)
                            .await
                            .map(|result| IpcMessage::CommandResult {
                                output: result.output,
                                exit_code: result.exit_code,
                            })
                            .map_err(|e| format!("Failed to execute command: {e:#}"))
                    } else {
                        session
                            .exec_command_with_stdin(&command, stdin.as_deref())
                            .await
                            .map(|output| IpcMessage::CommandOutput { output })
                            .map_err(|e| format!("Failed to execute command: {e:#}"))
                    }
                }) {
                    std::result::Result::Ok(response) => response,
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpInit { session_id } => {
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    let sftp = session
                        .open_sftp_session()
                        .await
                        .map_err(|e| format!("Failed to open SFTP subsystem: {}", e))?;
                    let home_dir = sftp
                        .canonicalize(".")
                        .await
                        .map_err(|e| format!("Failed to resolve home directory: {}", e))?;
                    Ok::<String, String>(home_dir)
                }) {
                    std::result::Result::Ok(home_dir) => {
                        Self::set_sftp_context(
                            &sftp_contexts,
                            &session_id,
                            SftpContext {
                                home_dir: home_dir.clone(),
                                current_path: home_dir.clone(),
                            },
                        );
                        info!("[IPC] Initialized SFTP context for {}", session_id);
                        IpcMessage::Ok
                    }
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpListDir {
                session_id,
                path,
                preserve_cwd,
            } => {
                let context = match Self::get_sftp_context(&sftp_contexts, &session_id) {
                    Ok(context) => context,
                    Err(message) => return IpcMessage::Error { message },
                };
                let resolved = resolve_remote_path(&path, &context.home_dir, &context.current_path);

                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    let sftp = session
                        .open_sftp_session()
                        .await
                        .map_err(|e| format!("Failed to open SFTP subsystem: {}", e))?;
                    let dir_entries = sftp
                        .read_dir(&resolved)
                        .await
                        .map_err(|e| format!("Failed to list directory {}: {}", resolved, e))?;

                    let mut entries = Vec::new();
                    for entry in dir_entries {
                        let name = entry.file_name();
                        if name == "." || name == ".." {
                            continue;
                        }
                        crate::sftp::helpers::validate_remote_entry_name(&name)?;
                        let file_type = entry.file_type();
                        let is_directory = file_type.is_dir();
                        let metadata = entry.metadata();
                        let size = if is_directory { 0 } else { metadata.len() };
                        let modified_at = metadata
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        let permissions = format!(
                            "{}{}",
                            if is_directory { "d" } else { "-" },
                            metadata.permissions()
                        );
                        let entry_path = if resolved.ends_with('/') {
                            format!("{}{}", resolved, name)
                        } else {
                            format!("{}/{}", resolved, name)
                        };
                        entries.push(SftpEntry {
                            name,
                            path: entry_path,
                            is_directory,
                            size,
                            modified_at,
                            permissions,
                        });
                    }

                    entries.sort_by(|a, b| {
                        b.is_directory
                            .cmp(&a.is_directory)
                            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                    });

                    Ok::<Vec<SftpEntry>, String>(entries)
                }) {
                    std::result::Result::Ok(entries) => {
                        if preserve_cwd {
                            return IpcMessage::SftpEntries { entries };
                        }

                        Self::set_sftp_context(
                            &sftp_contexts,
                            &session_id,
                            SftpContext {
                                home_dir: context.home_dir,
                                current_path: resolved,
                            },
                        );
                        IpcMessage::SftpEntries { entries }
                    }
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpPwd { session_id } => {
                match Self::get_sftp_context(&sftp_contexts, &session_id) {
                    Ok(context) => IpcMessage::SftpPath {
                        path: context.current_path,
                    },
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpStat { session_id, path } => {
                let context = match Self::get_sftp_context(&sftp_contexts, &session_id) {
                    Ok(context) => context,
                    Err(message) => return IpcMessage::Error { message },
                };
                let resolved = resolve_remote_path(&path, &context.home_dir, &context.current_path);
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    let sftp = session
                        .open_sftp_session()
                        .await
                        .map_err(|e| format!("Failed to open SFTP subsystem: {}", e))?;
                    let meta = sftp
                        .metadata(&resolved)
                        .await
                        .map_err(|e| format!("Failed to stat {}: {}", resolved, e))?;
                    let is_directory = meta.is_dir();
                    let modified_at = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0);
                    let name = Path::new(&resolved)
                        .file_name()
                        .and_then(|v| v.to_str())
                        .unwrap_or(&resolved)
                        .to_string();
                    Ok::<SftpEntry, String>(SftpEntry {
                        name,
                        path: resolved.clone(),
                        is_directory,
                        size: if is_directory { 0 } else { meta.len() },
                        modified_at,
                        permissions: format!(
                            "{}{}",
                            if is_directory { "d" } else { "-" },
                            meta.permissions()
                        ),
                    })
                }) {
                    std::result::Result::Ok(entry) => IpcMessage::SftpStatResult { entry },
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpReadFile {
                session_id,
                path,
                max_size,
                as_binary,
            } => {
                let context = match Self::get_sftp_context(&sftp_contexts, &session_id) {
                    Ok(context) => context,
                    Err(message) => return IpcMessage::Error { message },
                };
                let resolved = resolve_remote_path(&path, &context.home_dir, &context.current_path);
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    let sftp = session
                        .open_sftp_session()
                        .await
                        .map_err(|e| format!("Failed to open SFTP subsystem: {}", e))?;
                    let metadata = sftp
                        .metadata(&resolved)
                        .await
                        .map_err(|e| format!("Failed to stat {}: {}", resolved, e))?;
                    if metadata.is_dir() {
                        return Err(format!("Cannot read directory as file: {}", resolved));
                    }
                    let binary = as_binary.unwrap_or(false);
                    let max_size = max_size.unwrap_or(if binary {
                        10 * 1024 * 1024
                    } else {
                        1024 * 1024
                    });
                    let file_size = metadata.len();
                    if file_size > max_size && binary {
                        return Err(format!(
                            "File too large for preview: {} bytes (max: {} bytes)",
                            file_size, max_size
                        ));
                    }
                    let read_limit = if binary {
                        file_size
                    } else {
                        max_size.min(file_size)
                    };
                    let file = sftp
                        .open(&resolved)
                        .await
                        .map_err(|e| format!("Failed to open file {}: {}", resolved, e))?;
                    let mut bytes = Vec::with_capacity(read_limit.min(usize::MAX as u64) as usize);
                    file.take(read_limit)
                        .read_to_end(&mut bytes)
                        .await
                        .map_err(|e| format!("Failed to read file {}: {}", resolved, e))?;
                    let (content, truncated) = if binary {
                        (
                            base64::Engine::encode(
                                &base64::engine::general_purpose::STANDARD,
                                &bytes,
                            ),
                            false,
                        )
                    } else {
                        (
                            String::from_utf8_lossy(&bytes).to_string(),
                            file_size > bytes.len() as u64,
                        )
                    };
                    Ok::<SftpFileContent, String>(SftpFileContent {
                        content,
                        is_binary: binary,
                        size: file_size,
                        truncated,
                        mime_type: mime_type(&resolved),
                    })
                }) {
                    std::result::Result::Ok(content) => IpcMessage::SftpFileContent { content },
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpWriteFile {
                session_id,
                path,
                content,
            } => {
                let context = match Self::get_sftp_context(&sftp_contexts, &session_id) {
                    Ok(context) => context,
                    Err(message) => return IpcMessage::Error { message },
                };
                let resolved = resolve_remote_path(&path, &context.home_dir, &context.current_path);
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    let sftp = session
                        .open_sftp_session()
                        .await
                        .map_err(|e| format!("Failed to open SFTP subsystem: {}", e))?;
                    write_remote_file(&sftp, &resolved, content.as_bytes()).await
                }) {
                    std::result::Result::Ok(_) => IpcMessage::Ok,
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpAddFile {
                session_id,
                path,
                content,
                overwrite,
                parents,
            } => {
                let context = match Self::get_sftp_context(&sftp_contexts, &session_id) {
                    Ok(context) => context,
                    Err(message) => return IpcMessage::Error { message },
                };
                let resolved = resolve_remote_path(&path, &context.home_dir, &context.current_path);
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    let sftp = session
                        .open_sftp_session()
                        .await
                        .map_err(|e| format!("Failed to open SFTP subsystem: {}", e))?;

                    write_remote_file_with_options(
                        &sftp,
                        &resolved,
                        content.as_bytes(),
                        WriteRemoteFileOptions {
                            create_parent_dirs: parents,
                            overwrite,
                        },
                    )
                    .await
                }) {
                    std::result::Result::Ok(_) => IpcMessage::Ok,
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpDownloadFile {
                session_id,
                remote_path,
                local_path,
            } => {
                let context = match Self::get_sftp_context(&sftp_contexts, &session_id) {
                    Ok(context) => context,
                    Err(message) => return IpcMessage::Error { message },
                };
                let resolved =
                    resolve_remote_path(&remote_path, &context.home_dir, &context.current_path);
                // The local target is remote-influenced content: confine it to
                // benign directories so it cannot be planted over dotfiles,
                // LaunchAgents, crontabs, etc.
                let target = match crate::mcp::server::confine_download_target(
                    &local_path,
                    database.credentials.profile_root(),
                ) {
                    Ok(target) => target,
                    Err(message) => return IpcMessage::Error { message },
                };
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    let sftp = session
                        .open_sftp_session()
                        .await
                        .map_err(|e| format!("Failed to open SFTP subsystem: {}", e))?;
                    let content = sftp
                        .read(&resolved)
                        .await
                        .map_err(|e| format!("Failed to read remote file {}: {}", resolved, e))?;
                    if let Some(parent) = target.parent() {
                        if !parent.as_os_str().is_empty() {
                            std::fs::create_dir_all(parent).map_err(|e| {
                                format!(
                                    "Failed to create parent directory {}: {}",
                                    parent.display(),
                                    e
                                )
                            })?;
                        }
                    }
                    crate::mcp::server::ensure_parent_within_allowlist(
                        &target,
                        database.credentials.profile_root(),
                    )?;
                    let result = if database.credentials.profile_root().is_some() {
                        std::fs::File::create_new(&target)
                            .and_then(|mut file| file.write_all(&content))
                    } else {
                        std::fs::write(&target, &content)
                    };
                    result.map_err(|e| {
                        format!("Failed to write local file {}: {}", target.display(), e)
                    })?;

                    let filename = Path::new(&resolved)
                        .file_name()
                        .and_then(|v| v.to_str())
                        .unwrap_or("unknown")
                        .to_string();
                    let mut progress = TransferProgress::new(filename, content.len() as u64);
                    progress.transferred_bytes = content.len() as u64;
                    progress.status = crate::sftp::TransferStatus::Completed;
                    Ok::<TransferProgress, String>(progress)
                }) {
                    std::result::Result::Ok(progress) => IpcMessage::SftpTransfer { progress },
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpUploadFile {
                session_id,
                local_path,
                remote_path,
            } => {
                let context = match Self::get_sftp_context(&sftp_contexts, &session_id) {
                    Ok(context) => context,
                    Err(message) => return IpcMessage::Error { message },
                };
                let resolved =
                    resolve_remote_path(&remote_path, &context.home_dir, &context.current_path);
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    let sftp = session
                        .open_sftp_session()
                        .await
                        .map_err(|e| format!("Failed to open SFTP subsystem: {}", e))?;
                    let file = crate::sftp::checked_upload(
                        database.credentials.profile_root(),
                        Path::new(&local_path),
                        false,
                    )?;
                    let content = tokio::fs::read(&file)
                        .await
                        .map_err(|e| format!("Failed to read local file {}: {}", local_path, e))?;
                    let filename = file
                        .file_name()
                        .and_then(|v| v.to_str())
                        .unwrap_or("unknown")
                        .to_string();
                    let resolved = resolve_remote_upload_path(&sftp, &resolved, &filename).await;
                    write_remote_file(&sftp, &resolved, &content).await?;

                    let mut progress = TransferProgress::new(filename, content.len() as u64);
                    progress.transferred_bytes = content.len() as u64;
                    progress.status = crate::sftp::TransferStatus::Completed;
                    Ok::<TransferProgress, String>(progress)
                }) {
                    std::result::Result::Ok(progress) => IpcMessage::SftpTransfer { progress },
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpUploadDirectory {
                session_id,
                local_path,
                remote_path,
                mode,
                delete_extra,
                respect_gitignore,
                excluded_paths,
            } => {
                let context = match Self::get_sftp_context(&sftp_contexts, &session_id) {
                    Ok(context) => context,
                    Err(message) => return IpcMessage::Error { message },
                };
                let resolved =
                    resolve_remote_path(&remote_path, &context.home_dir, &context.current_path);
                let profile = database.credentials.profile_root();
                let options = directory_options_for(
                    profile,
                    Some(excluded_paths),
                    respect_gitignore,
                    delete_extra,
                );

                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    let sftp = session
                        .open_sftp_session()
                        .await
                        .map_err(|e| format!("Failed to open SFTP subsystem: {}", e))?;
                    transfer_directory_for(
                        profile,
                        &sftp,
                        &PathBuf::from(local_path),
                        &resolved,
                        mode,
                        &options,
                    )
                    .await
                }) {
                    std::result::Result::Ok(summary) => {
                        IpcMessage::SftpDirectoryTransfer { summary }
                    }
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpMkdir { session_id, path } => {
                let context = match Self::get_sftp_context(&sftp_contexts, &session_id) {
                    Ok(context) => context,
                    Err(message) => return IpcMessage::Error { message },
                };
                let resolved = resolve_remote_path(&path, &context.home_dir, &context.current_path);
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    let sftp = session
                        .open_sftp_session()
                        .await
                        .map_err(|e| format!("Failed to open SFTP subsystem: {}", e))?;
                    sftp_mkdir_recursive(&sftp, &resolved).await
                }) {
                    std::result::Result::Ok(_) => IpcMessage::Ok,
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpDelete {
                session_id,
                path,
                recursive,
            } => {
                let context = match Self::get_sftp_context(&sftp_contexts, &session_id) {
                    Ok(context) => context,
                    Err(message) => return IpcMessage::Error { message },
                };
                let resolved = resolve_remote_path(&path, &context.home_dir, &context.current_path);
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    let sftp = session
                        .open_sftp_session()
                        .await
                        .map_err(|e| format!("Failed to open SFTP subsystem: {}", e))?;
                    sftp_delete_path(&sftp, &resolved, recursive).await
                }) {
                    std::result::Result::Ok(_) => IpcMessage::Ok,
                    Err(message) => IpcMessage::Error { message },
                }
            }
            IpcMessage::SftpRename {
                session_id,
                old_path,
                new_path,
            } => {
                let context = match Self::get_sftp_context(&sftp_contexts, &session_id) {
                    Ok(context) => context,
                    Err(message) => return IpcMessage::Error { message },
                };
                let old_resolved =
                    resolve_remote_path(&old_path, &context.home_dir, &context.current_path);
                let new_resolved =
                    resolve_remote_path(&new_path, &context.home_dir, &context.current_path);
                match rt.block_on(async {
                    let session = session_manager
                        .get(&session_id)
                        .await
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    let sftp = session
                        .open_sftp_session()
                        .await
                        .map_err(|e| format!("Failed to open SFTP subsystem: {}", e))?;
                    sftp.rename(&old_resolved, &new_resolved)
                        .await
                        .map_err(|e| {
                            format!(
                                "Failed to rename {} to {}: {}",
                                old_resolved, new_resolved, e
                            )
                        })
                }) {
                    std::result::Result::Ok(_) => IpcMessage::Ok,
                    Err(message) => IpcMessage::Error { message },
                }
            }
            // AttachSession is handled in handle_connection before reaching here
            _ => IpcMessage::Error {
                message: "Unexpected message type".to_string(),
            },
        }
    }
}

fn mime_type(path: &str) -> String {
    let ext = Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match ext.as_str() {
        "txt" | "md" | "rs" | "ts" | "tsx" | "js" | "json" | "toml" | "yaml" | "yml" => {
            "text/plain"
        }
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
    .to_string()
}

// Peek without consuming data or changing the pipe's blocking mode. An idle
// connected pipe reports zero bytes; a disconnected pipe returns an error.
#[cfg(windows)]
fn pipe_bytes_available(stream: &interprocess::local_socket::Stream) -> io::Result<u32> {
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use std::ptr::null_mut;
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;
    let interprocess::local_socket::Stream::NamedPipe(pipe) = stream;
    let mut available = 0;
    // SAFETY: the borrowed pipe stays alive and only `available` is written.
    let ok = unsafe {
        PeekNamedPipe(
            pipe.as_handle().as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut available,
            null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(available)
    }
}

/// IPC client used by the CLI to communicate with the GUI.
///
/// The CLI uses this client to send commands to the GUI server
/// and receive responses about session operations.
pub struct IpcClient;

/// One request at a time. A transport error retires the channel rather than
/// consuming a late reply as the result of the next operation.
pub struct FileChannel {
    id: String,
    stream: Option<BufReader<interprocess::local_socket::Stream>>,
}

impl FileChannel {
    pub fn open(name: &str) -> Result<Self> {
        let message = IpcMessage::OpenFileSession {
            server_name: name.to_owned(),
        };
        let mut stream = IpcClient::stream_with_origin(&message, true)?;
        let id = match IpcClient::receive(&mut stream, &message, true)? {
            IpcMessage::SessionCreated { session_id }
            | IpcMessage::SessionReused { session_id } => session_id,
            IpcMessage::Error { message } => anyhow::bail!("{message}"),
            _ => anyhow::bail!(
                "The desktop did not open a file session. Update the CLI and desktop together."
            ),
        };
        Ok(Self {
            id,
            stream: Some(stream),
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn send(&mut self, message: &IpcMessage) -> Result<IpcMessage> {
        let mut stream = self
            .stream
            .take()
            .context("File session closed. Reconnect before continuing.")?;
        IpcClient::write_request(stream.get_mut(), message, true)?;
        let reply = IpcClient::receive(&mut stream, message, true)?;
        self.stream = Some(stream);
        Ok(reply)
    }
}

impl IpcClient {
    /// The standalone CLI pins its target before the first lookup. Never
    /// consult a daemon override if the selected profile is unavailable.
    pub fn select_profile(name: String) -> Result<()> {
        anyhow::ensure!(valid_profile_name(&name), "Invalid profile endpoint");
        CLIENT_PROFILE
            .set(name)
            .map_err(|_| anyhow::anyhow!("An IPC profile is already selected"))
    }

    fn connect_error_message() -> String {
        format!(
            "Failed to connect to the VibeShell IPC service on {}",
            socket_name_display()
        )
    }

    fn connect_stream() -> Result<interprocess::local_socket::Stream> {
        use interprocess::local_socket::Stream;

        const RETRY_DELAYS_MS: [u64; 3] = [0, 100, 250];
        let mut last_error: Option<anyhow::Error> = None;

        for delay_ms in RETRY_DELAYS_MS {
            if delay_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }

            let socket_name = get_socket_name()?;
            match Stream::connect(socket_name) {
                Ok(stream) => return Ok(stream),
                Err(err) => {
                    last_error = Some(anyhow::Error::new(err));
                }
            }
        }

        Err(last_error.unwrap_or_else(|| anyhow::anyhow!(Self::connect_error_message())))
            .with_context(Self::connect_error_message)
    }

    #[cfg(not(windows))]
    fn classify_unix_probe(kind: io::ErrorKind, path: &Path) -> IpcEndpointStatus {
        use std::os::unix::fs::FileTypeExt;
        if matches!(
            kind,
            io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
        ) {
            match fs::symlink_metadata(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return IpcEndpointStatus::NotRunning
                }
                Ok(meta) if meta.file_type().is_socket() => return IpcEndpointStatus::NotRunning,
                _ => (),
            }
        }
        IpcEndpointStatus::Occupied
    }

    fn probe_endpoint() -> Result<IpcEndpointStatus> {
        use interprocess::local_socket::Stream;

        let socket_name = get_socket_name()?;

        match Stream::connect(socket_name) {
            Ok(_) => Ok(IpcEndpointStatus::Reachable),
            Err(connect_err) => {
                #[cfg(windows)]
                {
                    Ok(if connect_err.kind() == io::ErrorKind::NotFound {
                        IpcEndpointStatus::NotRunning
                    } else {
                        IpcEndpointStatus::Occupied
                    })
                }
                #[cfg(not(windows))]
                {
                    // A temporary probe listener can fool a simultaneous CLI
                    // into sending a command to an endpoint that cannot reply.
                    Ok(Self::classify_unix_probe(
                        connect_err.kind(),
                        &socket_file_path()?,
                    ))
                }
            }
        }
    }
    pub fn endpoint_status() -> IpcEndpointStatus {
        match Self::probe_endpoint() {
            Ok(status) => status,
            Err(err) => {
                #[cfg(windows)]
                let platform_branch = "windows-namespaced";
                #[cfg(not(windows))]
                let platform_branch = "non-windows-filesystem";

                let mut root_source: &(dyn std::error::Error + 'static) = err.as_ref();
                while let Some(source) = root_source.source() {
                    root_source = source;
                }

                let root_kind = root_source
                    .downcast_ref::<io::Error>()
                    .map(|io_err| format!("{:?}", io_err.kind()))
                    .unwrap_or_else(|| "Unknown".to_string());

                log::warn!(
                    "[IPC] Endpoint probe failed (platform={}, endpoint={}, root_kind={}, error={})",
                    platform_branch,
                    socket_name_display(),
                    root_kind,
                    err
                );
                IpcEndpointStatus::Occupied
            }
        }
    }

    /// Send a message to the IPC server and wait for a response.
    ///
    /// Works with either the desktop or daemon as service owner.
    pub fn send(message: &IpcMessage) -> Result<IpcMessage> {
        Self::send_with_origin(message, false)
    }

    pub fn send_with_origin(message: &IpcMessage, cli: bool) -> Result<IpcMessage> {
        let mut reader = Self::stream_with_origin(message, cli)?;
        Self::receive(&mut reader, message, cli)
    }

    fn receive(
        reader: &mut BufReader<interprocess::local_socket::Stream>,
        message: &IpcMessage,
        cli: bool,
    ) -> Result<IpcMessage> {
        // Bound control and command waits without imposing a short command
        // deadline on a legitimate, long-running SFTP transfer.
        let timeout = match message {
            IpcMessage::ListSessions | IpcMessage::ListServers | IpcMessage::Resize { .. } => {
                Some(Duration::from_secs(5))
            }
            IpcMessage::SendInput { .. }
            | IpcMessage::SendSensitiveInput { .. }
            | IpcMessage::SendUserInput { .. }
            | IpcMessage::SendKeyboardInput { .. }
            | IpcMessage::ExecQuickCommand { .. } => {
                Some(super::approval::WAIT + Duration::from_secs(30))
            }
            IpcMessage::ExecCommand { .. }
            | IpcMessage::OpenSession { .. }
            | IpcMessage::OpenFileSession { .. }
            | IpcMessage::CreateSession { .. } => Some(Duration::from_secs(420)),
            _ => None,
        };
        let deadline = timeout.map(|duration| Instant::now() + duration);
        loop {
            match Self::read_response(reader, deadline)? {
                IpcMessage::ApprovalPending { timeout_secs } if cli => eprintln!("Waiting for approval in VibeShell desktop (up to {timeout_secs}s). Keep this session; do not retry or open another window."),
                response => return Ok(response),
            }
        }
    }

    pub fn read_attach_ack(
        reader: &mut BufReader<interprocess::local_socket::Stream>,
    ) -> Result<()> {
        match Self::read_response(reader, Some(Instant::now() + Duration::from_secs(5)))? {
            IpcMessage::Ok => Ok(()),
            IpcMessage::Error { message } => anyhow::bail!("Failed to attach: {message}"),
            _ => anyhow::bail!("Unexpected terminal attach response"),
        }
    }

    fn read_response(
        reader: &mut BufReader<interprocess::local_socket::Stream>,
        deadline: Option<Instant>,
    ) -> Result<IpcMessage> {
        Self::read_message(reader, deadline, None)?.context("IPC response cancelled")
    }

    /// A window-owned output stream can close while the PTY is silent. Keep
    /// partial frames within this call; cancellation never consumes a sibling
    /// window's stream or changes an active Windows pipe's blocking mode.
    pub fn read_stream_message(
        reader: &mut BufReader<interprocess::local_socket::Stream>,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> Result<Option<IpcMessage>> {
        Self::read_message(reader, None, Some(cancelled))
    }

    fn read_message(
        reader: &mut BufReader<interprocess::local_socket::Stream>,
        deadline: Option<Instant>,
        cancelled: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Option<IpcMessage>> {
        let mut line = Vec::new();
        let polling = deadline.is_some() || cancelled.is_some();
        #[cfg(not(windows))]
        if polling {
            reader.get_ref().set_nonblocking(true)?;
        }
        loop {
            if cancelled.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
                return Ok(None);
            }
            if deadline.is_some_and(|until| Instant::now() >= until) {
                anyhow::bail!("VibeShell service did not reply in time. Check the existing session; execution status is unknown. Do not replay the command or open another window.");
            }
            // A timed Windows read must not switch pipe mode after sending the
            // request. This reader owns the receive side: once peek reports
            // data, one fill_buf can read it without waiting for a whole line.
            #[cfg(windows)]
            if polling && reader.buffer().is_empty() {
                let available = pipe_bytes_available(reader.get_ref())
                    .context("Service unavailable before replying; do not replay a command with unknown status")?;
                if available == 0 {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
            }
            let bytes = match reader.fill_buf() {
                Ok([]) => anyhow::bail!("Service closed before replying; update CLI and service together. Do not replay a command with unknown status."),
                Ok(bytes) => bytes,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if polling && e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(e) => return Err(e).context("Failed to read IPC response"),
            };
            let newline = bytes.iter().position(|&b| b == b'\n');
            let count = newline.map_or(bytes.len(), |i| i + 1);
            line.extend_from_slice(&bytes[..count]);
            reader.consume(count);
            if newline.is_some() {
                break;
            }
        }
        #[cfg(not(windows))]
        if polling {
            reader.get_ref().set_nonblocking(false)?;
        }
        serde_json::from_slice(&line)
            .map(Some)
            .context("Failed to parse IPC response")
    }

    /// Cross-process startup election; the OS releases the lock even on a crash.
    pub fn startup_lock() -> Result<std::fs::File> {
        #[cfg(not(windows))]
        let path = socket_file_path()?.as_os_str().to_os_string();
        #[cfg(windows)]
        let path = {
            let dir = directories::ProjectDirs::from("com", "vibeshell", "VibeShell")
                .context("Missing local data directory")?;
            std::fs::create_dir_all(dir.data_local_dir())?;
            dir.data_local_dir().join("daemon").into_os_string()
        };
        let mut path = path;
        path.push(".start.lock");
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .context("Cannot open daemon startup lock")
    }

    /// Open a persistent IPC connection and send a message.
    ///
    /// Returns the stream (wrapped in a BufReader) for continued reading.
    /// Used by the streaming attach protocol.
    pub fn connect_streaming(
        message: &IpcMessage,
    ) -> Result<BufReader<interprocess::local_socket::Stream>> {
        Self::stream_with_origin(message, false)
    }

    pub fn stream_with_origin(
        message: &IpcMessage,
        cli: bool,
    ) -> Result<BufReader<interprocess::local_socket::Stream>> {
        let mut stream = Self::connect_stream()?;
        Self::write_request(&mut stream, message, cli)?;
        Ok(BufReader::new(stream))
    }

    fn write_request(
        stream: &mut interprocess::local_socket::Stream,
        message: &IpcMessage,
        cli: bool,
    ) -> Result<()> {
        let mut json = serde_json::to_string(&WireRequest {
            cli,
            approval_progress: cli,
            message,
        })
        .context("Failed to serialize IPC message")?;
        json.push('\n');
        stream
            .write_all(json.as_bytes())
            .context("Failed to send IPC message")?;
        Ok(())
    }

    /// Check if the IPC server is running.
    ///
    /// Used to determine whether to use IPC or fall back to direct operations.
    pub fn is_server_running() -> bool {
        matches!(Self::endpoint_status(), IpcEndpointStatus::Reachable)
    }

    /// Get a human-readable description of the socket name.
    #[allow(dead_code)]
    pub fn socket_name_display() -> String {
        socket_name_display()
    }
}

#[cfg(test)]
#[path = "streaming_test.rs"]
mod streaming_test;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn socket_names_are_bounded_stable_and_confined() {
        use std::os::unix::ffi::OsStrExt;
        let dir = std::env::temp_dir().join("vibeshell-ipc-path-test");
        let name = "long-endpoint-".repeat(30);
        let path = bounded_socket_path(dir.clone(), &name).unwrap();
        assert!(path.as_os_str().as_bytes().len() <= 100);
        assert_eq!(path, bounded_socket_path(dir.clone(), &name).unwrap());
        assert_ne!(
            path,
            bounded_socket_path(dir.clone(), &(name + "other")).unwrap()
        );
        for invalid in [
            "/tmp/public.sock",
            "../escape",
            "a/b",
            ".",
            "..",
            "bad\0name",
        ] {
            assert!(bounded_socket_path(dir.clone(), invalid).is_err());
        }
    }

    #[test]
    fn closed_session_never_leaves_a_cli_approval_prompt() {
        let temp = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::new_at(temp.path().join("guard.db")).unwrap());
        db.set_setting(
            crate::mcp::guard::GUARD_CONFIG_KEY,
            r#"{"customPatterns":["review-fixture"]}"#,
        )
        .unwrap();
        let manager = Arc::new(SessionManager::new(db.clone()));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let response = IpcServer::handle_message(
            IpcMessage::SendInput {
                session_id: "fixture".into(),
                data: b"printf review-fixture\n".to_vec(),
            },
            true,
            db,
            manager,
            Arc::new(Mutex::new(Default::default())),
            runtime.handle(),
            None,
            &|_| panic!("unexpected review for a closed session"),
        );
        assert!(
            matches!(&response, IpcMessage::Error { message } if message.contains("no longer exists")),
            "{response:?}"
        );
    }

    #[test]
    fn missing_saved_credentials_never_create_a_phantom_session() {
        let directory = tempfile::tempdir().unwrap();
        let database = Arc::new(Database::new_at(directory.path().join("test.db")).unwrap());
        let manager = Arc::new(SessionManager::new(database.clone()));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let response = IpcServer::handle_message(
            IpcMessage::CreateSession {
                server_name: "no-credentials".into(),
            },
            true,
            database,
            manager.clone(),
            Arc::new(Mutex::new(std::collections::HashMap::new())),
            runtime.handle(),
            None,
            &|_| panic!("unexpected approval"),
        );
        assert!(
            matches!(response, IpcMessage::Error { message } if message.contains("No saved credentials"))
        );
        assert!(runtime.block_on(manager.list()).is_empty());
    }

    #[test]
    fn unmarked_ipc_and_gateway_audit_cannot_appear_as_cli_history() {
        let temp = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::new_at(temp.path().join("roles.db")).unwrap());
        let manager = Arc::new(SessionManager::new(db.clone()));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        for cli in [false, true] {
            let msg = IpcMessage::ExecCommand {
                session_id: "missing".into(),
                command: "printf test".into(),
                stdin: None,
            };
            let wire = if cli {
                serde_json::to_string(&WireRequest {
                    cli,
                    approval_progress: false,
                    message: &msg,
                })
                .unwrap()
            } else {
                serde_json::to_string(&msg).unwrap()
            };
            let request: WireRequest<IpcMessage> = serde_json::from_str(&wire).unwrap();
            assert_eq!(request.cli, cli);
            IpcServer::handle_message(
                request.message,
                request.cli,
                db.clone(),
                manager.clone(),
                Arc::new(Mutex::new(Default::default())),
                runtime.handle(),
                None,
                &|_| panic!("unexpected approval"),
            );
        }
        assert_eq!(db.agent_activity_list(None, None, 20).unwrap().len(), 4);
        let events = db.activity_page(None, None, 20, true).unwrap();
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|e| e.origin.as_deref() == Some("cli")));
        assert_eq!(events[0].event.id, events[1].event.id);
    }

    #[test]
    fn test_ipc_message_serialization() {
        // Test that messages can be serialized to JSON
        let msg = IpcMessage::ListServers;
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("ListServers"));

        let msg = IpcMessage::ListSessions;
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("ListSessions"));

        let msg = IpcMessage::CreateSession {
            server_name: "test-server".to_string(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("CreateSession"));
        assert!(json.contains("test-server"));

        let msg = IpcMessage::SessionOutput {
            session_id: "abc123".to_string(),
            data: vec![72, 101, 108, 108, 111], // "Hello"
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("SessionOutput"));

        let msg = IpcMessage::Resize {
            session_id: "abc".to_string(),
            cols: 120,
            rows: 40,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("Resize"));

        let msg = IpcMessage::ExecCommand {
            session_id: "abc".to_string(),
            command: "hostname".to_string(),
            stdin: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("ExecCommand"));

        let msg = IpcMessage::SessionEnded {
            reason: "done".to_string(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("SessionEnded"));

        let msg = IpcMessage::SftpPwd {
            session_id: "abc".to_string(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("SftpPwd"));

        let msg = IpcMessage::SftpListDir {
            session_id: "abc".to_string(),
            path: ".".to_string(),
            preserve_cwd: true,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("SftpListDir"));
        assert!(json.contains("preserve_cwd"));

        let msg = IpcMessage::SftpWriteFile {
            session_id: "abc".to_string(),
            path: "notes.txt".to_string(),
            content: "hello".to_string(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("SftpWriteFile"));

        let msg = IpcMessage::SftpAddFile {
            session_id: "abc".to_string(),
            path: "notes.txt".to_string(),
            content: "hello".to_string(),
            overwrite: false,
            parents: true,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("SftpAddFile"));
        assert!(json.contains("parents"));

        let msg = IpcMessage::SftpUploadDirectory {
            session_id: "abc".to_string(),
            local_path: "dist".to_string(),
            remote_path: "/var/www".to_string(),
            mode: DirectoryTransferMode::Sync,
            delete_extra: true,
            respect_gitignore: None,
            excluded_paths: vec!["node_modules/".to_string()],
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("SftpUploadDirectory"));
        assert!(json.contains("delete_extra"));
    }

    #[test]
    fn test_ipc_message_deserialization() {
        let json = r#"{"type":"ListSessions"}"#;
        let msg: IpcMessage = serde_json::from_str(json).unwrap();
        assert!(matches!(msg, IpcMessage::ListSessions));

        let json = r#"{"type":"ListServers"}"#;
        let msg: IpcMessage = serde_json::from_str(json).unwrap();
        assert!(matches!(msg, IpcMessage::ListServers));

        let json = r#"{"type":"CreateSession","payload":{"server_name":"my-server"}}"#;
        let msg: IpcMessage = serde_json::from_str(json).unwrap();
        if let IpcMessage::CreateSession { server_name } = msg {
            assert_eq!(server_name, "my-server");
        } else {
            panic!("Expected CreateSession message");
        }

        let json = r#"{"type":"SftpPwd","payload":{"session_id":"s1"}}"#;
        let msg: IpcMessage = serde_json::from_str(json).unwrap();
        if let IpcMessage::SftpPwd { session_id } = msg {
            assert_eq!(session_id, "s1");
        } else {
            panic!("Expected SftpPwd message");
        }

        let json = r#"{"type":"SftpListDir","payload":{"session_id":"s1","path":"."}}"#;
        let msg: IpcMessage = serde_json::from_str(json).unwrap();
        if let IpcMessage::SftpListDir {
            session_id,
            path,
            preserve_cwd,
        } = msg
        {
            assert_eq!(session_id, "s1");
            assert_eq!(path, ".");
            assert!(!preserve_cwd);
        } else {
            panic!("Expected SftpListDir message");
        }

        let json = r#"{"type":"ExecCommand","payload":{"session_id":"s1","command":"hostname"}}"#;
        let msg: IpcMessage = serde_json::from_str(json).unwrap();
        if let IpcMessage::ExecCommand {
            session_id,
            command,
            stdin: _,
        } = msg
        {
            assert_eq!(session_id, "s1");
            assert_eq!(command, "hostname");
        } else {
            panic!("Expected ExecCommand message");
        }
    }

    #[test]
    fn test_socket_name() {
        // Test that socket name can be created successfully
        let result = get_socket_name();
        assert!(result.is_ok(), "Should be able to create socket name");
    }

    #[test]
    fn test_socket_name_display() {
        let display = IpcClient::socket_name_display();
        assert!(
            display.contains("vibeshell"),
            "Socket name should contain vibeshell"
        );
        #[cfg(windows)]
        assert!(
            display.contains("pipe"),
            "Windows socket should be a named pipe"
        );
        #[cfg(not(windows))]
        {
            assert!(
                display.contains("vibeshell-ipc"),
                "Unix socket should live in a per-user vibeshell-ipc directory: {}",
                display
            );
            assert!(
                display.ends_with(DEFAULT_SOCKET_NAME),
                "Unix socket display should end with the socket file name: {}",
                display
            );
            // The old fixed `/tmp/vibeshell.sock` path must not be used.
            assert_ne!(display, format!("/tmp/{}", DEFAULT_SOCKET_NAME));
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn test_ipc_socket_dir_is_private() {
        let dir = ipc_socket_dir().expect("IPC socket directory should be creatable");
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "IPC socket directory must be private");
        // Same-user clients resolve the same path deterministically.
        let again = ipc_socket_dir().expect("second call should succeed");
        assert_eq!(dir, again);
    }

    #[cfg(unix)]
    #[test]
    fn private_ipc_directory_rejects_symlinks() {
        let temporary = tempfile::tempdir().unwrap();
        let target = temporary.path().join("target");
        let link = temporary.path().join("link");
        fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(ensure_private_directory(&link).is_err());
        assert!(ensure_private_directory(&target).is_ok());
    }

    #[test]
    fn native_activity_retains_failed_attempts_but_never_authentication_or_file_contents() {
        let temporary = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::new_at(temporary.path().join("audit.db")).unwrap());
        let manager = Arc::new(SessionManager::new(db.clone()));
        let contexts = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let send = |message| {
            IpcServer::handle_message(
                message,
                true,
                db.clone(),
                manager.clone(),
                contexts.clone(),
                runtime.handle(),
                None,
                &|_| panic!("unexpected approval"),
            )
        };
        for _ in 0..2 {
            assert!(matches!(
                send(IpcMessage::ExecCommand {
                    session_id: "missing".into(),
                    command: "printf audited".into(),
                    stdin: Some("stdin-secret".into())
                }),
                IpcMessage::Error { .. }
            ));
        }
        send(IpcMessage::SendSensitiveInput {
            session_id: "missing".into(),
            data: b"input-secret\n".to_vec(),
        });
        send(IpcMessage::SftpWriteFile {
            session_id: "missing".into(),
            path: "/file".into(),
            content: "file-secret".into(),
        });
        let events = db.agent_activity_list(Some(0), None, 100).unwrap();
        assert_eq!(events.len(), 8);
        assert_ne!(events[0].event.id, events[2].event.id);
        assert!(
            events
                .iter()
                .filter(
                    |event| event.event.status == crate::mcp::server::AgentActivityStatus::Failed
                )
                .count()
                == 4
        );
        let text = serde_json::to_string(&events).unwrap();
        for secret in ["stdin-secret", "input-secret", "file-secret"] {
            assert!(!text.contains(secret));
        }
        assert!(text.contains("printf audited") && text.contains("/file"));
        send(IpcMessage::SendUserInput {
            session_id: "missing".into(),
            data: b"human-private-input\n".to_vec(),
        });
        assert_eq!(db.agent_activity_list(Some(0), None, 100).unwrap().len(), 8);
    }

    #[test]
    fn test_redact_for_log_hides_credentials() {
        let msg = IpcMessage::CreateSessionWithCredentials {
            server_name: "web".to_string(),
            auth_type: "password".to_string(),
            credential: "hunter2".to_string(),
            passphrase: Some("secondary-secret".to_string()),
            cols: Some(80),
            rows: Some(24),
        };
        let debug = format!("{:?}", redact_for_log(&msg));
        assert!(!debug.contains("hunter2"), "password leaked to log output");
        assert!(
            !debug.contains("secondary-secret"),
            "passphrase leaked to log output"
        );
        assert!(debug.contains("[REDACTED]"));
        assert!(debug.contains("web"));

        // Non-credential messages pass through unchanged.
        assert!(matches!(
            redact_for_log(&IpcMessage::ListSessions),
            IpcMessage::ListSessions
        ));
    }

    #[test]
    fn server_mutations_are_confirmed_and_never_log_secret_payloads() {
        let temporary = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::new_at(temporary.path().join("profiles.db")).unwrap());
        let manager = Arc::new(SessionManager::new(db.clone()));
        let contexts = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let send = |message| {
            IpcServer::handle_message(
                message,
                true,
                db.clone(),
                manager.clone(),
                contexts.clone(),
                runtime.handle(),
                None,
                &|_| panic!("unexpected approval"),
            )
        };
        let spec = crate::services::server::AddServerSpec {
            name: "profile".into(),
            host: "host.invalid".into(),
            port: 22,
            username: "u".into(),
            auth_type: "password".into(),
            credential: Some("sentinel-password".into()),
            passphrase: Some("sentinel-passphrase".into()),
            post_login_command: Some("sentinel-command".into()),
            ..Default::default()
        };
        let message = IpcMessage::AddServer { spec: spec.clone() };
        assert!(!format!("{message:?}").contains("sentinel"));
        assert!(!serde_json::to_string(&redact_for_log(&message))
            .unwrap()
            .contains("sentinel"));
        assert!(matches!(send(message), IpcMessage::ServerAdded { .. }));
        assert!(matches!(
            send(IpcMessage::DeleteServer {
                name: "profile".into(),
                confirmed: false
            }),
            IpcMessage::Error { .. }
        ));
        assert!(db.credential_get("profile").unwrap().is_some());
        let response = send(IpcMessage::AddServer {
            spec: crate::services::server::AddServerSpec {
                name: "invalid-key".into(),
                auth_type: "key".into(),
                credential: Some("sentinel-private-key".into()),
                ..spec
            },
        });
        assert!(matches!(response, IpcMessage::Error { .. }));
        assert!(!format!("{response:?}").contains("sentinel"));
        assert!(matches!(
            send(IpcMessage::DeleteServer {
                name: "profile".into(),
                confirmed: true
            }),
            IpcMessage::Ok
        ));
        assert!(db.credential_get("profile").unwrap().is_none());
        assert!(
            !serde_json::to_string(&db.agent_activity_list(None, None, 100).unwrap())
                .unwrap()
                .contains("sentinel")
        );
    }

    #[test]
    fn command_secrets_are_redacted_and_exit_codes_roundtrip() {
        let forwarded = IpcMessage::McpSessionCall { tool: "plugin_execute".into(), arguments: serde_json::json!({"sudoPassword":"sentinel-forwarded-secret", "inputs":{"password":"sentinel-forwarded-secret"}}).into() };
        assert!(!format!("{forwarded:?}").contains("sentinel"));
        assert!(!serde_json::to_string(&redact_for_log(&forwarded))
            .unwrap()
            .contains("sentinel"));
        for message in [
            IpcMessage::ExecCommand {
                session_id: "s".into(),
                command: "secret-command".into(),
                stdin: Some("secret-password".into()),
            },
            IpcMessage::ExecQuickCommand {
                session_id: "s".into(),
                command: "secret-command".into(),
            },
            IpcMessage::SendInput {
                session_id: "s".into(),
                data: b"secret-password".to_vec(),
            },
            IpcMessage::SftpWriteFile {
                session_id: "s".into(),
                path: "/f".into(),
                content: "secret-content".into(),
            },
        ] {
            assert!(!format!("{:?}", redact_for_log(&message)).contains("secret"));
        }
        let message = IpcMessage::CommandResult {
            output: "failure".into(),
            exit_code: 7,
        };
        let decoded: IpcMessage =
            serde_json::from_str(&serde_json::to_string(&message).unwrap()).unwrap();
        assert!(matches!(
            decoded,
            IpcMessage::CommandResult { exit_code: 7, .. }
        ));
    }

    #[test]
    fn test_ipc_client_not_connected() {
        if IpcClient::is_server_running() {
            return;
        }

        // When no server is running, send should fail with connection error
        let result = IpcClient::send(&IpcMessage::ListSessions);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        // The error should mention the IPC service endpoint.
        assert!(
            err.contains("connect") || err.contains("IPC service"),
            "Error should mention connection issue: {}",
            err
        );
    }

    #[test]
    fn test_ipc_server_not_running() {
        let _ = IpcClient::is_server_running();
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_probe_never_claims_or_removes_an_endpoint() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("probe.sock");
        assert_eq!(
            IpcClient::classify_unix_probe(io::ErrorKind::NotFound, &path),
            IpcEndpointStatus::NotRunning
        );
        assert!(!path.exists());
        fs::write(&path, "occupied").unwrap();
        assert_eq!(
            IpcClient::classify_unix_probe(io::ErrorKind::ConnectionRefused, &path),
            IpcEndpointStatus::Occupied
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "occupied");
        fs::remove_file(&path).unwrap();
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert_eq!(
            IpcClient::classify_unix_probe(io::ErrorKind::ConnectionRefused, &path),
            IpcEndpointStatus::NotRunning
        );
        assert!(path.exists()); // Only the service may clean a stale socket.
        assert_eq!(
            IpcClient::classify_unix_probe(io::ErrorKind::PermissionDenied, &path),
            IpcEndpointStatus::Occupied
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn test_non_windows_stale_socket_cleanup_is_limited_to_addr_in_use_files() {
        assert!(is_stale_socket_bind_error(io::ErrorKind::AddrInUse, true));
        assert!(!is_stale_socket_bind_error(
            io::ErrorKind::PermissionDenied,
            true
        ));
        assert!(!is_stale_socket_bind_error(io::ErrorKind::AddrInUse, false));
    }

    #[cfg(windows)]
    #[test]
    fn test_windows_listener_recovery_is_delayed_and_bounded() {
        let mut consecutive = 0;
        let err = io::Error::from_raw_os_error(232);
        for expected_ms in [10, 25, 50, 100, 200, 400] {
            assert_eq!(
                windows_accept_retry_delay(&err, &mut consecutive),
                Some(Duration::from_millis(expected_ms))
            );
        }
        assert_eq!(windows_accept_retry_delay(&err, &mut consecutive), None);
        assert_eq!(windows_accept_retry_delay(&err, &mut consecutive), None);
    }

    #[cfg(windows)]
    #[test]
    fn test_windows_listener_keeps_accepted_streams_when_resetting_pending_pipe() {
        use std::sync::mpsc;

        // Blocking pipe I/O is confined to a test worker; timeout even if an
        // assertion or a stuck read prevents the fixture from completing.
        let (finished_tx, finished_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            exercise_windows_listener_pending_reset();
            finished_tx.send(()).unwrap();
        });
        finished_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("Windows pipe reset fixture did not finish");
        worker.join().unwrap();
    }

    #[cfg(windows)]
    fn exercise_windows_listener_pending_reset() {
        use std::io::Read;
        use std::sync::mpsc;

        let name = format!("vibeshell-win-listener-test-{}", uuid::Uuid::new_v4());
        let path = format!(r"\\.\pipe\{name}");
        let listener = windows_listener_options(path)
            .unwrap()
            .create_duplex::<Bytes>()
            .unwrap();
        let (reset_tx, reset_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let accept = || accept_windows_pipe(&listener).unwrap();
            let mut first = accept();
            let mut second = accept();
            // Reset only the pending instance while the other streams stay open.
            reset_pending_windows_pipe(&listener).unwrap();
            reset_tx.send(()).unwrap();
            let mut third = accept();
            for stream in [&mut first, &mut second, &mut third] {
                let mut request = [0];
                stream.read_exact(&mut request).unwrap();
                stream.write_all(&request).unwrap();
                stream.flush().unwrap();
            }
            done_tx.send(()).unwrap();
        });
        let connect = || {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
                let name = name.as_str().to_ns_name::<GenericNamespaced>().unwrap();
                match interprocess::local_socket::Stream::connect(name) {
                    Ok(stream) => break stream,
                    Err(e)
                        if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => panic!("connect to test pipe: {e}"),
                }
            }
        };
        let mut first = connect();
        let mut second = connect();
        reset_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut third = connect();
        for (stream, byte) in [(&mut first, 42), (&mut second, 43), (&mut third, 44)] {
            stream.write_all(&[byte]).unwrap();
            let mut reply = [0];
            stream.read_exact(&mut reply).unwrap();
            assert_eq!(reply, [byte]);
        }
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn test_windows_listener_error_232_is_recoverable() {
        let err = io::Error::from_raw_os_error(232);
        assert!(is_recoverable_listener_error(&err));
    }

    #[cfg(windows)]
    #[test]
    fn test_windows_permission_denied_listener_error_is_not_recoverable() {
        let err = io::Error::from_raw_os_error(5);
        assert!(!is_recoverable_listener_error(&err));
    }
}

#[cfg(test)]
#[path = "approval_test.rs"]
mod approval_test;

#[cfg(test)]
#[path = "shared_session_test.rs"]
mod shared_session_test;
