//! Native window adapter. Only typed commands cross the GPUI/Tokio boundary.
//! SSH authentication, keyboard auditing and transport cleanup stay with the
//! existing SessionManager. No server socket or auto-approval is enabled here.

use crate::local_shell::{LocalShellManager, LocalShellSession, LocalShellState};
use crate::session::manager::SshCredential;
use crate::session::{manager::PostLogin, Session, SessionState};
use crate::ssh::{
    client::{HostKeyError, TransportTiming},
    FingerprintStore, HostKeyRejection, PtyConfig,
};
use crate::{
    cloud_sync::{
        CloudSyncFileReport, CloudSyncManager, CloudSyncPairingInfo, CloudSyncReport,
        CloudSyncStatus, VaultAuthorization, VaultCommand, VaultReceipt,
    },
    network, platform, services,
    storage::{CommandHistoryEntry, Server},
    AddServerSpec, Database, SessionManager,
};
use anyhow::{anyhow, ensure};
use rusqlite::TransactionBehavior::{Deferred, Immediate};
use std::{
    collections::HashSet,
    path::{Component, Path, PathBuf},
    sync::{mpsc, Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::sync::{broadcast, mpsc as queue, oneshot, watch};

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
    pub teleport: bool,
    /// Opaque marker for the whole reviewed route, including both revisions.
    /// Do not retain post-login commands or credentials in a launcher card.
    pub revision: [u8; 32],
}

/// Launcher-only search metadata. Never carry tag text into reviewed sessions.
#[derive(Default)]
pub struct LauncherTags {
    tags: std::collections::HashMap<String, Vec<String>>,
    groups: std::collections::HashMap<String, String>,
}

impl LauncherTags {
    pub fn group(&self, profile_id: &str) -> Option<&str> {
        self.groups.get(profile_id).map(String::as_str)
    }

    pub fn matches(&self, profile_id: &str, lowercase_query: &str) -> bool {
        self.tags
            .get(profile_id)
            .is_some_and(|tags| tags.iter().any(|tag| tag.contains(lowercase_query)))
    }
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
            teleport: server.is_teleport(),
            revision: Session::route_revision(server, jump)?,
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

/// Only direct SSH logins use this form. It contains no stored secrets.
pub struct LoginDetails {
    pub has_saved: bool,
    pub uses_key: bool,
    pub jump: Option<String>,
}

/// The credential, if any, belongs to a single handshake (including TOFU),
/// never to the terminal handle, profile, autosave or a subsequent reconnect.
pub enum Login {
    ReuseOrStart,
    New,
    Once(SshCredential),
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
pub(crate) fn check_preview_entry(root: &Path, name: &str, directory: bool) -> anyhow::Result<()> {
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
pub(crate) use crate::sftp::windows_single_link;

fn validate_preview_entries(root: &Path) -> anyhow::Result<()> {
    for name in [
        "active-profile",
        "pending-profile",
        "profile-selection.lock",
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
        "gpui_workspace.key",
        "gpui_workspace.salt",
        "gpui_workspace.lock",
        "cli-sessions.json",
        "cli-sessions.json.lock",
        "cli-sessions.json.tmp",
    ] {
        check_preview_entry(root, name, false)?;
    }
    for name in [
        "profiles",
        "recordings",
        "file-drafts-v1",
        "agent-services",
        "agent-files",
        "updates",
    ] {
        check_preview_entry(root, name, true)?;
    }
    let service = root.join("agent-services");
    for name in ["agent-gateway.json", "owner.lock"] {
        check_preview_entry(&service, name, false)?;
    }
    let drafts = root.join("file-drafts-v1");
    for name in ["file_drafts.key", "file_drafts.salt", "file_drafts.lock"] {
        check_preview_entry(&drafts, name, false)?;
    }
    Ok(())
}

pub(crate) fn checked_data_dir(root: &Path) -> Result<PathBuf, String> {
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

/// The native desktop snapshots these values for a new SSH launch only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshTiming {
    pub timeout_secs: u16,
    pub keepalive_secs: u16,
}

impl Default for SshTiming {
    fn default() -> Self {
        Self {
            timeout_secs: 30,
            keepalive_secs: 60,
        }
    }
}

impl SshTiming {
    pub const TIMEOUT: std::ops::RangeInclusive<u16> = 5..=120;
    pub const KEEPALIVE: std::ops::RangeInclusive<u16> = 0..=300;

    pub fn valid(self) -> bool {
        Self::TIMEOUT.contains(&self.timeout_secs) && Self::KEEPALIVE.contains(&self.keepalive_secs)
    }

    fn transport(self) -> TransportTiming {
        TransportTiming {
            connect_timeout: Duration::from_secs(self.timeout_secs.into()),
            keepalive_interval: (self.keepalive_secs != 0)
                .then(|| Duration::from_secs(self.keepalive_secs.into())),
        }
    }
}

#[derive(Clone)]
pub struct Backend {
    pub(crate) home_root: PathBuf,
    pub(crate) profile_root: PathBuf,
    workspace_key: Arc<OnceLock<crate::storage::Crypto>>,
    pub(crate) db: Arc<Database>,
    pub(crate) sessions: Arc<SessionManager>,
    pub(crate) local: Arc<LocalShellManager>,
    cloud_sync: Arc<CloudSyncManager>,
    trust: Arc<FingerprintStore>,
    pub(crate) tunnel_actions: Arc<tokio::sync::Mutex<()>>,
    // A single view per SSH channel, regardless of which window displays it.
    views: Arc<Mutex<Views>>,
}

impl Backend {
    /// Check the configured signed release manifest. No installer or restart is
    /// performed; the caller must explicitly review the returned metadata.
    pub fn check_update(&self) -> Result<Option<crate::updater::UpdateInfo>, String> {
        runtime()?
            .block_on(crate::updater::check())
            .map_err(|e| e.to_string())
    }

    /// Download and verify an update into the GPUI-owned, versioned update
    /// cache. Installation/restart remains outside this API until packaging is
    /// ready; older archives are deliberately retained for manual rollback.
    pub fn download_update(
        &self,
        info: &crate::updater::UpdateInfo,
    ) -> Result<crate::updater::DownloadedUpdate, String> {
        let directory = self.home_root.join("updates");
        runtime()?
            .block_on(crate::updater::download(info, &directory))
            .map_err(|e| e.to_string())
    }

    /// Hand a verified package to the platform file manager. This only opens
    /// the containing folder and never installs, replaces, or restarts GPUI.
    pub fn reveal_update(&self, download: &crate::updater::DownloadedUpdate) -> Result<(), String> {
        let directory = self.home_root.join("updates");
        runtime()?
            .block_on(crate::updater::recheck(download, &directory))
            .and_then(|_| crate::updater::reveal(&download.path))
            .map_err(|e| e.to_string())
    }

    /// Discover the local coding agents without touching the profile database.
    pub fn coding_agents(&self) -> Vec<crate::coding_agent::AgentToolInfo> {
        crate::coding_agent::list_agents()
    }

    /// Discover AI tool skill locations for the native VibeShell skill.
    pub fn ai_tools(&self) -> Vec<crate::install::AiTool> {
        crate::install::detect_ai_tools()
    }

    pub fn install_skill(&self, tool_id: &str) -> Result<(), String> {
        let result = crate::install::install_by_id(tool_id).map_err(|e| e.to_string())?;
        if result.success {
            Ok(())
        } else {
            Err(result
                .error
                .unwrap_or_else(|| "Could not install the VibeShell skill".into()))
        }
    }

    pub fn uninstall_skill(&self, tool_id: &str) -> Result<(), String> {
        let result = crate::install::uninstall_by_id(tool_id).map_err(|e| e.to_string())?;
        if result.success {
            Ok(())
        } else {
            Err(result
                .error
                .unwrap_or_else(|| "Could not remove the VibeShell skill".into()))
        }
    }

    /// Start a coding agent in the same PTY-backed local session path as a
    /// regular shell. The caller still owns the returned terminal view.
    pub fn launch_coding_agent(
        &self,
        request: crate::coding_agent::AgentLaunchRequest,
        cols: u16,
        rows: u16,
    ) -> Result<Terminal, String> {
        self.launch_coding_agent_checked(request, None, cols, rows)
    }

    pub fn launch_coding_agent_checked(
        &self,
        request: crate::coding_agent::AgentLaunchRequest,
        reviewed: Option<&str>,
        cols: u16,
        rows: u16,
    ) -> Result<Terminal, String> {
        // This path starts the process before handing it to Terminal::start.
        check_size(cols, rows)?;
        let session = runtime()?
            .block_on(crate::coding_agent::launch_agent_checked(
                &self.local,
                request,
                reviewed,
            ))
            .map_err(|e| format!("{e:#}"))?;
        let workspace = runtime()?.block_on(session.get_info()).cwd;
        let mut terminal = Terminal::start(
            Launch::LocalExisting(self.local_host(), session),
            cols,
            rows,
        )?;
        terminal.agent_workspace = workspace;
        Ok(terminal)
    }
}

impl Backend {
    pub fn open() -> Result<Self, String> {
        Self::open_selected(&Self::home_dir()?)
    }

    /// Preview credentials, preferences and layout must resolve to the same
    /// separate namespace. Importing a read-only copy is a distinct operation.
    pub fn data_dir() -> Result<PathBuf, String> {
        crate::profile_import::selected_dir(&Self::home_dir()?)
    }

    pub fn home_dir() -> Result<PathBuf, String> {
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
        let cloud_sync = Arc::new(CloudSyncManager::new(db.clone())?);
        sessions.set_fingerprint_store(trust.clone());
        sessions.set_tunnel_manager(Arc::new(crate::tunnel::TunnelManager::new()));
        sessions.set_session_logger(Arc::new(crate::logging::SessionLogger::new_at(
            db.clone(),
            root.join("recordings"),
        )));
        let _ = sessions.local_shell_manager.set(local.clone());
        Ok(Self {
            home_root: root.to_owned(),
            profile_root: root.to_owned(),
            workspace_key: Arc::default(),
            db,
            sessions,
            local,
            cloud_sync,
            trust,
            tunnel_actions: Arc::default(),
            views: Default::default(),
        })
    }

    // Layout metadata is local to this profile, independent of credentials,
    // drafts and synchronized settings. Reading must never generate a key.
    fn workspace_cipher(&self, create: bool) -> anyhow::Result<&crate::storage::Crypto> {
        if let Some(key) = self.workspace_key.get() {
            return Ok(key);
        }
        for name in [
            "gpui_workspace.key",
            "gpui_workspace.salt",
            "gpui_workspace.lock",
        ] {
            check_preview_entry(&self.profile_root, name, false)?;
        }
        let key = crate::storage::Crypto::from_profile_key_files(
            &self.profile_root,
            "gpui_workspace",
            create,
        )?;
        let _ = self.workspace_key.set(key);
        self.workspace_key
            .get()
            .ok_or_else(|| anyhow!("Workspace key unavailable"))
    }

    pub fn seal_workspace(&self, bytes: &[u8]) -> anyhow::Result<String> {
        self.workspace_cipher(true)?.encrypt_base64(bytes)
    }

    pub fn unseal_workspace(&self, sealed: &str) -> anyhow::Result<Vec<u8>> {
        self.workspace_cipher(false)?.decrypt_base64(sealed)
    }

    pub fn database(&self) -> &Database {
        &self.db
    }

    pub fn cloud_sync_status(&self) -> CloudSyncStatus {
        self.cloud_sync.status()
    }

    pub fn cloud_sync_authorized_status(&self) -> (VaultAuthorization, CloudSyncStatus) {
        self.cloud_sync.authorized_status()
    }

    pub fn cloud_sync_run(
        &self,
        expected: VaultAuthorization,
        command: VaultCommand,
    ) -> Result<(VaultAuthorization, VaultReceipt), String> {
        runtime()?
            .block_on(self.cloud_sync.run_authorized(expected, command))
            .map_err(|error| error.to_string())
    }

    pub fn with_cloud_authorization(
        &self,
        expected: VaultAuthorization,
        action: impl FnOnce(),
    ) -> bool {
        self.cloud_sync.with_current_authorization(expected, action)
    }

    pub fn cloud_sync_create_github_gist(
        &self,
        gist_id: Option<String>,
        token: String,
    ) -> Result<CloudSyncPairingInfo, String> {
        runtime()?
            .block_on(self.cloud_sync.create_github_gist_vault(gist_id, token))
            .map_err(|error| error.to_string())
    }

    pub fn cloud_sync_create_webdav(
        &self,
        endpoint: String,
        username: String,
        password: String,
    ) -> Result<CloudSyncPairingInfo, String> {
        runtime()?
            .block_on(
                self.cloud_sync
                    .create_webdav_vault(endpoint, username, password),
            )
            .map_err(|error| error.to_string())
    }

    pub fn cloud_sync_join(&self, pairing_code: String) -> Result<CloudSyncPairingInfo, String> {
        runtime()?
            .block_on(self.cloud_sync.join_vault(&pairing_code))
            .map_err(|error| error.to_string())
    }

    pub fn cloud_sync_now(&self) -> Result<CloudSyncReport, String> {
        runtime()?
            .block_on(self.cloud_sync.sync_now())
            .map_err(|error| error.to_string())
    }

    pub fn cloud_sync_lock(&self) -> Result<(), String> {
        runtime()?.block_on(self.cloud_sync.lock());
        Ok(())
    }

    pub fn cloud_sync_export_file(&self, path: &Path) -> Result<CloudSyncFileReport, String> {
        self.cloud_sync
            .export_to_file(path)
            .map_err(|error| error.to_string())
    }

    pub fn cloud_sync_import_file(&self, path: &Path) -> Result<CloudSyncFileReport, String> {
        self.cloud_sync
            .import_from_file(path)
            .map_err(|error| error.to_string())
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
        self.load_profiles().map(|(profiles, _)| profiles)
    }

    pub fn launcher_profiles(&self) -> Result<(Vec<Profile>, LauncherTags), String> {
        let (profiles, servers) = self.load_profiles()?;
        let group_names: std::collections::HashMap<_, _> = self
            .db
            .group_list()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|g| (g.id, g.name))
            .collect();
        let groups = servers
            .iter()
            .filter_map(|s| {
                let name = group_names.get(s.group_id.as_ref()?)?;
                Some((s.id.clone(), name.clone()))
            })
            .collect();
        let tags = servers
            .into_iter()
            .filter(|s| !s.tags.is_empty())
            .map(|s| (s.id, s.tags.iter().map(|tag| tag.to_lowercase()).collect()))
            .collect();
        Ok((profiles, LauncherTags { tags, groups }))
    }

    // Project both the reviewed route and the search terms from one database read.
    fn load_profiles(&self) -> Result<(Vec<Profile>, Vec<Server>), String> {
        let servers = self.db.server_list(None, None).map_err(|e| e.to_string())?;
        let by_id: std::collections::HashMap<_, _> =
            servers.iter().map(|s| (s.id.as_str(), s)).collect();
        let profiles = servers
            .iter()
            .map(|s| {
                let jump = s
                    .jump_host_id
                    .as_deref()
                    .and_then(|id| by_id.get(id).copied());
                Profile::from_route(s, jump).map_err(|e| e.to_string())
            })
            .collect::<Result<_, _>>()?;
        Ok((profiles, servers))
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

    /// Snapshot only the live sessions owned by this profile. Do not connect,
    /// prompt for host trust or contact the default desktop in order to list.
    pub fn live_sessions(&self) -> Result<Vec<crate::session::SessionInfo>, String> {
        let mut sessions = runtime()?.block_on(self.sessions.list());
        sessions.retain(|s| s.state == SessionState::Connected);
        sessions.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        Ok(sessions)
    }

    /// Call off the UI thread; the audit store contains encrypted records.
    pub fn recent_commands(&self, session_id: &str) -> Result<Vec<String>, String> {
        let session = runtime()?
            .block_on(self.sessions.get(session_id))
            .ok_or("SSH session closed.")?;
        let endpoint = session
            .document_endpoint
            .as_ref()
            .filter(|_| session.container.is_none());
        self.db
            .recent_keyboard_commands(session_id, endpoint, session.document_route_revision)
            .map_err(|_| "Could not read this profile’s command history.".into())
    }

    fn history_server_id(&self, session_id: &str) -> Result<String, String> {
        runtime()?
            .block_on(self.sessions.get(session_id))
            .map(|session| session.server_id.clone())
            .ok_or_else(|| {
                "SSH session closed. Reopen command history on the connected tab.".into()
            })
    }

    /// Persistent command history is scoped to the profile owning the live
    /// tab. The UI never receives a profile name or secret as an identifier.
    pub fn command_history(
        &self,
        session_id: &str,
        query: Option<&str>,
        favorites_only: bool,
        limit: u32,
    ) -> Result<Vec<CommandHistoryEntry>, String> {
        let server_id = self.history_server_id(session_id)?;
        self.db
            .history_list(&server_id, query, favorites_only, limit)
            .map_err(|error| format!("Could not read command history: {error}"))
    }

    fn checked_history_entry(
        &self,
        session_id: &str,
        id: &str,
    ) -> Result<CommandHistoryEntry, String> {
        let server_id = self.history_server_id(session_id)?;
        self.db
            .history_list(&server_id, None, false, 500)
            .map_err(|error| format!("Could not read command history: {error}"))?
            .into_iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| "Command history entry is no longer available. Refresh the list.".into())
    }

    pub fn command_history_set_favorite(
        &self,
        session_id: &str,
        id: &str,
        favorite: bool,
    ) -> Result<(), String> {
        let entry = self.checked_history_entry(session_id, id)?;
        self.db
            .history_set_favorite(&entry.id, favorite)
            .map_err(|error| format!("Could not update command favorite: {error}"))
    }

    pub fn command_history_delete(&self, session_id: &str, id: &str) -> Result<(), String> {
        let entry = self.checked_history_entry(session_id, id)?;
        self.db
            .history_delete(&entry.id)
            .map_err(|error| format!("Could not delete command history: {error}"))
    }

    pub fn command_history_clear(
        &self,
        session_id: &str,
        include_favorites: bool,
    ) -> Result<(), String> {
        let server_id = self.history_server_id(session_id)?;
        self.db
            .history_clear(&server_id, include_favorites)
            .map_err(|error| format!("Could not clear command history: {error}"))
    }

    pub fn is_displayed(&self, id: &str) -> bool {
        self.views.lock().unwrap().displayed.contains(id)
    }

    fn claim_view(&self, id: &str, origin: ShellOrigin) -> Result<View, String> {
        let mut views = self.views.lock().unwrap();
        if !views.displayed.insert(id.to_owned()) {
            return Err("This session is already open in a desktop tab.".into());
        }
        Ok(View {
            detach: false,
            backend: self.clone(),
            id: id.to_owned(),
            origin,
        })
    }

    pub fn login_details(&self, profile: &Profile) -> Result<Option<LoginDetails>, String> {
        self.db
            .with_server_route(&profile.id, Deferred, |server, jump, conn| {
                profile.check(&server, jump.as_ref())?;
                if server.is_teleport() {
                    return Ok(None);
                }
                let has_saved = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM server_credentials WHERE server_name=?1)",
                    [&server.name],
                    |row| row.get(0),
                )?;
                Ok(Some(LoginDetails {
                    has_saved,
                    uses_key: server.auth_type != crate::storage::AuthType::Password,
                    jump: jump.map(|s| format!("{}@{}:{}", s.username, s.host, s.port)),
                }))
            })
            .map_err(|e| e.to_string())
    }

    pub fn live_for_profile(
        &self,
        profile: &Profile,
    ) -> Result<Option<crate::session::SessionInfo>, String> {
        self.check_document_profile(profile)
            .map_err(|e| e.to_string())?;
        Ok(runtime()?.block_on(async {
            let session = self
                .sessions
                .reusable_route(&profile.id, profile.revision)
                .await?;
            Some(session.get_info().await)
        }))
    }

    pub fn attach_existing(
        &self,
        info: &crate::session::SessionInfo,
        cols: u16,
        rows: u16,
    ) -> Result<Terminal, String> {
        let session = runtime()?
            .block_on(self.sessions.get(&info.id))
            .ok_or("The selected session ended.")?;
        if session.server_id != info.server_id
            || session.server_name != info.server_name
            || session.container != info.container
        {
            return Err("The selected session changed.".into());
        }
        let view = self.claim_view(&session.id, ShellOrigin::Attached)?;
        Terminal::start(Launch::Existing(view, session), cols, rows)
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

    fn local_host(&self) -> LocalHost {
        LocalHost {
            manager: self.local.clone(),
            logger: self.sessions.recording_service(),
        }
    }

    pub fn launch_reviewed(
        &self,
        target: Target,
        reviewed: Option<&Profile>,
        cols: u16,
        rows: u16,
        post_login: PostLogin,
    ) -> Result<Terminal, String> {
        self.launch_login(target, reviewed, cols, rows, post_login, Login::New)
    }

    pub fn launch_login(
        &self,
        target: Target,
        reviewed: Option<&Profile>,
        cols: u16,
        rows: u16,
        post_login: PostLogin,
        login: Login,
    ) -> Result<Terminal, String> {
        self.launch_with_timing(
            target,
            reviewed,
            (cols, rows),
            post_login,
            login,
            SshTiming::default(),
        )
    }

    pub fn launch_with_timing(
        &self,
        target: Target,
        reviewed: Option<&Profile>,
        (cols, rows): (u16, u16),
        post_login: PostLogin,
        login: Login,
        timing: SshTiming,
    ) -> Result<Terminal, String> {
        let launch = match target {
            Target::Local if matches!(login, Login::Once(_)) => {
                return Err("Local shells do not accept SSH logins.".into());
            }
            Target::Local => Launch::Local(self.local_host(), None),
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
                        if matches!(login, Login::Once(_)) {
                            ensure!(
                                reviewed.is_some() && !server.is_teleport(),
                                "Choose a reviewed SSH profile for this login."
                            );
                        }
                        Ok(profile)
                    })
                    .map_err(|e| e.to_string())?;
                // A one-time login only authorizes the reviewed SSH handshake.
                let policy = if matches!(login, Login::Once(_)) {
                    PostLogin::Skip
                } else {
                    post_login
                };
                if !timing.valid() {
                    return Err("Invalid SSH connection timing.".into());
                }
                Launch::Saved(self.clone(), profile, policy, login, timing)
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
        once: Option<SshCredential>,
        timing: SshTiming,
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
                    let credential = (once.is_none() && !server.is_teleport()).then(|| load(&server)).transpose()?;
                    let jump = jump.map(|s| load(&s).map(|c| (s, c))).transpose()?;
                    Ok((server, credential, jump))
                })?;
            let attempts = remaining.get_or_insert(if jump.is_some() { 2 } else { 1 });
            let credential = match (&once, credential) {
                (Some(provided), _) => provided.clone(),
                (_, Some(stored)) => SshCredential::from_stored(stored)?,
                (_, None) => SshCredential::Password(String::new()), // tsh owns Teleport auth
            };
            match self
                .sessions
                .connect_resolved(
                    server,
                    credential,
                    jump,
                    Some(pty.clone()),
                    post_login,
                    Some(timing.transport()),
                )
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
mod completion;
pub use completion::{CompletionSource, ReviewedLine};

enum Input {
    Bytes(Vec<u8>),
    Complete(ReviewedLine, String),
    Resize(u16, u16),
}
struct Ui {
    // Drop the data sender first: even an aborted worker must wake the
    // listener *after* try_recv can observe Disconnected.
    events: mpsc::SyncSender<BackendEvent>,
    ready: watch::Sender<()>,
    trust: Decision,
    input: queue::Receiver<Input>,
}

impl Ui {
    fn try_emit(&self, event: BackendEvent) -> Result<(), mpsc::TrySendError<BackendEvent>> {
        self.events.try_send(event)?;
        // Only readiness coalesces, never the ordered events.
        let _ = self.ready.send(());
        Ok(())
    }

    async fn emit(&self, mut event: BackendEvent) -> anyhow::Result<()> {
        // Bound memory even if a window is hidden or a remote process floods it.
        loop {
            match self.try_emit(event) {
                Ok(()) => return Ok(()),
                Err(mpsc::TrySendError::Disconnected(_)) => return Err(anyhow!("Terminal closed")),
                Err(mpsc::TrySendError::Full(pending)) => {
                    event = pending;
                    tokio::time::sleep(Duration::from_millis(8)).await;
                }
            }
        }
    }

    async fn run(
        &mut self,
        launch: Launch,
        cols: u16,
        rows: u16,
        source: &OnceLock<CompletionSource>,
        mut closed: oneshot::Receiver<Disposition>,
    ) -> anyhow::Result<()> {
        // Existing SSH channels and pre-launched PTYs need cleanup even if
        // the tab closes before the worker's first poll.
        let cancel_before_open = matches!(launch, Launch::Local(..) | Launch::Saved(..));
        let session = tokio::select! {
            biased;
            _ = &mut closed, if cancel_before_open => return Ok(()),
            result = launch.open(self, cols, rows) => result?,
        };
        let (outcome, disposition) = tokio::select! {
            biased;
            disposition = &mut closed => (Ok(()), disposition.unwrap_or(Disposition::End)),
            result = session.run(self, source) => (result, Disposition::End),
        };
        session.close(disposition).await?;
        outcome
    }
}

pub struct Terminal {
    // The actual PTY directory, never a draft from a different launcher.
    agent_workspace: Option<String>,
    pub events: mpsc::Receiver<BackendEvent>,
    ready: watch::Receiver<()>,
    profile: Option<Profile>,
    input: queue::Sender<Input>,
    source: Arc<OnceLock<CompletionSource>>,
    failed: Arc<OnceLock<()>>,
    trust: Decision,
    cancel: Mutex<Option<oneshot::Sender<Disposition>>>,
}

#[derive(Clone, Copy)]
enum Disposition {
    End,
    Detach,
}

// ReuseOrStart is a request, not the outcome. Record the actual decision
// while claiming the view, before any replay can reach its terminal.
#[derive(Clone, Copy)]
enum ShellOrigin {
    Created,
    Attached,
}

#[derive(Default)]
struct Views {
    displayed: HashSet<String>,
    detached: HashSet<String>,
    watching: bool,
}

struct View {
    detach: bool,
    backend: Backend,
    id: String,
    origin: ShellOrigin,
}
impl Drop for View {
    fn drop(&mut self) {
        let mut views = self.backend.views.lock().unwrap();
        views.displayed.remove(&self.id);
        if !self.detach {
            return;
        }
        views.detached.insert(self.id.clone());
        if views.watching {
            return;
        }
        // Live::run normally detects a dead peer. A detached session has no
        // terminal pump, and the optional CLI service may not even be running.
        // One weak monitor per backend replaces that heartbeat until reattach.
        views.watching = true;
        let registry = Arc::downgrade(&self.backend.views);
        let sessions = Arc::downgrade(&self.backend.sessions);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let (Some(registry), Some(sessions)) = (registry.upgrade(), sessions.upgrade())
                else {
                    return;
                };
                let ids = {
                    let mut views = registry.lock().unwrap();
                    if views.detached.is_empty() {
                        views.watching = false;
                        return;
                    }
                    views.detached.clone()
                };
                for id in ids {
                    let session = sessions.get(&id).await;
                    if let Some(session) = &session {
                        if session.get_state().await == SessionState::Connected {
                            continue;
                        }
                    }
                    if registry.lock().unwrap().detached.remove(&id) && session.is_some() {
                        let _ = sessions.kill(&id).await;
                    }
                }
            }
        });
    }
}

