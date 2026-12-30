//! Copy to a private sibling, then publish without replacing any destination.
//! Cancel may win up to (but not during) that final filesystem operation.
use crate::sftp::helpers::validate_remote_entry_name;
use anyhow::{anyhow, bail, ensure, Context, Result};
use russh_sftp::{
    client::{error::Error, SftpSession},
    protocol::{FileAttributes, OpenFlags, StatusCode},
};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicU64, AtomicU8, Ordering},
        Arc,
    },
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub(super) mod folder;

const COPYING: u8 = 0;
const CANCELED: u8 = 1;
const PUBLISHING: u8 = 2;
const CHUNK: usize = 64 * 1024;

#[derive(Default)]
struct State {
    phase: AtomicU8,
    copied: AtomicU64,
    total: AtomicU64,
    child: std::sync::Mutex<Option<Transfer>>,
}

/// One control per request, independent of which tab has focus. Canceling a
/// file prevents publication unless already committed to the final rename.
/// For folders this also stops subsequent items; prior copies are retained.
#[derive(Clone, Default)]
pub struct Transfer(Arc<State>);

impl Transfer {
    pub fn cancel(&self) -> bool {
        if !self.transition(CANCELED) {
            return false;
        }
        if let Ok(active) = self.0.child.lock() {
            if let Some(file) = active.as_ref() {
                file.cancel();
            }
        }
        true
    }

    pub fn canceled(&self) -> bool {
        self.0.phase.load(Ordering::Acquire) == CANCELED
    }

    pub fn publishing(&self) -> bool {
        self.0.phase.load(Ordering::Acquire) == PUBLISHING
    }

    pub fn progress(&self) -> (u64, u64) {
        let child = self.0.child.lock().ok();
        let pending = child
            .as_deref()
            .and_then(|slot| slot.as_ref())
            .map_or(0, |file| file.0.copied.load(Ordering::Acquire));
        (
            self.0
                .copied
                .load(Ordering::Acquire)
                .saturating_add(pending),
            self.0.total.load(Ordering::Acquire),
        )
    }

