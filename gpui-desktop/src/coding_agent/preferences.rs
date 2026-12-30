//! Launcher defaults are separate from terminal settings and session restore.
use crate::terminal::PreferenceStore;
use gpui::App;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Defaults {
    pub tool: String,
    pub directory: String,
}

impl Defaults {
    fn path(cx: &App) -> Option<PathBuf> {
        Some(
            cx.try_global::<PreferenceStore>()?
                .0
                .as_ref()
                .ok()?
                .join("gpui-coding-agent-v1.json"),
        )
    }

    pub fn load(cx: &App) -> Self {
        Self::path(cx)
            .and_then(|path| {
                let meta = path.symlink_metadata().ok()?;
                if !meta.is_file() || meta.len() > 128 * 1024 {
                    return None;
                }
                serde_json::from_slice(&std::fs::read(path).ok()?).ok()
            })
            .unwrap_or_default()
    }

    pub fn remember(cx: &App, tool: Option<&str>, directory: Option<&str>) {
        let Some(path) = Self::path(cx) else { return };
        let mut saved = Self::load(cx);
        if let Some(tool) = tool {
            saved.tool = tool.to_owned();
        }
        if let Some(directory) = directory {
            saved.directory = directory.to_owned();
        }
        // As with the web launcher, a read-only profile must not block starting a tool.
        let Ok(temp) = tempfile::NamedTempFile::new_in(path.parent().unwrap()) else {
            return;
        };
        if serde_json::to_writer(temp.as_file(), &saved).is_ok() {
            let _ = temp.persist(path);
        }
    }
}
