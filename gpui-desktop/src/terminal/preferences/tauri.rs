//! A single reviewed import and its optional atomic rollback. Only the
//! appearance/terminal subset can be staged or undone.
use super::{FILE, PreferenceStore, Preferences};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};
use vibeshell_native_core::ui_preferences_import::TauriUiPreferences;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Values {
    font_family: String,
    font_size: f32,
    cursor_style: String,
    cursor_blink: bool,
    scrollback: usize,
    theme: Option<String>,
    follow_system: bool,
    light_theme: String,
    dark_theme: String,
    window_material_opacity: f32,
    terminal_background_opacity: f32,
}

pub(crate) fn stage(dir: &Path, legacy: TauriUiPreferences) -> Result<(), String> {
    let mut settings = Preferences::default();
    let mut values = Values::snapshot(&settings);
    values.patch(legacy);
    values.apply(&mut settings);
    settings.save(&PreferenceStore(Ok(dir.to_owned())))
}

impl Values {
    fn snapshot(p: &Preferences) -> Self {
        Self {
            font_family: p.font_family.clone(),
            font_size: p.font_size,
            cursor_style: p.cursor_style.clone(),
            cursor_blink: p.cursor_blink,
            scrollback: p.scrollback,
            theme: p.theme.clone(),
            follow_system: p.follow_system,
            light_theme: p.light_theme.clone(),
            dark_theme: p.dark_theme.clone(),
            window_material_opacity: p.window_material_opacity,
            terminal_background_opacity: p.terminal_background_opacity,
        }
    }

    fn apply(&self, p: &mut Preferences) {
        p.font_family = self.font_family.clone();
        p.font_size = self.font_size;
        p.cursor_style = self.cursor_style.clone();
        p.cursor_blink = self.cursor_blink;
        p.scrollback = self.scrollback;
        p.theme = self.theme.clone();
        p.follow_system = self.follow_system;
        p.light_theme = self.light_theme.clone();
        p.dark_theme = self.dark_theme.clone();
        p.window_material_opacity = self.window_material_opacity;
        p.terminal_background_opacity = self.terminal_background_opacity;
    }

    fn patch(&mut self, legacy: TauriUiPreferences) {
        macro_rules! set {
            ($($name:ident),+ $(,)?) => {$(
                if let Some(value) = legacy.$name {
                    self.$name = value;
                }
            )+}
        }
        set!(
            font_family,
            font_size,
            cursor_style,
            cursor_blink,
            scrollback,
            follow_system,
            light_theme,
            dark_theme,
            window_material_opacity,
            terminal_background_opacity
        );
        if legacy.theme.is_some() {
            self.theme = legacy.theme;
        }
    }

    fn valid(&self) -> bool {
        let mut defaults = Preferences::default();
        self.apply(&mut defaults);
        defaults.valid()
    }

    fn changes(&self, to: &Self) -> Vec<String> {
        let mut diff = vec![];
        macro_rules! show {
            ($field:ident, $label:literal, $formatter:expr) => {
                if self.$field != to.$field {
                    diff.push(format!(
                        concat!($label, ": {} → {}"),
                        ($formatter)(&self.$field),
                        ($formatter)(&to.$field)
                    ));
                }
            };
        }
        show!(font_family, "Font", |s: &String| s.clone());
        show!(font_size, "Font size", |n: &f32| format!("{n} px"));
        show!(cursor_style, "Cursor style", |s: &String| s.clone());
        show!(cursor_blink, "Cursor blink", |n: &bool| if *n {
            "On"
        } else {
            "Off"
        });
        show!(
            scrollback,
            "Scrollback (new sessions)",
            |n: &usize| format!("{n} lines")
        );
        show!(theme, "Manual theme", |s: &Option<String>| s
            .clone()
            .unwrap_or_else(|| "Default".into()));
        show!(follow_system, "Theme mode", |n: &bool| if *n {
            "System"
        } else {
            "Manual"
        });
        show!(light_theme, "Light theme", |s: &String| s.clone());
        show!(dark_theme, "Dark theme", |s: &String| s.clone());
        show!(window_material_opacity, "Window tint", |n: &f32| format!(
            "{:.1}%",
            n * 100.
        ));
        show!(
            terminal_background_opacity,
            "Terminal background",
            |n: &f32| format!("{:.1}%", n * 100.)
        );
        diff
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Undo {
    before: Values,
    applied: Values,
}

impl Undo {
    pub(super) fn valid(&self) -> bool {
        self.before.valid() && self.applied.valid() && self.before != self.applied
    }
}

#[derive(PartialEq)]
pub(super) struct PreferenceVersion(Option<Vec<u8>>);

impl PreferenceVersion {
    pub(super) fn read(dir: &Path) -> Result<Self, String> {
        let path = dir.join(FILE);
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_file() => return Err("Unsafe preferences path".into()),
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self(None)),
            Err(e) => return Err(e.to_string()),
        }
        let mut data = Vec::new();
        File::open(path)
            .and_then(|file| file.take(4097).read_to_end(&mut data))
            .map_err(|e| e.to_string())?;
        if data.len() > 4096 {
            return Err("Preferences file is too large to update safely".into());
        }
        Ok(Self(Some(data)))
    }
}

pub(crate) struct Review {
    before: Preferences,
    after: Preferences,
    version: PreferenceVersion,
    pub(crate) undo: bool,
    pub(crate) changes: Vec<String>,
}