    fn transition(&self, phase: u8) -> bool {
        self.0
            .phase
            .compare_exchange(COPYING, phase, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn publish(&self) -> Result<()> {
        ensure!(self.transition(PUBLISHING), "Transfer canceled");
        Ok(())
    }

    fn check(&self) -> Result<()> {
        ensure!(!self.canceled(), "Transfer canceled");
        Ok(())
    }

    async fn copy(
        &self,
        mut source: impl AsyncRead + Unpin,
        mut target: impl AsyncWrite + Unpin,
        expected: u64,
    ) -> Result<()> {
        self.0.total.store(expected, Ordering::Release);
        let mut buf = vec![0; CHUNK];
        let mut copied = 0;
        loop {
            self.check()?;
            let n = source.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            ensure!(n as u64 <= expected - copied, "Source grew during transfer");
            target.write_all(&buf[..n]).await?;
            copied += n as u64;
            self.0.copied.store(copied, Ordering::Release);
        }
        ensure!(copied == expected, "Incomplete transfer");
        target.flush().await?;
        Ok(())
    }

    pub(crate) fn local_copy(&self, source: &Path, target: &Path) -> Result<()> {
        use std::io::{Read, Write};

        self.check()?;
        ensure!(
            std::fs::symlink_metadata(source)?.is_file(),
            "Select a regular file"
        );
        let mut input = std::fs::File::open(source)?;
        let initial = input.metadata()?;
        ensure!(initial.is_file(), "Select a regular file");
        let expected = initial.len();
        self.0.total.store(expected, Ordering::Release);
        let parent = target
            .parent()
            .ok_or_else(|| anyhow!("Missing destination directory"))?;
        let mut partial = tempfile::NamedTempFile::new_in(parent)?;
        let mut buf = vec![0; CHUNK];
        let mut copied = 0;
        loop {
            self.check()?;
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            ensure!(n as u64 <= expected - copied, "Source grew during copy");
            partial.write_all(&buf[..n])?;
            copied += n as u64;
            self.0.copied.store(copied, Ordering::Release);
        }
        ensure!(
            copied == expected && unchanged(&initial, &input.metadata()?),
            "Source changed during copy"
        );
        partial.flush()?;
        self.publish()?;
        partial.persist_noclobber(target)?;
        Ok(())
    }

    pub(super) async fn upload(
        &self,
        sftp: &SftpSession,
        local: &Path,
        remote: &str,
    ) -> Result<()> {
        self.check()?;
        let (parent, name) = remote
            .rsplit_once('/')
            .ok_or_else(|| anyhow!("Missing remote directory"))?;
        validate_remote_entry_name(name).map_err(anyhow::Error::msg)?;
        ensure!(
            remote.starts_with('/') && !remote.contains('\0'),
            "Invalid remote destination"
        );
        ensure!(
            tokio::fs::symlink_metadata(local).await?.is_file(),
            "Select a regular file"
        );
        let mut source = tokio::fs::File::open(local).await?;
        let initial = source.metadata().await?;
        ensure!(initial.is_file(), "Select a regular file");
        ensure_absent(sftp, remote).await?;

        let staged = format!("{parent}/.vibeshell-{}.part", uuid::Uuid::new_v4());
        let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(0o600);
        // Only attempt REMOVE after an acknowledged exclusive OPEN. Never
        // clean up the destination, even if a RENAME reply is lost.
        let mut target = sftp
            .open_with_flags_and_attributes(&staged, flags, attrs)
            .await
            .with_context(|| format!("Could not create upload staging file {staged}"))?;
        let result = async {
            let copied = self.copy(&mut source, &mut target, initial.len()).await;
            let closed = target.shutdown().await;
            copied?;
            closed.context("Could not close staged upload")?;
            self.check()?;
            ensure!(
                unchanged(&initial, &source.metadata().await?),
                "Source changed during upload"
            );
            let stat = sftp.symlink_metadata(&staged).await?;
            ensure!(
                stat.size == Some(initial.len()) && !stat.is_symlink(),
                "Incomplete staged upload"
            );
            ensure_absent(sftp, remote).await?;
            self.publish()?;
            // Standard SFTP v3 RENAME must reject competing destinations.
            // Never use posix-rename, delete the old name, or retry in place.
            sftp.rename(&staged, remote)
                .await
                .context("Upload publication not confirmed; refresh before retrying")?;
            Ok::<(), anyhow::Error>(())
        }
        .await;
        if let Err(error) = result {
            match sftp.remove_file(&staged).await {
                Ok(()) => {}
                Err(Error::Status(s)) if s.status_code == StatusCode::NoSuchFile => {}
                Err(cleanup) => {
                    bail!("{error:#}. Could not confirm cleanup of {staged}: {cleanup}")
                }
            }
            return Err(error);
        }
        Ok(())
    }

    pub(super) async fn download(
        &self,
        sftp: &SftpSession,
        remote: &str,
        local: &Path,
    ) -> Result<()> {
        self.check()?;
        let parent = local
            .parent()
            .ok_or_else(|| anyhow!("Missing destination directory"))?;
        let mut source = sftp.open(remote).await?;
        let initial = match source.metadata().await {
            Ok(m) => m,
            Err(Error::Status(s)) if s.status_code == StatusCode::OpUnsupported => {
                sftp.metadata(remote).await?
            }
            Err(e) => return Err(e.into()),
        };
        let size = initial
            .size
            .ok_or_else(|| anyhow!("Cannot verify download size"))?;
        let partial = tempfile::NamedTempFile::new_in(parent)?;
        let mut target = tokio::fs::File::from_std(partial.reopen()?);
        let copied = self.copy(&mut source, &mut target, size).await;
        let closed = source.shutdown().await;
        drop(target);
        copied?;
        closed?;
        self.publish()?;
        partial.persist_noclobber(local)?;
        Ok(())
    }
}

fn unchanged(initial: &std::fs::Metadata, now: &std::fs::Metadata) -> bool {
    now.len() == initial.len() && now.modified().ok() == initial.modified().ok()
}

pub(super) async fn ensure_absent(sftp: &SftpSession, path: &str) -> Result<()> {
    match sftp.symlink_metadata(path).await {
        Ok(_) => bail!("Destination exists"),
        Err(Error::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(()),
        Err(e) => Err(e.into()),
    }
}
