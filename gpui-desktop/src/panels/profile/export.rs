//! A reviewed, single-profile file. Never consult unsaved form fields or
//! credentials, follow provider config, start a network operation, or overwrite.
use super::*;
use crate::i18n::tr;
use directories::UserDirs;
use gpui::Stateful;
use vibeshell_native_core::profile_import::{Login, ProfileExport};

#[derive(Default)]
pub(super) struct Flow {
    review: Option<ProfileExport>,
    choosing: bool,
    writing: bool,
    pub(super) saved: bool,
}

impl Flow {
    pub(super) fn active(&self) -> bool {
        self.review.is_some() || self.writing
    }
}

impl Panels {
    pub(super) fn review_export(&mut self) {
        let Some(form) = self.profile.as_mut() else {
            return;
        };
        let (Some(edit), Some(backend)) = (&form.edit, &self.profile_backend) else {
            return;
        };
        if form.saving
            || form.picking_import
            || form.queue.is_some()
            || form.groups.is_some()
            || form.export.active()
        {
            return;
        }
        form.export = Flow::default();
        form.error = None;
        match backend.review_profile_export(edit) {
            Ok(plan) => form.export.review = Some(plan),
            Err(error) => form.error = Some(error),
        }
    }

    fn pick_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.profile.as_mut() else {
            return;
        };
        let Some(backend) = self.profile_backend.clone() else {
            return;
        };
        if form.saving || form.export.choosing || form.export.review.is_none() {
            return;
        }
        let Some(dirs) = UserDirs::new() else {
            form.error = Some("Could not locate the home folder for the save dialog.".into());
            return;
        };
        let picker = cx.prompt_for_new_path(dirs.home_dir(), Some("vibeshell-profile.json"));
        let owner = form.name.entity_id();
        form.export.choosing = true;
        form.error = None;
        cx.spawn_in(window, async move |weak, cx| {
            let choice = picker.await;
            let started = weak.update_in(cx, |this, _, cx| {
                let form = this.profile.as_mut().filter(|form| {
                    form.name.entity_id() == owner && form.export.choosing && !form.saving
                })?;
                form.export.choosing = false;
                cx.notify();
                match choice {
                    Ok(Ok(Some(path))) => {
                        let plan = form.export.review.take()?;
                        form.export.writing = true;
                        form.saving = true;
                        Some((plan, path))
                    }
                    Ok(Ok(None)) => None,
                    _ => {
                        form.error = Some("The system save dialog is unavailable.".into());
                        None
                    }
                }
            });
            let Ok(Some((plan, path))) = started else {
                return;
            };
            let result = cx
                .background_spawn(async move { plan.save(&backend, &path) })
                .await;
            let _ = weak.update_in(cx, |this, _, cx| {
                let Some(form) = this
                    .profile
                    .as_mut()
                    .filter(|form| form.name.entity_id() == owner && form.export.writing)
                else {
                    return;
                };
                form.export.writing = false;
                form.saving = false;
                match result {
                    Ok(()) => form.export.saved = true,
                    Err(error) => form.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

pub(super) fn view(form: &ProfileForm, p: Palette, cx: &Context<Panels>) -> Stateful<Div> {
    let pane = div()
        .id("profile-export")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(16.));
    if form.export.writing {
        return pane.child(tr(cx, "Saving your profile file…"));
    }
    let Some(review) = &form.export.review else {
        return pane;
    };
    let draft = review.draft();
    let target = &draft.target;
    let mut pane = pane
        .child(tr(cx, "Export a copy of the saved profile"))
        .child(target.name.clone())
        .child(format!(
            "{} @ {} · port {}",
            target.username, target.host, target.port
        ))
        .child(match draft.login {
            Login::Password => "Direct SSH · Password",
            Login::Key => "Direct SSH · Private key",
            Login::Teleport => "Teleport · Your separate tsh login",
        });
    if let Some(proxy) = &draft.proxy {
        pane = pane.child(format!("Teleport proxy: {proxy}"));
    }
    pane.child(div().text_color(p.fg_dark).child(concat!(
        "The JSON contains these connection details. Keep it private. Unsaved edits, ",
        "credentials, key paths, host trust and automatic actions are not included."
    )))
    .when_some(form.error.clone(), |pane, error| {
        pane.child(div().text_color(p.red).child(error))
    })
    .when(form.export.choosing, |pane| {
        pane.child(tr(cx, "Waiting for the save dialog…"))
    })
    .when(!form.export.choosing, |pane| {
        pane.child(
            row()
                .flex_none()
                .child(button(cx, p, "Back to editor", |this, _, _| {
                    if let Some(form) = &mut this.profile {
                        form.export = Flow::default();
                        form.error = None;
                    }
                }))
                .child(button(cx, p, "Choose new JSON file…", |this, w, cx| {
                    this.pick_export(w, cx)
                })),
        )
    })
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
mod tests {
    use super::*;
    use crate::{Dialog, Theme, Workspace, panels};
    use gpui::{TestAppContext, VisualTestContext, size};
    use vibeshell_native_core::{Backend, profile_import::ImportList};

    fn click(cx: &mut VisualTestContext, label: &'static str) {
        let bounds = cx
            .debug_bounds(label)
            .unwrap_or_else(|| panic!("Missing {label}"));
        cx.simulate_click(bounds.center(), Default::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn export_profile_returns_reimportable_saved_metadata_only(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("selected.json");
        let rejected = root.path().join("abandoned.json");
        let backend = Backend::open_at(&root.path().join("store")).unwrap();
        backend
            .add_profile(AddServerSpec {
                name: "preview".into(),
                host: "saved.invalid".into(),
                username: "qa".into(),
                port: 2222,
                auth_type: "password".into(),
                credential: Some("not-exported".into()),
                post_login_command: Some("never-exported".into()),
                agent_forwarding: true,
                ..Default::default()
            })
            .unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(Theme("paper-white".into()));
        });
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(Ok(backend.clone()), None, Ok(None), window, cx)
        });
        cx.simulate_resize(size(px(1040.), px(800.)));
        cx.update(|window, cx| workspace.update(cx, |w, cx| w.show_launcher(true, window, cx)));
        cx.run_until_parked();
        click(cx, "edit-server-0");
        let panel = cx.read_entity(&workspace, |w, _| w.panels.clone());
        cx.update(|window, cx| {
            panel.update(cx, |panel, cx| {
                let form = panel.profile.as_ref().unwrap();
                form.host
                    .update(cx, |field, cx| field.set_value("draft.invalid", window, cx));
                form.password.update(cx, |field, cx| {
                    field.set_value("unsaved-secret", window, cx)
                });
            });
        });
        cx.run_until_parked();

        click(cx, "Export saved profile…");
        click(cx, "Choose new JSON file…");
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        assert!(!output.exists());
        click(cx, "Choose new JSON file…");
        click(cx, "Close");
        cx.simulate_new_path_selection(|_| Some(rejected.clone()));
        cx.run_until_parked();
        assert!(!rejected.exists());

        click(cx, "edit-server-0");
        click(cx, "Export saved profile…");
        click(cx, "Choose new JSON file…");
        cx.simulate_new_path_selection(|_| Some(output.clone()));
        cx.run_until_parked();
        assert!(output.is_file());
        let contents = std::fs::read_to_string(&output).unwrap();
        for secret in [
            "draft.invalid",
            "not-exported",
            "never-exported",
            "unsaved-secret",
        ] {
            assert!(!contents.contains(secret));
        }
        let profile = ImportList::read_cli_preview(&output)
            .unwrap()
            .drafts
            .pop()
            .unwrap();
        assert_eq!(profile.target.host, "saved.invalid");
        assert_eq!(backend.profiles().unwrap().len(), 1);
        click(cx, "Close");
        cx.update(|window, cx| {
            workspace.update(cx, |w, cx| w.panel(panels::Page::Connect, window, cx))
        });
        cx.run_until_parked();
        click(cx, "Import profile JSON…");
        cx.simulate_path_prompt_response(|_| Some(vec![output]));
        cx.run_until_parked();
        click(cx, "review-profile-0");
        click(cx, "Save imported server");
        assert_eq!(backend.profiles().unwrap().len(), 1);
        click(cx, "profile-Save as");
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        });
        cx.simulate_input("copy");
        click(cx, "profile-Password");
        cx.simulate_input("only-for-copy");
        cx.run_until_parked();
        click(cx, "Save imported server");
        assert_eq!(backend.profiles().unwrap().len(), 2);
        assert_ne!(
            backend.profiles().unwrap()[0].id,
            backend.profiles().unwrap()[1].id
        );
        assert_eq!(
            backend
                .database()
                .credential_get("copy")
                .unwrap()
                .unwrap()
                .credential,
            "only-for-copy"
        );
        click(cx, "Done");
        cx.read_entity(&workspace, |w, _| {
            assert!(w.tabs.is_empty());
            assert_eq!(w.dialog, Some(Dialog::Launcher));
        });
        assert!(backend.trusted_hosts().unwrap().is_empty());
    }
}
