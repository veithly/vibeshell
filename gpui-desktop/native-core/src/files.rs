//! One serialized SFTP request queue per panel. An operation is always bound
//! to its originating, connected session, never a shell command or a fallback
//! to a different host.
use crate::backend::{runtime, Backend};
use crate::local_shell::LocalShellState;
use crate::session::{session::DocumentEndpoint, SessionState};
use crate::sftp::helpers::{join_remote_child, validate_remote_entry_name};
use anyhow::{anyhow, ensure, Result};
use russh_sftp::client::SftpSession;
mod archives;
pub use archives::ArchiveOutcome;
pub(crate) mod delete;
mod document;
#[cfg(target_os = "macos")]
mod movie;
#[cfg(target_os = "macos")]
pub use movie::MovieFile;
mod observation;
#[cfg(target_os = "macos")]
pub use observation::MovieRead;
mod transfer;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::{
    path::PathBuf,
    sync::{mpsc, Arc, Mutex, OnceLock},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc as queue,
};
use transfer::folder::updates;
pub use transfer::Transfer;
pub use updates::{SyncAction, SyncReview};

pub const EDIT_LIMIT: usize = 4 * 1024 * 1024;

/// Preview callers select a document class, never an arbitrary read length.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreviewKind {
    Text,
    Binary,
    Archive,
}

impl PreviewKind {
    pub const fn limit(self) -> usize {
        match self {
            Self::Text => EDIT_LIMIT,
            Self::Binary => 64 * 1024 * 1024,
            Self::Archive => 32 * 1024 * 1024,
        }
    }
}

pub const PREVIEW_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