enum Launch {
    Existing(View, Arc<Session>),
    Local(LocalHost, Option<String>),
    LocalExisting(LocalHost, Arc<LocalShellSession>),
    Saved(Backend, Profile, PostLogin, Login, SshTiming),
}

struct LocalHost {
    manager: Arc<LocalShellManager>,
    logger: Option<Arc<crate::logging::SessionLogger>>,
}

enum Live {
    Local(LocalHost, Arc<LocalShellSession>),
    Remote(View, Arc<Session>),
}

impl Terminal {
    /// Allow local work even when the SSH database or trust store cannot open.
    pub fn local(cols: u16, rows: u16) -> Result<Self, String> {
        Self::start(
            Launch::Local(
                LocalHost {
                    manager: Arc::new(LocalShellManager::new()),
                    logger: None,
                },
                None,
            ),
            cols,
            rows,
        )
    }

    /// Resolve the reviewed shell again. Only a detector ID reaches the manager;
    /// neither a display label nor a restored path is an executable command.
    pub fn selected_shell(
        backend: Option<&Backend>,
        shell: &crate::local_shell::ShellInfo,
        cols: u16,
        rows: u16,
    ) -> Result<Self, String> {
        let host = backend
            .map(Backend::local_host)
            .unwrap_or_else(|| LocalHost {
                manager: Arc::new(LocalShellManager::new()),
                logger: None,
            });
        if !host
            .manager
            .list_shells()
            .iter()
            .any(|s| s.id == shell.id && s.path == shell.path)
        {
            return Err("Shell changed. Reopen the launcher.".to_owned());
        }
        Self::start(Launch::Local(host, Some(shell.id.clone())), cols, rows)
    }

