//! Profile-local preferences for recursive SFTP uploads only.
use super::{Panels, Section, SettingTarget, button, common, group, note, row};
use crate::{
    i18n::{localized, tr},
    theme::Palette,
};
use gpui::{Context, Div, Entity, Focusable, Role, Window, div, prelude::*, px};
use gpui_base::input::{
    IndentInline, InputAccessibility, InputEvent, OutdentInline, Textarea, TextareaState,
};
use vibeshell_native_core::sftp::UploadIgnoreConfig;

pub(super) struct Form {
    saved: UploadIgnoreConfig,
    patterns: Entity<TextareaState>,
    failed: bool,
    dirty: bool,
}

impl Panels {
    pub(crate) fn save_folders(
        &mut self,
        respect_gitignore: Option<bool>,
        cx: &mut Context<Self>,
    ) -> bool {
        let (Some(form), Some(backend)) = (&mut self.settings.folders, &self.profile_backend)
        else {
            return true;
        };
        if form.patterns.read(cx).is_composing() {
            return false;
        }
        if respect_gitignore.is_none() && !form.dirty {
            return true;
        }
        let config = UploadIgnoreConfig {
            respect_gitignore: respect_gitignore.unwrap_or(form.saved.respect_gitignore),
            excluded_paths: form
                .patterns
                .read(cx)
                .value()
                .lines()
                .map(str::to_owned)
                .collect(),
        };
        if config == form.saved {
            form.dirty = false;
            form.failed = false;
            return true;
        }
        self.settings.saved = false;
        self.settings.error = None;
        match backend.save_upload_rules(&form.saved, config) {
            Ok(saved) => {
                // Keep the editor, selection and source text across blur. Only
                // the stored comparison baseline uses the normalized patterns.
                form.saved = saved;
                form.dirty = false;
                form.failed = false;
                self.settings.saved = true;
            }
            Err(error) => {
                form.failed = true;
                self.settings.confirm = false;
                self.settings.error =
                    Some(format!("{}: {error}", tr(cx, "Folder rules not saved")));
            }
        }
        cx.notify();
        self.settings.saved
    }

    pub(super) fn reset_folder_rules(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = &self.profile_backend else {
            return;
        };
        self.settings.folders = None;
        let result = backend.upload_rules().and_then(|previous| {
            backend.save_upload_rules(&previous, UploadIgnoreConfig::default())
        });
        if let Err(error) = result {
            self.settings.saved = false;
            self.settings.error = Some(format!("{}: {error}", tr(cx, "Folder rules not saved")));
        }
    }

    // gpui-base resolves textarea Tab to an action before raw key handlers.
    // Capture only the two inline actions on this form, never in editors.
    fn tab_from_rules(&mut self, reverse: bool, w: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        w.prevent_default();
        if self
            .settings
            .folders
            .as_ref()
            .is_some_and(|f| !f.patterns.read(cx).is_composing())
        {
            self.traverse_setting(reverse, w, cx);
        }
    }

