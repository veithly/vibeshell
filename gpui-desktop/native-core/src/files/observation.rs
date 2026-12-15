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

pub struct Request {
    session_id: String,
    endpoint: DocumentEndpoint,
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
            session_id,
            endpoint,
            profile,
            path,
            deadline: Instant::now() + Duration::from_secs(20),
        })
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
        tokio::time::timeout_at(self.deadline.into(), self.read(backend, session))
            .await
            .context("Remote file check timed out")?
    }

    async fn check(&self, backend: &Backend, session: &Session) -> Result<()> {
        ensure!(
            session.id == self.session_id
                && session.document_endpoint.as_ref() == Some(&self.endpoint)
                && session.document_route_revision.get() == Some(&self.profile.revision)
                && self.endpoint.profile_id == self.profile.id
                && session.get_state().await == SessionState::Connected
                && session.container.is_none()
                && self.endpoint.teleport_proxy.is_none()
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
        let bytes = read_regular(&raw, &self.path).await?;
        self.check(backend, session).await?;
        ensure!(
            session
                .get_ssh_handle_arc()
                .await
                .is_some_and(|live| Arc::ptr_eq(&live, &transport)),
            "Original transport changed during the file check"
        );
        Ok(SftpResponse::Data(bytes))
    }
}

async fn fixed_path(raw: &Raw, path: &str) -> Result<()> {
    let names = raw.realpath(path).await?.files;
    ensure!(
        names.len() == 1 && names[0].filename == path,
        "Original SFTP path changed"
    );
    Ok(())
}

async fn read_regular(raw: &Raw, path: &str) -> Result<Vec<u8>> {
    fixed_path(raw, path).await?;
    let before = raw.lstat(path).await?.attrs;
    ensure!(
        document::regular(&before),
        "Expected the original regular file"
    );
    let size = before
        .size
        .filter(|size| *size <= EDIT_LIMIT as u64)
        .context("Remote file size unavailable or above 1 MiB")?;
    let handle = raw
        .open(path, OpenFlags::READ, FileAttributes::empty())
        .await?
        .handle;
    let result = async {
        ensure!(document::same_meta(&before, &raw.fstat(&handle).await?.attrs), "Remote file changed during check");
        let mut bytes = Vec::with_capacity(size as usize);
        while (bytes.len() as u64) < size {
            let length = (size - bytes.len() as u64).min(32 * 1024) as u32;
            let chunk = raw.read(&handle, bytes.len() as u64, length).await?.data;
            ensure!(!chunk.is_empty() && chunk.len() <= length as usize, "Remote file changed during check");
            bytes.extend_from_slice(&chunk);
        }
        ensure!(
            matches!(raw.read(&handle, size, 1).await, Err(Error::Status(status)) if status.status_code == StatusCode::Eof),
            "Remote file length changed during check"
        );
        ensure!(document::same_meta(&before, &raw.fstat(&handle).await?.attrs), "Remote file changed during check");
        Ok::<_, anyhow::Error>(bytes)
    }.await;
    let closed = raw.close(handle).await;
    let bytes = result?;
    closed?;
    ensure!(
        document::same_meta(&before, &raw.lstat(path).await?.attrs),
        "Remote file changed during check"
    );
    fixed_path(raw, path).await?;
    Ok(bytes)
}
