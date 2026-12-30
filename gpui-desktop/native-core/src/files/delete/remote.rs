use super::{Issue, Kind, Node, Stamp};
use russh_sftp::{
    client::{error::Error, SftpSession},
    protocol::StatusCode,
};

fn problem(error: Error) -> Issue {
    match error {
        Error::Status(s) => match s.status_code {
            StatusCode::NoSuchFile => Issue::Changed,
            StatusCode::PermissionDenied => Issue::Denied,
            StatusCode::NoConnection | StatusCode::ConnectionLost => Issue::Unavailable,
            _ => Issue::Failed,
        },
        _ => Issue::Unavailable,
    }
}

pub(super) async fn stat(sftp: &SftpSession, path: &str) -> Result<Stamp, Issue> {
    let attr = sftp.symlink_metadata(path).await.map_err(problem)?;
    let kind = match attr.permissions.map(|m| m & 0o170000) {
        Some(0o040000) => Kind::Folder,
        Some(0o100000) => Kind::File,
        Some(0o120000) => Kind::Link,
        _ => return Err(Issue::Unsafe),
    };
    if kind == Kind::Folder && sftp.canonicalize(path).await.map_err(problem)? != path {
        return Err(Issue::Changed);
    }
    Ok(Stamp {
        kind,
        identity: None,
        size: attr.len(),
        modified: attr.mtime,
        mode: attr.permissions,
    })
}

pub(super) async fn names(
    sftp: &SftpSession,
    path: &str,
    limit: usize,
) -> Result<Vec<String>, Issue> {
    let mut names = Vec::new();
    let entries = tokio::time::timeout(std::time::Duration::from_secs(30), sftp.read_dir(path))
        .await
        .map_err(|_| Issue::Unavailable)?
        .map_err(problem)?;
    for entry in entries {
        if names.len() >= limit {
            return Err(Issue::Limit);
        }
        names.push(entry.file_name());
    }
    Ok(names)
}

pub(super) async fn verify(sftp: &SftpSession, node: &Node, parent: &Stamp) -> Result<(), Issue> {
    let (dir, _) = node.path.rsplit_once('/').ok_or(Issue::Unsafe)?;
    let dir = if dir.is_empty() { "/" } else { dir };
    if !node.matches(&stat(sftp, &node.path).await?)
        || !stat(sftp, dir).await?.same_directory(parent)
    {
        return Err(Issue::Changed);
    }
    Ok(())
}

pub(super) async fn remove(sftp: &SftpSession, node: &Node) -> Result<(), Issue> {
    // SFTP v3 has no relative unlink or CAS. Never retry a lost reply, or
    // fall back to a different operation after the server rejects one.
    let result = if node.stamp.kind == Kind::Folder {
        sftp.remove_dir(&node.path).await
    } else {
        sftp.remove_file(&node.path).await
    };
    result.map_err(|error| match problem(error) {
        Issue::Unavailable => Issue::Unconfirmed,
        issue => issue,
    })
}
