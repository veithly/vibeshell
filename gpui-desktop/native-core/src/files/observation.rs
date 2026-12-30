//! A separate read-only observation of the original live SFTP path. It says
//! what was read now, not when a previously unacknowledged write ran.
use super::{document, Backend, SftpCommand, SftpResponse, EDIT_LIMIT};
use crate::{
    backend::Profile,
    session::{session::DocumentEndpoint, Session, SessionState},
    sftp::helpers::validate_remote_entry_name,
};
use anyhow::{ensure, Context, Result};
use russh_sftp::{
    client::{error::Error, RawSftpSession as Raw},
    protocol::{FileAttributes, OpenFlags, StatusCode},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

// Both operations require the exact reviewed, still-live transport and a
// complete regular file. Only the movie route may stream to an anonymous fd.
#[derive(Clone, Copy)]
enum Destination {
    Editor,
    Sync(u64),
    #[cfg(target_os = "macos")]
    Movie {
        listed: Option<u64>,
    },
}

#[cfg(target_os = "macos")]
#[must_use = "Dropping this token cancels the transfer"]
pub struct MovieRead {
    _cancel: tokio::sync::oneshot::Sender<()>,
}

pub struct Request {
    destination: Destination,
    #[cfg(target_os = "macos")]
    cancel: Option<tokio::sync::oneshot::Receiver<()>>,
    session_id: String,
    endpoint: Option<DocumentEndpoint>,
    profile: Profile,
    path: String,
    deadline: Instant,
}

impl SftpCommand {
    pub fn observe_document(
        session_id: String,
        endpoint: DocumentEndpoint,
        profile: Profile,
        path: String,
    ) -> Self {
        Self::ObserveDocument(Request {
            destination: Destination::Editor,
            #[cfg(target_os = "macos")]
            cancel: None,
            session_id,
            endpoint: Some(endpoint),
            profile,
            path,
            deadline: Instant::now() + Duration::from_secs(20),
        })
    }

    #[cfg(target_os = "macos")]
    pub fn stage_movie(
        session_id: String,
        endpoint: Option<DocumentEndpoint>,
        profile: Profile,
        path: String,
        listed: Option<u64>,
    ) -> (Self, MovieRead) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        (
            Self::ObserveDocument(Request {
                destination: Destination::Movie { listed },
                cancel: Some(rx),
                session_id,
                endpoint,
                profile,
                path,
                deadline: Instant::now() + super::PREVIEW_TIMEOUT,
            }),
            MovieRead { _cancel: tx },
        )
    }

    pub fn observation_deadline(&self) -> Option<Instant> {
        match self {
            Self::ObserveDocument(request) => Some(request.deadline),
            _ => None,
        }
    }
}

impl Request {
    pub(super) async fn execute(
        self,
        backend: &Backend,
        session: &Session,
    ) -> Result<SftpResponse> {
        ensure!(Instant::now() < self.deadline, "Remote file check expired");
        ensure!(
            self.path.starts_with('/')
                && self.path.len() <= 32768
                && !self.path.chars().any(char::is_control)
                && !self.path[1..]
                    .split('/')
                    .any(|part| matches!(part, "" | "." | "..")),
            "Not the original absolute SFTP path"
        );
        validate_remote_entry_name(self.path.rsplit('/').next().unwrap_or_default())
            .map_err(anyhow::Error::msg)?;
        #[cfg(target_os = "macos")]
        if let Destination::Movie { listed: Some(size) } = self.destination {
            ensure!(self.endpoint.is_some(), "Missing original SSH endpoint");
            ensure!(size <= super::MovieFile::LIMIT, "MP4 exceeds 64 MiB");
        }
        #[cfg(target_os = "macos")]
        let mut request = self;
        #[cfg(not(target_os = "macos"))]
        let request = self;
        let deadline = request.deadline;
        let read = async {
            #[cfg(target_os = "macos")]
            if let Some(cancel) = request.cancel.take() {
                return tokio::select! {
                    biased;
                    _ = cancel => anyhow::bail!("Movie cancelled"),
                    response = request.read(backend, session) => response,
                };
            }
            request.read(backend, session).await
        };
        tokio::time::timeout_at(deadline.into(), read)
            .await
            .context("Remote file check timed out")?
    }

    async fn check(&self, backend: &Backend, session: &Session) -> Result<()> {
        let endpoint = session
            .document_endpoint
            .as_ref()
            .context("Unverified SSH session")?;
        ensure!(
            session.id == self.session_id
                && self
                    .endpoint
                    .as_ref()
                    .is_none_or(|original| original == endpoint)
                && session.document_route_revision == Some(self.profile.revision)
                && endpoint.profile_id == self.profile.id
                && session.get_state().await == SessionState::Connected
                && session.container.is_none()
                && endpoint.teleport_proxy.is_none()
                && session.teleport_target().await.is_none(),
            "Original verified SSH route is unavailable"
        );
        let backend = backend.clone();
        let profile = self.profile.clone();
        tokio::task::spawn_blocking(move || backend.check_document_profile(&profile)).await??;
        Ok(())
    }

