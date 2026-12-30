//! Stores only native layout metadata, not transports, credentials or drafts.
use crate::layout::{Layout, Node};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vibeshell_native_core::Backend;

const FILENAME: &str = "gpui-workspace-v1.json";
const MAX_JSON: u64 = 1024 * 1024;
const MAX_TABS: usize = 100;
pub(crate) const MAX_PLUGINS: usize = 128;
static SAVE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedRemote {
    /// Workspace page, never a persistent or running SSH channel ID.
    pub origin: u64,
    pub path: String,
}

/// An inert tab, never a request to start a transport or invoke an action.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedPlugin {
    pub id: String,
    pub revision: [u8; 32],
    /// None after losing the original terminal. Never resolve by host name,
    /// profile ID, or a page number later reused by another session.
    pub origin: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedTab {
    pub id: u64,
    pub profile_id: Option<String>,
    /// File and plugin references require an authenticated envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_file: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_file: Option<SavedRemote>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "plugin_ref"
    )]
    pub plugin: Option<SavedPlugin>,
    /// No endpoint, login command, or key data belongs in the layout. Older
    /// snapshots have only the profile ID and must use the launcher to review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_revision: Option<[u8; 32]>,
}

// A missing field is a legacy tab. An explicit null must not start a shell.
fn plugin_ref<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<SavedPlugin>, D::Error> {
    SavedPlugin::deserialize(d).map(Some)
}

impl SavedTab {
    pub fn is_terminal(&self) -> bool {
        self.plugin.is_none() && self.local_file.is_none() && self.remote_file.is_none()
    }
}

/// The last usable native bounds for a detached workspace. Coordinates are
/// logical screen coordinates; the display UUID is only a placement hint.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindowGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_uuid: Option<String>,
}

impl WindowGeometry {
    pub(crate) fn from_values(
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        display_uuid: Option<String>,
    ) -> Option<Self> {
        if [x, y, width, height].iter().all(|value| value.is_finite()) && width > 0. && height > 0.
        {
            Some(Self {
                x,
                y,
                width,
                height,
                display_uuid,
            })
        } else {
            None
        }
    }

