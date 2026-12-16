//! Explicit, bounded SFTP folder copies. Never merge into an existing tree.
//! A folder is not a transaction: completed files remain if one item fails.
//! Never recursively delete a path on the user's behalf, even on cancellation.
use super::*;
use crate::sftp::helpers::join_remote_child;
use std::{path::PathBuf, sync::Mutex};
use tokio::fs;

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
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["LPT", "COM"].iter().any(|p| {
        stem.strip_prefix(p)
            .is_some_and(|n| n.chars().count() == 1 && n.chars().all(char::is_numeric))
    });
    ensure!(
        name.len() <= 255
            && !device
            && !name.ends_with(['.', ' '])
            && !name.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
            && !name.chars().any(char::is_control),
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

impl Transfer {
    pub(in crate::files) async fn folder(
        &self,
        sftp: &SftpSession,
        local: &Path,
        remote: &str,
        cwd: &Mutex<Option<String>>,
        upload: bool,
    ) -> Result<()> {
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
            let mut names = std::collections::BTreeSet::new();
            let mut add = |name: String| -> Result<()> {
                self.check()?;
                leaf(&name)?;
                ensure!(
                    depth <= MAX_DEPTH && names.len() + plan.len() < MAX_ENTRIES,
                    "Folder exceeds the entry or depth limit"
                );
                ensure!(names.insert(name), "Duplicate directory entry");
                Ok(())
            };
            let dir = item.local.clone();
            let path = item.remote.clone();
            if upload {
                ensure!(
                    local_kind(&dir).await? == Kind::Folder,
                    "Local folder changed"
                );
                let mut read = fs::read_dir(&dir).await?;
                while let Some(child) = read.next_entry().await? {
                    add(child
                        .file_name()
                        .into_string()
                        .map_err(|_| anyhow!("Non-UTF-8 entry name"))?)?;
                }
            } else {
                ensure!(
                    remote_kind(sftp, &path).await? == Kind::Folder,
                    "Remote folder changed"
                );
                for child in sftp.read_dir(&path).await? {
                    add(child.file_name())?;
                }
            }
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