    pub(super) fn folder_settings(
        &mut self,
        window: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let expanded = self.settings.section == Section::Files;
        let more = common::action(
            cx,
            "Files",
            tr(cx, "Local files & SFTP"),
            p,
            move |s, w, cx| {
                s.go_to(Section::Files, !expanded, w, cx);
            },
        )
        .h(px(36.))
        .gap(px(6.))
        .text_color(p.fg_dark)
        .aria_expanded(expanded)
        .child(if expanded { "▾" } else { "▸" })
        .child(localized!(cx, "File settings", "文件设置"));
        let body = group().gap(px(0.));
        if self.settings.folders.is_none() {
            let Some(saved) = self
                .profile_backend
                .as_ref()
                .and_then(|backend| backend.upload_rules().ok())
            else {
                return body
                    .child(
                        row()
                            .justify_between()
                            .child(note(p, tr(cx, "Folder rules unavailable.")))
                            .child(more),
                    )
                    .when(expanded, |d| d.child(self.file_extras(p, cx)));
            };
            let patterns = cx.new(|cx| {
                let mut field = TextareaState::new(window, cx)
                    .rows(8)
                    .default_value(saved.excluded_paths.join("\n"))
                    .autocorrect(false);
                field.set_placeholder("node_modules/", window, cx);
                field.set_accessibility(
                    InputAccessibility::new(Some(Role::TextInput))
                        .with_label(Some(tr(cx, "Upload Exclude Patterns").into()))
                        .with_value_exposed(true),
                );
                field
            });
            super::focus::reveal_on_edit(&patterns, window, cx);
            cx.subscribe(&patterns, |this, field, event: &InputEvent, cx| {
                let Some(form) = this
                    .settings
                    .folders
                    .as_mut()
                    .filter(|f| f.patterns == field)
                else {
                    return;
                };
                match event {
                    InputEvent::Change => {
                        form.dirty = true;
                        this.settings.saved = false;
                        this.settings.error = None;
                        cx.notify();
                    }
                    InputEvent::Blur => {
                        this.save_folders(None, cx);
                    }
                    _ => (),
                }
            })
            .detach();
            self.settings.folders = Some(Form {
                saved,
                patterns,
                failed: false,
                dirty: false,
            });
        }
        let form = self.settings.folders.as_ref().unwrap();
        let enabled = form.saved.respect_gitignore;
        let toggle = super::common::switch(
            cx,
            p,
            "folder-gitignore",
            "Respect .gitignore",
            enabled,
            move |this, _, cx| {
                this.save_folders(Some(!enabled), cx);
            },
        )
        .debug_selector(move || {
            if enabled {
                "folder-ignore-off".into()
            } else {
                "folder-ignore-on".into()
            }
        });
        let patterns = div()
            .id("folder-patterns")
            .debug_selector(|| "folder-patterns".into())
            .flex_none()
            .w(px(320.))
            .h(px(178.))
            .font_family("Menlo")
            .text_size(px(14.))
            .line_height(px(20.))
            .py(px(8.))
            .px(px(12.))
            .rounded(px(8.))
            .bg(p.bg.alpha(0.42))
            .border_1()
            .border_color(p.fg.alpha(0.24))
            .reveal_on_tab(cx, p, Some(form.patterns.focus_handle(cx)))
            .capture_action(
                cx.listener(|s, _: &IndentInline, w, cx| s.tab_from_rules(false, w, cx)),
            )
            .capture_action(
                cx.listener(|s, _: &OutdentInline, w, cx| s.tab_from_rules(true, w, cx)),
            )
            .child(Textarea::new(&form.patterns));
        body.child(super::common::setting(
            p,
            tr(cx, "Respect .gitignore").to_owned(),
            localized!(
                cx,
                "Apply .gitignore rules from the uploaded directory and its subdirectories.",
                "应用上传目录及其子目录中的 .gitignore 规则。"
            ),
            toggle,
            false,
        ))
        .child(super::common::setting(
            p,
            tr(cx, "Upload Exclude Patterns").to_owned(),
            localized!(
                cx,
                "One pattern per line. Used by VibeShell directory upload and sync.",
                "每行一个规则。VibeShell 的目录上传和同步会使用这些规则。"
            ),
            patterns.mb(px(5.5)),
            false,
        ))
        .child(
            row()
                .py(px(12.))
                // Save is next in Tab order and remains right-aligned.
                .flex_row_reverse()
                .child(
                    common::action(
                        cx,
                        "Save exclusions",
                        tr(cx, "Save exclusions"),
                        p,
                        |this, _, cx| {
                            this.save_folders(None, cx);
                        },
                    )
                    .h(px(36.))
                    .px(px(16.))
                    .rounded(px(8.))
                    .text_size(px(14.))
                    .bg(p.ink())
                    .text_color(p.bg)
                    .child(tr(cx, "Save")),
                )
                .when(form.failed, |row| {
                    row.child(button(cx, p, "Discard rule edits", |this, _, _| {
                        this.settings.folders = None;
                        this.settings.error = None;
                        this.settings.saved = false;
                    }))
                })
                .child(div().flex_1())
                .child(more),
        )
        .when(expanded, |d| d.child(self.file_extras(p, cx).pt(px(12.))))
    }
}

