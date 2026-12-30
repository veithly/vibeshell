//! Validate the reviewed listing on the owning SFTP channel, then use one
//! non-interactive exec request. Never return arbitrary tool output to the UI.
use super::*;
use crate::archive::{build_compress_command, build_extract_command};
use russh_sftp::{client::error::Error, protocol::StatusCode};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveOutcome {
    Succeeded,
    Failed(i32),
    /// A reviewed input or the proposed output did not pass preflight.
    Changed,
    Skipped,
    /// Submission was possible, but we have no authoritative exit status.
    Unconfirmed,
}

fn child(directory: &str, name: &str, path: &str) -> bool {
    validate_remote_entry_name(name).is_ok()
        && join_remote_child(directory, name) == path
        && !path.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

async fn verify_source(
    sftp: &SftpSession,
    directory: &str,
    entry: &SftpEntry,
) -> Result<(), ArchiveOutcome> {
    use ArchiveOutcome::*;
    let kind = entry.permissions.unwrap_or_default() & 0o170000;
    if !child(directory, &entry.name, &entry.path)
        || (kind != 0 && kind != if entry.is_dir { 0o040000 } else { 0o100000 })
    {
        return Err(Changed);
    }
    let attrs = match sftp.symlink_metadata(&entry.path).await {
        Ok(attrs) => attrs,
        Err(Error::Status(status))
            if matches!(
                status.status_code,
                StatusCode::NoSuchFile | StatusCode::PermissionDenied
            ) =>
        {
            return Err(Changed)
        }
        // A transport fault is not a failure of just this entry.
        Err(_) => return Err(Skipped),
    };
    let matches = if entry.is_dir {
        attrs.is_dir()
    } else {
        attrs.is_regular()
            && attrs.size == Some(entry.size)
            && entry
                .modified
                .is_none_or(|mtime| attrs.mtime == Some(mtime))
    };
    matches.then_some(()).ok_or(Changed)
}

pub(super) async fn execute(
    action: SftpCommand,
    directory: &str,
    listing: &AtomicU64,
    sftp: &SftpSession,
    session: &crate::session::Session,
    connected: impl std::ops::AsyncFnOnce() -> bool,
) -> ArchiveOutcome {
    use ArchiveOutcome::*;
    let (revision, entries, output, command) = match action {
        SftpCommand::Compress {
            revision,
            entries,
            archive_path,
            format,
        } => {
            let name = archive_path.rsplit('/').next().unwrap_or_default();
            if !child(directory, name, &archive_path) || !name.ends_with(&format!(".{format}")) {
                return Changed;
            }
            let paths = entries.iter().map(|e| e.path.clone()).collect::<Vec<_>>();
            let command = build_compress_command(&paths, &archive_path, &format);
            (revision, entries, Some(archive_path), command)
        }
        SftpCommand::Extract { revision, entry } if !entry.is_dir => {
            let command = build_extract_command(&entry.path, directory);
            (revision, vec![entry], None, command)
        }
        _ => return Skipped,
    };
    let Ok(command) = command else { return Changed };
    let current = || listing.load(Ordering::Acquire) == revision;
    if !current() || !matches!(sftp.canonicalize(directory).await, Ok(path) if path == directory) {
        return Skipped;
    }
    for entry in &entries {
        if !current() {
            return Skipped;
        }
        if let Err(outcome) = verify_source(sftp, directory, entry).await {
            return outcome;
        }
    }
    if let Some(path) = output {
        if transfer::ensure_absent(sftp, &path).await.is_err() {
            return Changed;
        }
    }
    if !connected().await || !current() {
        return Skipped;
    }

    // A normal text exec treats a missing exit status as success. Archive
    // writes instead need the numeric status, including -1 (not received).
    const LIMIT: usize = 8 * 1024 * 1024;
    let result = if let Some(target) = session.teleport_target().await {
        if !current() {
            return Skipped;
        }
        target
            .exec(&command, None, Duration::from_secs(60), LIMIT)
            .await
    } else if let Some(client) = session.get_ssh_client().await {
        let attempted = AtomicBool::new(false);
        let result = client
            .exec_checked_with_limits(&command, None, Duration::from_secs(300), LIMIT, &|| {
                ensure!(current(), "File listing changed");
                attempted.store(true, Ordering::Release);
                Ok(())
            })
            .await;
        if !attempted.load(Ordering::Acquire) {
            return Skipped;
        }
        result
    } else {
        return Skipped;
    };
    match result.map(|r| r.exit_code) {
        Ok(0) => Succeeded,
        Ok(status) if status > 0 => Failed(status),
        _ => Unconfirmed,
    }
}
