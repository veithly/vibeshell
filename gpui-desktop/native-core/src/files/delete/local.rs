use super::{Identity, Issue, Kind, Node, Stamp};
use std::{fs::Metadata, io};

fn problem(error: io::Error) -> Issue {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Issue::Changed,
        io::ErrorKind::PermissionDenied => Issue::Denied,
        _ => Issue::Failed,
    }
}

pub(crate) fn identity(meta: &Metadata) -> Identity {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Identity(meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        Identity(
            0,
            meta.creation_time(),
            meta.last_write_time() as i64,
            meta.file_attributes().into(),
        )
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod platform {
    use super::*;
    use rustix::{
        fd::OwnedFd,
        fs::{self, AtFlags, Dir, FileType, Mode, OFlags, Stat},
    };
    use std::collections::HashMap;
    const DIR: OFlags = OFlags::RDONLY
        .union(OFlags::CLOEXEC)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::DIRECTORY);

    fn error(e: rustix::io::Errno) -> Issue {
        problem(e.into())
    }

    // Every component is opened without following links. Keep the verified
    // parent descriptor alive all the way through unlinkat.
    fn directory(path: &str) -> Result<OwnedFd, Issue> {
        #[cfg(target_os = "macos")]
        {
            fs::open(
                path,
                (DIR - OFlags::NOFOLLOW) | OFlags::NOFOLLOW_ANY,
                Mode::empty(),
            )
            .map_err(error)
        }
        #[cfg(target_os = "linux")]
        {
            let mut fd = fs::open("/", DIR, Mode::empty()).map_err(error)?;
            for part in path.split('/').filter(|part| !part.is_empty()) {
                fd = fs::openat(fd, part, DIR, Mode::empty()).map_err(error)?;
            }
            Ok(fd)
        }
    }

    fn file_id(stat: &Stat) -> Identity {
        Identity(
            stat.st_dev as u64,
            stat.st_ino as u64,
            stat.st_ctime as i64,
            stat.st_ctime_nsec as i64,
        )
    }

    fn stamp(stat: &Stat) -> Result<Stamp, Issue> {
        let kind = match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile => Kind::File,
            FileType::Directory => Kind::Folder,
            FileType::Symlink => Kind::Link,
            _ => return Err(Issue::Unsafe),
        };
        Ok(Stamp {
            kind,
            size: stat.st_size as u64,
            modified: u32::try_from(stat.st_mtime).ok(),
            mode: Some(stat.st_mode as u32),
            identity: Some(file_id(stat)),
        })
    }

    fn split(path: &str) -> Result<(OwnedFd, &str), Issue> {
        let (parent, leaf) = path.rsplit_once('/').ok_or(Issue::Unsafe)?;
        let fd = directory(if parent.is_empty() { "/" } else { parent })?;
        Ok((fd, leaf))
    }

    pub(super) fn stat(path: &str) -> Result<Stamp, Issue> {
        if path == "/" {
            return stamp(&fs::fstat(directory(path)?).map_err(error)?);
        }
        let (fd, leaf) = split(path)?;
        stamp(&fs::statat(fd, leaf, AtFlags::SYMLINK_NOFOLLOW).map_err(error)?)
    }

    pub(super) fn names(path: &str, limit: usize) -> Result<Vec<String>, Issue> {
        let mut result = Vec::new();
        for entry in Dir::read_from(directory(path)?).map_err(error)? {
            let entry = entry.map_err(error)?;
            let name = entry.file_name().to_str().map_err(|_| Issue::Unsafe)?;
            if matches!(name, "." | "..") {
                continue;
            }
            if result.len() >= limit {
                return Err(Issue::Limit);
            }
            result.push(name.to_owned());
        }
        Ok(result)
    }

    // unlink changes ctime on every surviving hard link. Only the next
    // reviewed name may give us the new stamp, immediately after our unlink.
    // Never open file contents or search for unselected aliases.
    fn after_unlink(before: &Stat, next: &str) -> Option<Identity> {
        let (fd, leaf) = split(next).ok()?;
        let after = fs::statat(fd, leaf, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        (before.st_dev == after.st_dev
            && before.st_ino == after.st_ino
            && before.st_nlink.checked_sub(1) == Some(after.st_nlink)
            && before.st_mode == after.st_mode
            && before.st_uid == after.st_uid
            && before.st_gid == after.st_gid
            && before.st_size == after.st_size
            && before.st_mtime == after.st_mtime
            && before.st_mtime_nsec == after.st_mtime_nsec)
            .then(|| file_id(&after))
    }

    pub(in super::super) struct Batch<'a> {
        next: HashMap<&'a str, &'a str>,
        expected: HashMap<Identity, Option<Identity>>,
    }

    impl<'a> Batch<'a> {
        pub(in super::super) fn new(branches: &'a [Vec<Node>]) -> Self {
            let mut last = HashMap::new();
            let mut next = HashMap::new();
            for node in branches.iter().flatten() {
                if let Some(id) = node
                    .stamp
                    .identity
                    .filter(|_| node.stamp.kind != Kind::Folder)
                {
                    if let Some(previous) = last.insert(id, node.path.as_str()) {
                        next.insert(previous, node.path.as_str());
                    }
                }
            }
            Self {
                next,
                expected: HashMap::new(),
            }
        }

        pub(in super::super) fn remove(
            &mut self,
            node: &Node,
            parent: &Stamp,
        ) -> Result<(), Issue> {
            let (fd, leaf) = split(&node.path)?;
            let dir = stamp(&fs::fstat(&fd).map_err(error)?)?;
            let before = fs::statat(&fd, leaf, AtFlags::SYMLINK_NOFOLLOW).map_err(error)?;
            let mut current = stamp(&before)?;
            let original = node.stamp.identity.ok_or(Issue::Unsafe)?;
            if let Some(expected) = self.expected.get(&original) {
                if *expected != current.identity {
                    return Err(Issue::Changed);
                }
                current.identity = Some(original);
            }
            if !dir.same_directory(parent) || !node.matches(&current) {
                return Err(Issue::Changed);
            }
            let flags = if current.kind == Kind::Folder {
                AtFlags::REMOVEDIR
            } else {
                AtFlags::empty()
            };
            fs::unlinkat(fd, leaf, flags).map_err(error)?;
            if let Some(next) = self.next.get(node.path.as_str()) {
                // Count the successful unlink even if the new stamp is
                // unavailable: a missing stamp blocks the next alias.
                self.expected.insert(original, after_unlink(&before, next));
            }
            Ok(())
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    use super::*;
    use std::{
        fs,
        path::{Component, Path},
        time::UNIX_EPOCH,
    };

    fn checked(path: &str) -> Result<Metadata, Issue> {
        let mut current = std::path::PathBuf::new();
        for part in Path::new(path).components() {
            current.push(part);
            if let Component::Normal(name) = part {
                crate::local_files::leaf(name.to_str().ok_or(Issue::Unsafe)?)
                    .map_err(|_| Issue::Unsafe)?;
                let meta = fs::symlink_metadata(&current).map_err(problem)?;
                if meta.is_symlink() {
                    return Err(Issue::Unsafe);
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & 0x400 != 0 {
                        return Err(Issue::Unsafe);
                    } // reparse point
                }
            }
        }
        fs::symlink_metadata(current).map_err(problem)
    }

    pub(super) fn stat(path: &str) -> Result<Stamp, Issue> {
        let meta = checked(path)?;
        let kind = if meta.is_file() {
            Kind::File
        } else if meta.is_dir() {
            Kind::Folder
        } else {
            return Err(Issue::Unsafe);
        };
        Ok(Stamp {
            kind,
            identity: Some(identity(&meta)),
            size: meta.len(),
            mode: None,
            modified: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .and_then(|d| d.as_secs().try_into().ok()),
        })
    }

    pub(super) fn names(path: &str, limit: usize) -> Result<Vec<String>, Issue> {
        checked(path)?;
        let mut names = Vec::new();
        for item in fs::read_dir(path).map_err(problem)? {
            if names.len() >= limit {
                return Err(Issue::Limit);
            }
            names.push(
                item.map_err(problem)?
                    .file_name()
                    .into_string()
                    .map_err(|_| Issue::Unsafe)?,
            );
        }
        Ok(names)
    }

    pub(in super::super) struct Batch;

    impl Batch {
        pub(in super::super) fn new(_: &[Vec<Node>]) -> Self {
            Self
        }

        pub(in super::super) fn remove(
            &mut self,
            node: &Node,
            parent: &Stamp,
        ) -> Result<(), Issue> {
            let base = Path::new(&node.path)
                .parent()
                .and_then(Path::to_str)
                .ok_or(Issue::Unsafe)?;
            if !stat(base)?.same_directory(parent) || !node.matches(&stat(&node.path)?) {
                return Err(Issue::Changed);
            }
            if node.stamp.kind == Kind::Folder {
                fs::remove_dir(&node.path)
            } else {
                fs::remove_file(&node.path)
            }
            .map_err(problem)
        }
    }
}

pub(super) fn stat(path: &str) -> Result<Stamp, Issue> {
    platform::stat(path)
}
pub(super) fn names(path: &str, limit: usize) -> Result<Vec<String>, Issue> {
    platform::names(path, limit)
}
pub(super) use platform::Batch;

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::MetadataExt};

    #[test]
    fn hard_links_accept_only_the_stamp_after_our_own_unlink() {
        for change in ["none", "same-size edit", "replacement", "new alias"] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let keep = root.join("keep");
            fs::write(&keep, b"data").unwrap();
            for name in ["a", "b", "c"] {
                fs::hard_link(&keep, root.join(name)).unwrap();
            }
            let parent = stat(root.to_str().unwrap()).unwrap();
            let branches = ["a", "b", "c"].map(|name| {
                let path = root.join(name).into_os_string().into_string().unwrap();
                vec![Node {
                    stamp: stat(&path).unwrap(),
                    path,
                }]
            });
            let mut batch = Batch::new(&branches);
            batch.remove(&branches[0][0], &parent).unwrap();
            let b = root.join("b");
            let before = fs::metadata(&b).unwrap();
            assert_eq!(before.nlink(), 3);
            match change {
                "none" => {
                    batch.remove(&branches[1][0], &parent).unwrap();
                    batch.remove(&branches[2][0], &parent).unwrap();
                    assert_eq!(fs::metadata(&keep).unwrap().nlink(), 1);
                    assert_eq!(fs::read(&keep).unwrap(), b"data");
                    continue;
                }
                "same-size edit" => {
                    fs::write(&keep, b"edit").unwrap();
                    fs::File::open(&keep)
                        .unwrap()
                        .set_modified(before.modified().unwrap())
                        .unwrap();
                }
                "replacement" => {
                    fs::rename(&b, root.join("moved")).unwrap();
                    fs::write(&b, b"data").unwrap();
                }
                _ => fs::hard_link(&keep, root.join("added")).unwrap(),
            }
            assert_ne!(
                identity(&before),
                identity(&fs::metadata(&b).unwrap()),
                "{change}"
            );
            assert_eq!(
                batch.remove(&branches[1][0], &parent),
                Err(Issue::Changed),
                "{change}"
            );
            assert!(b.exists() && root.join("c").exists() && keep.exists());
        }
    }
}