    pub(crate) fn clamped_to(&self, screen: ScreenBounds, min_width: f32, min_height: f32) -> Self {
        let width = self.width.max(min_width).min(screen.width.max(1.));
        let height = self.height.max(min_height).min(screen.height.max(1.));
        let max_x = screen.x + (screen.width - width).max(0.);
        let max_y = screen.y + (screen.height - height).max(0.);
        Self {
            x: self.x.clamp(screen.x, max_x),
            y: self.y.clamp(screen.y, max_y),
            width,
            height,
            display_uuid: self.display_uuid.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScreenBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DetachedWindow {
    pub id: u64,
    pub tabs: Vec<SavedTab>,
    pub active: Option<u64>,
    pub groups: Vec<Node>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<WindowGeometry>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub theme: String,
    pub tabs: Vec<SavedTab>,
    pub active: Option<u64>,
    pub groups: Vec<Node>,
    /// Version 3 adds detached-window metadata. v1/v2 files deserialize with
    /// an empty list and keep their original behavior.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detached: Vec<DetachedWindow>,
}

#[derive(Default, Debug, PartialEq)]
pub(crate) struct RestoreCounts {
    pub shells: usize,
    pub ssh: usize,
    pub files: usize,
    pub remote: usize,
    pub plugins: usize,
}

impl Snapshot {
    pub(crate) fn all_tabs(&self) -> impl Iterator<Item = &SavedTab> {
        self.tabs
            .iter()
            .chain(self.detached.iter().flat_map(|w| &w.tabs))
    }

    pub(crate) fn counts(&self) -> RestoreCounts {
        let mut counts = RestoreCounts::default();
        for tab in self.all_tabs() {
            if tab.local_file.is_some() {
                counts.files += 1;
            } else if tab.remote_file.is_some() {
                counts.remote += 1;
            } else if tab.plugin.is_some() {
                counts.plugins += 1;
            } else if tab.profile_id.is_some() {
                counts.ssh += 1;
            } else {
                counts.shells += 1;
            }
        }
        counts
    }

    /// Never turn a missing or unreviewed server into a local shell. Collapse
    /// only its leaf; keep the surviving split proportions and active pane.
    pub(crate) fn reviewed(&self, profiles: &[vibeshell_native_core::Profile]) -> (Self, usize) {
        let mut saved = self.clone();
        let mut skipped = Vec::new();
        saved.tabs.retain(|t| {
            let Some(id) = &t.profile_id else {
                return true;
            };
            if profiles
                .iter()
                .any(|p| &p.id == id && Some(p.revision) == t.route_revision)
            {
                true
            } else {
                skipped.push(t.id);
                false
            }
        });
        for &id in &skipped {
            saved.remove_leaf(id);
        }
        for window in &mut saved.detached {
            let mut removed = Vec::new();
            window.tabs.retain(|tab| {
                let Some(profile_id) = &tab.profile_id else {
                    return true;
                };
                let keep = profiles.iter().any(|profile| {
                    &profile.id == profile_id && Some(profile.revision) == tab.route_revision
                });
                if !keep {
                    removed.push(tab.id);
                    skipped.push(tab.id);
                }
                keep
            });
            for id in removed {
                remove_leaf_from(&mut window.groups, &mut window.active, id);
            }
        }
        saved.retain_remote_files(|file| !skipped.contains(&file.origin));
        for tab in saved
            .tabs
            .iter_mut()
            .chain(saved.detached.iter_mut().flat_map(|w| &mut w.tabs))
        {
            if let Some(plugin) = &mut tab.plugin {
                plugin.origin = plugin.origin.filter(|id| !skipped.contains(id));
            }
        }
        saved.detached.retain(|window| !window.tabs.is_empty());
        (saved, skipped.len())
    }

    fn remove_leaf(&mut self, id: u64) {
        remove_leaf_from(&mut self.groups, &mut self.active, id);
    }

    pub fn retain_files(&mut self, mut keep: impl FnMut(&Path) -> bool) -> usize {
        let mut skipped = Vec::new();
        self.tabs.retain(|t| {
            if t.local_file.as_deref().is_some_and(|path| !keep(path)) {
                skipped.push(t.id);
                return false;
            }
            true
        });
        for &id in &skipped {
            self.remove_leaf(id);
        }
        let mut removed_total = skipped.len();
        for window in &mut self.detached {
            let removed = window
                .tabs
                .iter()
                .filter(|tab| tab.local_file.as_deref().is_some_and(|path| !keep(path)))
                .map(|tab| tab.id)
                .collect::<Vec<_>>();
            removed_total += removed.len();
            window.tabs.retain(|tab| !removed.contains(&tab.id));
            for id in removed {
                remove_leaf_from(&mut window.groups, &mut window.active, id);
            }
        }
        self.detached.retain(|window| !window.tabs.is_empty());
        removed_total
    }

    pub fn retain_remote_files(&mut self, keep: impl Fn(&SavedRemote) -> bool) {
        let mut removed = Vec::new();
        self.tabs.retain(|t| {
            if t.remote_file.as_ref().is_some_and(|f| !keep(f)) {
                removed.push(t.id);
                return false;
            }
            true
        });
        for id in removed {
            self.remove_leaf(id);
        }
        for window in &mut self.detached {
            let removed = window
                .tabs
                .iter()
                .filter(|tab| tab.remote_file.as_ref().is_some_and(|file| !keep(file)))
                .map(|tab| tab.id)
                .collect::<Vec<_>>();
            window.tabs.retain(|tab| !removed.contains(&tab.id));
            for id in removed {
                remove_leaf_from(&mut window.groups, &mut window.active, id);
            }
        }
        self.detached.retain(|window| !window.tabs.is_empty());
    }

    pub fn file_count(&self) -> usize {
        let counts = self.counts();
        counts.files + counts.remote
    }
}

fn remove_leaf_from(groups: &mut Vec<Node>, active: &mut Option<u64>, id: u64) {
    *groups = std::mem::take(groups)
        .into_iter()
        .filter_map(|node| node.remove(id).0)
        .collect();
    if *active == Some(id) {
        *active = None;
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope<T> {
    version: u32,
    snapshot: T,
}

pub fn save(backend: &Result<Backend, String>, snapshot: &Snapshot) -> Result<(), String> {
    let backend = backend.as_ref().map_err(Clone::clone)?;
    store_bytes(backend.profile_path(), &encode(snapshot, Some(backend))?)
}

pub fn encode(snapshot: &Snapshot, backend: Option<&Backend>) -> Result<Vec<u8>, String> {
    validate(snapshot)?;
    let counts = snapshot.counts();
    let protected = counts.files + counts.remote + counts.plugins > 0;
    let version = match (counts.plugins, snapshot.detached.is_empty(), protected) {
        (1.., _, _) => 4,
        (_, false, _) => 3,
        (_, true, true) => 2,
        (_, true, false) => 1,
    };
    let bytes = if !protected {
        serde_json::to_vec(&Envelope { version, snapshot })
    } else {
        let raw = serde_json::to_vec(snapshot).map_err(|_| "Could not encode workspace")?;
        let sealed = backend
            .ok_or("Missing workspace profile")?
            .seal_workspace(&raw)
            .map_err(|_| "Could not protect workspace")?;
        serde_json::to_vec(&Envelope {
            version,
            snapshot: sealed,
        })
    }
    .map_err(|_| "Could not encode workspace")?;
    if bytes.len() as u64 > MAX_JSON {
        return Err("Workspace exceeds the size limit".into());
    }
    Ok(bytes)
}

fn validate(s: &Snapshot) -> Result<(), String> {
    if s.theme.is_empty() || s.theme.len() > 80 || s.theme.chars().any(char::is_control) {
        return Err("Invalid workspace theme name".into());
    }
    let counts = s.counts();
    if counts.shells + counts.ssh > MAX_TABS
        || counts.files + counts.remote > crate::documents::MAX_FILES
        || counts.plugins > MAX_PLUGINS
        || s.groups.len() > s.tabs.len()
    {
        return Err("Workspace has too many saved tabs or groups".into());
    }
    let mut plugins = BTreeSet::new();
    for tab in s.all_tabs() {
        let Some(plugin) = &tab.plugin else { continue };
        // docs/plugin-spec.md §3, including IDs no longer in the catalog.
        let id = plugin.id.as_bytes();
        if !(3..=64).contains(&id.len())
            || !id[0].is_ascii_alphanumeric()
            || !id
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(b))
            || tab.profile_id.is_some()
            || tab.route_revision.is_some()
            || tab.remote_file.is_some()
            || tab.local_file.is_some()
        {
            return Err("Invalid plugin reference".into());
        }
        if let Some(origin) = plugin.origin
            && (!plugins.insert((origin, &plugin.id))
                || !s.all_tabs().any(|t| {
                    t.id == origin
                        && t.is_terminal()
                        && (t.profile_id.is_none() || t.route_revision.is_some())
                }))
        {
            return Err("Invalid or duplicate plugin origin".into());
        }
    }
    let mut tabs = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut remote_paths = BTreeSet::new();
    for tab in &s.tabs {
        validate_tab(tab, s, &mut tabs, &mut paths, &mut remote_paths)?;
    }
    if s.active.is_some_and(|id| !tabs.contains(&id)) {
        return Err("The selected tab does not exist in the workspace".into());
    }
    let mut seen = BTreeSet::new();
    for group in &s.groups {
        Layout::new(group.clone()).map_err(|error| format!("Invalid saved split: {error:?}"))?;
        visit(group, &tabs, &mut seen)?;
    }
    if counts.plugins > 0 && seen.len() != tabs.len() {
        return Err("Incomplete plugin workspace layout".into());
    }
    let mut windows = BTreeSet::new();
    for window in &s.detached {
        if window.id == 0
            || !windows.insert(window.id)
            || window.tabs.is_empty()
            || window.groups.is_empty()
        {
            return Err("Invalid detached workspace".into());
        }
        if window.geometry.as_ref().is_some_and(|geometry| {
            ![geometry.x, geometry.y, geometry.width, geometry.height]
                .iter()
                .all(|value| value.is_finite())
                || geometry.width <= 0.
                || geometry.height <= 0.
        }) {
            return Err("Invalid detached window geometry".into());
        }
        let mut window_tabs = BTreeSet::new();
        for tab in &window.tabs {
            validate_tab(tab, s, &mut tabs, &mut paths, &mut remote_paths)?;
            window_tabs.insert(tab.id);
        }
        if window.active.is_some_and(|id| !window_tabs.contains(&id)) {
            return Err("The selected detached tab does not exist".into());
        }
        let mut window_seen = BTreeSet::new();
        for group in &window.groups {
            Layout::new(group.clone())
                .map_err(|error| format!("Invalid detached split: {error:?}"))?;
            visit(group, &window_tabs, &mut window_seen)?;
        }
        if window_seen.len() != window_tabs.len() {
            return Err("Detached workspace does not contain all saved tabs".into());
        }
    }
    Ok(())
}

fn validate_tab(
    tab: &SavedTab,
    snapshot: &Snapshot,
    tabs: &mut BTreeSet<u64>,
    paths: &mut BTreeSet<PathBuf>,
    remote_paths: &mut BTreeSet<(u64, String)>,
) -> Result<(), String> {
    if let Some(remote) = &tab.remote_file {
        let trusted = snapshot.all_tabs().any(|origin| {
            origin.id == remote.origin
                && origin.profile_id.is_some()
                && origin.route_revision.is_some()
        });
        if !trusted
            || tab.profile_id.is_some()
            || tab.route_revision.is_some()
            || tab.local_file.is_some()
            || !remote.path.starts_with('/')
            || remote.path.chars().any(char::is_control)
            || remote.path[1..]
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
            || !remote_paths.insert((remote.origin, remote.path.clone()))
        {
            return Err("Invalid or duplicate SFTP file reference".into());
        }
    }
    if let Some(path) = &tab.local_file
        && (!path.is_absolute()
            || path.to_str().is_none()
            || tab.profile_id.is_some()
            || tab.route_revision.is_some()
            || !paths.insert(path.clone()))
    {
        return Err("Invalid or duplicate local file reference".into());
    }
    if tab.profile_id.is_none() && tab.route_revision.is_some() {
        return Err("An SSH route cannot be restored as a local shell".into());
    }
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

pub(crate) fn load_from(dir: &Path, backend: Option<&Backend>) -> Result<Option<Snapshot>, String> {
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
    let item: Envelope<serde_json::Value> =
        serde_json::from_slice(&bytes).map_err(|_| "Could not decode saved workspace")?;
    let saved: Snapshot = match item.version {
        1 | 3 if !item.snapshot.is_string() => {
            let s: Snapshot =
                serde_json::from_value(item.snapshot).map_err(|_| "Invalid workspace metadata")?;
            if s.file_count() != 0 {
                return Err("File references require a protected workspace".into());
            }
            s
        }
        2..=4 => {
            let sealed = item
                .snapshot
                .as_str()
                .ok_or("Invalid protected workspace")?;
            let plain = backend
                .ok_or("Missing workspace profile")?
                .unseal_workspace(sealed)
                .map_err(|_| "Cannot authenticate saved workspace")?;
            serde_json::from_slice(&plain).map_err(|_| "Invalid protected workspace")?
        }
        1 => return Err("Invalid workspace metadata".into()),
        _ => return Err("Saved workspace uses an unsupported version".into()),
    };
    if (item.version == 4) != (saved.counts().plugins > 0) {
        return Err("Plugin references require a protected v4 workspace".into());
    }
    validate(&saved)?;
    Ok(Some(saved))
}

#[cfg(test)]
fn save_to(dir: &Path, snapshot: &Snapshot) -> Result<(), String> {
    store_bytes(dir, &encode(snapshot, None)?)
}

pub fn store_bytes(dir: &Path, bytes: &[u8]) -> Result<(), String> {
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
        let written = file.write_all(bytes).and_then(|_| file.sync_all());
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
                remote_file: None,
                plugin: None,
                local_file: None,
                profile_id: Some("saved-profile-1".into()),
                route_revision: Some([1; 32]),
            }],
            active: Some(8),
            groups: vec![Node::Pane(8)],
            detached: vec![],
        }
    }

    #[test]
    fn restore_skips_changed_unknown_and_missing_routes_without_losing_other_panes() {
        let p = vibeshell_native_core::Profile {
            id: "saved-profile-1".into(),
            name: "test".into(),
            host: "127.0.0.1".into(),
            username: "test".into(),
            port: 22,
            teleport: false,
            revision: [1; 32],
        };
        let mut saved = fixture();
        let historical: SavedTab =
            serde_json::from_str(r#"{"id":2,"profile_id":"saved-profile-1"}"#).unwrap();
        assert!(historical.route_revision.is_none());
        saved.tabs.push(historical);
        saved.tabs.push(SavedTab {
            id: 3,
            remote_file: None,
            plugin: None,
            local_file: None,
            profile_id: Some("missing".into()),
            route_revision: Some([1; 32]),
        });
        saved.tabs.push(SavedTab {
            id: 4,
            remote_file: None,
            plugin: None,
            local_file: None,
            profile_id: None,
            route_revision: None,
        });
        saved.tabs.push(SavedTab {
            id: 5,
            remote_file: None,
            plugin: None,
            local_file: None,
            profile_id: Some(p.id.clone()),
            route_revision: Some([2; 32]),
        });
        let split = |a, b| Node::Split {
            axis: crate::layout::Axis::Vertical,
            first_share: 3200,
            first: Box::new(a),
            second: Box::new(b),
        };
        saved.groups = vec![
            split(split(Node::Pane(8), Node::Pane(2)), Node::Pane(4)),
            Node::Pane(3),
            Node::Pane(5),
        ];
        saved.active = Some(5);
        validate(&saved).unwrap();
        let (restored, skipped) = saved.reviewed(&[p]);
        assert_eq!(skipped, 3);
        assert_eq!(restored.active, None);
        assert_eq!(restored.groups, vec![split(Node::Pane(8), Node::Pane(4))]);
        assert_eq!(restored.tabs.len(), 2);
        assert_eq!(restored.tabs[0].id, 8);
        assert_eq!(restored.tabs[1].id, 4);
        validate(&restored).unwrap();
        let mut invalid = restored;
        invalid.tabs[0].profile_id = None;
        assert!(validate(&invalid).is_err());
    }

    #[test]
    fn atomic_overwrite_round_trips_metadata() {
        let dir = TestDir::new();
        assert_eq!(load_from(&dir.0, None).unwrap(), None);
        let mut expected = fixture();
        save_to(&dir.0, &expected).unwrap();
        assert_eq!(load_from(&dir.0, None).unwrap(), Some(expected.clone()));
        expected.theme = "Light".into();
        save_to(&dir.0, &expected).unwrap();
        assert_eq!(load_from(&dir.0, None).unwrap(), Some(expected));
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
        assert_eq!(load_from(&dir.0, None).unwrap(), Some(valid));
    }

    #[test]
    fn local_paths_require_a_protected_and_unambiguous_layout() {
        let dir = TestDir::new();
        let mut s = fixture();
        s.tabs[0].local_file = Some(dir.0.join("example.txt"));
        assert!(validate(&s).is_err());
        s.tabs[0].profile_id = None;
        s.tabs[0].route_revision = None;
        validate(&s).unwrap();
        assert!(encode(&s, None).is_err());
        let forged = serde_json::to_vec(&Envelope {
            version: 1,
            snapshot: s,
        })
        .unwrap();
        fs::write(dir.0.join(FILENAME), forged).unwrap();
        assert!(load_from(&dir.0, None).is_err());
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
        assert!(load_from(&dir.0, None).is_err());
        fs::write(&path, vec![0; MAX_JSON as usize + 1]).unwrap();
        assert!(load_from(&dir.0, None).is_err());
    }

    #[test]
    fn detached_layout_uses_v3_and_round_trips_geometry() {
        let dir = TestDir::new();
        let mut expected = fixture();
        expected.detached.push(DetachedWindow {
            id: 41,
            tabs: vec![SavedTab {
                id: 9,
                remote_file: None,
                plugin: None,
                local_file: None,
                profile_id: Some("saved-profile-1".into()),
                route_revision: Some([1; 32]),
            }],
            active: Some(9),
            groups: vec![Node::Pane(9)],
            geometry: WindowGeometry::from_values(
                -1800.,
                40.,
                900.,
                700.,
                Some("missing-display".into()),
            ),
        });
        let bytes = encode(&expected, None).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["version"], 3);
        store_bytes(&dir.0, &bytes).unwrap();
        assert_eq!(load_from(&dir.0, None).unwrap(), Some(expected));
    }

    #[test]
    fn v3_files_in_either_window_require_authentication() {
        let dir = TestDir::new();
        let backend = Backend::open_at(&dir.0).unwrap();
        let mut s = fixture();
        let file = SavedTab {
            id: 12,
            local_file: Some(dir.0.join("private-file.txt")),
            remote_file: None,
            plugin: None,
            profile_id: None,
            route_revision: None,
        };
        s.detached.push(DetachedWindow {
            id: 3,
            tabs: vec![file],
            groups: vec![Node::Pane(12)],
            active: Some(12),
            geometry: None,
        });
        for local in [true, false] {
            if !local {
                let tab = &mut s.detached[0].tabs[0];
                tab.local_file = None;
                tab.remote_file = Some(SavedRemote {
                    origin: 8,
                    path: "/fixture/private-file.txt".into(),
                });
            }
            for _ in 0..2 {
                let bytes = encode(&s, Some(&backend)).unwrap();
                assert!(!String::from_utf8_lossy(&bytes).contains("private-file.txt"));
                store_bytes(&dir.0, &bytes).unwrap();
                assert_eq!(load_from(&dir.0, Some(&backend)).unwrap(), Some(s.clone()));
                let forged = serde_json::to_vec(&Envelope {
                    version: 3,
                    snapshot: &s,
                })
                .unwrap();
                store_bytes(&dir.0, &forged).unwrap();
                assert_eq!(
                    load_from(&dir.0, Some(&backend)).unwrap_err(),
                    "File references require a protected workspace"
                );
                let child = &mut s.detached[0];
                std::mem::swap(&mut s.tabs, &mut child.tabs);
                std::mem::swap(&mut s.groups, &mut child.groups);
                std::mem::swap(&mut s.active, &mut child.active);
            }
        }
    }

    #[test]
    fn plugin_bookmarks_are_sealed_and_cannot_be_downgraded_to_terminal_tabs() {
        let dir = TestDir::new();
        let backend = Backend::open_at(&dir.0).unwrap();
        let mut s = fixture();
        let plugin = SavedTab {
            id: 12,
            profile_id: None,
            route_revision: None,
            local_file: None,
            remote_file: None,
            plugin: Some(SavedPlugin {
                id: "fixture.monitor".into(),
                origin: Some(8),
                revision: [42; 32],
            }),
        };
        s.detached.push(DetachedWindow {
            id: 5,
            tabs: vec![plugin],
            active: Some(12),
            groups: vec![Node::Pane(12)],
            geometry: None,
        });
        assert!(encode(&s, None).is_err());
        let bytes = encode(&s, Some(&backend)).unwrap();
        let mut sealed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(sealed["version"], 4);
        assert!(!String::from_utf8_lossy(&bytes).contains("fixture.monitor"));
        store_bytes(&dir.0, &bytes).unwrap();
        assert_eq!(load_from(&dir.0, Some(&backend)).unwrap(), Some(s.clone()));
        assert!(load_from(&dir.0, None).is_err());
        for version in 1..=4 {
            let plain = serde_json::to_vec(&Envelope {
                version,
                snapshot: &s,
            })
            .unwrap();
            store_bytes(&dir.0, &plain).unwrap();
            assert!(load_from(&dir.0, Some(&backend)).is_err());
            if version < 4 {
                sealed["version"] = version.into();
                store_bytes(&dir.0, &serde_json::to_vec(&sealed).unwrap()).unwrap();
                assert!(load_from(&dir.0, Some(&backend)).is_err());
            }
        }
        let (reviewed, skipped) = s.reviewed(&[]);
        assert_eq!(skipped, 1);
        assert!(reviewed.tabs.is_empty());
        assert_eq!(
            reviewed.detached[0].tabs[0].plugin.as_ref().unwrap().origin,
            None
        );
        assert_eq!(
            reviewed.counts(),
            RestoreCounts {
                plugins: 1,
                ..Default::default()
            }
        );
        validate(&reviewed).unwrap();
    }

    #[test]
    fn rejects_ambiguous_plugin_ownership_and_non_metadata_fields() {
        let mut s = fixture();
        let plugin = SavedTab {
            id: 2,
            profile_id: None,
            route_revision: None,
            local_file: None,
            remote_file: None,
            plugin: Some(SavedPlugin {
                id: "qa.monitor".into(),
                origin: Some(8),
                revision: [7; 32],
            }),
        };
        s.tabs.push(plugin.clone());
        s.groups.push(Node::Pane(2));
        validate(&s).unwrap();
        for id in ["Xyz", ".abc", "ab", "ssh user", "run\n", &"z".repeat(65)] {
            let mut bad = s.clone();
            bad.tabs[1].plugin.as_mut().unwrap().id = id.into();
            assert!(validate(&bad).is_err());
        }
        for id in [2, 999] {
            let mut bad = s.clone();
            bad.tabs[1].plugin.as_mut().unwrap().origin = Some(id);
            assert!(validate(&bad).is_err());
        }
        let mut bad = s.clone();
        bad.tabs[0].route_revision = None;
        assert!(validate(&bad).is_err());
        bad.tabs[0].profile_id = None;
        validate(&bad).unwrap(); // a local terminal is a valid origin
        bad.tabs[0].local_file = Some(std::env::temp_dir().join("fixture.txt"));
        assert!(validate(&bad).is_err());
        bad = s.clone();
        bad.tabs[1].profile_id = Some("profile".into());
        assert!(validate(&bad).is_err());
        bad = s.clone();
        bad.tabs[1].remote_file = Some(SavedRemote {
            origin: 8,
            path: "/file".into(),
        });
        assert!(validate(&bad).is_err());
        s.tabs.push(SavedTab {
            id: 3,
            ..plugin.clone()
        });
        s.groups.push(Node::Pane(3));
        assert!(validate(&s).is_err());
        let mut raw = serde_json::to_value(&plugin).unwrap();
        raw["plugin"]["command"] = "never".into();
        assert!(serde_json::from_value::<SavedTab>(raw.clone()).is_err());
        raw["plugin"] = serde_json::Value::Null;
        assert!(serde_json::from_value::<SavedTab>(raw).is_err());
    }

    #[test]
    fn detached_tab_and_window_ownership_is_unambiguous() {
        let mut s = fixture();
        let child = |id| DetachedWindow {
            id: 1,
            tabs: vec![SavedTab {
                id,
                ..fixture().tabs.pop().unwrap()
            }],
            groups: vec![Node::Pane(id)],
            active: Some(id),
            geometry: None,
        };
        s.detached.push(child(9));
        validate(&s).unwrap();
        s.active = Some(9);
        assert!(validate(&s).is_err());
        s.active = Some(8);
        s.groups[0] = Node::Pane(9);
        assert!(validate(&s).is_err());
        s.groups[0] = Node::Pane(8);
        s.detached.push(child(10));
        assert!(validate(&s).is_err());
    }

    #[test]
    fn detached_geometry_is_clamped_to_a_usable_display() {
        let geometry = WindowGeometry::from_values(-500., 900., 1400., 900., None).unwrap();
        let clamped = geometry.clamped_to(
            ScreenBounds {
                x: 100.,
                y: 50.,
                width: 1000.,
                height: 700.,
            },
            640.,
            480.,
        );
        assert_eq!(clamped.x, 100.);
        assert_eq!(clamped.y, 50.);
        assert_eq!(clamped.width, 1000.);
        assert_eq!(clamped.height, 700.);
    }
}
