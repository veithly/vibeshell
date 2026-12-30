//! The picker never opens on launch. The original closed SQLite snapshot is
//! read only after a visible picker choice and is never a writable profile.
use super::{Panels, Section, button, group, heading, note, row};
use crate::i18n::tr;
use crate::{
    panels::Page,
    terminal::{PreferenceStore, Preferences, tauri_preferences::Review},
    theme::Palette,
};
use gpui::{Context, Div, PathPromptOptions, Window, div, prelude::*};
use vibeshell_native_core::ui_preferences_import::TauriUiPreferences;

#[derive(Default)]
pub(super) struct State {
    generation: u64,
    picking: bool,
    review: Option<Review>,
}

impl State {
    pub(super) fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.picking = false;
        self.review = None;
    }
}

impl Panels {
    pub(crate) fn hide_preference_review(&mut self) {
        self.settings.confirm = false;
        self.settings.history.review = None;
        self.settings.choices = None;
        self.settings.network = None;
        self.settings.prediction = None;
        self.settings.cloud.clear();
        self.settings.migration.clear();
    }

    fn read_old_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.settings.migration;
        if self.page != Page::Settings
            || self.settings.section != Section::Import
            || state.picking
            || state.review.is_some()
        {
            return;
        }
        state.clear();
        self.settings.error = None;
        self.settings.saved = false;
        state.picking = true;
        let generation = state.generation;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Read UI preferences from a closed vibeshell.db".into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let choice = picker.await;
            // Verify the owner before opening the selected file, and again
            // before presenting. The bounded SQLite projection may still
            // take long enough to block drawing and is entirely off the UI thread.
            let accepted = weak.update_in(cx, |this, window, cx| {
                this.preference_picker_alive(generation, window, cx)
            });
            if !matches!(accepted, Ok(true)) {
                return;
            }
            let result = match choice {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    cx.background_spawn(
                        async move { TauriUiPreferences::read(&paths[0]).map(Some) },
                    )
                    .await
                }
                Ok(Ok(None)) => Ok(None),
                _ => Err("The system file picker is unavailable.".to_owned()),
            };
            let _ = weak.update_in(cx, |this, window, cx| {
                if !this.preference_picker_alive(generation, window, cx) {
                    return;
                }
                this.settings.migration.picking = false;
                match result {
                    Ok(Some(patch)) => {
                        let outcome = cx
                            .try_global::<PreferenceStore>()
                            .ok_or_else(|| "No settings directory configured".to_owned())
                            .and_then(|store| {
                                Review::import(cx.global::<Preferences>(), store, patch)
                            });
                        match outcome {
                            Ok(review) => this.settings.migration.review = Some(review),
                            Err(error) => this.settings.error = Some(error),
                        }
                    }
                    Ok(None) => (),
                    Err(error) => this.settings.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn preference_picker_alive(
        &mut self,
        generation: u64,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = &mut self.settings.migration;
        if state.generation != generation || !state.picking {
            return false;
        }
        if self.page != Page::Settings
            || self.settings.section != Section::Import
            || !window.is_visible()
        {
            state.clear();
            cx.notify();
            return false;
        }
        true
    }

    fn review_preference_undo(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Settings
            || self.settings.section != Section::Import
            || self.settings.migration.picking
            || self.settings.migration.review.is_some()
        {
            return;
        }
        self.settings.migration.clear();
        self.settings.saved = false;
        self.settings.error = None;
        let outcome = cx
            .try_global::<PreferenceStore>()
            .ok_or_else(|| "No settings directory configured".to_owned())
            .and_then(|store| Review::undo(cx.global::<Preferences>(), store));
        match outcome {
            Ok(review) => self.settings.migration.review = Some(review),
            Err(error) => self.settings.error = Some(error),
        }
    }

    fn apply_preference_review(
        &mut self,
        generation: u64,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Settings
            || self.settings.section != Section::Import
            || !window.is_visible()
            || self.settings.migration.generation != generation
        {
            return;
        }
        let Some(review) = self.settings.migration.review.take() else {
            return;
        };
        let outcome = cx
            .try_global::<PreferenceStore>()
            .ok_or_else(|| "No settings directory configured".to_owned())
            .and_then(|store| review.apply(cx.global::<Preferences>(), store));
        self.settings.saved = false;
        self.settings.error = None;
        match outcome {
            Ok(next) => {
                self.settings.saved = true;
                self.settings.refresh = true;
                cx.set_global(next);
                crate::apply_appearance(window.appearance(), cx);
            }
            Err(error) => self.settings.error = Some(error),
        }
    }

    pub(super) fn preference_migration(&self, p: Palette, cx: &Context<Self>) -> Div {
        let state = &self.settings.migration;
        let cancel = |section: Div| {
            section.child(button(cx, p, "Cancel preference review", |this, _, _| {
                this.hide_preference_review();
                this.settings.error = None;
            }))
        };
        let pane = group()
            .child(heading(cx, "Import Tauri UI preferences"))
            .child(note(
                p,
                tr(cx, "Choose your closed vibeshell.db. Read-only: only supported terminal and appearance options. Does not import SSH defaults, clipboard behavior, custom CSS, plugins, accounts, credentials or commands."),
            ));
        if state.picking {
            return cancel(pane.child(tr(cx, "Waiting for the file picker…")));
        }
        if let Some(review) = &state.review {
            let mut pane = pane.child(if review.undo {
                tr(cx, "Review the reversal of the previous import.")
            } else {
                tr(
                    cx,
                    "Review changes. Applying keeps one rollback for the imported options.",
                )
            });
            for change in &review.changes {
                pane = pane.child(div().flex_none().child(change.clone()));
            }
            let generation = state.generation;
            return pane.child(
                div().id(("preferences-review", generation)).child(
                    cancel(row().flex_none()).child(
                        button(
                            cx,
                            p,
                            if review.undo {
                                "Restore previous preferences"
                            } else {
                                "Apply imported preferences"
                            },
                            move |this, window, cx| {
                                this.apply_preference_review(generation, window, cx)
                            },
                        )
                        .bg(p.accent)
                        .text_color(p.on_accent),
                    ),
                ),
            );
        }
        pane.child(
            row()
                .flex_none()
                .child(button(
                    cx,
                    p,
                    "Choose closed database…",
                    |this, window, cx| this.read_old_preferences(window, cx),
                ))
                .when(cx.global::<Preferences>().legacy_undo.is_some(), |row| {
                    row.child(button(cx, p, "Review undo", |this, _, cx| {
                        this.review_preference_undo(cx)
                    }))
                }),
        )
    }
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
mod tests {
    use super::*;
    use crate::{Theme, Workspace, panels};
    use gpui::{TestAppContext, px, size};
    use vibeshell_native_core::Backend;

    use crate::panels::settings::click_setting as click;

    #[gpui::test]
    fn settings_ui_reviews_then_applies_and_undoes_only_supported_fields(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("legacy");
        let backend = Backend::open_at(&source).unwrap();
        backend
            .database()
            .set_setting(
                "app_settings",
                r#"{
            "terminal":{"fontSize":17,"cursorBlink":false,"copyOnSelect":true},
            "appearance":{"theme":"nord","windowOpacity":0.75,"customCss":"sentinel-css"},
            "sshDefaults":{"defaultPort":9876},"aiPrediction":{"apiKey":"sentinel-api"}
        }"#,
            )
            .unwrap();
        drop(backend);
        let path = source.join("vibeshell.db");
        let original = std::fs::read(&path).unwrap();
        let target = dir.path().join("preview");
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(Theme("paper-white".into()));
            cx.set_global(PreferenceStore(Ok(target.clone())));
        });
        let (workspace, cx) = cx.add_window_view(|w, cx| {
            Workspace::new(
                Err("No transport in fixture".into()),
                Some(cx.weak_entity()),
                Ok(None),
                w,
                cx,
            )
        });
        cx.simulate_resize(size(px(1240.), px(900.)));
        cx.run_until_parked();
        let panel = cx.read_entity(&workspace, |w, _| w.panels.clone());

        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Settings");
        click(cx, "Import preferences");
        click(cx, "Choose closed database…");
        cx.simulate_keystrokes("escape");
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        cx.run_until_parked();
        assert!(!target.exists());

        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Settings");
        click(cx, "Import preferences");
        click(cx, "Choose closed database…");
        cx.simulate_path_prompt_response(|spec| {
            assert!(spec.files && !spec.directories && !spec.multiple);
            Some(vec![path.clone()])
        });
        cx.run_until_parked();
        assert!(!target.exists());
        cx.read_entity(&panel, |_, cx| {
            assert_eq!(cx.global::<Preferences>().font_size, 14.)
        });
        click(cx, "Cancel preference review");
        assert!(!target.exists());

        click(cx, "Choose closed database…");
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        cx.run_until_parked();
        click(cx, "Apply imported preferences");
        cx.read_entity(&panel, |_, cx| {
            let prefs = cx.global::<Preferences>();
            assert_eq!(prefs.font_size, 17.);
            assert!(!prefs.cursor_blink);
            assert_eq!(prefs.theme.as_deref(), Some("cyan-black"));
            assert_eq!(prefs.default_port, 22);
            assert_eq!(
                prefs,
                &Preferences::load(cx.global::<PreferenceStore>(), None)
            );
        });
        let saved = std::fs::read_to_string(target.join("gpui-terminal-v1.json")).unwrap();
        assert!(!saved.contains("sentinel") && !saved.contains("9876"));
        click(cx, "Review undo");
        click(cx, "Restore previous preferences");
        cx.read_entity(&panel, |_, cx| {
            let before = Preferences::default();
            assert_eq!(cx.global::<Preferences>(), &before);
            assert_eq!(
                Preferences::load(cx.global::<PreferenceStore>(), None),
                before
            );
        });
        assert_eq!(std::fs::read(path).unwrap(), original);
        assert_eq!(std::fs::read_dir(source).unwrap().count(), 1);
    }
}
