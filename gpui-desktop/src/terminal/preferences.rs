//! Only display preferences are persistent. Never store the grid, input,
//! clipboard, or SSH stream as part of restoring an application window.
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};

const FILE: &str = "gpui-terminal-v1.json";
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub font_family: String,
    pub font_size: f32,
    pub cursor_style: String,
    pub scrollback: usize,
}

impl gpui::Global for Preferences {}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            font_family: "JetBrains Mono".into(),
            font_size: 14.,
            cursor_style: "block".into(),
            scrollback: super::engine::HISTORY_LINES,
        }
    }
}

impl Preferences {
    pub fn load() -> Self {
        crate::snapshot::data_dir()
            .ok()
            .and_then(|dir| Self::read(&dir))
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        self.write(&crate::snapshot::data_dir()?)
    }

    fn valid(&self) -> bool {
        !self.font_family.trim().is_empty()
            && self.font_family.len() <= 128
            && !self.font_family.chars().any(char::is_control)
            && (10.0..=24.0).contains(&self.font_size)
            && matches!(self.cursor_style.as_str(), "block" | "bar" | "underline")
            && (1_000..=100_000).contains(&self.scrollback)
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
        if !self.valid() {
            return Err("Invalid terminal preferences".into());
        }
        let data = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!(".{FILE}.{}.{sequence}.tmp", std::process::id()));
        let mut file = File::create_new(&temp).map_err(|e| e.to_string())?;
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

#[cfg(test)]
mod tests {
    use super::*;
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
        let mut p = Preferences::default();
        p.write(&dir).unwrap();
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
        fs::remove_dir(dir).unwrap();
    }
}
