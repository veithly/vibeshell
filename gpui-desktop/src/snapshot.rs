//! Stores only native layout metadata, not transports, credentials or drafts.
use crate::layout::{Layout, Node};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const FILENAME: &str = "gpui-workspace-v1.json";
const MAX_JSON: u64 = 1024 * 1024;
const MAX_TABS: usize = 100;
static SAVE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedTab {
    pub id: u64,
    pub profile_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub theme: String,
    pub tabs: Vec<SavedTab>,
    pub active: Option<u64>,
    pub groups: Vec<Node>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope<T> {
    version: u32,
    snapshot: T,
}

pub fn data_dir() -> Result<PathBuf, String> {
    if let Some(value) = std::env::var_os("VIBESHELL_GPUI_DATA_DIR") {
        let path = PathBuf::from(value);
        return if path.is_absolute() {
            Ok(path)
        } else {
            Err("VIBESHELL_GPUI_DATA_DIR must be an absolute directory".into())
        };
    }
    directories::BaseDirs::new()
        .map(|base| base.data_dir().join("com.vibeshell.desktop"))
        .ok_or_else(|| "Could not determine the VibeShell data directory".into())
}

pub fn load() -> Result<Option<Snapshot>, String> {
    load_from(&data_dir()?)
}

pub fn save(snapshot: &Snapshot) -> Result<(), String> {
    save_to(&data_dir()?, snapshot)
}

fn validate(s: &Snapshot) -> Result<(), String> {
    if s.theme.is_empty() || s.theme.len() > 80 || s.theme.chars().any(char::is_control) {
        return Err("Invalid workspace theme name".into());
    }
    if s.tabs.len() > MAX_TABS || s.groups.len() > MAX_TABS {
        return Err("Workspace has too many saved tabs or groups".into());
    }
    let mut tabs = BTreeSet::new();
    for tab in &s.tabs {
        if !tabs.insert(tab.id) {
            return Err("The workspace contains duplicate tab IDs".into());
        }
        if tab.profile_id.as_ref().is_some_and(|id| {
            id.is_empty()
                || id.len() > 128
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        }) {
            return Err("The workspace contains an invalid server profile ID".into());
        }
    }
    if s.active.is_some_and(|id| !tabs.contains(&id)) {
        return Err("The selected tab does not exist in the workspace".into());
    }
    let mut seen = BTreeSet::new();
    for group in &s.groups {
        Layout::new(group.clone()).map_err(|error| format!("Invalid saved split: {error:?}"))?;
        visit(group, &tabs, &mut seen)?;
    }
    Ok(())
}

fn visit(node: &Node, tabs: &BTreeSet<u64>, seen: &mut BTreeSet<u64>) -> Result<(), String> {
    match node {
        Node::Pane(id) => {
            if tabs.contains(id) && seen.insert(*id) {
                Ok(())
            } else {
                Err("Saved pane references a missing or already assigned tab".into())
            }
        }
        Node::Split { first, second, .. } => {
            visit(first, tabs, seen)?;
            visit(second, tabs, seen)
        }
    }
}

fn load_from(dir: &Path) -> Result<Option<Snapshot>, String> {
    let path = dir.join(FILENAME);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("Could not inspect saved workspace: {err}")),
    };
    if !metadata.is_file() || metadata.len() > MAX_JSON {
        return Err("Saved workspace must be a regular file under 1 MiB".into());
    }
    let file = File::open(&path).map_err(|err| format!("Could not open saved workspace: {err}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_JSON + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("Could not read saved workspace: {err}"))?;
    if bytes.len() as u64 > MAX_JSON {
        return Err("Saved workspace exceeds the size limit".into());
    }
    let item: Envelope<Snapshot> = serde_json::from_slice(&bytes)
        .map_err(|err| format!("Could not decode saved workspace: {err}"))?;
    if item.version != 1 {
        return Err("Saved workspace uses an unsupported version".into());
    }
    validate(&item.snapshot)?;
    Ok(Some(item.snapshot))
}

fn save_to(dir: &Path, snapshot: &Snapshot) -> Result<(), String> {
    validate(snapshot)?;
    let bytes = serde_json::to_vec(&Envelope {
        version: 1,
        snapshot,
    })
    .map_err(|err| format!("Could not encode workspace: {err}"))?;
    if bytes.len() as u64 > MAX_JSON {
        return Err("Workspace exceeds the size limit".into());
    }
    fs::create_dir_all(dir)
        .map_err(|err| format!("Could not create workspace directory: {err}"))?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    for _ in 0..32 {
        let seq = SAVE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let stage = dir.join(format!(".gpui-workspace-{}-{seq}.tmp", std::process::id()));
        let mut file = match options.open(&stage) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("Could not stage workspace: {err}")),
        };
        let written = file.write_all(&bytes).and_then(|_| file.sync_all());
        drop(file); // Windows requires closing the file before replacement.
        let result = written.and_then(|_| fs::rename(&stage, dir.join(FILENAME)));
        if result.is_err() {
            let _ = fs::remove_file(&stage);
        }
        return result.map_err(|err| format!("Could not store workspace: {err}"));
    }
    Err("Could not allocate a unique temporary workspace file".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "vibeshell-gpui-snapshot-test-{}-{}",
                std::process::id(),
                SAVE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> Snapshot {
        Snapshot {
            theme: "Tokyo Night".into(),
            tabs: vec![SavedTab {
                id: 8,
                profile_id: Some("saved-profile-1".into()),
            }],
            active: Some(8),
            groups: vec![Node::Pane(8)],
        }
    }

    #[test]
    fn atomic_overwrite_round_trips_metadata() {
        let dir = TestDir::new();
        assert_eq!(load_from(&dir.0).unwrap(), None);
        let mut expected = fixture();
        save_to(&dir.0, &expected).unwrap();
        assert_eq!(load_from(&dir.0).unwrap(), Some(expected.clone()));
        expected.theme = "Light".into();
        save_to(&dir.0, &expected).unwrap();
        assert_eq!(load_from(&dir.0).unwrap(), Some(expected));
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn invalid_state_never_replaces_previous_file() {
        let dir = TestDir::new();
        let valid = fixture();
        save_to(&dir.0, &valid).unwrap();
        let mut invalid = valid.clone();
        invalid.groups.push(Node::Pane(8));
        assert!(save_to(&dir.0, &invalid).is_err());
        invalid.groups = vec![Node::Pane(999)];
        assert!(save_to(&dir.0, &invalid).is_err());
        invalid.groups.clear();
        invalid.active = Some(999);
        assert!(save_to(&dir.0, &invalid).is_err());
        assert_eq!(load_from(&dir.0).unwrap(), Some(valid));
    }

    #[test]
    fn rejects_unknown_schema_and_oversize_file() {
        let dir = TestDir::new();
        let path = dir.0.join(FILENAME);
        fs::write(
            &path,
            serde_json::to_vec(&Envelope {
                version: 2,
                snapshot: fixture(),
            })
            .unwrap(),
        )
        .unwrap();
        assert!(load_from(&dir.0).is_err());
        fs::write(&path, vec![0; MAX_JSON as usize + 1]).unwrap();
        assert!(load_from(&dir.0).is_err());
    }
}