    async fn read(&self, backend: &Backend, session: &Session) -> Result<SftpResponse> {
        self.check(backend, session).await?;
        let client = session
            .get_ssh_client()
            .await
            .context("Original SSH session closed")?;
        let transport = client.session_arc();
        let raw = Raw::new(client.open_sftp_channel().await?.into_stream());
        ensure!(
            raw.init().await?.version == 3,
            "Unverified SFTP protocol version"
        );
        let (_, response) = read_regular(&raw, &self.path, self.destination).await?;
        self.check(backend, session).await?;
        ensure!(
            session
                .get_ssh_handle_arc()
                .await
                .is_some_and(|live| Arc::ptr_eq(&live, &transport)),
            "Original transport changed during the file check"
        );
        Ok(response)
    }
}

pub(super) async fn fixed_path(raw: &Raw, path: &str) -> Result<()> {
    let names = raw.realpath(path).await?.files;
    ensure!(
        names.len() == 1 && names[0].filename == path,
        "Original SFTP path changed"
    );
    Ok(())
}

pub(super) async fn snapshot(
    raw: &Raw,
    path: &str,
    limit: u64,
) -> Result<(FileAttributes, Vec<u8>)> {
    let (attrs, response) = read_regular(raw, path, Destination::Sync(limit)).await?;
    let SftpResponse::Data(bytes) = response else {
        unreachable!()
    };
    Ok((attrs, bytes))
}

async fn read_regular(
    raw: &Raw,
    path: &str,
    destination: Destination,
) -> Result<(FileAttributes, SftpResponse)> {
    fixed_path(raw, path).await?;
    let before = raw.lstat(path).await?.attrs;
    ensure!(
        document::regular(&before),
        "Expected the original regular file"
    );
    let size = before.size.context("Remote file size unavailable")?;
    enum Sink {
        Bytes(Vec<u8>),
        #[cfg(target_os = "macos")]
        Movie(super::movie::Stage),
    }
    let mut sink = match destination {
        Destination::Sync(limit) => {
            ensure!(
                size <= limit,
                "Sync review exceeds its byte limit or file changed"
            );
            Sink::Bytes(Vec::with_capacity(size as usize))
        }
        Destination::Editor => {
            ensure!(
                size <= EDIT_LIMIT as u64,
                "Remote file size unavailable or above 4 MiB"
            );
            Sink::Bytes(Vec::with_capacity(size as usize))
        }
        #[cfg(target_os = "macos")]
        Destination::Movie { listed } => {
            ensure!(path.to_ascii_lowercase().ends_with(".mp4"), "Not MP4");
            ensure!(listed.is_none_or(|n| n == size), "MP4 size changed");
            Sink::Movie(super::movie::Stage::new(size)?)
        }
    };
    let handle = raw
        .open(path, OpenFlags::READ, FileAttributes::empty())
        .await?
        .handle;
    let result = async {
        ensure!(document::same_meta(&before, &raw.fstat(&handle).await?.attrs), "Remote file changed during check");
        let mut offset = 0;
        while offset < size {
            let length = (size - offset).min(32 * 1024) as u32;
            let chunk = raw.read(&handle, offset, length).await?.data;
            ensure!(!chunk.is_empty() && chunk.len() <= length as usize, "Remote file changed during check");
            offset += chunk.len() as u64;
            match &mut sink {
                Sink::Bytes(bytes) => bytes.extend_from_slice(&chunk),
                #[cfg(target_os = "macos")]
                Sink::Movie(stage) => stage.write(&chunk)?,
            }
        }
        ensure!(
            matches!(raw.read(&handle, size, 1).await, Err(Error::Status(status)) if status.status_code == StatusCode::Eof),
            "Remote file length changed during check"
        );
        ensure!(document::same_meta(&before, &raw.fstat(&handle).await?.attrs), "Remote file changed during check");
        Ok::<_, anyhow::Error>(())
    }.await;
    let closed = raw.close(handle).await;
    result?;
    closed?;
    ensure!(
        document::same_meta(&before, &raw.lstat(path).await?.attrs),
        "Remote file changed during check"
    );
    fixed_path(raw, path).await?;
    Ok((
        before,
        match sink {
            Sink::Bytes(bytes) => SftpResponse::Data(bytes),
            #[cfg(target_os = "macos")]
            Sink::Movie(stage) => SftpResponse::Movie(stage.finish()?),
        },
    ))
}
