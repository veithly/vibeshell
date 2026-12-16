//! Walk only descriptors. The selected export must live on supported local
//! storage; in particular, do not accept a FUSE/NFS/SMB export as a backup.
use super::*;
use rustix::fs::{self, AtFlags, Dir, FileType, OFlags};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};

pub(super) struct Directory(File);

const FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
const DIR: OFlags = FLAGS.union(OFlags::DIRECTORY);

fn check_volume(file: &File) -> Result<()> {
    let volume = fs::fstatfs(file)?;
    #[cfg(target_os = "macos")]
    ensure!(volume.f_flags & 0x00001000 != 0); // MNT_LOCAL
    #[cfg(target_os = "linux")]
    ensure!(matches!(
        volume.f_type as u32,
        // ext, XFS, Btrfs, tmpfs, overlay, ZFS
        0xef53 | 0x58465342 | 0x9123683e | 0x01021994 | 0x794c7630 | 0x2fc12fc1
    ));
    Ok(())
}

pub(super) fn stamp(file: &File, directory: bool) -> Result<Stamp> {
    let meta = file.metadata()?;
    ensure!(if directory {
        meta.is_dir()
    } else {
        meta.is_file() && meta.nlink() == 1
    });
    check_volume(file)?;
    Ok(Stamp {
        device: meta.dev(),
        id: meta.ino(),
        len: meta.len(),
        changed: (meta.ctime(), meta.ctime_nsec()),
        modified: meta.modified()?,
    })
}

impl Directory {
    pub(super) fn root(path: &Path) -> Result<Self> {
        #[cfg(target_os = "macos")]
        let fd = fs::open(
            path,
            (DIR - OFlags::NOFOLLOW) | OFlags::NOFOLLOW_ANY,
            fs::Mode::empty(),
        )?;
        #[cfg(target_os = "linux")]
        let fd = {
            let mut fd = fs::open("/", DIR, fs::Mode::empty())?;
            for part in path.components().skip(1) {
                let Component::Normal(name) = part else {
                    anyhow::bail!("invalid path")
                };
                fd = fs::openat(&fd, name, DIR, fs::Mode::empty())?;
            }
            fd
        };
        Ok(Self(fd.into()))
    }

    pub(super) fn stamp(&self) -> Result<Stamp> {
        stamp(&self.0, true)
    }

    pub(super) fn names(&self, budget: &mut usize) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in Dir::read_from(&self.0)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            consume(budget)?;
            if let Some(text) = std::ffi::OsStr::from_bytes(name).to_str() {
                names.push(text.to_owned());
            }
        }
        Ok(names)
    }

    // Names originate only from exact legacy UUIDs and UTC basenames.
    pub(super) fn child(&self, name: &str) -> Result<Self> {
        Ok(Self(
            fs::openat(&self.0, name, DIR, fs::Mode::empty())?.into(),
        ))
    }

    pub(super) fn file(&self, name: &str) -> Result<File> {
        let st = fs::statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)?;
        ensure!(FileType::from_raw_mode(st.st_mode).is_file() && st.st_nlink == 1);
        let file: File = fs::openat(&self.0, name, FLAGS, fs::Mode::empty())?.into();
        let actual = fs::fstat(&file)?;
        ensure!(st.st_dev == actual.st_dev && st.st_ino == actual.st_ino);
        Ok(file)
    }
}