pub enum SftpCommand {
    List(String),
    Read(String),
    ReopenPreview {
        path: String,
        kind: PreviewKind,
    },
    Preview {
        path: String,
        kind: PreviewKind,
        listed_size: u64,
    },
    Write {
        path: String,
        data: Vec<u8>,
    },
    SaveDocument(document::SaveRequest),
    ObserveDocument(observation::Request),
    Mkdir(String),
    Rename {
        from: String,
        to: String,
    },
    Delete(delete::Operation),
    RemoveFile(String),
    Rmdir(String),
    Upload {
        local: PathBuf,
        remote: String,
    },
    Download {
        remote: String,
        local: PathBuf,
    },
    UploadFolder {
        local: PathBuf,
        remote: String,
    },
    DownloadFolder {
        remote: String,
        local: PathBuf,
    },
    /// Merge a local folder into an existing remote folder without replacing
    /// existing entries or deleting remote-only entries.
    SyncFolder {
        local: PathBuf,
        remote: String,
    },
    CompareFolder {
        local: PathBuf,
        remote: String,
        revision: u64,
    },
    ApplyFolder(Box<SyncReview>),
    /// Compress selected entries on the originating remote host. This has no
    /// local-session fallback because it relies on host archive utilities.
    Compress {
        revision: u64,
        entries: Vec<SftpEntry>,
        archive_path: String,
        format: String,
    },
    /// Extract one archive on the originating remote host.
    Extract {
        revision: u64,
        entry: SftpEntry,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SftpEntry {
    pub identity: Option<delete::Identity>,
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<u32>,
    pub permissions: Option<u32>,
}

#[derive(Debug)]
pub enum SftpResponse {
    Entries(Vec<SftpEntry>),
    Archived(ArchiveOutcome),
    DeleteReview(Result<delete::Plan, delete::Fault>),
    Deleted(delete::Report),
    Data(Vec<u8>),
    #[cfg(target_os = "macos")]
    Movie(MovieFile),
    /// Only preview requests can receive incomplete data. Never use these
    /// bytes as a compare-and-swap base, edit buffer or saved draft.
    TextPrefix(Vec<u8>),
    Done,
    InPlaceReview,
    SaveUnconfirmed(String),
    FolderReview(Box<SyncReview>),
    FolderUpdated {
        written: usize,
    },
    /// The current path is separate from verified destinations and from
    /// later writes that were never started. Skips and conflicts are excluded.
    FolderStopped {
        written: Vec<String>,
        path: String,
        unconfirmed: bool,
        remaining: usize,
        detail: String,
    },
    FolderReport {
        skipped: usize,
        conflicts: Vec<String>,
    },
}

type Response = Result<SftpResponse, String>;
type Request = (
    SftpCommand,
    mpsc::Sender<Response>,
    Transfer,
    Option<tokio::time::Instant>,
);

#[derive(Clone)]
pub struct Sftp {
    listing: Arc<AtomicU64>,
    endpoint: Arc<OnceLock<DocumentEndpoint>>,
    sender: queue::Sender<Request>,
    local: Arc<AtomicBool>,
    cwd: Arc<Mutex<Option<String>>>,
}

impl Backend {
    pub fn sftp(&self, id: &str) -> Result<Sftp, String> {
        if id.is_empty() {
            return Err("No active SSH session".into());
        }
        let (sender, mut queue) = queue::channel::<Request>(16);
        let panel = Sftp {
            listing: Arc::default(),
            endpoint: Arc::default(),
            sender,
            local: Arc::default(),
            cwd: Arc::default(),
        };
        let cwd = panel.cwd.clone();
        let listing = panel.listing.clone();
        let endpoint = panel.endpoint.clone();
        let local = panel.local.clone();
        let shells = self.local.clone();
        let backend = self.clone();
        let sessions = self.sessions.clone();
        let id = id.to_owned();
        runtime()?.spawn(async move {
            // Classify exactly once. An unknown or disconnected SSH session
            // must never turn into a local filesystem capability.
            if let Some(shell) = shells.get_session(&id).await {
                local.store(true, Ordering::Release);
                let start = shell.get_info().await.cwd;
                while let Some((command, reply, transfer, _)) = queue.recv().await {
                    if shells
                        .get_session(&id)
                        .await
                        .is_none_or(|active| !Arc::ptr_eq(&active, &shell))
                        || shell.get_state().await != LocalShellState::Running
                    {
                        let _ = reply.send(Err("Local session closed".into()));
                        break;
                    }
                    let cwd = cwd.clone();
                    let start = start.clone();
                    let shell = shell.clone();
                    let shells = shells.clone();
                    let id = id.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        if let SftpCommand::Delete(operation) = command {
                            let location = cwd.lock().ok().and_then(|dir| dir.clone());
                            return Ok(tokio::runtime::Handle::current().block_on(
                                delete::execute(
                                    operation,
                                    location,
                                    delete::Store::Local,
                                    &transfer,
                                    || async {
                                        shells.get_session(&id).await.is_some_and(|s| Arc::ptr_eq(&s, &shell))
                                            && shell.get_state().await == LocalShellState::Running
                                    },
                                ),
                            ));
                        }
                        crate::local_files::execute(command, &cwd, start, &transfer)
                    })
                    .await;
                    let _ = reply.send(
                        result
                            .map_err(|e| e.to_string())
                            .and_then(|r| r.map_err(|e| format!("{e:#}"))),
                    );
                }
                return;
            }
            let mut channel = None;
            let mut owner = None;
            while let Some((command, reply, transfer, deadline)) = queue.recv().await {
                let execute_request = async {
                    let session = sessions
                        .get(&id)
                        .await
                        .ok_or_else(|| anyhow!("SSH session closed"))?;
                    ensure!(
                        session.get_state().await == SessionState::Connected,
                        "SSH session disconnected"
                    );
                    let original = owner.get_or_insert_with(|| Arc::downgrade(&session));
                    ensure!(
                        original.ptr_eq(&Arc::downgrade(&session)),
                        "Original SSH session is no longer active"
                    );
                    if let Some(identity) = session.document_endpoint.as_ref() {
                        endpoint.get_or_init(|| identity.clone());
                    }
                    let command = match command {
                        SftpCommand::CompareFolder { .. } | SftpCommand::ApplyFolder(_) => {
                            let directory = cwd.lock().ok().and_then(|dir| dir.clone());
                            let result = updates::execute(command, &backend, &session, &listing,
                                directory.as_deref(), &transfer).await?;
                            session.mark_activity().await;
                            return Ok(result);
                        }
                        SftpCommand::ObserveDocument(request) => {
                            // Serialize with the save, but never reopen the cached
                            // browser channel or run a new tsh to reconcile.
                            let result = request.execute(&backend, &session).await?;
                            ensure!(
                                sessions
                                    .get(&id)
                                    .await
                                    .is_some_and(|s| Arc::ptr_eq(&s, &session))
                                    && session.get_state().await == SessionState::Connected,
                                "Original SSH session is no longer active"
                            );
                            return Ok(result);
                        }
                        command => command,
                    };
                    let sftp = match &channel {
                        Some(active) => active,
                        None => channel.insert(session.open_sftp_session().await?),
                    };
                    let response = match command {
                        SftpCommand::Compress { .. } | SftpCommand::Extract { .. } => {
                            let directory = cwd.lock().ok().and_then(|dir| dir.clone())
                                .ok_or_else(|| anyhow!("No directory listing"))?;
                            SftpResponse::Archived(archives::execute(
                                command, &directory, &listing, sftp, &session,
                                || async {
                                    sessions.get(&id).await.is_some_and(|s| Arc::ptr_eq(&s, &session))
                                        && session.get_state().await == SessionState::Connected
                                },
                            ).await)
                        }
                        SftpCommand::Delete(operation) => {
                                let location = cwd.lock().ok().and_then(|dir| dir.clone());
                                let response = delete::execute(
                                    operation, location, delete::Store::Remote(sftp), &transfer,
                                    || async {
                                        sessions.get(&id).await.is_some_and(|s| Arc::ptr_eq(&s, &session))
                                            && session.get_state().await == SessionState::Connected
                                    },
                                ).await;
                                // A lost reply is not permission to retry the write.
                                // Let the user's next Refresh open a clean subsystem.
                                if matches!(&response, SftpResponse::Deleted(report) if report.refreshed.is_none())
                                    || matches!(&response, SftpResponse::DeleteReview(Err(fault)) if fault.issue == delete::Issue::Unavailable) {
                                    channel = None;
                                }
                                response
                        }
                        command => execute(&backend, &session, sftp, command, &cwd, &transfer).await?,
                    };
                    if deadline.is_some() {
                        ensure!(
                            sessions
                                .get(&id)
                                .await
                                .is_some_and(|s| Arc::ptr_eq(&s, &session))
                                && session.get_state().await == SessionState::Connected,
                            "Original SSH session is no longer active"
                        );
                    }
                    session.mark_activity().await;
                    Ok::<_, anyhow::Error>(response)
                };
                let result = match deadline {
                    Some(at) if at <= tokio::time::Instant::now() => {
                        Err(anyhow!("SFTP read expired in the queue"))
                    }
                    Some(at) => match tokio::time::timeout_at(at, execute_request).await {
                        Ok(result) => result,
                        Err(_) => {
                            // Do not reuse a channel with an outstanding request.
                            channel = None;
                            Err(anyhow!("SFTP read timed out. Refresh Files and try again."))
                        }
                    },
                    None => execute_request.await,
                };
                let _ = reply.send(result.map_err(|e| format!("{e:#}")));
            }
            if let Some(sftp) = channel {
                let _ = sftp.close().await;
            }
        });
        Ok(panel)
    }
}

