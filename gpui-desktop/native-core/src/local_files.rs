//! Local counterpart of the SFTP panel, only for an identified local PTY.
//! Block path manipulation across refreshes: edits apply only to a single
//! named child of the last successfully listed directory.
use crate::files::{SftpCommand, SftpEntry, SftpResponse, EDIT_LIMIT};
use anyhow::{anyhow, ensure, Result};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::UNIX_EPOCH,
};

fn name(path: &Path) -> Result<String> {
    let raw = path
        .to_str()
        .ok_or_else(|| anyhow!("Unsupported non-UTF8 path"))?;
    #[cfg(windows)]
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(raw).replace('\\', "/");
    Ok(raw.to_owned())
}

fn leaf(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && !matches!(value, "." | "..")
            && !value.contains('/')
            && !value.chars().any(char::is_control),
        "Invalid local file name"
    );
    #[cfg(windows)]
    {
        let stem = value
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
            !device
                && !value.ends_with([' ', '.'])
                && !value.contains(['\\', ':', '<', '>', '"', '|', '?', '*']),
            "Invalid Windows file name"
        );
    }
    Ok(())
}

fn regular_file(path: &Path) -> Result<fs::Metadata> {
    let stat = fs::symlink_metadata(path)?;
    ensure!(stat.file_type().is_file(), "Not a regular file");
    Ok(stat)
}

fn copy(source: &Path, target: &Path) -> Result<()> {
    let size = regular_file(source)?.len();
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("Missing destination directory"))?;
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    let copied = std::io::copy(&mut fs::File::open(source)?, &mut output)?;
    ensure!(size == copied, "Source changed during copy");
    output.flush()?;
    output.persist_noclobber(target)?;
    Ok(())
}

pub(super) fn execute(
    command: SftpCommand,
    cwd: &Mutex<Option<String>>,
    start: Option<String>,
) -> Result<SftpResponse> {
    let mut location = cwd
        .lock()
        .map_err(|_| anyhow!("Local directory unavailable"))?;
    let child = |path: &str| -> Result<PathBuf> {
        let dir = location
            .as_deref()
            .ok_or_else(|| anyhow!("List a directory first"))?;
        let (base, file) = path
            .rsplit_once('/')
            .ok_or_else(|| anyhow!("Missing directory"))?;
        ensure!(
            base == dir.trim_end_matches('/'),
            "Local directory changed; refresh and try again"
        );
        leaf(file)?;
        Ok(Path::new(dir).join(file))
    };
    match command {
        SftpCommand::List(path) => {
            let path = if path == "." || path.is_empty() || path == "~" {
                start
                    .map(PathBuf::from)
                    .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().to_owned()))
                    .ok_or_else(|| anyhow!("Local home unavailable"))?
            } else {
                PathBuf::from(path)
            };
            ensure!(path.is_absolute(), "Expected an absolute local path");
            #[cfg(windows)]
            {
                use std::path::{Component, Prefix};
                ensure!(
                    matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_))),
                    "Expected a local drive"
                );
                for component in path.components() {
                    if let Component::Normal(file) = component {
                        leaf(file.to_str().ok_or_else(|| anyhow!("Invalid local path"))?)?;
                    }
                }
            }
            let directory = fs::canonicalize(path)?;
            let mut entries = Vec::new();
            for item in fs::read_dir(&directory)? {
                let item = item?;
                let Ok(file) = item.file_name().into_string() else {
                    continue;
                };
                if leaf(&file).is_err() {
                    continue;
                }
                let stat = item.metadata()?;
                #[cfg(unix)]
                let permissions = {
                    use std::os::unix::fs::PermissionsExt;
                    Some(stat.permissions().mode())
                };
                #[cfg(not(unix))]
                let permissions = None;
                entries.push(SftpEntry {
                    name: file,
                    path: name(&item.path())?,
                    is_dir: stat.is_dir(),
                    size: stat.len(),
                    permissions,
                    modified: stat
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .and_then(|d| u32::try_from(d.as_secs()).ok()),
                });
            }
            entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
            *location = Some(name(&directory)?);
            return Ok(SftpResponse::Entries(entries));
        }
        SftpCommand::Read(path) => {
            let path = child(&path)?;
            regular_file(&path)?;
            let mut data = Vec::new();
            fs::File::open(path)?
                .take(EDIT_LIMIT as u64 + 1)
                .read_to_end(&mut data)?;
            ensure!(
                data.len() <= EDIT_LIMIT,
                "File exceeds the 1 MiB editor limit"
            );
            return Ok(SftpResponse::Data(data));
        }
        SftpCommand::Write { path, data } => {
            ensure!(
                data.len() <= EDIT_LIMIT,
                "Content exceeds the 1 MiB editor limit"
            );
            let path = child(&path)?;
            let existing = regular_file(&path)?;
            ensure!(!existing.permissions().readonly(), "File is read-only");
            let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            staged.write_all(&data)?;
            staged.flush()?;
            staged.as_file().set_permissions(existing.permissions())?;
            staged.persist(path)?;
        }
        SftpCommand::Mkdir(path) => fs::create_dir(child(&path)?)?,
        SftpCommand::RemoveFile(path) => fs::remove_file(child(&path)?)?,
        SftpCommand::Rmdir(path) => fs::remove_dir(child(&path)?)?,
        SftpCommand::Rename { from, to } => {
            let target = child(&to)?;
            match fs::symlink_metadata(&target) {
                Ok(_) => anyhow::bail!("Destination exists"),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            fs::rename(child(&from)?, target)?;
        }
        SftpCommand::Upload { local, remote } => copy(&local, &child(&remote)?)?,
        SftpCommand::Download { remote, local } => copy(&child(&remote)?, &local)?,
    }
    Ok(SftpResponse::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_panel_is_scoped_to_last_directory_and_wont_clobber() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = Mutex::new(None);
        let run = |command| execute(command, &cwd, None);
        let path = temp.path().join("hello.txt");
        fs::write(&path, "hello").unwrap();
        run(SftpCommand::List(name(temp.path()).unwrap())).unwrap();
        let dir = cwd.lock().unwrap().clone().unwrap();
        let file = format!("{dir}/hello.txt");
        let data = "你好".as_bytes().to_vec();
        run(SftpCommand::Write {
            path: file.clone(),
            data: data.clone(),
        })
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), data);
        let second = format!("{dir}/other.txt");
        run(SftpCommand::Upload {
            local: path.clone(),
            remote: second.clone(),
        })
        .unwrap();
        assert!(run(SftpCommand::Rename {
            from: file.clone(),
            to: second
        })
        .is_err());
        assert!(run(SftpCommand::Read(format!("{dir}/../other.txt"))).is_err());
        assert!(run(SftpCommand::RemoveFile(format!("{dir}/."))).is_err());
        assert!(run(SftpCommand::Write {
            path: file,
            data: vec![0; EDIT_LIMIT + 1]
        })
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), data);
    }
}
