//! Local document I/O. Never use an SSH target or execute file contents.
use super::preview::{self, Loaded};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const TEXT_LIMIT: usize = 4 * 1024 * 1024;
pub(super) const MAX_TABS: usize = 128;
pub(super) const BATCH_LIMIT: usize = 32 * 1024 * 1024;
const LARGE: &str = "Text exceeds the 4 MiB editor limit.";
const INVALID: &str = "Only UTF-8 text without NUL bytes can be edited.";
const CONFLICT: &str =
    "File changed on disk. Copy your edits or reopen it; nothing was overwritten.";

fn canonical(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("Select an absolute file path.".into());
    }
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err("Select a regular file.".into());
    }
    Ok(path)
}

fn read_bytes(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err("Document is not a regular file within the size limit.".into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("File grew beyond the size limit.".into());
    }
    Ok(bytes)
}

pub(super) fn utf8(bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > TEXT_LIMIT {
        return Err(LARGE.into());
    }
    if bytes.contains(&0) {
        return Err(INVALID.into());
    }
    String::from_utf8(bytes).map_err(|_| INVALID.into())
}

pub(super) struct Batch {
    pub(super) files: Vec<(PathBuf, Option<Loaded>)>,
    pub(super) error: Option<String>,
}

// Prefer an existing editor even when the file on disk has since changed.
// Read one bounded batch off the UI thread rather than spawning a job per file.
pub(super) fn load(paths: Vec<PathBuf>, mut open: Vec<PathBuf>, used: usize) -> Batch {
    let mut files = Vec::new();
    let mut skipped = paths.len().saturating_sub(MAX_TABS);
    let mut bytes = used;
    let mut error = None;
    for requested in paths.into_iter().take(MAX_TABS) {
        let result = canonical(&requested).and_then(|path| {
            if open.contains(&path) {
                files.push((path, None));
                return Ok(());
            }
            if open.len() >= MAX_TABS || bytes >= BATCH_LIMIT {
                return Err("Close some documents first (128 tabs, 32 MiB total).".into());
            }
            let loaded = preview::from_bytes(&path, read_bytes(&path, preview::INPUT_LIMIT)?)?;
            let size = loaded.text.len() + loaded.preview.memory();
            if bytes + size > BATCH_LIMIT {
                return Err("Close some documents first (32 MiB total).".into());
            }

            bytes += size;
            open.push(path.clone());
            files.push((path, Some(loaded)));
            Ok(())
        });
        if let Err(message) = result {
            skipped += 1;
            error = Some(format!("{}: {message}", requested.display()));
        }
    }
    Batch {
        files,
        error: (skipped > 0).then(|| {
            format!(
                "{skipped} skipped. {}",
                error.unwrap_or_else(|| "Select at most 128 files.".into())
            )
        }),
    }
}

pub(super) fn save(path: &Path, expected: &str, edited: &str) -> Result<(), String> {
    if edited.len() > TEXT_LIMIT {
        return Err(LARGE.into());
    }
    if edited.contains('\0') {
        return Err(INVALID.into());
    }
    let verify = || {
        if canonical(path)? != path || utf8(read_bytes(path, TEXT_LIMIT)?)? != expected {
            return Err(CONFLICT.to_owned());
        }
        let permissions = fs::metadata(path).map_err(|e| e.to_string())?.permissions();
        if permissions.readonly() {
            return Err("Cannot replace a read-only file.".into());
        }
        Ok(permissions)
    };
    verify()?;
    // Keep the staging file private, on the same filesystem, and remove it
    // automatically on failure. External change detection is best effort,
    // not a compare-and-swap primitive.
    let mut output = NamedTempFile::new_in(path.parent().ok_or("Missing parent directory.")?)
        .map_err(|e| e.to_string())?;
    output
        .write_all(edited.as_bytes())
        .map_err(|e| e.to_string())?;
    output.as_file().sync_all().map_err(|e| e.to_string())?;
    let permissions = verify()?;
    output
        .as_file()
        .set_permissions(permissions)
        .map_err(|e| e.to_string())?;
    output.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_invalid_files_without_lossy_or_partial_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("raw");
        for bad in [vec![0xff], vec![0], vec![b'a'; TEXT_LIMIT + 1]] {
            fs::write(&path, &bad).unwrap();
            let batch = load(vec![path.clone()], vec![], 0);
            assert!(batch.files.is_empty());
            assert!(batch.error.is_some());
            assert_eq!(fs::read(&path).unwrap(), bad);
        }
        assert!(canonical(dir.path()).is_err());
        assert!(canonical(Path::new("relative")).is_err());
    }

    #[test]
    fn keep_external_changes_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().join("notes");
        fs::write(&path, "original\r\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        }
        save(&path, "original\r\n", "中文\r\n").unwrap();
        assert_eq!(fs::read(&path).unwrap(), "中文\r\n".as_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o640
            );
        }
        fs::write(&path, "external").unwrap();
        assert!(save(&path, "中文\r\n", "stale").is_err());
        assert!(save(&path, "external", "nul\0").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"external");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