impl Sftp {
    /// Populated only by a connected remote session, never by local files.
    pub fn document_endpoint(&self) -> Option<&DocumentEndpoint> {
        self.endpoint.get()
    }

    /// Valid after the initial List request resolves.
    pub fn is_local(&self) -> bool {
        self.local.load(Ordering::Acquire)
    }

    pub fn cwd(&self) -> Option<String> {
        self.cwd.lock().ok()?.clone()
    }

    pub fn request(&self, command: SftpCommand) -> Result<mpsc::Receiver<Response>, String> {
        self.send(command, Transfer::default())
    }

    pub fn transfer(
        &self,
        command: SftpCommand,
    ) -> Result<(mpsc::Receiver<Response>, Transfer), String> {
        if !matches!(
            command,
            SftpCommand::Upload { .. }
                | SftpCommand::Download { .. }
                | SftpCommand::UploadFolder { .. }
                | SftpCommand::DownloadFolder { .. }
                | SftpCommand::SyncFolder { .. }
                | SftpCommand::CompareFolder { .. }
                | SftpCommand::ApplyFolder(_)
        ) {
            return Err("Expected an upload or download".into());
        }
        let control = Transfer::default();
        Ok((self.send(command, control.clone())?, control))
    }

    fn send(
        &self,
        command: SftpCommand,
        transfer: Transfer,
    ) -> Result<mpsc::Receiver<Response>, String> {
        // Invalidate a pending delete even on an ABA navigation (A → B → A).
        if matches!(command, SftpCommand::List(_)) {
            self.listing.fetch_add(1, Ordering::AcqRel);
        }
        if let SftpCommand::Delete(operation) = &command {
            if !operation.for_queue(self) {
                return Err("File listing changed".into());
            }
        }
        let (reply, result) = mpsc::channel();
        let deadline = matches!(
            command,
            SftpCommand::Read(_) | SftpCommand::Preview { .. } | SftpCommand::ReopenPreview { .. }
        )
        .then(|| tokio::time::Instant::now() + PREVIEW_TIMEOUT);
        self.sender
            .try_send((command, reply, transfer, deadline))
            .map_err(|e| e.to_string())?;
        Ok(result)
    }
}

