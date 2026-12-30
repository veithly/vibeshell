//! Local document I/O. Never use an SSH target or execute file contents.
use super::{
    FileKind,
    preview::{self, Loaded},
};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

use vibeshell_native_core::EDIT_LIMIT as TEXT_LIMIT;
pub(super) const MAX_TABS: usize = 128;
// A 64 MiB PDF and a rendered page must fit. Also charge failed decode
// attempts separately: a batch of invalid files should not read gigabytes.
pub(super) const BATCH_LIMIT: usize = 96 * 1024 * 1024;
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
    // Keep the submission index: skipped inputs leave gaps and a canonical
    // path may not match the spelling used by the picker.
    pub(super) files: Vec<(PathBuf, Option<Loaded>, usize)>,
    pub(super) error: Option<String>,
}

// Prefer an existing editor even when the file on disk has since changed.
// Read one bounded batch off the UI thread rather than spawning a job per file.
#[cfg(test)]
pub(super) fn load(paths: Vec<PathBuf>, open: Vec<PathBuf>, used: usize) -> Batch {
    read_batch(paths, open, used, false, false)
}

pub(super) fn reopen(paths: Vec<PathBuf>) -> Batch {
    read_batch(paths, Vec::new(), 0, true, false)
}

pub(super) fn read_batch(
    paths: Vec<PathBuf>,
    mut open: Vec<PathBuf>,
    used: usize,
    restoring: bool,
    zh: bool,
) -> Batch {
    let mut files = Vec::new();
    let mut skipped = paths.len().saturating_sub(MAX_TABS);
    let mut bytes = used;
    let mut remaining_input = BATCH_LIMIT;
    let mut error = None;
    #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
    let mut pdf_attempts = 0;
    for (index, requested) in paths.into_iter().take(MAX_TABS).enumerate() {
        let result = canonical(&requested).and_then(|path| {
            if restoring && requested != path {
                return Err("The saved path now resolves to a different file.".into());
            }
            let requested_kind = FileKind::for_path(&requested);
            let kind = FileKind::for_path(&path);
            if kind == FileKind::Unsupported || requested_kind == FileKind::Unsupported {
                return Err(FileKind::NO_VIEWER.into());
            }
            // A binary-named alias must not select a writable text editor.
            if requested_kind != FileKind::Text && kind == FileKind::Text {
                return Err("The selected preview resolves to a text file.".into());
            }
            if open.contains(&path) {
                files.push((path, None, index));
                return Ok(());
            }
            if open.len() >= MAX_TABS || bytes >= BATCH_LIMIT {
                return Err("Close some documents first (128 tabs, 96 MiB total).".into());
            }
            let limit = kind.preview_kind().limit();
            #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
            let limit = if kind == FileKind::Pdf {
                // Limit worker starts even for batches of malformed inputs.
                if pdf_attempts >= 4 {
                    return Err("Open at most four PDFs at a time.".into());
                }
                if bytes + super::pdf_worker::PAGE_BUDGET > BATCH_LIMIT {
                    return Err("Close some files to make room for a PDF page.".into());
                }
                pdf_attempts += 1;
                super::pdf_worker::INPUT_LIMIT
            } else {
                limit
            };
            let len = path.metadata().map_err(|e| e.to_string())?.len();
            #[cfg(target_os = "macos")]
            if kind == FileKind::Movie && len > vibeshell_native_core::MovieFile::LIMIT {
                return Err(if zh { "MP4 不能超过 64 MiB。" } else { "MP4 exceeds 64 MiB." }.into());
            }
            let prefix = kind == FileKind::Text && len > limit as u64;
            if !prefix && len > limit as u64 {
                return Err("Document exceeds the size limit.".into());
            }
            let expected = len.min(limit as u64) as usize;
            remaining_input = remaining_input
                .checked_sub(expected)
                .ok_or("Open fewer files at once (96 MiB per batch).")?;
            #[cfg(target_os = "macos")]
            if kind == FileKind::Movie {
                if bytes + preview::movie::BUDGET > BATCH_LIMIT {
                    return Err(if zh { "请先关闭部分文件，为视频腾出空间。" } else { "Close some files to make room for a video." }.into());
                }
                let file = vibeshell_native_core::MovieFile::local(&path, len).map_err(|_| {
                    if zh { "无法读取完整的 MP4 文件。请检查格式和磁盘空间，最多可同时打开四个视频。" }
                    else { "Cannot stage this MP4. Check the file and disk space. Open at most four videos." }
                })?;
                bytes += preview::movie::BUDGET;
                open.push(path.clone());
                files.push((path, Some(preview::movie::Movie::loaded(file)), index));
                return Ok(());
            }
            let loaded = if prefix {
                let file = File::open(&path).map_err(|e| e.to_string())?;
                let mut data = vec![0; limit + 1];
                file.take(limit as u64 + 1)
                    .read_exact(&mut data)
                    .map_err(|_| "File changed during preview.")?;
                data.truncate(limit);
                preview::text_prefix(data)?
            } else {
                let bytes = read_bytes(&path, expected)?;
                if bytes.len() != expected {
                    return Err("Document changed while opening.".into());
                }
                preview::from_bytes(&path, bytes)?
            };
            let size = loaded.text.len() + loaded.preview.memory();
            if bytes + size > BATCH_LIMIT {
                return Err("Close some documents first (96 MiB total).".into());
            }

            bytes += size;
            open.push(path.clone());
            files.push((path, Some(loaded), index));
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
            if zh {
                format!(
                    "已跳过 {skipped} 个文件。{}",
                    error.unwrap_or_else(|| "最多选择 128 个文件。".into())
                )
            } else {
                format!(
                    "{skipped} skipped. {}",
                    error.unwrap_or_else(|| "Select at most 128 files.".into())
                )
            }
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
        for bad in [vec![0xff], vec![0], vec![0; TEXT_LIMIT + 1]] {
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
    fn oversize_markdown_opens_only_a_read_only_utf8_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.md");
        let mut data = vec![b'x'; TEXT_LIMIT - 1];
        data.extend_from_slice("中文".as_bytes());
        fs::write(&path, &data).unwrap();
        let batch = load(vec![path.clone()], vec![], 0);
        let loaded = batch.files[0].1.as_ref().unwrap();
        assert!(loaded.preview.read_only() && loaded.preview.has_editor());
        assert_eq!(loaded.text.len(), TEXT_LIMIT - 1);
        assert!(save(&path, &loaded.text, "change").is_err());
        assert!(fs::read(&path).unwrap() == data);
        assert_eq!(FileKind::Zip.preview_kind().limit(), 32 * 1024 * 1024);
        assert_eq!(FileKind::Raster.preview_kind().limit(), 64 * 1024 * 1024);
    }

    #[test]
    fn binary_routes_preflight_unsupported_and_preserve_svg_source() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("large.Mkv");
        File::create(&video)
            .unwrap()
            .set_len(preview::INPUT_LIMIT as u64 + 1)
            .unwrap();
        let svg = dir.path().join("icon.SvG");
        fs::write(&svg, "<svg/>").unwrap();
        let batch = load(vec![video, svg.clone()], vec![], 0);
        assert!(batch.error.unwrap().contains(FileKind::NO_VIEWER));
        assert_eq!(batch.files.len(), 1);
        let loaded = batch.files[0].1.as_ref().unwrap();
        assert_eq!(loaded.text, "<svg/>");
        assert!(loaded.preview.has_editor());

        #[cfg(unix)]
        {
            let alias = dir.path().join("not-an-image.png");
            std::os::unix::fs::symlink(&svg, &alias).unwrap();
            assert!(load(vec![alias], vec![], 0).files.is_empty());
        }
    }

    #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
    #[test]
    fn pdf_limits_include_source_and_future_page_sizes() {
        use crate::documents::pdf_worker::{FIXTURE, INPUT_LIMIT, PAGE_BUDGET};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.pdf");
        File::create(&path)
            .unwrap()
            .set_len(INPUT_LIMIT as u64 + 1)
            .unwrap();
        let batch = load(vec![path.clone()], vec![], 0);
        assert!(batch.files.is_empty() && batch.error.unwrap().contains("size limit"));
        fs::write(&path, FIXTURE).unwrap();
        let used = BATCH_LIMIT - PAGE_BUDGET - FIXTURE.len();
        assert_eq!(load(vec![path.clone()], vec![], used).files.len(), 1);
        assert!(load(vec![path], vec![], used + 1).files.is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn movie_limits_do_not_change_text_or_binary_admission() {
        use super::preview::movie::BUDGET;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.Mp4");
        File::create(&path)
            .unwrap()
            .set_len(vibeshell_native_core::MovieFile::LIMIT + 1)
            .unwrap();
        let batch = load(vec![path.clone()], vec![], 0);
        assert!(batch.files.is_empty() && batch.error.unwrap().contains("MP4 exceeds 64 MiB"));
        fs::write(&path, b"#EXTM3U\n").unwrap();
        assert!(load(vec![path.clone()], vec![], 0).files.is_empty());
        fs::write(&path, b"\0\0\0\x10ftypisom\0\0\0\0").unwrap();
        assert!(
            load(vec![path.clone()], vec![], BATCH_LIMIT - BUDGET + 1)
                .files
                .is_empty()
        );
        let batch = load(vec![path], vec![], BATCH_LIMIT - BUDGET);
        let loaded = batch.files[0].1.as_ref().unwrap();
        assert!(
            loaded.text.is_empty() && loaded.preview.read_only() && !loaded.preview.has_editor()
        );
        assert_eq!(loaded.preview.memory(), BUDGET);
        assert_eq!(FileKind::Text.preview_kind().limit(), 4 << 20);
        assert_eq!(FileKind::Raster.preview_kind().limit(), 64 << 20);
        assert_eq!(FileKind::Zip.preview_kind().limit(), 32 << 20);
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
