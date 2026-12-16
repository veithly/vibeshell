//! Closed Tauri profile → typed appearance/terminal fields only. The JSON
//! blob can contain account/AI settings, so the raw value never leaves SQLite.
use crate::profile_import::{check_snapshot, open_projected_snapshot};
use anyhow::{ensure, Result};
use rusqlite::{types::ValueRef, Row};
use std::path::Path;

#[derive(Default)]
pub struct TauriUiPreferences {
    pub font_family: Option<String>,
    pub font_size: Option<f32>,
    pub cursor_style: Option<String>,
    pub cursor_blink: Option<bool>,
    pub scrollback: Option<usize>,
    pub theme: Option<String>,
    pub follow_system: Option<bool>,
    pub light_theme: Option<String>,
    pub dark_theme: Option<String>,
    pub window_material_opacity: Option<f32>,
    pub terminal_background_opacity: Option<f32>,
}

impl TauriUiPreferences {
    pub fn read(path: &Path) -> Result<Self, String> {
        scan(path).map_err(|_| {
            "Choose a closed VibeShell desktop database with valid settings. No settings were changed.".to_owned()
        })
    }
}

// Use JSON types, not string/boolean coercion. These paths are constants, not
// supplied by the selected file. The blob cap also bounds per-field scanning.
const SELECT: &str = "
SELECT
    CASE WHEN json_type(value,'$.terminal.fontFamily')='text' THEN json_extract(value,'$.terminal.fontFamily') END,
    CASE WHEN json_type(value,'$.terminal.fontSize') IN ('integer','real') THEN json_extract(value,'$.terminal.fontSize') END,
    CASE WHEN json_type(value,'$.terminal.cursorStyle')='text' THEN json_extract(value,'$.terminal.cursorStyle') END,
    CASE WHEN json_type(value,'$.terminal.cursorBlink') IN ('true','false') THEN json_extract(value,'$.terminal.cursorBlink') END,
    CASE WHEN json_type(value,'$.terminal.scrollbackLines')='integer' THEN json_extract(value,'$.terminal.scrollbackLines') END,
    CASE WHEN json_type(value,'$.appearance.theme')='text' THEN json_extract(value,'$.appearance.theme') END,
    CASE WHEN json_type(value,'$.appearance.themeMode')='text' THEN json_extract(value,'$.appearance.themeMode') END,
    CASE WHEN json_type(value,'$.appearance.lightTheme')='text' THEN json_extract(value,'$.appearance.lightTheme') END,
    CASE WHEN json_type(value,'$.appearance.darkTheme')='text' THEN json_extract(value,'$.appearance.darkTheme') END,
    CASE WHEN json_type(value,'$.appearance.windowMaterialOpacity') IN ('integer','real') THEN json_extract(value,'$.appearance.windowMaterialOpacity') END,
    CASE WHEN json_type(value,'$.appearance.terminalBackgroundOpacity') IN ('integer','real') THEN json_extract(value,'$.appearance.terminalBackgroundOpacity') END
FROM main.settings
WHERE key='app_settings' AND typeof(value)='text' AND length(CAST(value AS BLOB)) BETWEEN 2 AND 65536
  AND json_valid(value) AND json_type(value)='object'
LIMIT 2";

fn known(row: &Row<'_>, index: usize, choices: &[&str]) -> Option<String> {
    let item = row.get_ref(index).ok()?.as_str().ok()?;
    choices.contains(&item).then(|| item.to_owned())
}

fn mapped_theme(row: &Row<'_>, index: usize) -> Option<String> {
    let item = row.get_ref(index).ok()?.as_str().ok()?;
    let id = match item {
        "tokyo-night" | "dracula" => "violet-black",
        "one-dark" => "ink-black",
        "nord" => "cyan-black",
        "paper-white" | "warm-ivory" | "ink-black" | "violet-black" | "cyan-black" => item,
        _ => return None,
    };
    Some(id.into())
}

fn number(row: &Row<'_>, index: usize, min: f64, max: f64) -> Option<f32> {
    let n = match row.get_ref(index).ok()? {
        ValueRef::Integer(n) => n as f64,
        ValueRef::Real(n) => n,
        _ => return None,
    };
    (min..=max).contains(&n).then_some(n as f32)
}