    fn start(launch: Launch, cols: u16, rows: u16) -> Result<Self, String> {
        check_size(cols, rows)?;
        let profile = match &launch {
            Launch::Saved(_, p, ..) => Some(p.clone()),
            Launch::Existing(view, session) if session.container.is_none() => {
                // An attachment may outlive an edit or deletion. Only grant
                // route-bound file operations to an unchanged verified route.
                view.backend
                    .db
                    .with_server_route(&session.server_id, Deferred, |server, jump, _| {
                        let profile = Profile::from_route(&server, jump.as_ref())?;
                        profile.check(&server, jump.as_ref())?;
                        Ok((session.document_route_revision == Some(profile.revision))
                            .then_some(profile))
                    })
                    .ok()
                    .flatten()
            }
            Launch::Local(..) | Launch::LocalExisting(..) | Launch::Existing(..) => None,
        };
        let (terminal, mut ui, closed) = Self::channel(profile);
        let worker = terminal.source.clone();
        let failed = terminal.failed.clone();
        runtime()?.spawn(async move {
            let result = ui.run(launch, cols, rows, &worker, closed).await;
            if let Ok(mut slot) = ui.trust.lock() {
                slot.take();
            }
            if let Err(e) = result {
                let _ = failed.set(());
                let _ = ui.emit(BackendEvent::Error(format!("{e:#}"))).await;
            }
            let _ = ui.emit(BackendEvent::Closed).await;
        });
        Ok(terminal)
    }

