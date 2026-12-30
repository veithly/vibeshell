//! Explicit read → review → save workflow. Each change of selection creates
//! a brand-new form, so an earlier password or key can never follow the user.
use super::*;
use crate::i18n::tr;
use gpui::Stateful;
use vibeshell_native_core::profile_import::{Endpoint, ImportList, Login, ProfileDraft};

const PAGE: usize = 8;

#[derive(Clone, Copy)]
pub(super) enum Source {
    Desktop,
    Cli,
}

pub(super) struct Queue {
    source: Source,
    list: ImportList,
    page: usize,
    review: Option<usize>,
    saved: usize,
}

pub(super) fn address(target: &Endpoint) -> String {
    if target.host.contains(':') {
        format!("{}@[{}]:{}", target.username, target.host, target.port)
    } else {
        format!("{}@{}:{}", target.username, target.host, target.port)
    }
}

impl Panels {
    pub(super) fn pick_import(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.profile.as_mut().filter(|form| {
            form.edit.is_none() && !form.saving && !form.picking_import && form.queue.is_none()
        }) else {
            return;
        };
        form.picking_import = true;
        form.error = None;
        let owner = form.name.entity_id();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                match source {
                    Source::Desktop => "Read VibeShell profiles",
                    Source::Cli => "Read a VibeShell profile preview",
                }
                .into(),
            ),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = match picker.await {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    cx.background_spawn(async move {
                        match source {
                            Source::Desktop => ImportList::read(&paths[0]),
                            Source::Cli => ImportList::read_cli_preview(&paths[0]),
                        }
                        .map(Some)
                    })
                    .await
                }
                Ok(Ok(None)) => Ok(None),
                _ => Err("The system file picker is unavailable.".into()),
            };
            let _ = weak.update_in(cx, |this, window, cx| {
                let Some(form) = this.profile.as_mut().filter(|form| {
                    form.name.entity_id() == owner
                        && form.picking_import
                        && form.edit.is_none()
                        && !form.saving
                        && form.queue.is_none()
                }) else {
                    return;
                };
                form.picking_import = false;
                match result {
                    Ok(Some(list)) => {
                        *form = ProfileForm::new(window, cx);
                        form.queue = Some(Queue {
                            source,
                            list,
                            page: 0,
                            review: None,
                            saved: 0,
                        });
                    }
                    Ok(None) => (),
                    Err(error) => form.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn review_import(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.profile.as_mut().filter(|f| !f.saving) else {
            return;
        };
        let Some(mut queue) = form.queue.take() else {
            return;
        };
        *form = ProfileForm::new(window, cx);
        queue.review = index.filter(|i| *i < queue.list.drafts.len());
        if let Some(i) = queue.review {
            let draft = &queue.list.drafts[i];
            let t = &draft.target;
            form.name = field("Name", &t.name, false, window, cx);
            form.host = field("Host", &t.host, false, window, cx);
            form.port = field("Port", &t.port.to_string(), false, window, cx);
            form.user = field("Username", &t.username, false, window, cx);
            if let Some(proxy) = &draft.proxy {
                form.proxy = field("Teleport proxy", proxy, false, window, cx);
            }
            form.auth = match draft.login {
                Login::Password => Authentication::Password,
                Login::Key => Authentication::Key,
                Login::Teleport => Authentication::Teleport,
            };
        }
        form.queue = Some(queue);
    }

    fn save_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.profile.as_mut().filter(|f| !f.saving) else {
            return;
        };
        let Some(queue) = &form.queue else { return };
        let Some(index) = queue.review else { return };
        let Some(backend) = self.profile_backend.clone() else {
            form.error = Some("The GPUI profile store is unavailable.".into());
            return;
        };
        let spec = match form.spec(cx) {
            Ok(spec) => spec,
            Err(error) => {
                form.error = Some(error);
                return;
            }
        };
        let draft = queue.list.drafts[index].clone();
        let owner = form.name.entity_id();
        form.error = None;
        form.saving = true;
        cx.spawn_in(window, async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    let spec = load_key(spec)?;
                    draft.save(
                        &backend,
                        spec.name,
                        spec.credential,
                        spec.passphrase,
                        spec.key_path,
                    )
                })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let Some(form) = this
                    .profile
                    .as_mut()
                    .filter(|f| f.saving && f.name.entity_id() == owner)
                else {
                    return;
                };
                form.saving = false;
                if let Err(error) = result {
                    form.error = Some(error);
                } else if let Some(queue) = &mut form.queue {
                    queue.list.drafts.remove(index);
                    queue.saved += 1;
                    queue.page = queue
                        .page
                        .min(queue.list.drafts.len().saturating_sub(1) / PAGE);
                    this.review_import(None, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Queue {
    pub(super) fn view(
        &self,
        form: &ProfileForm,
        p: Palette,
        cx: &Context<Panels>,
    ) -> Stateful<Div> {
        let pane = div()
            .id(("import", self.review.unwrap_or(usize::MAX)))
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.));
        if let Some(i) = self.review {
            return self.review_view(&self.list.drafts[i], form, p, cx, pane);
        }
        let count = self.list.drafts.len();
        let (label, advice, skipped) = match self.source {
            Source::Desktop => (
                "Tauri",
                "Save jump hosts first.",
                "Skipped malformed profiles or unsupported jump routes. The original database is unchanged.",
            ),
            Source::Cli => (
                tr(cx, "Profile JSON"),
                "Check the route. CLI previews can omit proxy details. Do not save if a jump is required.",
                "Skipped unsupported endpoints, including all jump routes. No automatic direct fallback.",
            ),
        };
        let mut pane = pane
            .child(row().flex_none().child(crate::i18n::localized!(cx, "{label} · {} saved · {count} remaining · {} skipped","{label} · 已保存 {} 个 · 剩余 {count} 个 · 已跳过 {} 个", self.saved, self.list.skipped
            )).child(button(cx, p, "Done", |this, _, cx| this.close(cx))))
            .child(div().flex_none().text_color(p.fg_dark).child(format!(
                "{} {}",tr(cx,"Review one server at a time. No passwords, keys, trust, commands or agent forwarding are copied."),tr(cx, advice)
            )));
        if self.list.skipped > 0 {
            pane = pane.child(div().flex_none().text_color(p.red).child(tr(cx, skipped)));
        }
        if count == 0 {
            return pane.child(if self.saved == 0 {
                tr(cx, "No supported profiles found.")
            } else {
                tr(cx, "Finished. Choose Done to return to SSH.")
            });
        }
        if count > PAGE {
            let mut nav = row().flex_none();
            for (label, page) in [
                ("Previous", self.page.checked_sub(1)),
                (
                    "Next",
                    Some(self.page + 1).filter(|page| page * PAGE < count),
                ),
            ] {
                if let Some(page) = page {
                    nav = nav.child(button(cx, p, label, move |this, _, _| {
                        if let Some(q) = this.profile.as_mut().and_then(|f| f.queue.as_mut()) {
                            q.page = page;
                        }
                    }));
                }
            }
            pane = pane.child(nav.child(format!("{} / {}", self.page + 1, count.div_ceil(PAGE))));
        }
        for (i, draft) in self
            .list
            .drafts
            .iter()
            .enumerate()
            .skip(self.page * PAGE)
            .take(PAGE)
        {
            let via = if draft.jump.is_some() {
                " · via jump"
            } else if draft.login == Login::Teleport {
                " · Teleport"
            } else {
                ""
            };
            pane = pane.child(
                row()
                    .id(("source-server", i))
                    .flex_none()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(draft.target.name.clone()))
                            .child(
                                div()
                                    .truncate()
                                    .text_color(p.fg_dark)
                                    .child(format!("{}{via}", address(&draft.target))),
                            ),
                    )
                    .child(
                        button(cx, p, "Review", move |this, window, cx| {
                            this.review_import(Some(i), window, cx)
                        })
                        .debug_selector(move || format!("review-profile-{i}")),
                    ),
            );
        }
        pane
    }

    fn review_view(
        &self,
        draft: &ProfileDraft,
        form: &ProfileForm,
        p: Palette,
        cx: &Context<Panels>,
        pane: Stateful<Div>,
    ) -> Stateful<Div> {
        let mut pane = pane
            .child(
                row()
                    .flex_none()
                    .when(!form.saving, |r| {
                        r.child(button(cx, p, "Back to list", |this, window, cx| {
                            this.review_import(None, window, cx)
                        }))
                    })
                    .child(tr(cx, "Verify the destination before saving.")),
            )
            .child(div().flex_none().child(address(&draft.target)));
        if matches!(self.source, Source::Cli) && draft.login != Login::Teleport {
            pane = pane.child(div().flex_none().text_color(p.red).child(
                tr(cx, "Direct SSH only. If this endpoint needs a proxy or jump, go back and configure it manually.")
            ));
        }
        if let Some(jump) = &draft.jump {
            pane = pane.child(div().flex_none().child(format!(
                "Jump: {} · {}",
                jump.name,
                address(jump)
            )));
        }
        if let Some(proxy) = &draft.proxy {
            pane = pane.child(div().flex_none().child(format!("Teleport proxy: {proxy}")));
        }
        if let Some(group) = &draft.group {
            pane = pane.child(div().flex_none().child(format!("Group: {group}")));
        }
        if !draft.tags.is_empty() {
            pane = pane.child(
                div()
                    .flex_none()
                    .child(format!("Tags: {}", draft.tags.join(" · "))),
            );
        }
        pane = pane.child(item(cx, "Save as", &form.name, p));
        pane = form.auth_fields(pane, p, cx);
        pane.child(div().flex_none().text_size(px(12.)).text_color(p.fg_dark)
             .child(tr(cx, "New credentials are encrypted locally. No connection, automatic commands, forwarding or host-key trust.")))
            .when_some(form.error.clone(),|pane,err|pane.child(div().flex_none().text_color(p.red).child(err)))
            .when(form.saving,|pane|pane.child(tr(cx, "Saving…")))
            .when(!form.saving,|pane|pane.child(row().flex_none().child(
                button(cx,p,"Save imported server",|this,window,cx|this.save_import(window,cx)).bg(p.accent).text_color(p.on_accent))))
    }
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
mod tests {
    use super::*;
    use crate::{
        Dialog, Workspace,
        panels::{self, Page},
    };
    use gpui::{TestAppContext, VisualTestContext, size};
    use vibeshell_native_core::Backend;

    fn click(cx: &mut VisualTestContext, label: &'static str) {
        let bounds = cx
            .debug_bounds(label)
            .unwrap_or_else(|| panic!("Missing: {label}"));
        cx.simulate_click(bounds.center(), Default::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn picker_review_back_save_and_return_without_launching(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("old");
        let source = Backend::open_at(&old).unwrap();
        for name in ["dev", "prod"] {
            source
                .add_profile(AddServerSpec {
                    name: name.into(),
                    host: format!("{name}.invalid"),
                    port: 2200,
                    username: "qa".into(),
                    auth_type: "password".into(),
                    credential: Some("original-password".into()),
                    post_login_command: Some("never-import".into()),
                    agent_forwarding: true,
                    ..Default::default()
                })
                .unwrap();
        }
        drop(source);
        let dest = Backend::open_at(&root.path().join("dest")).unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(crate::Theme("paper-white".into()));
        });
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(Ok(dest.clone()), None, Ok(None), window, cx)
        });
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| this.panel(Page::Connect, window, cx))
        });
        cx.run_until_parked();
        let panel = cx.read_entity(&workspace, |view, _| view.panels.clone());
        click(cx, "Import from Tauri…");
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|_| None);
        cx.run_until_parked();
        assert!(dest.profiles().unwrap().is_empty());
        click(cx, "Import from Tauri…");
        cx.simulate_path_prompt_response(|options| {
            assert!(options.files && !options.directories && !options.multiple);
            Some(vec![old.join("vibeshell.db")])
        });
        cx.run_until_parked();
        click(cx, "review-profile-0");
        click(cx, "profile-Password");
        cx.simulate_input("first-secret");
        cx.run_until_parked();
        cx.read_entity(&panel, |this, cx| {
            let f = this.profile.as_ref().unwrap();
            assert!(f.password.read(cx).value().as_str() == "first-secret");
        });
        click(cx, "Back to list");
        click(cx, "review-profile-1");
        cx.read_entity(&panel, |this, cx| {
            let f = this.profile.as_ref().unwrap();
            assert!(f.password.read(cx).value().is_empty());
            assert!(f.key_path.is_none() && !f.agent_forwarding);
            assert!(f.post_login.read(cx).value().is_empty());
            assert_eq!(f.name.read(cx).value().as_str(), "prod");
        });
        click(cx, "Save imported server");
        assert!(dest.profiles().unwrap().is_empty());
        click(cx, "profile-Password");
        cx.simulate_input("new-secret");
        cx.run_until_parked();
        click(cx, "Save imported server");
        assert_eq!(dest.profiles().unwrap().len(), 1);
        assert!(
            dest.database()
                .credential_get("prod")
                .unwrap()
                .unwrap()
                .credential
                == "new-secret"
        );
        assert!(dest.trusted_hosts().unwrap().is_empty());
        click(cx, "Done");
        cx.read_entity(&workspace, |view, _| {
            assert_eq!(view.dialog, Some(Dialog::Launcher));
            assert!(view.tabs.is_empty());
            assert_eq!(view.profiles.len(), 1);
            assert_eq!(view.profiles[0].name, "prod");
        });
    }

    #[gpui::test]
    fn cli_preview_ignores_abandoned_picker_and_requires_fresh_save(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("chosen-preview.json");
        let bytes = serde_json::to_vec(&serde_json::json!({
            "sources": [{"kind":"openssh","label":"OpenSSH","available":true,"path":null,"detail":"fixture"}],
            "servers": [{
                "source":"openssh","sourceName":"old","name":"Test","host":"host.invalid",
                "username":"qa","port":2222,"authType":"password","keyPath":null,
                "jumpHost":null,"postLoginCommand":"never-copy","agentForwarding":true,
                "tags":["ignored"],"connectionKind":"ssh","teleportProxy":null
            }],
            "warnings":[]
        })).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let dest = Backend::open_at(&root.path().join("dest")).unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(crate::Theme("paper-white".into()));
        });
        let (workspace, cx) =
            cx.add_window_view(|w, cx| Workspace::new(Ok(dest.clone()), None, Ok(None), w, cx));
        cx.simulate_resize(size(px(1024.), px(768.)));
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| this.panel(Page::Connect, window, cx))
        });
        cx.run_until_parked();
        let panel = cx.read_entity(&workspace, |view, _| view.panels.clone());
        click(cx, "Import profile JSON…");
        assert!(cx.did_prompt_for_paths());
        // A closed form's picker must never fill a new dialog.
        click(cx, "Close");
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| this.panel(Page::Connect, window, cx))
        });
        cx.run_until_parked();
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        cx.run_until_parked();
        assert!(cx.debug_bounds("review-profile-0").is_none());
        click(cx, "Import profile JSON…");
        cx.simulate_path_prompt_response(|options| {
            assert!(options.files && !options.directories && !options.multiple);
            Some(vec![path.clone()])
        });
        cx.run_until_parked();
        assert!(dest.profiles().unwrap().is_empty());
        click(cx, "review-profile-0");
        cx.read_entity(&panel, |this, cx| {
            let form = this.profile.as_ref().unwrap();
            assert!(form.edit.is_none() && form.key_path.is_none() && !form.agent_forwarding);
            assert!(
                form.password.read(cx).value().is_empty()
                    && form.post_login.read(cx).value().is_empty()
            );
        });
        click(cx, "Save imported server");
        assert!(dest.profiles().unwrap().is_empty());
        click(cx, "profile-Password");
        cx.simulate_input("fresh-fixture");
        cx.run_until_parked();
        click(cx, "Save imported server");
        assert_eq!(dest.profiles().unwrap().len(), 1);
        let saved = dest.database().server_get_by_name("Test").unwrap().unwrap();
        assert!(!saved.agent_forwarding && saved.post_login_command.is_none());
        assert_eq!(saved.tags, ["import:openssh"]);
        assert!(dest.trusted_hosts().unwrap().is_empty());
        click(cx, "Done");
        cx.read_entity(&workspace, |view, _| {
            assert_eq!(view.dialog, Some(Dialog::Launcher));
            assert!(view.tabs.is_empty() && view.profiles.len() == 1);
        });
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}
