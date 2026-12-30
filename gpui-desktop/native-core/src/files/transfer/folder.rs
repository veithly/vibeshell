//! Bounded SFTP folder copies. Only sync merges, without replacing existing entries.
//! A folder is not a transaction: completed files remain if one item fails.
//! Never recursively delete a path on the user's behalf, even on cancellation.
use super::*;
use crate::sftp::helpers::join_remote_child;
use crate::sftp::UploadIgnoreConfig;
use std::collections::{HashSet, VecDeque};
use std::{path::PathBuf, sync::Mutex};
use tokio::fs;

mod rules;
pub(in crate::files) mod updates;

const MAX_ENTRIES: usize = 10_000;
const MAX_DEPTH: usize = 32;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Folder,
    File(u64),
}

struct Item {
    local: PathBuf,
    remote: String,
    depth: usize,
    kind: Kind,
}

// Remote names become local components. Enforce portable restrictions on
// every platform, not just when the download happens to run on Windows.
fn leaf(name: &str) -> Result<()> {
    validate_remote_entry_name(name).map_err(anyhow::Error::msg)?;
    ensure!(
        name.len() <= 255 && crate::sftp::portable_leaf(name),
        "Non-portable folder entry"
    );
    Ok(())
}

async fn local_kind(path: &Path) -> Result<Kind> {
    let m = fs::symlink_metadata(path).await?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            m.file_attributes() & 0x400 == 0,
            "Reparse points are not copied"
        );
    }
    ensure!(
        m.is_dir() || m.is_file(),
        "Links and special files are not copied"
    );
    ensure!(
        fs::canonicalize(path).await? == path,
        "Local path changed during transfer"
    );
    Ok(if m.is_dir() {
        Kind::Folder
    } else {
        Kind::File(m.len())
    })
}

async fn remote_kind(sftp: &SftpSession, path: &str) -> Result<Kind> {
    let m = sftp.symlink_metadata(path).await?;
    let ty = m.file_type();
    ensure!(
        ty.is_dir() || ty.is_file(),
        "Links and special files are not copied"
    );
    ensure!(
        sftp.canonicalize(path).await? == path,
        "Remote path changed during transfer"
    );
    Ok(if ty.is_dir() {
        Kind::Folder
    } else {
        Kind::File(m.size.ok_or_else(|| anyhow!("Missing file size"))?)
    })
}

// Both sync modes accept exactly the listed folder or one direct child.
fn sync_target(current: Option<&str>, remote: &str) -> Result<()> {
    ensure!(
        remote.starts_with('/')
            && remote.len() <= 4096
            && !remote.chars().any(char::is_control)
            && (remote == "/"
                || !remote[1..]
                    .split('/')
                    .any(|part| matches!(part, "" | "." | ".."))),
        "Invalid remote destination"
    );
    if current != Some(remote) {
        let (parent, name) = remote.rsplit_once('/').unwrap();
        validate_remote_entry_name(name).map_err(anyhow::Error::msg)?;
        ensure!(
            current.map(|p| p.trim_end_matches('/')) == Some(parent),
            "Directory changed; select the folder again"
        );
    }
    Ok(())
}