    fn channel(profile: Option<Profile>) -> (Self, Ui, oneshot::Receiver<Disposition>) {
        let (tx, events) = mpsc::sync_channel(512);
        let (ready, notifications) = watch::channel(());
        let (input, rx) = queue::channel(256);
        let (cancel, closed) = oneshot::channel();
        let terminal = Self {
            agent_workspace: None,
            profile,
            events,
            ready: notifications,
            input,
            source: Arc::default(),
            failed: Arc::default(),
            trust: Decision::default(),
            cancel: Mutex::new(Some(cancel)),
        };
        let ui = Ui {
            events: tx,
            ready,
            trust: terminal.trust.clone(),
            input: rx,
        };
        (terminal, ui, closed)
    }

    /// Deterministic producer for GPUI burst and abrupt-disconnect tests.
    #[cfg(feature = "loopback-fixture")]
    pub fn event_fixture() -> (
        Self,
        impl Fn(BackendEvent) -> Result<(), mpsc::TrySendError<BackendEvent>>,
    ) {
        let (terminal, ui, _) = Self::channel(None);
        (terminal, move |event| ui.try_emit(event))
    }

    /// Only worker termination marks the tab as failed. Live input rejections
    /// also emit Error events for existing clients, but do not end a session.
    pub fn failed(&self) -> bool {
        self.failed.get().is_some()
    }

