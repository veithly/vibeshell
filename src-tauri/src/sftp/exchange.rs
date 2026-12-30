//! Local files granted to the desktop CLI and MCP are confined to one
//! profile. Return the checked spelling for I/O, including on Windows where
//! a normal drive path and a verbatim drive path have different prefixes.
use std::path::{Component, Path, PathBuf};

#[cfg(windows)]
pub(crate) fn windows_single_link(path: &Path) -> anyhow::Result<bool> {
    use std::{
        mem::MaybeUninit,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the owned File keeps the handle valid during the call. A
    // nonzero result means Windows initialized the complete output buffer.
    let info = unsafe {
        if GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        info.assume_init()
    };
    Ok(info.nNumberOfLinks == 1 && info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn portable_leaf(name: &str) -> bool {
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
    !device
        && !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        && !name.chars().any(char::is_control)
}

const INVALID: &str = "Choose an unlinked entry in the profile exchange directory";

#[cfg(windows)]
fn absolute_drive(path: &Path) -> Result<PathBuf, String> {
    use std::path::Prefix;
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(INVALID.into());
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return Err(INVALID.into());
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(INVALID.into());
    }
    let mut normalized = PathBuf::from(format!(r"\\?\{}:\", char::from(letter)));
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(INVALID.into());
        };
        if !name.to_str().is_some_and(portable_leaf) {
            return Err(INVALID.into());
        }
        normalized.push(name);
    }
    Ok(normalized)
}

fn regular(meta: &std::fs::Metadata, directory: bool) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    }
}

/// Check every existing ancestor before creating download subdirectories.
/// Never use canonicalization to turn an alias into an authorized path.
pub(crate) fn exchange_target(root: &Path, requested: &Path) -> Result<PathBuf, String> {
    #[cfg(windows)]
    let (root, requested) = (absolute_drive(root)?, absolute_drive(requested)?);
    let exchange = root.join("agent-files");
    let relative = requested.strip_prefix(&exchange).map_err(|_| INVALID)?;
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(INVALID.into());
    }
    let mut parent = exchange;
    for part in relative.components() {
        match parent.symlink_metadata() {
            Ok(meta) if regular(&meta, true) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            _ => return Err(INVALID.into()),
        }
        if !parent.canonicalize().is_ok_and(|p| p == parent) {
            return Err(INVALID.into());
        }
        parent.push(part);
    }
    Ok(requested.to_path_buf())
}

pub(crate) fn checked_upload(
    profile: Option<&Path>,
    requested: &Path,
    directory: bool,
) -> Result<PathBuf, String> {
    let Some(root) = profile else {
        return Ok(requested.to_path_buf());
    };
    let path = exchange_target(root, requested)?;
    let meta = path.symlink_metadata().map_err(|_| INVALID)?;
    if !regular(&meta, directory) || !path.canonicalize().is_ok_and(|p| p == path) {
        return Err(INVALID.into());
    }
    #[cfg(unix)]
    if !directory && std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        return Err(INVALID.into());
    }
    #[cfg(windows)]
    if !directory && !windows_single_link(&path).map_err(|_| INVALID)? {
        return Err(INVALID.into());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn exchange_rejects_traversal_aliases_and_second_links() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let dir = root.join("agent-files");
        fs::create_dir(&dir).unwrap();
        let file = dir.join("中文.txt");
        fs::write(&file, b"demo").unwrap();
        assert_eq!(checked_upload(Some(&root), &file, false).unwrap(), file);
        assert!(checked_upload(Some(&root), &file, true).is_err());
        assert!(exchange_target(&root, &dir.join("new/../outside")).is_err());
        assert!(exchange_target(&root, &dir).is_err());
        assert!(exchange_target(&root, &root.join("vibeshell.db")).is_err());
        fs::hard_link(&file, root.join("second")).unwrap();
        assert!(checked_upload(Some(&root), &file, false).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&root, dir.join("link")).unwrap();
            assert!(exchange_target(&root, &dir.join("link/side.txt")).is_err());
            std::os::unix::fs::symlink(dir.join("missing"), dir.join("dangling")).unwrap();
            assert!(exchange_target(&root, &dir.join("dangling/side.txt")).is_err());
        }
        for name in ["name:stream", "NUL", "com1.txt", "a.", "..", "x ", "lpt³"] {
            assert!(!portable_leaf(name));
        }
    }

    #[cfg(windows)]
    #[test]
    fn powershell_and_verbatim_paths_reach_the_same_checked_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let dir = root.join("agent-files");
        fs::create_dir(&dir).unwrap();
        let file = dir.join("test.txt");
        fs::write(&file, b"test").unwrap();
        let plain = Path::new(file.to_str().unwrap().strip_prefix(r"\\?\").unwrap());
        for name in [plain, file.as_path()] {
            assert_eq!(checked_upload(Some(&root), name, false).unwrap(), file);
            assert_eq!(exchange_target(&root, name).unwrap(), file);
        }
        for invalid in [
            r"\\host\share\f",
            r"\\.\C:\a",
            r"C:foo",
            r"C:\a:stream",
            r"C:\nul.txt",
            r"C:\a\..\b",
        ] {
            assert!(absolute_drive(Path::new(invalid)).is_err(), "{invalid}");
        }
    }
}