impl Transfer {
    pub(in crate::files) async fn folder(
        &self,
        sftp: &SftpSession,
        local: &Path,
        remote: &str,
        cwd: &Mutex<Option<String>>,
        rules: Option<UploadIgnoreConfig>,
    ) -> Result<()> {
        let upload = rules.is_some();
        self.check()?;
        let (base, name) = remote
            .rsplit_once('/')
            .ok_or_else(|| anyhow!("Missing SFTP directory"))?;
        leaf(name)?;
        let current = cwd
            .lock()
            .map_err(|_| anyhow!("SFTP directory unavailable"))?
            .clone();
        ensure!(
            remote.starts_with('/')
                && current.as_deref().map(|p| p.trim_end_matches('/')) == Some(base),
            "Directory changed; select the folder again"
        );
        ensure!(
            local.is_absolute() && local.file_name().and_then(|s| s.to_str()) == Some(name),
            "Select a matching folder name"
        );
        let local_parent = fs::canonicalize(
            local
                .parent()
                .ok_or_else(|| anyhow!("Missing local parent"))?,
        )
        .await?;
        let root = local_parent.join(name);
        if upload {
            ensure!(local_kind(&root).await? == Kind::Folder, "Select a folder");
            ensure_absent(sftp, remote).await?;
        } else {
            ensure!(
                remote_kind(sftp, remote).await? == Kind::Folder,
                "Select a folder"
            );
            match fs::symlink_metadata(&root).await {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Ok(_) => bail!("Destination folder exists"),
                Err(e) => return Err(e.into()),
            }
        }
        let mut filter = rules
            .map(|config| rules::Filter::new(&root, config))
            .transpose()?;
        let mut plan = vec![Item {
            local: root,
            remote: remote.into(),
            depth: 0,
            kind: Kind::Folder,
        }];
        let mut at = 0;
        let mut bytes = 0u64;
        // Breadth-first, parent before child. Fail closed on any listing
        // error, ambiguous names or links, before creating the destination.
        while at < plan.len() {
            self.check()?;
            let item = &plan[at];
            at += 1;
            if let Kind::File(size) = item.kind {
                bytes = bytes
                    .checked_add(size)
                    .ok_or_else(|| anyhow!("Folder size overflow"))?;
                continue;
            }
            let depth = item.depth + 1;
            let dir = item.local.clone();
            let path = item.remote.clone();
            let names = if let Some(filter) = &mut filter {
                filter.entries(self, &dir, plan.len()).await?
            } else {
                ensure!(
                    remote_kind(sftp, &path).await? == Kind::Folder,
                    "Remote folder changed"
                );
                let mut names = std::collections::BTreeSet::new();
                for child in sftp.read_dir(&path).await? {
                    self.check()?;
                    let name = child.file_name();
                    leaf(&name)?;
                    ensure!(
                        names.len() + plan.len() < MAX_ENTRIES,
                        "Folder exceeds the entry limit"
                    );
                    ensure!(names.insert(name), "Duplicate directory entry");
                }
                names
            };
            ensure!(
                depth <= MAX_DEPTH || names.is_empty(),
                "Folder exceeds the depth limit"
            );
            for name in names {
                self.check()?;
                let local = dir.join(&name);
                let remote = join_remote_child(&path, &name);
                ensure!(
                    remote.len() <= 4096 && local.as_os_str().len() <= 4096,
                    "Folder path too long"
                );
                let kind = if upload {
                    local_kind(&local).await?
                } else {
                    remote_kind(sftp, &remote).await?
                };
                plan.push(Item {
                    local,
                    remote,
                    kind,
                    depth,
                });
            }
        }
        self.0.total.store(bytes, Ordering::Release);
        let mut done = 0;
        for item in plan {
            self.check()
                .with_context(|| format!("Stopped after {done} files; completed items remain"))?;
            let result = self.copy_item(sftp, upload, &item).await;
            result.with_context(|| {
                format!(
                    "{}: stopped after {done} files; completed items remain",
                    item.remote
                )
            })?;
            if matches!(item.kind, Kind::File(_)) {
                done += 1;
            }
        }
        self.publish()
            .context("All items were already copied when stopped")?;
        Ok(())
    }

    /// Merge a local folder into an existing remote folder. This is deliberately
    /// separate from `folder`: sync never creates the destination root, never
    /// replaces an existing entry, and never deletes remote-only entries.
    pub(in crate::files) async fn sync(
        &self,
        sftp: &SftpSession,
        local: &Path,
        remote: &str,
        cwd: &Mutex<Option<String>>,
        config: UploadIgnoreConfig,
    ) -> Result<crate::files::SftpResponse> {
        self.check()?;
        ensure!(
            remote.starts_with('/') && !remote.contains('\0'),
            "Invalid remote destination"
        );
        let current = cwd
            .lock()
            .map_err(|_| anyhow!("SFTP directory unavailable"))?
            .clone();
        sync_target(current.as_deref(), remote)?;
        ensure!(local.is_absolute(), "Select an absolute local folder");
        ensure!(local_kind(local).await? == Kind::Folder, "Select a folder");
        ensure!(
            remote_kind(sftp, remote).await? == Kind::Folder,
            "Select a folder"
        );

        let mut filter = rules::Filter::new(local, config)?;
        let mut actions = Vec::new();
        // A missing parent and all its descendants are planned locally.
        // Only probe existing remote directories until preflight is complete.
        let mut queue = VecDeque::from([(local.to_owned(), remote.to_owned(), 0usize, true)]);
        let mut skipped = 0usize;
        let mut conflicts = Vec::new();
        let mut total = 0u64;
        let mut seen = 1usize;

        while let Some((local_dir, remote_dir, depth, exists)) = queue.pop_front() {
            self.check()?;
            if exists {
                ensure!(
                    remote_kind(sftp, &remote_dir).await? == Kind::Folder,
                    "Remote folder changed"
                );
            }
            let names = filter.entries(self, &local_dir, seen).await?;
            ensure!(
                depth < MAX_DEPTH || names.is_empty(),
                "Folder exceeds the depth limit"
            );
            seen += names.len();
            for name in names {
                self.check()?;
                let local_path = local_dir.join(&name);
                let remote_path = join_remote_child(&remote_dir, &name);
                ensure!(
                    remote_path.len() <= 4096 && local_path.as_os_str().len() <= 4096,
                    "Folder path too long"
                );
                let local_kind = local_kind(&local_path).await?;
                let remote_kind = if exists {
                    remote_kind_or_missing(sftp, &remote_path).await?
                } else {
                    None
                };
                match (local_kind, remote_kind) {
                    (Kind::Folder, Some(Kind::File(_))) | (Kind::File(_), Some(Kind::Folder)) => {
                        conflicts.push(remote_path);
                        continue;
                    }
                    (Kind::File(_), Some(Kind::File(_))) => {
                        skipped += 1;
                        continue;
                    }
                    (Kind::Folder, _) => {
                        queue.push_back((
                            local_path.clone(),
                            remote_path.clone(),
                            depth + 1,
                            remote_kind.is_some(),
                        ));
                    }
                    (Kind::File(size), None) => {
                        total = total
                            .checked_add(size)
                            .ok_or_else(|| anyhow!("Folder size overflow"))?;
                    }
                }
                if remote_kind.is_none() {
                    actions.push(Item {
                        local: local_path,
                        remote: remote_path,
                        kind: local_kind,
                        depth: depth + 1,
                    });
                }
            }
        }

        self.0.total.store(total, Ordering::Release);
        let mut blocked = HashSet::new();
        for item in actions {
            self.check()?;
            let parent = item.remote.rsplit_once('/').unwrap().0;
            if blocked.contains(parent) {
                if item.kind == Kind::Folder {
                    blocked.insert(item.remote);
                }
                continue;
            }
            // Another client may have populated the destination meanwhile.
            // Recheck each parent in copy_item, including mkdir, and never clobber.
            let existing = match remote_kind_or_missing(sftp, &item.remote).await? {
                Some(kind) => kind,
                None => match self.copy_item(sftp, true, &item).await {
                    Ok(()) => continue,
                    Err(error) => {
                        self.check()?;
                        let Some(kind) = remote_kind_or_missing(sftp, &item.remote).await? else {
                            return Err(error);
                        };
                        // An upload with an uncertain rename is not a successful skip.
                        if matches!(item.kind, Kind::File(_)) {
                            conflicts.push(item.remote);
                            continue;
                        }
                        kind
                    }
                },
            };
            match (item.kind, existing) {
                (Kind::Folder, Kind::Folder) => (),
                (Kind::File(_), Kind::File(_)) => skipped += 1,
                (Kind::Folder, Kind::File(_)) => {
                    blocked.insert(item.remote.clone());
                    conflicts.push(item.remote);
                }
                (Kind::File(_), Kind::Folder) => conflicts.push(item.remote),
            }
        }
        self.publish()?;
        Ok(crate::files::SftpResponse::FolderReport { skipped, conflicts })
    }