async fn read_file(
    sftp: &SftpSession,
    path: &str,
    preview: Option<(PreviewKind, u64)>,
) -> Result<SftpResponse> {
    use russh_sftp::{client::error::Error, protocol::StatusCode};
    let mut file = sftp.open(path).await?;
    let result = async {
        let meta = match file.metadata().await {
            Ok(m) => m,
            Err(Error::Status(s)) if s.status_code == StatusCode::OpUnsupported => {
                sftp.metadata(path).await?
            }
            Err(e) => return Err(e.into()),
        };
        ensure!(
            meta.permissions.is_none_or(|m| m & 0o170000 == 0) || meta.is_regular(),
            "Select a regular file"
        );
        let size = meta
            .size
            .ok_or_else(|| anyhow!("Remote size unavailable; download the file instead"))?;
        let limit = preview.map_or(EDIT_LIMIT, |(kind, _)| kind.limit());
        let prefix = matches!(preview, Some((PreviewKind::Text, _))) && size > limit as u64;
        // Listings can predate a save from another editor. Text uses the
        // current opened size and exact returned bytes as its conflict base.
        if let Some((kind, listed)) = preview {
            ensure!(
                kind == PreviewKind::Text || listed == size,
                "Remote file size changed. Refresh Files and try again."
            );
        }
        ensure!(
            prefix || size <= limit as u64,
            "File exceeds the {} MiB limit. Download it instead.",
            limit / (1024 * 1024)
        );
        let expected = size.min(limit as u64);
        let mut data = Vec::with_capacity(expected as usize);
        (&mut file)
            .take(expected + 1)
            .read_to_end(&mut data)
            .await?;
        ensure!(
            data.len() as u64 == expected + u64::from(prefix),
            "Incomplete or changed SFTP read. Refresh Files and try again."
        );
        if prefix {
            data.truncate(limit);
            Ok(SftpResponse::TextPrefix(data))
        } else {
            Ok(SftpResponse::Data(data))
        }
    }
    .await;
    let closed = file.shutdown().await;
    let result = result?;
    closed?;
    Ok(result)
}