fn scan(path: &Path) -> Result<TauriUiPreferences> {
    let before = check_snapshot(path)?;
    let conn = open_projected_snapshot(path, &["settings"])?;
    let mut stmt = conn.prepare(SELECT)?;
    let mut rows = stmt.query([])?;
    let row = rows.next()?.ok_or_else(|| anyhow::anyhow!("No settings"))?;
    let read = TauriUiPreferences {
        font_family: known(
            row,
            0,
            &["JetBrains Mono", "Fira Code", "Consolas", "Monaco"],
        ),
        font_size: number(row, 1, 10., 24.),
        cursor_style: known(row, 2, &["block", "underline", "bar"]),
        cursor_blink: row.get::<_, Option<bool>>(3)?,
        scrollback: row
            .get::<_, Option<i64>>(4)?
            .filter(|n| (1_000..=100_000).contains(n))
            .map(|n| n as usize),
        theme: mapped_theme(row, 5),
        follow_system: known(row, 6, &["manual", "system"]).map(|mode| mode == "system"),
        light_theme: mapped_theme(row, 7)
            .filter(|id| matches!(id.as_str(), "paper-white" | "warm-ivory")),
        dark_theme: mapped_theme(row, 8)
            .filter(|id| matches!(id.as_str(), "ink-black" | "violet-black" | "cyan-black")),
        window_material_opacity: number(row, 9, 0., 1.),
        terminal_background_opacity: number(row, 10, 0.5, 1.),
    };
    ensure!(rows.next()?.is_none());
    let after = check_snapshot(path)?;
    ensure!(before.len() == after.len() && before.modified()? == after.modified()?);
    Ok(read)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::fs;

    fn fixture(path: &Path, json: &str) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);")
            .unwrap();
        conn.execute("INSERT INTO settings VALUES ('app_settings',?1)", [json])
            .unwrap();
    }

    #[test]
    fn closed_sqlite_projects_only_typed_supported_values_and_keeps_original_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("vibeshell.db");
        fixture(
            &path,
            r#"{
            "terminal":{"fontFamily":"Monaco","fontSize":17.5,"cursorStyle":"bar","cursorBlink":false,"scrollbackLines":40000,"copyOnSelect":true},
            "appearance":{"theme":"dracula","themeMode":"system","lightTheme":"ink-black","darkTheme":"nord",
                         "windowOpacity":0.8,"windowMaterialOpacity":0.26,"terminalBackgroundOpacity":"0.6","customCss":"sentinel"},
            "aiPrediction":{"apiKey":"example-sentinel-only"},"sshDefaults":{"defaultUsername":"not-projected"}
        }"#,
        );
        let original = fs::read(&path).unwrap();
        let projected = TauriUiPreferences::read(&path).unwrap();
        assert_eq!(projected.font_family.as_deref(), Some("Monaco"));
        assert_eq!(projected.font_size, Some(17.5));
        assert_eq!(projected.cursor_style.as_deref(), Some("bar"));
        assert_eq!(projected.cursor_blink, Some(false));
        assert_eq!(projected.scrollback, Some(40000));
        assert_eq!(projected.theme.as_deref(), Some("violet-black"));
        assert_eq!(projected.follow_system, Some(true));
        assert_eq!(projected.light_theme, None);
        assert_eq!(projected.dark_theme.as_deref(), Some("cyan-black"));
        assert_eq!(projected.window_material_opacity, Some(0.26));
        assert_eq!(projected.terminal_background_opacity, None);
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[test]
    fn aliases_view_and_unclosed_source_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("vibeshell.db");
        fixture(&path, r#"{"terminal":{"fontSize":16}}"#);
        let sidecar = path.with_extension("db-wal");
        fs::write(&sidecar, b"open fixture").unwrap();
        assert!(TauriUiPreferences::read(&path).is_err());
        assert_eq!(fs::read(&sidecar).unwrap(), b"open fixture");
        fs::remove_file(sidecar).unwrap();
        #[cfg(unix)]
        {
            let alias = temp.path().join("alias");
            std::os::unix::fs::symlink(&path, &alias).unwrap();
            assert!(TauriUiPreferences::read(&alias).is_err());
        }
        Connection::open(&path).unwrap().execute_batch(
            "ALTER TABLE settings RENAME TO fixture; CREATE VIEW settings AS SELECT * FROM fixture;",
        ).unwrap();
        assert!(TauriUiPreferences::read(&path).is_err());
    }
}
