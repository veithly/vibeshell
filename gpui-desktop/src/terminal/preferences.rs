//! Shared native preferences, independent of the workspace. Never store SSH credentials, the grid, input,
//! clipboard, or SSH stream as part of restoring an application window.
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};

pub(crate) mod tauri;

const FILE: &str = "gpui-terminal-v1.json";
const LOCK: &str = "gpui-terminal-v1.json.lock";
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub language: crate::i18n::Language,
    pub font_family: String,
    pub font_size: f32,
    pub cursor_style: String,
    pub scrollback: usize,
    pub cursor_blink: bool,
    pub suggestions: bool,
    /// Missing in the original GPUI terminal-only file: import the snapshot's theme once.
    #[serde(default)]
    pub theme: Option<String>,
    pub follow_system: bool,
    pub light_theme: String,
    pub dark_theme: String,
    pub glass_enabled: bool,
    pub window_material_opacity: f32,
    pub terminal_background_opacity: f32,
    pub show_hidden: bool,
    pub wrap: bool,
    pub remember_local_files: bool,
    pub remember_remote_files: bool,
    pub default_port: u16,
    pub default_username: String,
    pub ssh_timing: vibeshell_native_core::SshTiming,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) legacy_undo: Option<tauri::Undo>,
}

impl gpui::Global for Preferences {}

/// Only main() supplies a production path; test windows cannot write it by accident.
pub(crate) struct PreferenceStore(pub Result<PathBuf, String>);
impl gpui::Global for PreferenceStore {}

const LIGHT: [&str; 2] = ["paper-white", "warm-ivory"];
const DARK: [&str; 3] = ["ink-black", "violet-black", "cyan-black"];

fn known_theme(id: &str) -> bool {
    LIGHT.contains(&id) || DARK.contains(&id)
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: crate::i18n::Language::System,
            font_family: "JetBrains Mono".into(),
            font_size: 14.,
            cursor_style: "block".into(),
            scrollback: super::engine::HISTORY_LINES,
            cursor_blink: true,
            suggestions: true,
            theme: Some("paper-white".into()),
            follow_system: false,
            light_theme: "paper-white".into(),
            dark_theme: "ink-black".into(),
            glass_enabled: true,
            window_material_opacity: 0.12,
            terminal_background_opacity: 0.6,
            show_hidden: true,
            wrap: false,
            remember_local_files: false,
            remember_remote_files: false,
            default_port: 22,
            default_username: String::new(),
            ssh_timing: Default::default(),
            legacy_undo: None,
        }
    }
}

impl Preferences {
    pub fn load(store: &PreferenceStore, legacy_theme: Option<&str>) -> Self {
        let mut settings = store
            .0
            .as_ref()
            .ok()
            .and_then(|path| Self::read(path))
            .unwrap_or_else(|| Self {
                theme: None,
                ..Self::default()
            });
        if settings.theme.is_none() {
            settings.theme = Some(
                legacy_theme
                    .filter(|name| known_theme(name))
                    .unwrap_or("paper-white")
                    .into(),
            );
        }
        settings
    }

    pub fn save(&self, store: &PreferenceStore) -> Result<(), String> {
        self.write(store.0.as_ref().map_err(Clone::clone)?)
    }

    pub fn effective_theme(&self, appearance: gpui::WindowAppearance) -> &str {
        use gpui::WindowAppearance::{Dark, VibrantDark};
        if !self.follow_system {
            self.theme.as_deref().unwrap_or("paper-white")
        } else if matches!(appearance, Dark | VibrantDark) {
            &self.dark_theme
        } else {
            &self.light_theme
        }
    }

    fn valid(&self) -> bool {
        !self.font_family.trim().is_empty()
            && self.font_family.len() <= 128
            && !self.font_family.chars().any(char::is_control)
            && (10.0..=24.0).contains(&self.font_size)
            && matches!(self.cursor_style.as_str(), "block" | "bar" | "underline")
            && (1_000..=100_000).contains(&self.scrollback)
            && self.theme.as_deref().is_none_or(known_theme)
            && LIGHT.contains(&self.light_theme.as_str())
            && DARK.contains(&self.dark_theme.as_str())
            && (0.0..=1.0).contains(&self.window_material_opacity)
            && (0.5..=1.0).contains(&self.terminal_background_opacity)
            && self.default_port > 0
            && self.ssh_timing.valid()
            && self.default_username.len() <= 128
            && !self.default_username.chars().any(char::is_control)
            && self.legacy_undo.as_ref().is_none_or(tauri::Undo::valid)
    }

    fn read(dir: &Path) -> Option<Self> {
        let mut bytes = Vec::new();
        File::open(dir.join(FILE))
            .ok()?
            .take(4097)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > 4096 {
            return None;
        }
        let settings = serde_json::from_slice::<Self>(&bytes).ok()?;
        settings.valid().then_some(settings)
    }

    fn write(&self, dir: &Path) -> Result<(), String> {
        self.write_reviewed(dir, None)
    }