    pub fn agent_workspace(&self) -> Option<&str> {
        self.agent_workspace.as_deref()
    }

    pub fn reviewed_profile(&self) -> Option<&Profile> {
        self.profile.as_ref()
    }

    /// A coalesced wake-up for the single consumer of `events`. Cloning the
    /// original receiver preserves sends that raced ahead of mounting the tab.
    /// Drain on sender shutdown too, including an unexpected worker exit.
    pub fn event_notifications(&self) -> watch::Receiver<()> {
        self.ready.clone()
    }

    pub fn send(&self, data: impl Into<Vec<u8>>) -> Result<(), String> {
        self.input
            .try_send(Input::Bytes(data.into()))
            .map_err(|e| e.to_string())
    }

    /// Available after the PTY is connected, never during host verification.
    pub fn completion_source(&self) -> Option<CompletionSource> {
        self.source.get().cloned()
    }

    pub fn complete(&self, line: ReviewedLine, suffix: String) -> Result<(), String> {
        self.input
            .try_send(Input::Complete(line, suffix))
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
        self.finish(Disposition::End)
    }

    /// Release only this view. The profile still owns the SSH channel and
    /// the replay buffer; no commands or credentials are replayed on attach.
    pub fn detach(&self) -> Result<(), String> {
        self.finish(Disposition::Detach)
    }