impl Review {
    pub(crate) fn import(
        before: &Preferences,
        store: &PreferenceStore,
        legacy: TauriUiPreferences,
    ) -> Result<Self, String> {
        let original = Values::snapshot(before);
        let mut applied = original.clone();
        applied.patch(legacy);
        let changes = original.changes(&applied);
        if changes.is_empty() {
            return Err("No supported preferences would change.".into());
        }
        let mut next = before.clone();
        applied.apply(&mut next);
        next.legacy_undo = Some(Undo {
            before: original,
            applied,
        });
        Self::new(before, next, store, false, changes)
    }

    pub(crate) fn undo(before: &Preferences, store: &PreferenceStore) -> Result<Self, String> {
        let backup = before
            .legacy_undo
            .as_ref()
            .ok_or("There is no imported preference backup.")?;
        // An import owns only the fields it actually changed. Keep unrelated
        // edits, but do not silently replace subsequent changes to those fields.
        let current = Values::snapshot(before);
        let mut restored = current.clone();
        macro_rules! revert {
            ($($name:ident),+ $(,)?) => {$(
                if backup.before.$name != backup.applied.$name {
                    if current.$name != backup.applied.$name {
                        return Err("Imported preferences have been edited. Undo would replace those changes.".into());
                    }
                    restored.$name = backup.before.$name.clone();
                }
            )+}
        }
        revert!(
            font_family,
            font_size,
            cursor_style,
            cursor_blink,
            scrollback,
            theme,
            follow_system,
            light_theme,
            dark_theme,
            window_material_opacity,
            terminal_background_opacity,
        );
        let mut next = before.clone();
        restored.apply(&mut next);
        next.legacy_undo = None;
        Self::new(before, next, store, true, current.changes(&restored))
    }

    fn new(
        before: &Preferences,
        after: Preferences,
        store: &PreferenceStore,
        undo: bool,
        changes: Vec<String>,
    ) -> Result<Self, String> {
        let dir = store.0.as_ref().map_err(Clone::clone)?;
        let version = PreferenceVersion::read(dir)?;
        if let Some(data) = &version.0 {
            let mut written: Preferences = serde_json::from_slice(data)
                .map_err(|_| "Saved preferences could not be verified.")?;
            if written.theme.is_none() {
                written.theme = before.theme.clone(); // Pre-theme GPUI file.
            }
            if !written.valid() || &written != before {
                return Err(
                    "Saved preferences differ from this window. Reopen the app first.".into(),
                );
            }
        }
        if !after.valid() {
            return Err("Imported preferences could not be validated.".into());
        }
        Ok(Self {
            before: before.clone(),
            after,
            version,
            undo,
            changes,
        })
    }

    pub(crate) fn apply(
        self,
        current: &Preferences,
        store: &PreferenceStore,
    ) -> Result<Preferences, String> {
        if current != &self.before {
            return Err("Preferences changed while reviewing. Start the review again.".into());
        }
        let dir = store.0.as_ref().map_err(Clone::clone)?;
        self.after.write_reviewed(dir, Some(&self.version))?;
        Ok(self.after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_cannot_replace_preferences_while_another_writer_holds_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let store = PreferenceStore(Ok(dir.path().to_owned()));
        let original = Preferences::default();
        original.save(&store).unwrap();
        let review = Review::import(
            &original,
            &store,
            TauriUiPreferences {
                font_size: Some(18.),
                ..Default::default()
            },
        )
        .unwrap();
        let blob = fs::read(dir.path().join(FILE)).unwrap();
        let lock = File::options()
            .read(true)
            .write(true)
            .open(dir.path().join(super::super::LOCK))
            .unwrap();
        lock.try_lock().unwrap();
        let failure = review.apply(&original, &store).unwrap_err();
        assert!(failure.contains("Another window"), "{failure}");
        assert_eq!(fs::read(dir.path().join(FILE)).unwrap(), blob);
        drop(lock);
        original.save(&store).unwrap();
    }

    #[test]
    fn checked_preference_version_and_single_level_undo_do_not_clobber_edits() {
        let dir = tempfile::tempdir().unwrap();
        let store = PreferenceStore(Ok(dir.path().join("prefs")));
        let original = Preferences::default();
        original.save(&store).unwrap();
        let patch = || TauriUiPreferences {
            font_size: Some(19.),
            ..Default::default()
        };
        let stale = Review::import(&original, &store, patch()).unwrap();
        let other = Preferences {
            default_port: 2222,
            ..original.clone()
        };
        other.save(&store).unwrap();
        assert!(stale.apply(&original, &store).is_err());
        assert_eq!(Preferences::load(&store, None), other);

        let review = Review::import(&other, &store, patch()).unwrap();
        let after = review.apply(&other, &store).unwrap();
        assert_eq!(after.font_size, 19.);
        assert_eq!(after.default_port, 2222);
        assert!(after.legacy_undo.is_some());
        assert_eq!(Preferences::load(&store, None), after);
        let intervening = Preferences {
            font_size: 21.,
            ..after.clone()
        };
        intervening.save(&store).unwrap();
        assert!(Review::undo(&intervening, &store).is_err());

        let after = Preferences {
            default_port: 2200,
            cursor_blink: !after.cursor_blink,
            ..after
        };
        after.save(&store).unwrap();
        let undo = Review::undo(&after, &store).unwrap();
        assert_eq!(undo.changes.len(), 1);
        let restored = undo.apply(&after, &store).unwrap();
        assert_eq!(restored.cursor_blink, !original.cursor_blink);
        assert_eq!(restored.font_size, original.font_size);
        assert_eq!(restored.default_port, 2200);
        assert!(restored.legacy_undo.is_none());
        assert_eq!(Preferences::load(&store, None), restored);
    }
}