#[cfg(all(
    test,
    feature = "ui-tests",
    any(target_os = "macos", target_os = "linux")
))]
#[test]
#[ignore = "requires Metal or Vulkan and an empty VS_FILE_FRAMES directory"]
fn capture_folder_settings() {
    use crate::{Theme, i18n::Language, panels, terminal::Preferences, visual_tests};
    use gpui::size;
    use std::{env, fs, path::PathBuf};
    let dest = PathBuf::from(env::var_os("VS_FILE_FRAMES").unwrap());
    assert!(fs::read_dir(&dest).unwrap().next().is_none());
    let profile = tempfile::tempdir().unwrap();
    let backend = vibeshell_native_core::Backend::open_at(profile.path()).unwrap();
    let mut cx = visual_tests::context();
    for (locale, language, theme) in [
        ("en", Language::En, "paper-white"),
        ("zh", Language::Zh, "ink-black"),
    ] {
        cx.update(|cx| {
            cx.set_global(Theme(theme.into()));
            cx.set_global(Preferences {
                language,
                glass_enabled: false,
                ..Default::default()
            });
            panels::input_colors(theme, cx);
        });
        let view = cx
            .open_window(size(px(740.), px(610.)), |_, cx| {
                cx.new(|cx| {
                    let mut panel = Panels::with_settings_backend(Some(&backend), cx);
                    panel.show(panels::Page::Settings, theme, cx);
                    panel.settings.section = super::Section::Files;
                    panel
                        .settings
                        .scroll
                        .scroll_to_top_of_item(super::Section::Files.index());
                    panel
                })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        visual_tests::capture(
            &mut cx,
            view.into(),
            &dest,
            &format!("folders-{locale}"),
            (740, 610),
        );
    }
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
#[gpui::test]
fn exclusion_tab_preserves_text_caret_selection_and_invalid_drafts(cx: &mut gpui::TestAppContext) {
    use super::click_setting as click;
    use crate::{Theme, Workspace, panels};
    use gpui::{EntityInputHandler, VisualTestContext};
    let dir = tempfile::tempdir().unwrap();
    let backend = vibeshell_native_core::Backend::open_at(dir.path()).unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (ws, cx) =
        cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx));
    cx.simulate_resize(gpui::size(px(800.), px(600.)));
    cx.update(|w, _| w.activate_window());
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    let patterns = cx.read_entity(&ws, |s, cx| {
        s.panels
            .read(cx)
            .settings
            .folders
            .as_ref()
            .unwrap()
            .patterns
            .clone()
    });
    let focused = |cx: &mut VisualTestContext| cx.update(|w, cx| w.focused(cx).unwrap());
    let content = |cx: &mut VisualTestContext| {
        cx.read_entity(&patterns, |s, _| {
            (s.value().to_string(), s.selected_range())
        })
    };
    let select_all = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    };
    // Establish the Save button's actual focus handle independently.
    click(cx, "Save exclusions");
    let save = focused(cx);
    click(cx, "folder-patterns");
    let field = focused(cx);
    assert_ne!(field, save);
    cx.simulate_keystrokes(select_all);
    cx.simulate_input("*.tmp");
    cx.simulate_keystrokes("left left left");
    assert_eq!(content(cx), ("*.tmp".into(), 2..2));
    for keys in ["", "right right right", "shift-left shift-left"] {
        if !keys.is_empty() {
            cx.simulate_keystrokes(keys);
        }
        let before = content(cx);
        cx.simulate_keystrokes("tab");
        assert_eq!(focused(cx), save);
        assert!(
            cx.debug_bounds("settings-scroll")
                .unwrap()
                .contains(&cx.debug_bounds("Save exclusions").unwrap().center())
        );
        assert_eq!(backend.upload_rules().unwrap().excluded_paths, ["*.tmp"]);
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(focused(cx), field);
        assert_eq!(content(cx), before);
    }
    cx.simulate_keystrokes("shift-tab");
    let toggle = focused(cx);
    assert_ne!(toggle, field);
    cx.simulate_keystrokes("space");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("space").unwrap(),
    });
    cx.run_until_parked();
    assert!(!backend.upload_rules().unwrap().respect_gitignore);
    cx.simulate_keystrokes("tab");
    assert_eq!(focused(cx), field);
    cx.simulate_keystrokes(select_all);
    cx.simulate_input("[z-a]");
    cx.simulate_keystrokes("left tab");
    assert_eq!(focused(cx), save);
    assert!(cx.debug_bounds("Discard rule edits").is_some());
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(focused(cx), field);
    assert_eq!(content(cx), ("[z-a]".into(), 4..4));
    cx.update(|w, cx| {
        patterns.update(cx, |s, cx| {
            s.replace_and_mark_text_in_range(None, "zh", None, w, cx)
        })
    });
    cx.simulate_keystrokes("tab");
    assert_eq!(focused(cx), field);
    assert!(cx.read_entity(&patterns, |s, _| s.is_composing()));
    assert_eq!(backend.upload_rules().unwrap().excluded_paths, ["*.tmp"]);
}
