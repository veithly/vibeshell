//! A reviewed document save is a single serialized request on the original
//! authenticated session. SFTP v3 has no compare-and-swap. Never unlink or
//! move the old file first, retry a failed publication, or silently truncate.
use super::{SftpResponse, EDIT_LIMIT};
use crate::{
    session::{Session, SessionState},
    sftp::helpers::validate_remote_entry_name,
};
use anyhow::{bail, ensure, Context, Result};
use russh_sftp::{
    client::{RawSftpSession as Raw, SftpSession},
    protocol::{FileAttributes as Attrs, OpenFlags, Packet, StatusCode},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

pub(super) const RENAME: &str = "posix-rename@openssh.com";
pub(super) const SYNC: &str = "fsync@openssh.com";
const CHUNK: usize = 32 * 1024;
const CHANGED: &str = "Remote file changed. Your edits are intact; nothing was overwritten.";
const UNCONFIRMED: &str = "SFTP save not confirmed. Check the remote file before retrying.";

pub(super) fn regular(attrs: &Attrs) -> bool {
    // Do not infer regular files just from one mode bit (symlinks share it).
    attrs.permissions.is_some_and(|p| p & 0o170000 == 0o100000)
}

pub(super) fn same_meta(left: &Attrs, right: &Attrs) -> bool {
    left.permissions == right.permissions
        && left.uid == right.uid
        && left.gid == right.gid
        && left.size == right.size
        && left.mtime == right.mtime
}

/// Check both the named object and the opened handle before and after reading.
/// Reads are exact and bounded regardless of metadata supplied by the server.
async fn verify(raw: &Raw, path: &str, expected: &[u8]) -> Result<Attrs> {
    let attrs = raw.lstat(path).await?.attrs;
    ensure!(
        regular(&attrs),
        "Remote save requires a regular file, not a link."
    );
    ensure!(attrs.size == Some(expected.len() as u64), CHANGED);
    let handle = raw
        .open(path, OpenFlags::READ, Attrs::empty())
        .await?
        .handle;
    let result = async {
        ensure!(same_meta(&attrs, &raw.fstat(&handle).await?.attrs), CHANGED);
        let mut n = 0;
        while n < expected.len() {
            let size = CHUNK.min(expected.len() - n);
            let bytes = raw.read(&handle, n as u64, size as u32).await?.data;
            ensure!(
                !bytes.is_empty() && bytes.len() <= size && expected[n..].starts_with(&bytes),
                CHANGED
            );
            n += bytes.len();
        }
        ensure!(same_meta(&attrs, &raw.fstat(&handle).await?.attrs), CHANGED);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let closed = raw.close(handle).await;
    result?;
    closed?;
    ensure!(same_meta(&attrs, &raw.lstat(path).await?.attrs), CHANGED);
    Ok(attrs)
}

pub(super) fn payload(staged: &str, destination: &str) -> Vec<u8> {
    // OpenSSH's extension takes two SSH strings, i.e. network-order byte
    // lengths followed by the unmodified UTF-8 path bytes.
    let mut data = Vec::new();
    for path in [staged, destination] {
        data.extend_from_slice(&(path.len() as u32).to_be_bytes());
        data.extend_from_slice(path.as_bytes());
    }
    data
}

/// Deadline starts at the review click, not when the queued job reaches the
/// front. A timed-out review cannot enqueue a new rename or resize.
/// Packets already submitted may arrive late; never retry them automatically.
pub struct SaveRequest {
    path: String,
    expected: Vec<u8>,
    data: Vec<u8>,
    in_place: bool,
    deadline: std::time::Instant,
}

impl super::SftpCommand {
    /// Remote only. In-place mode requires a distinct risk confirmation.
    pub fn reviewed_document(
        path: String,
        expected: Vec<u8>,
        data: Vec<u8>,
        in_place: bool,
    ) -> Self {
        Self::SaveDocument(SaveRequest {
            path,
            expected,
            data,
            in_place,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(90),
        })
    }

    pub fn save_deadline(&self) -> Option<std::time::Instant> {
        match self {
            Self::SaveDocument(request) => Some(request.deadline),
            _ => None,
        }
    }
}

fn current(deadline: std::time::Instant) -> Result<()> {
    ensure!(
        std::time::Instant::now() < deadline,
        "Save review expired. Review again before saving."
    );
    Ok(())
}

impl SaveRequest {
    pub(super) async fn execute(
        self,
        session: &Session,
        sftp: &SftpSession,
    ) -> Result<SftpResponse> {
        current(self.deadline)?;
        ensure!(self.expected != self.data, "No changes to save");
        let mut may_have_published = false;
        // The future owns the staging channel. On timeout it is dropped, not
        // detached. An already sent publication may have lost its reply.
        let result = tokio::time::timeout_at(
            self.deadline.into(),
            save(session, sftp, &self, &mut may_have_published),
        )
        .await
        .context("SFTP save timeout. Check for any leftover .vibeshell-*.part file.")
        .and_then(|result| result);
        match result {
            Err(error) if may_have_published => Ok(SftpResponse::SaveUnconfirmed(format!(
                "{UNCONFIRMED} {error:#}"
            ))),
            result => result,
        }
    }
}

async fn save(
    session: &Session,
    sftp: &SftpSession,
    request: &SaveRequest,
    may_have_published: &mut bool,
) -> Result<SftpResponse> {
    let path = request.path.as_str();
    let expected = request.expected.as_slice();
    let edited = request.data.as_slice();
    let deadline = request.deadline;
    ensure!(session.container.is_none(), "Container SFTP is unavailable");
    ensure!(
        path.starts_with('/')
            && path.len() <= 32768
            && !path.chars().any(char::is_control)
            && !path.split('/').any(|part| matches!(part, "." | "..")),
        "Invalid remote file path"
    );
    let (parent, leaf) = path.rsplit_once('/').expect("absolute path");
    validate_remote_entry_name(leaf).map_err(anyhow::Error::msg)?;
    for bytes in [expected, edited] {
        ensure!(
            bytes.len() <= EDIT_LIMIT && !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok(),
            "Expected UTF-8 text up to 4 MiB"
        );
    }
    if request.in_place {
        return overwrite_reviewed(session, sftp, request, may_have_published).await;
    }
    // A Teleport node has only the live tsh-backed SFTP stream. Never start
    // another tsh or substitute an SSH route to obtain extension support.
    if session.teleport_target().await.is_some() {
        return Ok(SftpResponse::InPlaceReview);
    }
    let client = session
        .get_ssh_client()
        .await
        .context("SSH session closed")?;
    // russh_sftp's high-level SftpSession does not expose POSIX rename.
    // This opens a subsystem channel, not another connection or login.
    let raw = Raw::new(client.open_sftp_channel().await?.into_stream());
    let version = raw.init().await?;
    let supported = |name: &str| version.extensions.get(name).is_some_and(|v| v == "1");
    if version.version != 3 || !supported(RENAME) {
        return Ok(SftpResponse::InPlaceReview);
    }
    let original = verify(&raw, path, expected).await?;
    let mode = original
        .permissions
        .context("Cannot preserve remote mode")?;
    ensure!(
        original.uid.is_some() && original.gid.is_some() && mode & 0o7000 == 0 && mode & 0o200 != 0,
        "Cannot safely replace a read-only, special-mode, or unknown-owner file."
    );
    let staged = format!("{parent}/.vibeshell-{}.part", uuid::Uuid::new_v4());
    let mut attrs = Attrs::empty();
    attrs.permissions = Some(0o600);
    current(deadline)?;
    let handle = raw
        .open(
            &staged,
            OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
            attrs,
        )
        .await
        .with_context(|| format!("Could not confirm exclusive creation of {staged}"))?
        .handle;
    let prepared = async {
        let initial = raw.fstat(&handle).await?.attrs;
        ensure!(
            regular(&initial)
                && initial.uid == original.uid
                && initial.gid == original.gid
                && initial.permissions.is_some_and(|m| m & 0o7077 == 0),
            "Staged file ownership, group or privacy could not be verified."
        );
        for (n, bytes) in edited.chunks(CHUNK).enumerate() {
            raw.write(&handle, (n * CHUNK) as u64, bytes.to_vec())
                .await?;
        }
        if mode & 0o777 != 0o600 {
            let mut attrs = Attrs::empty();
            attrs.permissions = Some(mode & 0o777);
            raw.fsetstat(&handle, attrs)
                .await
                .context("Could not preserve permissions")?;
        }
        if supported(SYNC) {
            raw.fsync(&handle).await?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let closed = raw.close(handle).await;
    let verified = async {
        prepared?;
        closed.context("Could not close staged file")?;
        let staged_attrs = verify(&raw, &staged, edited)
            .await
            .context("Staged contents not confirmed")?;
        ensure!(
            staged_attrs.permissions == original.permissions
                && staged_attrs.uid == original.uid
                && staged_attrs.gid == original.gid,
            "Staged metadata did not match the original."
        );
        ensure!(
            same_meta(&original, &verify(&raw, path, expected).await?),
            CHANGED
        );
        ensure!(
            session.get_state().await == SessionState::Connected,
            "SSH session disconnected"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Err(error) = verified {
        // Only clean up our acknowledged exclusive temporary name before
        // publication. Never delete the destination or undo a lost reply.
        if raw.remove(&staged).await.is_err() {
            bail!("{error:#}. Staged edit was not published. Check staging file: {staged}");
        }
        bail!("{error:#}. Staged edit was not published.");
    }
    current(deadline)?;
    *may_have_published = true;
    match raw.extended(RENAME, payload(&staged, path)).await {
        Ok(Packet::Status(status)) if status.status_code == StatusCode::Ok => (),
        _ => bail!("Check staging file: {staged}"),
    }
    let final_attrs = verify(&raw, path, edited).await?;
    ensure!(
        final_attrs.permissions == original.permissions
            && final_attrs.uid == original.uid
            && final_attrs.gid == original.gid,
        "Published metadata did not match the original"
    );
    Ok(SftpResponse::Done)
}

async fn overwrite_reviewed(
    session: &Session,
    sftp: &SftpSession,
    request: &SaveRequest,
    may_have_published: &mut bool,
) -> Result<SftpResponse> {
    let path = request.path.as_str();
    let expected = request.expected.as_slice();
    let edited = request.data.as_slice();
    let deadline = request.deadline;
    let initial = sftp.symlink_metadata(path).await?;
    ensure!(
        regular(&initial),
        "Cannot overwrite a link or unknown file type."
    );
    // Never reopen the path for a truncating write. Verify the exact handle
    // we will edit and refuse servers lacking size changes on an open handle.
    let mut file = sftp
        .open_with_flags(path, OpenFlags::READ | OpenFlags::WRITE)
        .await?;
    ensure!(same_meta(&initial, &file.metadata().await?), CHANGED);
    let mut bytes = Vec::new();
    (&mut file)
        .take(EDIT_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    file.rewind().await?;
    ensure!(
        bytes == expected
            && same_meta(&initial, &file.metadata().await?)
            && same_meta(&initial, &sftp.symlink_metadata(path).await?),
        CHANGED
    );
    ensure!(
        session.get_state().await == SessionState::Connected,
        "SSH session disconnected"
    );
    async {
        let mut resize = Attrs::empty();
        resize.size = Some(0);
        current(deadline)?;
        *may_have_published = true;
        file.set_metadata(resize).await?;
        ensure!(
            file.metadata().await?.size == Some(0),
            "Server did not resize the checked file"
        );
        current(deadline)?;
        file.write_all(edited).await?;
        file.sync_all().await?;
        file.shutdown().await?;
        let final_attrs = sftp.symlink_metadata(path).await?;
        ensure!(
            final_attrs.permissions == initial.permissions
                && final_attrs.uid == initial.uid
                && final_attrs.gid == initial.gid
                && final_attrs.size == Some(edited.len() as u64),
            "Remote metadata verification failed"
        );
        let mut src = sftp.open(path).await?;
        bytes.clear();
        (&mut src)
            .take(EDIT_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        src.shutdown().await?;
        ensure!(bytes == edited, "Remote verification failed");
        Ok(SftpResponse::Done)
    }
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn review_deadline_cannot_restart_after_queue_delay() {
        let command = super::super::SftpCommand::reviewed_document(
            "/fixture/name".into(),
            vec![],
            b"edit".to_vec(),
            false,
        );
        let deadline = command.save_deadline().unwrap();
        assert!(current(deadline).is_ok());
        assert_eq!(command.save_deadline(), Some(deadline));
        assert!(current(std::time::Instant::now()).is_err());
    }
}