    fn write_reviewed(
        &self,
        dir: &Path,
        expected: Option<&tauri::PreferenceVersion>,
    ) -> Result<(), String> {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let path = dir.join(LOCK);
        match path.symlink_metadata() {
            Ok(meta) if !private_regular(&meta) => {
                return Err("Settings lock is not private".into());
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.to_string()),
        }
        let mut options = File::options();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options.open(path).map_err(|e| e.to_string())?;
        if !private_regular(&lock.metadata().map_err(|e| e.to_string())?) {
            return Err("Settings lock is not private".into());
        }
        lock.try_lock()
            .map_err(|_| "Another window is saving settings. Review again.".to_owned())?;
        if let Some(expected) = expected
            && &tauri::PreferenceVersion::read(dir)? != expected
        {
            return Err("Saved preferences changed. Review them again before applying.".into());
        }
        self.write_while_locked(dir)
    }

    fn write_while_locked(&self, dir: &Path) -> Result<(), String> {
        if !self.valid() {
            return Err("Invalid settings".into());
        }
        let data = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!(".{FILE}.{}.{sequence}.tmp", std::process::id()));
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(|e| e.to_string())?;
        let result = file.write_all(&data).and_then(|()| file.sync_all());
        drop(file);
        result
            .and_then(|()| fs::rename(&temp, dir.join(FILE)))
            .map_err(|err| {
                let _ = fs::remove_file(&temp);
                err.to_string()
            })
    }
}

fn private_regular(meta: &fs::Metadata) -> bool {
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() == 1 && meta.mode() & 0o077 == 0
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 == 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(any(unix, windows)))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn follows_system_without_losing_manual_theme() {
        use gpui::WindowAppearance::*;
        let mut p = Preferences {
            theme: Some("cyan-black".into()),
            light_theme: "warm-ivory".into(),
            dark_theme: "violet-black".into(),
            ..Default::default()
        };
        assert_eq!(p.effective_theme(Light), "cyan-black");
        p.follow_system = true;
        for appearance in [Light, VibrantLight] {
            assert_eq!(p.effective_theme(appearance), "warm-ivory");
        }
        for appearance in [Dark, VibrantDark] {
            assert_eq!(p.effective_theme(appearance), "violet-black");
        }
        p.follow_system = false;
        assert_eq!(p.effective_theme(Dark), "cyan-black");
    }

    #[test]
    fn invalid_preferences_never_replace_a_valid_file() {
        let dir = std::env::temp_dir().join(format!(
            "vs-term-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let store = PreferenceStore(Ok(dir.clone()));
        fs::write(
            dir.join(FILE),
            br#"{"font_size":16,"font_family":"Monaco","scrollback":1000,"cursor_style":"block"}"#,
        )
        .unwrap();
        let mut p = Preferences::load(&store, Some("warm-ivory"));
        assert_eq!(p.font_size, 16.);
        assert_eq!(p.theme.as_deref(), Some("warm-ivory"));
        assert!(p.cursor_blink && p.glass_enabled);
        assert_eq!(
            (p.ssh_timing.timeout_secs, p.ssh_timing.keepalive_secs),
            (30, 60)
        );
        p.ssh_timing.timeout_secs = 120;
        p.ssh_timing.keepalive_secs = 0;
        p.default_port = 2222;
        p.default_username = "fixture".into();
        p.show_hidden = false;
        p.wrap = true;
        p.window_material_opacity = 0.28;
        p.terminal_background_opacity = 0.75;
        p.save(&store).unwrap();
        assert_eq!(Preferences::load(&store, Some("ink-black")), p);
        for invalid in [
            Preferences {
                window_material_opacity: f32::NAN,
                ..p.clone()
            },
            Preferences {
                terminal_background_opacity: 0.49,
                ..p.clone()
            },
            Preferences {
                default_port: 0,
                ..p.clone()
            },
            Preferences {
                dark_theme: "paper-white".into(),
                ..p.clone()
            },
            Preferences {
                default_username: "bad\nuser".into(),
                ..p.clone()
            },
        ] {
            assert!(invalid.save(&store).is_err());
            assert_eq!(Preferences::read(&dir), Some(p.clone()));
        }
        for (timeout_secs, keepalive_secs) in [(4, 0), (121, 0), (30, 301)] {
            let mut bad = p.clone();
            bad.ssh_timing = vibeshell_native_core::SshTiming {
                timeout_secs,
                keepalive_secs,
            };
            assert!(bad.save(&store).is_err());
            assert_eq!(Preferences::read(&dir), Some(p.clone()));
        }
        p.font_size = 17.;
        p.cursor_style = "bar".into();
        p.write(&dir).unwrap();
        let mut invalid = p.clone();
        invalid.font_size = f32::NAN;
        assert!(invalid.write(&dir).is_err());
        assert_eq!(Preferences::read(&dir), Some(p));
        fs::write(dir.join(FILE), br#"{"scrollback":999999999}"#).unwrap();
        assert_eq!(Preferences::read(&dir), None);
        fs::remove_file(dir.join(FILE)).unwrap();
        // A writer must not unlink the lock while another window may hold it.
        // Once the fixture is finished, account for the lock and no other files.
        assert!(private_regular(
            &fs::symlink_metadata(dir.join(LOCK)).unwrap()
        ));
        fs::remove_file(dir.join(LOCK)).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
