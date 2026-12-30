//! Only plain, local Windows disk paths. Keep the directory chain pinned
//! without FILE_SHARE_DELETE for each operation; reject all reparse points.
use super::*;
use std::{
    fs::OpenOptions,
    mem::MaybeUninit,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Prefix,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

pub(crate) struct Directory {
    path: PathBuf,
    handle: File,
    _ancestors: Vec<File>,
}

pub(crate) fn stamp(file: &File, directory: bool) -> Result<Stamp> {
    let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: file owns the live handle. The API initializes the structure
    // on nonzero return; no dereference is performed on failure.
    let info = unsafe {
        ensure!(GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) != 0);
        info.assume_init()
    };
    ensure!(info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0);
    let meta = file.metadata()?;
    ensure!(if directory {
        meta.is_dir()
    } else {
        meta.is_file() && info.nNumberOfLinks == 1
    });
    let id = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    ensure!(id != 0);
    Ok(Stamp {
        device: info.dwVolumeSerialNumber.into(),
        id,
        len: meta.len(),
        modified: meta.modified()?,
        changed: meta.created()?,
    })
}

fn directory_handle(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    stamp(&file, true)?;
    Ok(file)
}

impl Directory {
    pub(crate) fn root(path: &Path) -> Result<Self> {
        let mut parts = path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            anyhow::bail!("invalid drive")
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            anyhow::bail!("not a local disk")
        };
        let drive = [letter as u16, 58, 92, 0];
        // SAFETY: drive is a NUL-terminated UTF-16 drive root. Only DRIVE_FIXED.
        ensure!(unsafe { GetDriveTypeW(drive.as_ptr()) } == 3);
        ensure!(parts.next() == Some(Component::RootDir));
        let mut current = PathBuf::from(prefix.as_os_str());
        current.push(r"\");
        let mut chain = Vec::new();
        for part in parts {
            let Component::Normal(name) = part else {
                anyhow::bail!("invalid path")
            };
            let text = name
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("invalid path"))?;
            ensure!(!text.contains(':') && !text.ends_with([' ', '.']));
            current.push(name);
            chain.push(directory_handle(&current)?);
        }
        let handle = chain.pop().ok_or_else(|| anyhow::anyhow!("missing root"))?;
        Ok(Self {
            path: current,
            handle,
            _ancestors: chain,
        })
    }

    pub(crate) fn stamp(&self) -> Result<Stamp> {
        stamp(&self.handle, true)
    }

    pub(crate) fn names(&self, budget: &mut usize) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&self.path)? {
            consume(budget)?;
            if let Ok(text) = entry?.file_name().into_string() {
                names.push(text);
            }
        }
        Ok(names)
    }

    // Callers retain the parent handles while opening these validated names.
    pub(crate) fn child(&self, name: &str) -> Result<Self> {
        let path = self.path.join(name);
        let handle = directory_handle(&path)?;
        Ok(Self {
            path,
            handle,
            _ancestors: Vec::new(),
        })
    }

    pub(crate) fn file(&self, name: &str) -> Result<File> {
        Ok(OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(name))?)
    }
}