async fn remote_entries(sftp: &SftpSession, parent: &str) -> Result<Vec<SftpEntry>> {
    let mut entries = Vec::new();
    for entry in sftp.read_dir(parent).await? {
        let name = entry.file_name();
        if name == "." || name == ".." {
            continue;
        }
        validate_remote_entry_name(&name).map_err(anyhow::Error::msg)?;
        let attr = entry.metadata();
        entries.push(SftpEntry {
            path: join_remote_child(parent, &name),
            identity: None,
            name,
            is_dir: entry.file_type().is_dir(),
            size: attr.len(),
            modified: attr.mtime,
            permissions: attr.permissions,
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    Ok(entries)
}

async fn execute(
    backend: &Backend,
    session: &crate::session::Session,
    sftp: &SftpSession,
    command: SftpCommand,
    cwd: &Mutex<Option<String>>,
    transfer: &Transfer,
) -> Result<SftpResponse> {
    match command {
        SftpCommand::List(path) => {
            let parent = sftp
                .canonicalize(if path.is_empty() || path == "~" {
                    "."
                } else {
                    &path
                })
                .await?;
            ensure!(
                parent.starts_with('/') && !parent.contains('\0'),
                "Invalid SFTP working directory"
            );
            let entries = remote_entries(sftp, &parent).await?;
            *cwd.lock()
                .map_err(|_| anyhow!("SFTP directory unavailable"))? = Some(parent);
            return Ok(SftpResponse::Entries(entries));
        }
        SftpCommand::Read(path) => return read_file(sftp, &path, None).await,
        SftpCommand::ReopenPreview { path, kind } => {
            // A remembered path is not permission to follow a new symlink.
            ensure!(
                path.starts_with('/') && sftp.canonicalize(&path).await? == path,
                "The remote path has changed. Open it from Files."
            );
            let meta = sftp.symlink_metadata(&path).await?;
            ensure!(meta.is_regular(), "Select a regular remote file");
            let size = meta
                .size
                .ok_or_else(|| anyhow!("Remote size unavailable"))?;
            return read_file(sftp, &path, Some((kind, size))).await;
        }
        SftpCommand::Preview {
            path,
            kind,
            listed_size,
        } => return read_file(sftp, &path, Some((kind, listed_size))).await,
        SftpCommand::SaveDocument(review) => return review.execute(session, sftp).await,
        SftpCommand::CompareFolder { .. }
        | SftpCommand::ApplyFolder(_)
        | SftpCommand::ObserveDocument(_) => {
            anyhow::bail!("Use the originating SSH queue to check the file")
        }
        // Never let the local inline editor's Write variant become an
        // unreviewed remote replacement. New files use exclusive Upload.
        SftpCommand::Write { .. } => anyhow::bail!("Use a reviewed save for remote files"),
        SftpCommand::Mkdir(path) => sftp.create_dir(path).await?,
        SftpCommand::Delete(_) => anyhow::bail!("Use the original file queue"),
        SftpCommand::RemoveFile(path) => sftp.remove_file(path).await?,
        SftpCommand::Rmdir(path) => sftp.remove_dir(path).await?,
        SftpCommand::Rename { from, to } => {
            transfer::ensure_absent(sftp, &to).await?;
            // Standard SFTP v3 RENAME, not the replacing posix-rename extension.
            sftp.rename(from, to).await?;
        }
        SftpCommand::UploadFolder { local, remote } => {
            transfer
                .folder(sftp, &local, &remote, cwd, Some(backend.upload_rules()?))
                .await?;
        }
        SftpCommand::DownloadFolder { local, remote } => {
            transfer.folder(sftp, &local, &remote, cwd, None).await?;
        }
        SftpCommand::SyncFolder { local, remote } => {
            return transfer
                .sync(sftp, &local, &remote, cwd, backend.upload_rules()?)
                .await;
        }
        SftpCommand::Compress { .. } | SftpCommand::Extract { .. } => {
            anyhow::bail!("Use the original file queue")
        }
        SftpCommand::Upload { local, remote } => {
            transfer.upload(sftp, &local, &remote).await?;
        }
        SftpCommand::Download { remote, local } => {
            transfer.download(sftp, &remote, &local).await?;
        }
    }
    Ok(SftpResponse::Done)
}