    async fn copy_item(&self, sftp: &SftpSession, upload: bool, item: &Item) -> Result<()> {
        let local = &item.local;
        let remote = &item.remote;
        let kind = if upload {
            let parent = remote.rsplit_once('/').unwrap().0;
            let parent = if parent.is_empty() { "/" } else { parent };
            ensure!(
                remote_kind(sftp, parent).await? == Kind::Folder,
                "Remote destination changed"
            );
            local_kind(local).await?
        } else {
            ensure!(
                local_kind(local.parent().unwrap()).await? == Kind::Folder,
                "Local destination changed"
            );
            remote_kind(sftp, remote).await?
        };
        ensure!(kind == item.kind, "Source type or size changed");
        self.check()?;
        if kind == Kind::Folder {
            if upload {
                sftp.create_dir(remote).await?;
            } else {
                let mut builder = fs::DirBuilder::new();
                #[cfg(unix)]
                builder.mode(0o700);
                builder.create(local).await?;
            }
            return Ok(());
        }
        let file = Transfer::default();
        {
            let mut active = self
                .0
                .child
                .lock()
                .map_err(|_| anyhow!("Transfer unavailable"))?;
            self.check()?;
            *active = Some(file.clone());
        }
        let result = if upload {
            file.upload(sftp, local, remote).await
        } else {
            file.download(sftp, remote, local).await
        };
        let mut active = self
            .0
            .child
            .lock()
            .map_err(|_| anyhow!("Transfer unavailable"))?;
        self.0
            .copied
            .fetch_add(file.progress().0, Ordering::Release);
        *active = None;
        result
    }
}

fn is_missing(error: &anyhow::Error) -> bool {
    error.downcast_ref::<russh_sftp::client::error::Error>().is_some_and(|error| {
        matches!(error, russh_sftp::client::error::Error::Status(status) if status.status_code == russh_sftp::protocol::StatusCode::NoSuchFile)
    })
}

async fn remote_kind_or_missing(sftp: &SftpSession, path: &str) -> Result<Option<Kind>> {
    match remote_kind(sftp, path).await {
        Ok(kind) => Ok(Some(kind)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_nonportable_or_traversing_components() {
        for bad in [
            ".",
            "..",
            "a/b",
            "a\\b",
            "c:log",
            "nul.bin",
            "com2",
            "end.",
            "tab\tname",
            "a ",
            "bad*",
        ] {
            assert!(leaf(bad).is_err());
        }
        assert!(leaf("音乐 01.flac").is_ok());
    }
}
