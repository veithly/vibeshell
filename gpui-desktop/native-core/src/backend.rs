//! Native window adapter. Only typed commands cross the GPUI/Tokio boundary.
//! SSH authentication, keyboard auditing and transport cleanup stay with the
//! existing SessionManager. No server socket or auto-approval is enabled here.

use crate::local_shell::{LocalShellManager, LocalShellSession, LocalShellState};
use crate::session::{manager::PostLogin, Session, SessionState};
use crate::ssh::{client::HostKeyError, FingerprintStore, HostKeyRejection, PtyConfig};
use crate::{
    network, platform, services, storage::Server, AddServerSpec, Database, SessionManager,
};
use anyhow::{anyhow, ensure};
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub host: String,
    pub username: String,
    pub port: u16,
}

impl From<Server> for Profile {
    fn from(value: Server) -> Self {
        Self {
            id: value.id,
            name: value.name,
            host: value.host,
            username: value.username,
            port: value.port,
        }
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
fn canonical_with_missing_tail(path: &Path) -> std::io::Result<PathBuf> {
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

fn contains_path(ancestor: &Path, path: &Path) -> bool {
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
    Ok(resolved)
}

#[derive(Clone)]
pub struct Backend {
    db: Arc<Database>,
    pub(crate) sessions: Arc<SessionManager>,
    pub(crate) local: Arc<LocalShellManager>,
    trust: Arc<FingerprintStore>,
    pub(crate) tunnel_actions: Arc<tokio::sync::Mutex<()>>,
}

impl Backend {
    pub fn open() -> Result<Self, String> {
        Self::open_at(&Self::data_dir()?)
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
        let old = platform::default_app_data_dir().map_err(|e| e.to_string())?;
        let historic = directories::ProjectDirs::from("com", "vibeshell", "VibeShell")
            .ok_or("Could not determine the historic VibeShell profile directory")?;
        validate_preview_dir(&root, &[old, historic.data_dir().into()]).map_err(|e| e.to_string())
    }

    /// Never migrate the legacy app backing store or use its device keys.
    pub fn open_at(root: &Path) -> Result<Self, String> {
        Self::isolated(root).map_err(|e| format!("{e:#}"))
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
        self.db
            .server_list(None, None)
            .map(|profiles| profiles.into_iter().map(Profile::from).collect())
            .map_err(|e| e.to_string())
    }

    pub fn add_profile(&self, spec: AddServerSpec) -> Result<Profile, String> {
        services::server::add_server_spec(&self.db, spec).map(Profile::from)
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
        let launch = match target {
            Target::Local => Launch::Local(self.local.clone()),
            Target::Saved(id) => Launch::Saved(self.clone(), id, post_login),
        };
        Terminal::start(launch, cols, rows)
    }

    async fn connect(
        &self,
        profile_id: &str,
        pty: PtyConfig,
        post_login: PostLogin,
        ui: &Ui,
    ) -> anyhow::Result<Arc<Session>> {
        let profile = self
            .db
            .server_get(profile_id)?
            .ok_or_else(|| anyhow!("Profile not found"))?;
        // A jump host and the target can each present a first-contact key.
        // Each approval authorizes exactly one identity; a changed key is a
        // hard error. Never probe a jump target by dialing it directly.
        let attempts = if profile.jump_host_id.is_some() { 2 } else { 1 };
        for attempt in 0..=attempts {
            let fresh = self
                .db
                .server_get(profile_id)?
                .ok_or_else(|| anyhow!("Profile removed"))?;
            ensure!(
                fresh.name == profile.name
                    && fresh.host == profile.host
                    && fresh.port == profile.port
                    && fresh.username == profile.username
                    && fresh.jump_host_id == profile.jump_host_id
                    && fresh.updated_at == profile.updated_at,
                "Profile changed while connecting. Please reconnect."
            );
            match self
                .sessions
                .create_saved_with_policy(&profile.name, Some(pty.clone()), post_login)
                .await
            {
                Ok(session) => return Ok(session),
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
                        attempt < attempts,
                        "Host key could not be verified after approval"
                    );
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
                    self.trust
                        .trust_first_use(host, *port, fingerprint, algorithm)?;
                    // Retry through the normal verifier using the persisted key.
                }
            }
        }
        Err(anyhow!("Host key was not verified"))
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
    input: queue::Sender<Input>,
    trust: Decision,
    cancel: Mutex<Option<oneshot::Sender<()>>>,
}

enum Launch {
    Local(Arc<LocalShellManager>),
    Saved(Backend, String, PostLogin),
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
            events,
            input,
            trust,
            cancel: Mutex::new(Some(cancel)),
        })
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
            Self::Saved(backend, id, post_login) => {
                let pty = PtyConfig {
                    cols: cols.into(),
                    rows: rows.into(),
                    ..PtyConfig::default()
                };
                let session = network::with_database(
                    backend.db.clone(),
                    backend.connect(&id, pty, post_login, ui),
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
}