    fn finish(&self, disposition: Disposition) -> Result<(), String> {
        if let Some(cancel) = self
            .cancel
            .lock()
            .map_err(|_| "Terminal unavailable")?
            .take()
        {
            let _ = cancel.send(disposition);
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
            Self::Local(host, shell_id) => {
                let session = match shell_id {
                    Some(id) => host.manager.create_session(&id, cols, rows).await?,
                    None => host.manager.create_default_session(cols, rows).await?,
                };
                session.attach();
                Ok(Live::Local(host, session))
            }
            Self::LocalExisting(host, session) => {
                session.attach();
                Ok(Live::Local(host, session))
            }
            Self::Existing(view, session) => {
                ensure!(
                    session.get_state().await == SessionState::Connected,
                    "The selected session ended."
                );
                session.attach().await;
                Ok(Live::Remote(view, session))
            }
            Self::Saved(backend, profile, post_login, login, timing) => {
                // Explicit opens also serialize with profile deletion. No database
                // lock is held during the handshake or a host-key decision.
                let _reservation = backend.sessions.reserve_open(&profile.name).await?;
                if matches!(login, Login::ReuseOrStart) {
                    backend.check_document_profile(&profile)?;
                    if let Some(session) = backend
                        .sessions
                        .reusable_route(&profile.id, profile.revision)
                        .await
                    {
                        let view = backend
                            .claim_view(&session.id, ShellOrigin::Attached)
                            .map_err(anyhow::Error::msg)?;
                        session.attach().await;
                        return Ok(Live::Remote(view, session));
                    }
                }
                let once = match login {
                    Login::Once(credential) => Some(credential),
                    _ => None,
                };
                let pty = PtyConfig {
                    cols: cols.into(),
                    rows: rows.into(),
                    ..PtyConfig::default()
                };
                let session = network::with_database(
                    backend.db.clone(),
                    backend.connect(&profile, pty, post_login, once, timing, ui),
                )
                .await?;
                let view = backend
                    .claim_view(&session.id, ShellOrigin::Created)
                    .map_err(anyhow::Error::msg)?;
                session.attach().await;
                Ok(Live::Remote(view, session))
            }
        }
    }
}

