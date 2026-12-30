//! Explicit review of a closed, local copy of the old `recordings` folder.
//! The database is not an authority for this format. No paths from a DB,
//! profile migration, shell, or change to modern recording checks.
use super::{Backend, Path, PathBuf, Uuid, TRANSCRIPT_BYTES};
use crate::backend::{canonical_with_missing_tail, contains_path};
use anyhow::{ensure, Result};
use chrono::NaiveDateTime;
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Component, time::SystemTime};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use unix::{stamp, Directory};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{stamp, Directory};

const MAX_LOG: u64 = 2 * 1024 * 1024;
const FORMAT: &str = "%Y-%m-%d_%H-%M-%S.log";
const BAD_ROOT: &str = "Choose a closed, local recordings copy outside all VibeShell profiles. Links and unsupported volumes are refused.";
const CHANGED: &str = "Recording unavailable or changed. Select the closed copy again.";

#[derive(PartialEq, Eq)]
pub(crate) struct Stamp {
    device: u64,
    id: u64,
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
    #[cfg(windows)]
    changed: SystemTime,
}

pub struct Export {
    root: PathBuf,
    origin: Stamp,
    slots: Vec<Slot>,
}

pub struct Slot {
    session: String,
    basename: String,
    parent: Stamp,
    file: Stamp,
}

impl Slot {
    pub fn label(&self) -> String {
        format!(
            "{} {} UTC · {} bytes · #{}",
            &self.basename[..10],
            self.basename[11..19].replace('-', ":"),
            self.file.len,
            &self.session[..8]
        )
    }

    pub fn supported(&self) -> bool {
        self.file.len <= MAX_LOG
    }
}

pub struct Review {
    pub digest: String,
    /// Only the inert preview prefix, not an archive of the recording.
    pub preview: Vec<u8>,
    pub truncated: bool,
}

#[derive(Debug)]
struct OverBudget;
impl std::fmt::Display for OverBudget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "Folder too large. Use a copy with at most 64 top-level and 256 nested entries.",
        )
    }
}
impl std::error::Error for OverBudget {}

fn consume(budget: &mut usize) -> Result<()> {
    *budget = budget.checked_sub(1).ok_or(OverBudget)?;
    Ok(())
}

fn recording_name(name: &str) -> bool {
    name.len() == 23
        && name.is_ascii()
        && NaiveDateTime::parse_from_str(name, FORMAT).is_ok_and(|t| {
            !name.starts_with("0000")
                && t.and_utc().timestamp_subsec_nanos() < 1_000_000_000
                && t.format(FORMAT).to_string() == name
        })
}

pub(crate) fn outside_profiles(root: &Path, protected: &[PathBuf]) -> Result<()> {
    let resolved = root.canonicalize()?;
    for path in protected {
        let old = canonical_with_missing_tail(path)?;
        ensure!(!contains_path(&old, &resolved) && !contains_path(&resolved, &old));
    }
    Ok(())
}

impl Backend {
    /// Called by a background worker after one explicit directory selection.
    pub fn browse_recording_export(&self, path: &Path) -> Result<Export, String> {
        let scan = || -> Result<Export> {
            let base = directories::BaseDirs::new().ok_or_else(|| anyhow::anyhow!("no base"))?;
            let old = directories::ProjectDirs::from("com", "vibeshell", "VibeShell")
                .ok_or_else(|| anyhow::anyhow!("no historic profile"))?;
            Export::scan(
                path,
                &[
                    crate::platform::default_app_data_dir()?,
                    old.data_dir().into(),
                    base.data_dir().join("com.vibeshell.gpui"),
                    self.profile_root.clone(),
                ],
            )
        };
        scan().map_err(|err| match err.downcast_ref::<OverBudget>() {
            Some(limit) => limit.to_string(),
            None => BAD_ROOT.to_string(),
        })
    }
}

impl Export {
    fn scan(path: &Path, protected: &[PathBuf]) -> Result<Self> {
        ensure!(path.is_absolute() && path.file_name() == Some("recordings".as_ref()));
        ensure!(!path.components().any(|p| matches!(p, Component::ParentDir)));
        let root = Directory::root(path)?;
        let origin = root.stamp()?;
        outside_profiles(path, protected)?;
        ensure!(Directory::root(path)?.stamp()? == origin);

        let mut slots = Vec::new();
        let mut children = 256;
        for session in root.names(&mut 64)? {
            if !Uuid::parse_str(&session).is_ok_and(|id| id.to_string() == session) {
                continue;
            }
            let dir = root.child(&session)?;
            ensure!(dir.stamp()?.device == origin.device);
            for basename in dir.names(&mut children)? {
                if !recording_name(&basename) {
                    continue;
                }
                let file = stamp(&dir.file(&basename)?, false)?;
                ensure!(file.device == origin.device);
                slots.push(Slot {
                    session: session.clone(),
                    basename,
                    file,
                    parent: dir.stamp()?,
                });
            }
        }
        ensure!(Directory::root(path)?.stamp()? == origin);
        slots.sort_by(|a, b| b.basename.cmp(&a.basename).then(a.session.cmp(&b.session)));
        Ok(Self {
            root: path.into(),
            origin,
            slots,
        })
    }

    pub fn slots(&self) -> &[Slot] {
        &self.slots
    }

    fn open(&self, item: &Slot) -> Result<(Directory, Directory, File)> {
        let root = Directory::root(&self.root)?;
        ensure!(root.stamp()? == self.origin);
        let dir = root.child(&item.session)?;
        ensure!(dir.stamp()? == item.parent);
        let file = dir.file(&item.basename)?;
        ensure!(stamp(&file, false)? == item.file);
        Ok((root, dir, file))
    }

    pub fn review(&self, index: usize) -> Result<Review, String> {
        self.checked_review(index, || ())
            .map_err(|_| CHANGED.to_string())
    }

    fn checked_review(&self, index: usize, after_read: impl FnOnce()) -> Result<Review> {
        let slot = self
            .slots
            .get(index)
            .ok_or_else(|| anyhow::anyhow!("invalid selection"))?;
        ensure!(slot.supported());
        let (_root, _dir, file) = self.open(slot)?;
        let mut bytes = Vec::new();
        (&file).take(MAX_LOG + 1).read_to_end(&mut bytes)?;
        after_read();
        ensure!(bytes.len() as u64 == slot.file.len && stamp(&file, false)? == slot.file);
        self.open(slot)?;
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let truncated = bytes.len() > TRANSCRIPT_BYTES;
        bytes.truncate(TRANSCRIPT_BYTES);
        Ok(Review {
            digest,
            preview: bytes,
            truncated,
        })
    }
}

#[cfg(test)]
mod tests;
