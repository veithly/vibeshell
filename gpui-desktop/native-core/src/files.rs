//! One serialized SFTP request queue per panel. An operation is always bound
//! to its originating, connected session, never a shell command or a fallback
//! to a different host.
use crate::backend::{runtime, Backend};
use crate::local_shell::LocalShellState;
use crate::session::{session::DocumentEndpoint, SessionState};
use crate::sftp::helpers::{join_remote_child, validate_remote_entry_name};
use anyhow::{anyhow, ensure, Result};
use russh_sftp::client::SftpSession;
mod document;
mod observation;
mod transfer;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    path::PathBuf,
    sync::{mpsc, Arc, Mutex, OnceLock},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc as queue,
};
pub use transfer::Transfer;

pub(super) const EDIT_LIMIT: usize = 1024 * 1024;

pub enum SftpCommand {
    List(String),
    Read(String),
    Write { path: String, data: Vec<u8> },
    SaveDocument(document::SaveRequest),
    ObserveDocument(observation::Request),
    Mkdir(String),
    Rename { from: String, to: String },
    RemoveFile(String),
    Rmdir(String),
    Upload { local: PathBuf, remote: String },
    Download { remote: String, local: PathBuf },
    UploadFolder { local: PathBuf, remote: String },
    DownloadFolder { remote: String, local: PathBuf },
}

#[derive(Debug, Clone)]
pub struct SftpEntry {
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
    Data(Vec<u8>),
    Done,
    InPlaceReview,
    SaveUnconfirmed(String),
}

type Response = Result<SftpResponse, String>;
type Request = (SftpCommand, mpsc::Sender<Response>, Transfer);

#[derive(Clone)]
pub struct Sftp {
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
            endpoint: Arc::default(),
            sender,
            local: Arc::default(),
            cwd: Arc::default(),
        };
        let cwd = panel.cwd.clone();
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
                while let Some((command, reply, transfer)) = queue.recv().await {
                    if shells.get_session(&id).await.is_none()
                        || shell.get_state().await != LocalShellState::Running
                    {
                        let _ = reply.send(Err("Local session closed".into()));
                        break;
                    }
                    let cwd = cwd.clone();
                    let start = start.clone();
                    let result = tokio::task::spawn_blocking(move || {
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
            while let Some((command, reply, transfer)) = queue.recv().await {
                let result = async {
                    let session = sessions
                        .get(&id)
                        .await
                        .ok_or_else(|| anyhow!("SSH session closed"))?;
                    ensure!(
                        session.get_state().await == SessionState::Connected,
                        "SSH session disconnected"
                    );
                    if let Some(identity) = session.document_endpoint.as_ref() {
                        endpoint.get_or_init(|| identity.clone());
                    }
                    let command = match command {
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
                    let response = execute(&session, sftp, command, &cwd, &transfer).await?;
                    session.mark_activity().await;
                    Ok::<_, anyhow::Error>(response)
                }
                .await;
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
        let (reply, result) = mpsc::channel();
        self.sender
            .try_send((command, reply, transfer))
            .map_err(|e| e.to_string())?;
        Ok(result)
    }
}

async fn execute(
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
            let mut entries = Vec::new();
            for entry in sftp.read_dir(&parent).await? {
                let name = entry.file_name();
                if name == "." || name == ".." {
                    continue;
                }
                validate_remote_entry_name(&name).map_err(anyhow::Error::msg)?;
                let attr = entry.metadata();
                entries.push(SftpEntry {
                    path: join_remote_child(&parent, &name),
                    name,
                    is_dir: entry.file_type().is_dir(),
                    size: attr.len(),
                    modified: attr.mtime,
                    permissions: attr.permissions,
                });
            }
            entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
            *cwd.lock()
                .map_err(|_| anyhow!("SFTP directory unavailable"))? = Some(parent);
            return Ok(SftpResponse::Entries(entries));
        }
        SftpCommand::Read(path) => {
            let mut file = sftp.open(path).await?;
            let mut data = Vec::new();
            (&mut file)
                .take(EDIT_LIMIT as u64 + 1)
                .read_to_end(&mut data)
                .await?;
            file.shutdown().await?;
            ensure!(
                data.len() <= EDIT_LIMIT,
                "File exceeds the 1 MiB editor limit. Download it instead."
            );
            return Ok(SftpResponse::Data(data));
        }
        SftpCommand::SaveDocument(review) => return review.execute(session, sftp).await,
        SftpCommand::ObserveDocument(_) => {
            anyhow::bail!("Use the originating SSH queue to check the file")
        }
        // Never let the local inline editor's Write variant become an
        // unreviewed remote replacement. New files use exclusive Upload.
        SftpCommand::Write { .. } => anyhow::bail!("Use a reviewed save for remote files"),
        SftpCommand::Mkdir(path) => sftp.create_dir(path).await?,
        SftpCommand::RemoveFile(path) => sftp.remove_file(path).await?,
        SftpCommand::Rmdir(path) => sftp.remove_dir(path).await?,
        SftpCommand::Rename { from, to } => {
            transfer::ensure_absent(sftp, &to).await?;
            // Standard SFTP v3 RENAME, not the replacing posix-rename extension.
            sftp.rename(from, to).await?;
        }
        SftpCommand::UploadFolder { local, remote } => {
            transfer.folder(sftp, &local, &remote, cwd, true).await?;
        }
        SftpCommand::DownloadFolder { local, remote } => {
            transfer.folder(sftp, &local, &remote, cwd, false).await?;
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
