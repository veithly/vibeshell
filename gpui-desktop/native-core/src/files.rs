//! One serialized SFTP request queue per panel. An operation is always bound
//! to its originating, connected session, never a shell command or a fallback
//! to a different host.
use crate::backend::{runtime, Backend};
use crate::local_shell::LocalShellState;
use crate::session::SessionState;
use crate::sftp::helpers::{
    join_remote_child, validate_remote_entry_name, write_remote_file_with_options,
    WriteRemoteFileOptions,
};
use anyhow::{anyhow, ensure, Result};
use russh_sftp::{
    client::{error::Error, SftpSession},
    protocol::{OpenFlags, StatusCode},
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    path::PathBuf,
    sync::{mpsc, Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc as queue,
};

pub(super) const EDIT_LIMIT: usize = 1024 * 1024;

pub enum SftpCommand {
    List(String),
    Read(String),
    Write { path: String, data: Vec<u8> },
    Mkdir(String),
    Rename { from: String, to: String },
    RemoveFile(String),
    Rmdir(String),
    Upload { local: PathBuf, remote: String },
    Download { remote: String, local: PathBuf },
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
}

type Response = Result<SftpResponse, String>;
type Request = (SftpCommand, mpsc::Sender<Response>);

#[derive(Clone)]
pub struct Sftp {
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
            sender,
            local: Arc::default(),
            cwd: Arc::default(),
        };
        let cwd = panel.cwd.clone();
        let local = panel.local.clone();
        let shells = self.local.clone();
        let sessions = self.sessions.clone();
        let id = id.to_owned();
        runtime()?.spawn(async move {
            // Classify exactly once. An unknown or disconnected SSH session
            // must never turn into a local filesystem capability.
            if let Some(shell) = shells.get_session(&id).await {
                local.store(true, Ordering::Release);
                let start = shell.get_info().await.cwd;
                while let Some((command, reply)) = queue.recv().await {
                    if shells.get_session(&id).await.is_none()
                        || shell.get_state().await != LocalShellState::Running
                    {
                        let _ = reply.send(Err("Local session closed".into()));
                        break;
                    }
                    let cwd = cwd.clone();
                    let start = start.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        crate::local_files::execute(command, &cwd, start)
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
            while let Some((command, reply)) = queue.recv().await {
                let result = async {
                    let session = sessions
                        .get(&id)
                        .await
                        .ok_or_else(|| anyhow!("SSH session closed"))?;
                    ensure!(
                        session.get_state().await == SessionState::Connected,
                        "SSH session disconnected"
                    );
                    let sftp = match &channel {
                        Some(active) => active,
                        None => channel.insert(session.open_sftp_session().await?),
                    };
                    let response = execute(sftp, command, &cwd).await?;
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
    /// Valid after the initial List request resolves.
    pub fn is_local(&self) -> bool {
        self.local.load(Ordering::Acquire)
    }

    pub fn cwd(&self) -> Option<String> {
        self.cwd.lock().ok()?.clone()
    }

    pub fn request(&self, command: SftpCommand) -> Result<mpsc::Receiver<Response>, String> {
        let (reply, result) = mpsc::channel();
        self.sender
            .try_send((command, reply))
            .map_err(|e| e.to_string())?;
        Ok(result)
    }
}

async fn execute(
    sftp: &SftpSession,
    command: SftpCommand,
    cwd: &Mutex<Option<String>>,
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
        SftpCommand::Write { path, data } => {
            ensure!(
                data.len() <= EDIT_LIMIT,
                "Content exceeds the 1 MiB editor limit"
            );
            write_remote_file_with_options(
                sftp,
                &path,
                &data,
                WriteRemoteFileOptions {
                    create_parent_dirs: false,
                    overwrite: true,
                },
            )
            .await
            .map_err(anyhow::Error::msg)?;
        }
        SftpCommand::Mkdir(path) => sftp.create_dir(path).await?,
        SftpCommand::RemoveFile(path) => sftp.remove_file(path).await?,
        SftpCommand::Rmdir(path) => sftp.remove_dir(path).await?,
        SftpCommand::Rename { from, to } => {
            match sftp.symlink_metadata(&to).await {
                Ok(_) => anyhow::bail!("Destination exists"),
                Err(Error::Status(status)) if status.status_code == StatusCode::NoSuchFile => {}
                Err(e) => return Err(e.into()),
            }
            // Standard SFTP v3 RENAME, not the replacing posix-rename extension.
            sftp.rename(from, to).await?;
        }
        SftpCommand::Upload { local, remote } => {
            let mut source = tokio::fs::File::open(local).await?;
            let stat = source.metadata().await?;
            ensure!(stat.is_file(), "Select a regular file");
            let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
            let mut target = sftp.open_with_flags(remote, flags).await?;
            let copied = tokio::io::copy(&mut source, &mut target).await?;
            target.shutdown().await?;
            ensure!(copied == stat.len(), "Source changed during upload");
        }
        SftpCommand::Download { remote, local } => {
            let mut source = sftp.open(remote).await?;
            let expected = source.metadata().await.ok().and_then(|m| m.size);
            let parent = local
                .parent()
                .ok_or_else(|| anyhow!("Missing destination directory"))?;
            let partial = tempfile::NamedTempFile::new_in(parent)?;
            let mut target = tokio::fs::File::from_std(partial.reopen()?);
            let copied = tokio::io::copy(&mut source, &mut target).await?;
            target.flush().await?;
            drop(target);
            source.shutdown().await?;
            ensure!(expected.is_none_or(|n| n == copied), "Incomplete download");
            partial.persist_noclobber(local)?;
        }
    }
    Ok(SftpResponse::Done)
}
