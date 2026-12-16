//! Native window adapter. Only typed commands cross the GPUI/Tokio boundary.
//! SSH authentication, keyboard auditing and transport cleanup stay with the
//! existing SessionManager. No server socket or auto-approval is enabled here.

use crate::local_shell::{LocalShellManager, LocalShellSession, LocalShellState};
use crate::session::manager::SshCredential;
use crate::session::{manager::PostLogin, Session, SessionState};
use crate::ssh::{client::HostKeyError, FingerprintStore, HostKeyRejection, PtyConfig};
use crate::{
    network, platform, services, storage::Server, AddServerSpec, Database, SessionManager,
};
use anyhow::{anyhow, ensure};
use rusqlite::TransactionBehavior::{Deferred, Immediate};
use sha2::{Digest, Sha256};
use std::{
    path::{Component, Path, PathBuf},
    sync::{mpsc, Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::sync::{broadcast, mpsc as queue, oneshot};

pub(crate) fn runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    // A worker may outlive a window while it closes its PTY. Never drop a
    // runtime from inside its own worker or create a thread pool per tab.
    static RUNTIME: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("vibeshell-io")
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

#[derive(Clone, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub host: String,
    pub username: String,
    pub port: u16,
    /// Opaque marker for the whole reviewed route, including both revisions.
    /// Do not retain post-login commands or credentials in a launcher card.
    pub revision: [u8; 32],
}

impl std::fmt::Debug for Profile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Profile")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Profile {
    fn from_route(server: &Server, jump: Option<&Server>) -> anyhow::Result<Self> {
        Ok(Self {
            id: server.id.clone(),
            name: server.name.clone(),
            host: server.host.clone(),
            username: server.username.clone(),
            port: server.port,
            revision: Sha256::digest(serde_json::to_vec(&(server, jump))?).into(),
        })
    }

    fn check(&self, server: &Server, jump: Option<&Server>) -> anyhow::Result<()> {
        ensure!(
            *self == Self::from_route(server, jump)?,
            "Profile or jump host changed. Review it in the SSH launcher before connecting."
        );
        services::server::validate_transport(server).map_err(anyhow::Error::msg)?;
        if let Some(jump) = jump {
            ensure!(
                jump.id != server.id && jump.jump_host_id.is_none() && !jump.is_teleport(),
                "Choose a direct SSH jump host."
            );
            services::server::validate_transport(jump).map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Local,
    /// A profile ID (not a name, host, CLI command or user-supplied URL).
    Saved(String),
}

#[derive(Debug)]
pub enum BackendEvent {
    Connected {
        id: String,
    },
    Output(Vec<u8>),
    /// The PTY is still live. Notify the user outside its byte stream.
    OutputLagged(u64),
    HostKey {
        host: String,
        port: u16,
        algorithm: String,
        fingerprint: String,
    },
    Error(String),
    Closed,
}

// Resolve aliases through existing directories without touching their files
// or creating a missing tail. Keep relative/parent traversal out of overrides.
pub(crate) fn canonical_with_missing_tail(path: &Path) -> std::io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(canonical) => Ok(canonical),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Treat a dangling alias as an error rather than guessing its path.
            if path.symlink_metadata().is_ok() {
                return Err(error);
            }
            match path.parent().zip(path.file_name()) {
                Some((parent, name)) => Ok(canonical_with_missing_tail(parent)?.join(name)),
                None => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn contains_path(ancestor: &Path, path: &Path) -> bool {
    let mut rest = path.components();
    ancestor.components().all(|left| {
        rest.next().is_some_and(|right| {
            #[cfg(any(windows, target_os = "macos"))]
            {
                // Do not depend on default volume case-sensitivity; the
                // protected app directory names themselves are ASCII.
                left.as_os_str().eq_ignore_ascii_case(right.as_os_str())
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                left == right
            }
        })
    })
}

// Reject existing shared/aliased storage before SQLite schema initialization
// or checkout of the local key and trust stores. Validating just the parent
// would allow a separate-looking folder to point individual files at Tauri.
fn check_preview_entry(root: &Path, name: &str, directory: bool) -> anyhow::Result<()> {
    let path = root.join(name);
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        (directory && meta.is_dir()) || (!directory && meta.is_file()),
        "Preview storage must not use aliases or special entries: {name}"
    );
    #[cfg(unix)]
    if !directory {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.nlink() == 1,
            "Preview storage has a second file link: {name}"
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Preview storage must not use reparse points: {name}"
        );
        if !directory {
            ensure!(
                windows_single_link(&path)?,
                "Preview storage has a second file link: {name}"
            );
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn windows_single_link(path: &Path) -> anyhow::Result<bool> {
    use std::{
        mem::MaybeUninit,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the owned File keeps the handle valid during the call. A
    // nonzero result means Windows initialized the complete output buffer.
    let info = unsafe {
        if GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        info.assume_init()
    };
    Ok(info.nNumberOfLinks == 1 && info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

fn validate_preview_entries(root: &Path) -> anyhow::Result<()> {
    for name in [
        "vibeshell.db",
        "vibeshell.db-wal",
        "vibeshell.db-shm",
        "vibeshell.db-journal",
        "ssh_fingerprints.json",
        "ssh_fingerprints.json.lock",
        "ssh_credentials.key",
        "ssh_credentials.salt",
        "ssh_credentials.lock",
        "gpui_dbconn.key",
        "gpui_dbconn.salt",
        "gpui_dbconn.lock",
        "gpui-terminal-v1.json",
        "gpui-terminal-v1.json.lock",
        "gpui-workspace-v1.json",
    ] {
        check_preview_entry(root, name, false)?;
    }
    for name in ["recordings", "file-drafts-v1"] {
        check_preview_entry(root, name, true)?;
    }
    let drafts = root.join("file-drafts-v1");
    for name in ["file_drafts.key", "file_drafts.salt", "file_drafts.lock"] {
        check_preview_entry(&drafts, name, false)?;
    }
    Ok(())
}

fn checked_data_dir(root: &Path) -> Result<PathBuf, String> {
    let old = platform::default_app_data_dir().map_err(|e| e.to_string())?;
    let historic = directories::ProjectDirs::from("com", "vibeshell", "VibeShell")
        .ok_or("Could not determine the historic VibeShell profile directory")?;
    validate_preview_dir(root, &[old, historic.data_dir().into()]).map_err(|e| e.to_string())
}

fn validate_preview_dir(path: &Path, protected: &[PathBuf]) -> anyhow::Result<PathBuf> {
    ensure!(path.is_absolute(), "GPUI data directory must be absolute");
    ensure!(
        !path.components().any(|c| matches!(c, Component::ParentDir)),
        "GPUI data directory must not contain parent traversal"
    );
    let resolved = canonical_with_missing_tail(path)?;
    for previous in protected {
        let old = canonical_with_missing_tail(previous)?;
        ensure!(
            !contains_path(&old, &resolved) && !contains_path(&resolved, &old),
            "GPUI must use a separate data directory, not the Tauri profile"
        );
    }
    validate_preview_entries(&resolved)?;
    Ok(resolved)
}

#[derive(Clone)]
pub struct Backend {
    pub(crate) profile_root: PathBuf,
    db: Arc<Database>,
    pub(crate) sessions: Arc<SessionManager>,
    pub(crate) local: Arc<LocalShellManager>,
    trust: Arc<FingerprintStore>,
    pub(crate) tunnel_actions: Arc<tokio::sync::Mutex<()>>,
}

impl Backend {
    pub fn open() -> Result<Self, String> {
        Self::isolated(&Self::data_dir()?).map_err(|e| format!("{e:#}"))
    }

    /// Preview credentials, preferences and layout must resolve to the same
    /// separate namespace. Importing a read-only copy is a distinct operation.
    pub fn data_dir() -> Result<PathBuf, String> {
        let root = match std::env::var_os("VIBESHELL_GPUI_DATA_DIR") {
            Some(path) => PathBuf::from(path),
            None => directories::BaseDirs::new()
                .ok_or("Could not find application data directory")?
                .data_dir()
                .join("com.vibeshell.gpui"),
        };
        checked_data_dir(&root)
    }

    /// Never migrate the legacy app backing store or use its device keys.
    pub fn open_at(root: &Path) -> Result<Self, String> {
        Self::isolated(&checked_data_dir(root)?).map_err(|e| format!("{e:#}"))
    }

    fn isolated(root: &Path) -> anyhow::Result<Self> {
        ensure!(root.is_absolute(), "GPUI data directory must be absolute");
        let db = Arc::new(Database::new_isolated_at(platform::database_path(root))?);
        let trust = Arc::new(FingerprintStore::new_at(platform::fingerprint_path(root))?);
        let sessions = Arc::new(SessionManager::new(db.clone()));
        let local = Arc::new(LocalShellManager::new());
        sessions.set_fingerprint_store(trust.clone());
        sessions.set_tunnel_manager(Arc::new(crate::tunnel::TunnelManager::new()));
        sessions.set_session_logger(Arc::new(crate::logging::SessionLogger::new_at(
            db.clone(),
            root.join("recordings"),
        )));
        let _ = sessions.local_shell_manager.set(local.clone());
        Ok(Self {
            profile_root: root.to_owned(),
            db,
            sessions,
            local,
            trust,
            tunnel_actions: Arc::default(),
        })
    }

    pub fn database(&self) -> &Database {
        &self.db
    }

    /// Read the same isolated trust store used by the SSH handshake.
    pub fn trusted_hosts(&self) -> Result<Vec<crate::ssh::StoredFingerprint>, String> {
        self.trust.reload().map_err(|e| e.to_string())?;
        Ok(self.trust.list())
    }

    /// Never remove by host and port: another window may have reviewed a
    /// replacement while the confirmation UI was open.
    pub fn forget_trusted_host(&self, id: &str) -> Result<bool, String> {
        self.trust.delete_by_id(id).map_err(|e| e.to_string())
    }

    pub fn profiles(&self) -> Result<Vec<Profile>, String> {
        let servers = self.db.server_list(None, None).map_err(|e| e.to_string())?;
        let by_id: std::collections::HashMap<_, _> =
            servers.iter().map(|s| (s.id.as_str(), s)).collect();
        servers
            .iter()
            .map(|s| {
                let jump = s
                    .jump_host_id
                    .as_deref()
                    .and_then(|id| by_id.get(id).copied());
                Profile::from_route(s, jump).map_err(|e| e.to_string())
            })
            .collect()
    }

    pub fn add_profile(&self, spec: AddServerSpec) -> Result<Profile, String> {
        let added = services::server::add_server_spec(&self.db, spec)?;
        let jump = added
            .jump_host_id
            .as_deref()
            .map(|id| self.db.server_get(id))
            .transpose()
            .map_err(|e| e.to_string())?
            .flatten();
        Profile::from_route(&added, jump.as_ref()).map_err(|e| e.to_string())
    }

    pub fn launch(&self, target: Target, cols: u16, rows: u16) -> Result<Terminal, String> {
        self.launch_with_policy(target, cols, rows, PostLogin::RunConfigured)
    }

    pub fn launch_with_policy(
        &self,
        target: Target,
        cols: u16,
        rows: u16,
        post_login: PostLogin,
    ) -> Result<Terminal, String> {
        self.launch_reviewed(target, None, cols, rows, post_login)
    }

    pub fn launch_reviewed(
        &self,
        target: Target,
        reviewed: Option<&Profile>,
        cols: u16,
        rows: u16,
        post_login: PostLogin,
    ) -> Result<Terminal, String> {
        let launch = match target {
            Target::Local => Launch::Local(self.local.clone()),
            Target::Saved(id) => {
                // Resolve before spawning. A reconnect may only use the same
                // route that was frozen for the old terminal, never a new one.
                let profile = self
                    .db
                    .with_server_route(&id, Deferred, |server, jump, _| {
                        let profile = match reviewed {
                            Some(profile) => profile.clone(),
                            None => Profile::from_route(&server, jump.as_ref())?,
                        };
                        profile.check(&server, jump.as_ref())?;
                        Ok(profile)
                    })
                    .map_err(|e| e.to_string())?;
                Launch::Saved(self.clone(), profile, post_login)
            }
        };
        Terminal::start(launch, cols, rows)
    }

    pub(crate) fn check_document_profile(&self, profile: &Profile) -> anyhow::Result<()> {
        self.db
            .with_server_route(&profile.id, Deferred, |server, jump, _| {
                profile.check(&server, jump.as_ref())
            })
    }

    async fn connect(
        &self,
        profile: &Profile,
        pty: PtyConfig,
        post_login: PostLogin,
        ui: &Ui,
    ) -> anyhow::Result<Arc<Session>> {
        let mut remaining = None;
        loop {
            // Never mix a secret from one profile with a renamed/reused
            // endpoint. The read transaction ends before file or network I/O.
            let (server, credential, jump) =
                self.db.with_server_route(&profile.id, Deferred, |server, jump, conn| {
                    profile.check(&server, jump.as_ref())?;
                    let load = |s: &Server| {
                        self.db.credential_get_on(conn, &s.name)?
                            .ok_or_else(|| anyhow!("No saved credentials for '{}'. Save credentials before connecting.", s.name))
                    };
                    let credential = (!server.is_teleport()).then(|| load(&server)).transpose()?;
                    let jump = jump.map(|s| load(&s).map(|c| (s, c))).transpose()?;
                    Ok((server, credential, jump))
                })?;
            let attempts = remaining.get_or_insert(if jump.is_some() { 2 } else { 1 });
            let credential = match credential {
                Some(stored) => SshCredential::from_stored(stored)?,
                None => SshCredential::Password(String::new()), // tsh owns Teleport auth
            };
            match self
                .sessions
                .connect_resolved(server, credential, jump, Some(pty.clone()), post_login)
                .await
            {
                Ok(session) => {
                    session
                        .document_route_revision
                        .set(profile.revision)
                        .map_err(|_| anyhow!("SSH route revision already bound"))?;
                    return Ok(session);
                }
                Err(error) => {
                    let Some(HostKeyError {
                        host,
                        port,
                        rejection:
                            HostKeyRejection::Unknown {
                                fingerprint,
                                algorithm,
                            },
                    }) = error.downcast_ref::<HostKeyError>()
                    else {
                        return Err(error);
                    };
                    ensure!(
                        *attempts > 0,
                        "Host key could not be verified after approval"
                    );
                    *attempts -= 1;
                    let (tx, rx) = oneshot::channel();
                    *ui.trust
                        .lock()
                        .map_err(|_| anyhow!("Approval unavailable"))? = Some(tx);
                    ui.emit(BackendEvent::HostKey {
                        host: host.clone(),
                        port: *port,
                        algorithm: algorithm.clone(),
                        fingerprint: fingerprint.clone(),
                    })
                    .await?;
                    ensure!(rx.await.unwrap_or(false), "Host key was not approved");
                    self.db
                        .with_server_route(&profile.id, Immediate, |server, jump, _| {
                            profile.check(&server, jump.as_ref())?;
                            let requested = |s: &Server| s.host == *host && s.port == *port;
                            ensure!(
                                requested(&server) || jump.as_ref().is_some_and(requested),
                                "Host key no longer belongs to this route."
                            );
                            self.trust
                                .trust_first_use(host, *port, fingerprint, algorithm)
                        })?;
                    // Retry through the normal verifier using the persisted key.
                }
            }
        }
    }
}

type Decision = Arc<Mutex<Option<oneshot::Sender<bool>>>>;
enum Input {
    Bytes(Vec<u8>),
    Resize(u16, u16),
}
struct Ui {
    events: mpsc::SyncSender<BackendEvent>,
    trust: Decision,
    input: queue::Receiver<Input>,
}

impl Ui {
    async fn emit(&self, mut event: BackendEvent) -> anyhow::Result<()> {
        // Bound memory even if a window is hidden or a remote process floods it.
        loop {
            match self.events.try_send(event) {
                Ok(()) => return Ok(()),
                Err(mpsc::TrySendError::Disconnected(_)) => return Err(anyhow!("Terminal closed")),
                Err(mpsc::TrySendError::Full(pending)) => {
                    event = pending;
                    tokio::time::sleep(Duration::from_millis(8)).await;
                }
            }
        }
    }
}

pub struct Terminal {
    pub events: mpsc::Receiver<BackendEvent>,
    profile: Option<Profile>,
    input: queue::Sender<Input>,
    trust: Decision,
    cancel: Mutex<Option<oneshot::Sender<()>>>,
}

enum Launch {
    Local(Arc<LocalShellManager>),
    Saved(Backend, Profile, PostLogin),
}
enum Live {
    Local(Arc<LocalShellManager>, Arc<LocalShellSession>),
    Remote(Arc<SessionManager>, Arc<Session>),
}

impl Terminal {
    /// Allow local work even when the SSH database or trust store cannot open.
    pub fn local(cols: u16, rows: u16) -> Result<Self, String> {
        Self::start(
            Launch::Local(Arc::new(LocalShellManager::new())),
            cols,
            rows,
        )
    }

    fn start(launch: Launch, cols: u16, rows: u16) -> Result<Self, String> {
        check_size(cols, rows)?;
        let profile = match &launch {
            Launch::Saved(_, p, _) => Some(p.clone()),
            Launch::Local(_) => None,
        };
        let (tx, events) = mpsc::sync_channel(512);
        let (input, rx) = queue::channel(256);
        let (cancel, mut closed) = oneshot::channel();
        let trust = Decision::default();
        let mut ui = Ui {
            events: tx,
            trust: trust.clone(),
            input: rx,
        };
        runtime()?.spawn(async move {
            let result = async {
                let session = tokio::select! {
                    biased;
                    _ = &mut closed => return Ok(()),
                    result = launch.open(&ui, cols, rows) => result?,
                };
                let outcome = tokio::select! {
                    _ = &mut closed => Ok(()),
                    result = session.run(&mut ui) => result,
                };
                session.close().await?;
                outcome
            }
            .await;
            if let Ok(mut slot) = ui.trust.lock() {
                slot.take();
            }
            if let Err(e) = result {
                let _ = ui.emit(BackendEvent::Error(format!("{e:#}"))).await;
            }
            let _ = ui.emit(BackendEvent::Closed).await;
        });
        Ok(Self {
            profile,
            events,
            input,
            trust,
            cancel: Mutex::new(Some(cancel)),
        })
    }

    pub fn reviewed_profile(&self) -> Option<&Profile> {
        self.profile.as_ref()
    }

    pub fn send(&self, data: impl Into<Vec<u8>>) -> Result<(), String> {
        self.input
            .try_send(Input::Bytes(data.into()))
            .map_err(|e| e.to_string())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        check_size(cols, rows)?;
        self.input
            .try_send(Input::Resize(cols, rows))
            .map_err(|e| e.to_string())
    }

    /// A reply without a currently outstanding challenge cannot pre-authorize
    /// a future connection, nor can a single reply be consumed twice.
    pub fn trust(&self, accept: bool) -> Result<(), String> {
        self.trust
            .lock()
            .map_err(|_| "Approval unavailable")?
            .take()
            .ok_or("No host key awaiting approval")?
            .send(accept)
            .map_err(|_| "Host key request expired".to_owned())
    }

    pub fn close(&self) -> Result<(), String> {
        if let Some(cancel) = self
            .cancel
            .lock()
            .map_err(|_| "Terminal unavailable")?
            .take()
        {
            let _ = cancel.send(());
        }
        Ok(())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn check_size(cols: u16, rows: u16) -> Result<(), String> {
    if cols == 0 || rows == 0 {
        return Err("Terminal dimensions must be positive".into());
    }
    Ok(())
}

impl Launch {
    async fn open(self, ui: &Ui, cols: u16, rows: u16) -> anyhow::Result<Live> {
        match self {
            Self::Local(manager) => {
                let session = manager.create_default_session(cols, rows).await?;
                session.attach();
                Ok(Live::Local(manager, session))
            }
            Self::Saved(backend, profile, post_login) => {
                let pty = PtyConfig {
                    cols: cols.into(),
                    rows: rows.into(),
                    ..PtyConfig::default()
                };
                let session = network::with_database(
                    backend.db.clone(),
                    backend.connect(&profile, pty, post_login, ui),
                )
                .await?;
                session.attach().await;
                Ok(Live::Remote(backend.sessions, session))
            }
        }
    }
}

impl Live {
    async fn close(&self) -> anyhow::Result<()> {
        match self {
            Self::Local(manager, session) => {
                session.detach();
                manager.kill_session(&session.id).await
            }
            Self::Remote(manager, session) => {
                session.detach().await;
                manager.kill(&session.id).await
            }
        }
    }

    async fn run(&self, ui: &mut Ui) -> anyhow::Result<()> {
        let (id, (replay, mut output)) = match self {
            Self::Local(_, s) => (s.id.clone(), s.subscribe_with_replay()),
            Self::Remote(_, s) => (s.id.clone(), s.subscribe_with_replay().await),
        };
        ui.emit(BackendEvent::Connected { id }).await?;
        for data in replay {
            ui.emit(BackendEvent::Output(data)).await?;
        }
        let mut heartbeat = tokio::time::interval(Duration::from_millis(250));
        let mut skipped = 0u64;
        loop {
            tokio::select! {
                bytes = output.recv() => match bytes {
                    Ok(data) => {
                        // Coalesce consecutive lag notifications; a full UI queue
                        // must not turn output loss into a session teardown.
                        if skipped > 0 {
                            ui.emit(BackendEvent::OutputLagged(skipped)).await?;
                            skipped = 0;
                        }
                        ui.emit(BackendEvent::Output(data)).await?;
                    }
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        skipped = skipped.saturating_add(n);
                    }
                },
                input = ui.input.recv() => match (self,input) {
                    (_,None) => return Ok(()),
                    (Self::Local(_,s),Some(Input::Bytes(data))) => s.write_input(&data)?,
                    (Self::Local(_,s),Some(Input::Resize(cols,rows))) => s.resize(cols,rows)?,
                    (Self::Remote(m,s),Some(Input::Bytes(data))) => m.send_keyboard_input(&s.id,&data).await?,
                    (Self::Remote(_,s),Some(Input::Resize(cols,rows))) => s.resize_pty(cols.into(),rows.into()).await?,
                },
                _ = heartbeat.tick() => {
                    let stopped = match self {
                        Self::Local(_,s) => matches!(s.get_state().await,LocalShellState::Stopped | LocalShellState::Error),
                        Self::Remote(_,s) => matches!(s.get_state().await, SessionState::Disconnected | SessionState::Error),
                    };
                    if stopped && output.is_empty() { return Ok(()); }
                }
            }
        }
    }
}

#[cfg(test)]
mod preview_path_tests {
    use super::*;

    #[test]
    fn candidate_must_not_modify_tauri_profile_or_its_parent() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().canonicalize().unwrap();
        let legacy = data.join("com.vibeshell.desktop");
        let sentinel = legacy.join("vibeshell.db");
        std::fs::create_dir(&legacy).unwrap();
        std::fs::write(&sentinel, b"synthetic old database").unwrap();
        let protect = std::slice::from_ref(&legacy);
        for rejected in [
            legacy.clone(),
            legacy.join("nested-preview"),
            data.clone(),
            data.join("gpui/../com.vibeshell.desktop"),
        ] {
            assert!(validate_preview_dir(&rejected, protect).is_err());
        }
        let separate = data.join("com.vibeshell.gpui");
        assert_eq!(validate_preview_dir(&separate, protect).unwrap(), separate);
        assert!(!separate.exists());
        assert_eq!(std::fs::read(sentinel).unwrap(), b"synthetic old database");
    }

    // Unlike symlinks, hard links on a local NTFS volume need no symlink
    // privilege. Check the real preflight, even for files not opened at boot.
    #[cfg(any(unix, windows))]
    #[test]
    fn protected_preview_files_refuse_hard_links_before_database_creation() {
        let fixture = tempfile::tempdir().unwrap();
        let origin = fixture.path().join("legacy-key-or-settings-sentinel");
        let preview = fixture.path().join("preview");
        let sentinel = b"non-secret synthetic legacy bytes";
        std::fs::write(&origin, sentinel).unwrap();
        std::fs::create_dir_all(preview.join("file-drafts-v1")).unwrap();
        for filename in [
            "ssh_credentials.key",
            "ssh_credentials.salt",
            "ssh_fingerprints.json",
            "gpui_dbconn.key",
            "gpui-terminal-v1.json",
            "gpui-terminal-v1.json.lock",
            "file-drafts-v1/file_drafts.key",
        ] {
            let alias = preview.join(filename);
            std::fs::hard_link(&origin, &alias).unwrap();
            assert!(Backend::open_at(&preview).is_err(), "{filename}");
            assert!(!preview.join("vibeshell.db").exists(), "{filename}");
            assert!(std::fs::read(&origin).unwrap() == sentinel);
            assert!(std::fs::read(&alias).unwrap() == sentinel);
            std::fs::remove_file(alias).unwrap();
        }
        drop(Backend::open_at(&preview).unwrap());
        assert!(preview.join("vibeshell.db").is_file());
        assert!(std::fs::read(&origin).unwrap() == sentinel);
    }

    #[cfg(unix)]
    #[test]
    fn data_directory_alias_into_tauri_profile_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let legacy = temp.path().join("tauri");
        let alias = temp.path().join("misleading-gpui");
        std::fs::create_dir(&legacy).unwrap();
        std::os::unix::fs::symlink(&legacy, &alias).unwrap();
        assert!(validate_preview_dir(&alias.join("missing"), &[legacy]).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn preview_file_aliases_are_refused_before_legacy_schema_or_keys_are_touched() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("legacy");
        std::fs::create_dir(&legacy).unwrap();
        let original = legacy.join("vibeshell.db");
        // Real SQLite fixture with no VibeShell tables. If the preview
        // accidentally runs init_schema here, the original bytes change.
        let db = rusqlite::Connection::open(&original).unwrap();
        db.execute_batch("CREATE TABLE sentinel(value); INSERT INTO sentinel VALUES ('original');")
            .unwrap();
        drop(db);
        let bytes = std::fs::read(&original).unwrap();
        let root = dir.path().join("isolated");
        std::fs::create_dir(&root).unwrap();
        let victim = root.join("vibeshell.db");
        std::os::unix::fs::symlink(&original, &victim).unwrap();
        assert!(Backend::open_at(&root).is_err());
        assert_eq!(std::fs::read(&original).unwrap(), bytes);
        std::fs::remove_file(&victim).unwrap();
        std::fs::hard_link(&original, &victim).unwrap();
        assert!(Backend::open_at(&root).is_err());
        std::fs::remove_file(&victim).unwrap();
        for name in [
            "ssh_credentials.key",
            "ssh_credentials.salt",
            "ssh_fingerprints.json",
            "vibeshell.db-wal",
            "gpui_dbconn.key",
            "gpui-terminal-v1.json",
        ] {
            let link = root.join(name);
            std::os::unix::fs::symlink(&original, &link).unwrap();
            assert!(Backend::open_at(&root).is_err(), "{name}");
            std::fs::remove_file(link).unwrap();
        }
        let recordings = root.join("recordings");
        std::os::unix::fs::symlink(&legacy, &recordings).unwrap();
        assert!(Backend::open_at(&root).is_err());
        std::fs::remove_file(&recordings).unwrap();
        let drafts = root.join("file-drafts-v1");
        std::fs::create_dir(&drafts).unwrap();
        let alias = drafts.join("file_drafts.key");
        std::fs::hard_link(&original, &alias).unwrap();
        assert!(Backend::open_at(&root).is_err());
        std::fs::remove_file(alias).unwrap();
        assert!(!victim.exists());
        assert_eq!(std::fs::read(&original).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(&legacy).unwrap().count(), 1);
        drop(Backend::open_at(&root).unwrap());
        assert!(victim.is_file());
        assert_eq!(std::fs::read(&original).unwrap(), bytes);
    }
}