impl Live {
    async fn close(mut self, disposition: Disposition) -> anyhow::Result<()> {
        match &mut self {
            Self::Local(host, session) => {
                session.detach();
                // Revoke the PTY before draining. A concurrent recording start
                // also checks ownership after installing its writer.
                let result = host.manager.kill_session(&session.id).await;
                if let Some(logger) = &host.logger {
                    logger.stop_for_session(&session.id).await;
                }
                result
            }
            Self::Remote(view, session) => {
                session.detach().await;
                if matches!(disposition, Disposition::End) {
                    view.backend.sessions.kill(&session.id).await?;
                } else {
                    view.detach = true;
                }
                Ok(())
            }
        }
    }

    async fn exit_state(&self) -> anyhow::Result<bool> {
        match self {
            Self::Local(_, s) => match s.get_state().await {
                LocalShellState::Error => anyhow::bail!("Local shell failed."),
                state => Ok(state == LocalShellState::Stopped),
            },
            Self::Remote(_, s) => match s.get_state().await {
                SessionState::Error => anyhow::bail!("SSH session failed."),
                state => Ok(state == SessionState::Disconnected),
            },
        }
    }

    async fn run(&self, ui: &mut Ui, source: &OnceLock<CompletionSource>) -> anyhow::Result<()> {
        let (id, (replay, mut output)) = match self {
            Self::Local(_, s) => (s.id.clone(), s.subscribe_with_replay()),
            Self::Remote(view, s) => {
                // Claiming a view can still fail before its terminal starts.
                // Retire the detached monitor only when this pump takes over.
                view.backend.views.lock().unwrap().detached.remove(&s.id);
                (s.id.clone(), s.subscribe_with_replay().await)
            }
        };
        let source = source.get_or_init(|| CompletionSource::new(self, id.clone()));
        ui.emit(BackendEvent::Connected { id }).await?;
        for data in replay {
            source.output();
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
                        source.output();
                        ui.emit(BackendEvent::Output(data)).await?;
                    }
                    Err(broadcast::error::RecvError::Closed) => return self.exit_state().await.map(|_| ()),
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        skipped = skipped.saturating_add(n);
                    }
                },
                input = ui.input.recv() => match (self,input) {
                    (_,None) => return Ok(()),
                    (_,Some(Input::Complete(line,suffix))) => {
                        if skipped > 0 || !output.is_empty() || !source.apply(self, &line, &suffix).await? {
                            ui.emit(BackendEvent::Error("Suggestion expired. Nothing was inserted.".into())).await?;
                        }
                    }
                    (Self::Local(_,s),Some(Input::Bytes(data))) => source.write_local(s,&data)?,
                    (Self::Local(_,s),Some(Input::Resize(cols,rows))) => s.resize(cols,rows)?,
                    (Self::Remote(m,s),Some(Input::Bytes(data))) => {
                        if !m.backend.sessions.try_send_keyboard_input(s, &data).await? {
                            ui.emit(BackendEvent::Error("Input not sent. This session is busy or waiting for approval.".into())).await?;
                        }
                    }
                    (Self::Remote(_,s),Some(Input::Resize(cols,rows))) => s.resize_pty(cols.into(),rows.into()).await?,
                },
                _ = heartbeat.tick() => {
                    let stopped = self.exit_state().await;
                    if output.is_empty() && stopped? { return Ok(()); }
                }
            }
        }
    }
}

#[cfg(test)]
mod event_tests;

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
