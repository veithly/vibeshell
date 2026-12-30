//! Ephemeral credentials belong to the reviewed target, not to the saved
//! profile. The file picker and reader are bound to the original form entity.
use crate::{
    Dialog, PageId, Palette, Session, Workspace,
    agent_services::visible,
    button,
    i18n::tr,
    panels::{self, Page, field, input},
};
use gpui::{
    Context, Div, Entity, Focusable, FontWeight, PathPromptOptions, Window, div, prelude::*, px,
};
use gpui_base::input::{InputEvent, InputState};
use std::path::PathBuf;
use vibeshell_native_core::{
    Login, LoginDetails, Profile, Target,
    session::{SshCredential, manager::PostLogin},
};

pub(crate) struct SignIn {
    profile: Profile,
    replace: Option<PageId>,
    jump: Option<String>,
    uses_key: bool,
    key: Option<PathBuf>,
    key_content: Option<String>,
    key_revision: u64,
    secret: Entity<InputState>,
    busy: bool,
    error: Option<String>,
}

impl Workspace {
    pub(crate) fn edit_server(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        self.sign_in = None;
        let edit = self
            .backend
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|b| b.edit_profile(id));
        self.panel(Page::Connect, w, cx);
        self.panels.update(cx, |p, cx| p.edit_profile(edit, w, cx));
    }

    pub(crate) fn select_server(
        &mut self,
        profile: &Profile,
        fresh: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog != Some(Dialog::Launcher)
            || self.launcher.reviewing()
            || !self.ssh
            || !self.profiles.contains(profile)
        {
            return;
        }
        if let Err(e) = self.open_server(profile, fresh, w, cx) {
            self.notice = Some(e);
            cx.notify();
        }
    }

    fn open_server(
        &mut self,
        profile: &Profile,
        fresh: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let backend = self.backend.as_ref().map_err(Clone::clone)?;
        let details = backend.login_details(profile)?;
        if !fresh {
            // An in-flight tab, including a TOFU prompt, also counts. A
            // container is never the parent SSH shell, even with the same id.
            if let Some(tab) = self.tabs.iter().find(|tab| {
                let s = tab.session.read(cx);
                !s.ended && s.container.is_none() && s.reviewed_profile() == Some(profile)
            }) {
                let id = tab.id;
                self.dismiss(w, cx);
                self.activate(id, w, cx);
                return Ok(());
            }
            if let Some(info) = backend.live_for_profile(profile)? {
                if backend.is_displayed(&info.id) {
                    return Err(tr(
                        cx,
                        "This session is in another window. Return its tab or choose New session.",
                    )
                    .into());
                }
                self.attach_tab(&info, w, cx)?;
                return Ok(());
            }
        }
        if self.tabs.len() + self.detached.len() >= 100 {
            return Err(tr(
                cx,
                "Close a tab before opening another session (100 maximum).",
            )
            .into());
        }
        if let Some(details) = details.filter(|d| !d.has_saved) {
            self.request_login(profile.clone(), details, None, w, cx);
        } else {
            let login = if fresh {
                Login::New
            } else {
                Login::ReuseOrStart
            };
            let session = Session::open(
                profile.name.clone(),
                Target::Saved(profile.id.clone()),
                &self.backend,
                PostLogin::RunConfigured,
                Some(profile),
                login,
                w,
                cx,
            )?;
            self.open_tab(session, w, cx);
        }
        Ok(())
    }

    pub(crate) fn alternate_login(&mut self, id: PageId, w: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_some() || self.active != Some(id) {
            return;
        }
        let Some(session) = self.current().map(|s| s.read(cx)) else {
            return;
        };
        if !session.ended || session.container.is_some() || session.dirty(cx) {
            return;
        }
        let Some(profile) = session.reviewed_profile().cloned() else {
            return;
        };
        match self
            .backend
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|b| b.login_details(&profile))
        {
            Ok(Some(details)) => self.request_login(profile, details, Some(id), w, cx),
            Ok(None) => {
                self.notice = Some(tr(cx, "Uses your existing tsh login.").into());
                cx.notify();
            }
            Err(e) => {
                self.notice = Some(e);
                cx.notify();
            }
        }
    }

    fn request_login(
        &mut self,
        profile: Profile,
        details: LoginDetails,
        replace: Option<PageId>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_remote_checks();
        self.cancel_gesture(cx);
        self.notice = None;
        let secret = field(
            if details.uses_key {
                "Passphrase"
            } else {
                "Password"
            },
            "",
            true,
            w,
            cx,
        );
        cx.subscribe_in(&secret, w, |s, owner, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. })
                && s.sign_in.as_ref().is_some_and(|f| &f.secret == owner)
            {
                s.submit_login(w, cx);
            }
        })
        .detach();
        secret.focus_handle(cx).focus(w, cx);
        self.sign_in = Some(SignIn {
            profile,
            replace,
            jump: details.jump,
            uses_key: details.uses_key,
            key: None,
            key_content: None,
            key_revision: 0,
            secret,
            busy: false,
            error: None,
        });
        self.dialog = Some(Dialog::SignIn);
        cx.notify();
    }

    fn choose_login_key(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.sign_in.as_mut().filter(|f| !f.busy && f.uses_key) else {
            return;
        };
        let owner = form.secret.entity_id();
        form.key_revision = form.key_revision.wrapping_add(1);
        let revision = form.key_revision;
        form.busy = true;
        form.error = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr(cx, "Select private key").into()),
        });
        cx.spawn(async move |weak, cx| {
            let result = picker.await;
            let _ = weak.update(cx, |s, cx| {
                let Some(form) = s
                    .sign_in
                    .as_mut()
                    .filter(|f| f.secret.entity_id() == owner && f.key_revision == revision)
                else {
                    return;
                };
                form.busy = false;
                match result {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                        form.key = paths.pop();
                        form.key_content = None;
                    }
                    Ok(Ok(_)) => (),
                    _ => form.error = Some(tr(cx, "Could not select the private key.").into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn paste_login_key(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.sign_in.as_mut().filter(|f| !f.busy && f.uses_key) else {
            return;
        };
        form.key_revision = form.key_revision.wrapping_add(1);
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            form.error = Some(tr(cx, "The clipboard has no text private key.").into());
            cx.notify();
            return;
        };
        match panels::validate_key_content(text) {
            Ok(key) => {
                form.key = None;
                form.key_content = Some(key);
                form.error = None;
            }
            Err(error) => form.error = Some(error),
        }
        cx.notify();
    }

    fn submit_login(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.dialog != Some(Dialog::SignIn) || !w.is_visible() {
            return;
        }
        let Some(form) = self.sign_in.as_mut().filter(|f| !f.busy) else {
            return;
        };
        let value = form.secret.read(cx).value().to_string();
        let key = if form.uses_key {
            if let Some(key) = form.key_content.clone() {
                Some((None, key))
            } else {
                let Some(path) = form.key.clone() else {
                    form.error = Some(tr(cx, "Choose or paste a private key file.").into());
                    cx.notify();
                    return;
                };
                Some((Some(path), String::new()))
            }
        } else if value.is_empty() {
            form.error = Some(tr(cx, "Enter a password.").into());
            cx.notify();
            return;
        } else {
            None
        };
        let owner = form.secret.entity_id();
        form.busy = true;
        form.error = None;
        form.secret.update(cx, |i, cx| i.set_value("", w, cx));
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn_in(w, async move |weak, cx| {
            let login = match key {
                Some((path, content)) => {
                    if content.is_empty() {
                        match cx
                            .background_spawn(async move {
                                panels::read_key(&path.expect("selected key path"))
                            })
                            .await
                        {
                            Ok(key) => Ok(SshCredential::PrivateKey {
                                key,
                                passphrase: (!value.is_empty()).then_some(value),
                            }),
                            Err(error) => Err(error),
                        }
                    } else {
                        Ok(SshCredential::PrivateKey {
                            key: content,
                            passphrase: (!value.is_empty()).then_some(value),
                        })
                    }
                }
                None => Ok(SshCredential::Password(value)),
            };
            let _ = weak.update_in(cx, |s, w, cx| {
                if s.dialog != Some(Dialog::SignIn)
                    || !w.is_visible()
                    || !s
                        .sign_in
                        .as_ref()
                        .is_some_and(|f| f.secret.entity_id() == owner && f.busy)
                {
                    return;
                }
                if let Err(error) = login.and_then(|credential| s.finish_login(credential, w, cx)) {
                    if let Some(form) = &mut s.sign_in {
                        form.busy = false;
                        form.error = Some(error);
                        form.secret.focus_handle(cx).focus(w, cx);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn finish_login(
        &mut self,
        credential: SshCredential,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(form) = &self.sign_in else {
            return Ok(());
        };
        let profile = &form.profile;
        let replace = form.replace;
        if let Some(id) = replace
            && (self.active != Some(id)
                || !self.current().is_some_and(|entity| {
                    let tab = entity.read(cx);
                    tab.ended && !tab.dirty(cx) && tab.reviewed_profile() == Some(profile)
                }))
        {
            return Err(tr(cx, "The selected session changed.").into());
        }
        // A temporary login is not permission to run a stored command with a
        // different credential. It never alters the saved login or layout.
        let tab = Session::open(
            profile.name.clone(),
            Target::Saved(profile.id.clone()),
            &self.backend,
            PostLogin::Skip,
            Some(profile),
            Login::Once(credential),
            w,
            cx,
        )?;
        if let Some(id) = replace {
            let old = self
                .tabs
                .iter_mut()
                .find(|t| t.id == id)
                .expect("active session");
            *old = Self::make_tab(id, tab, cx);
            self.dismiss(w, cx);
            self.activate(id, w, cx);
        } else {
            self.open_tab(tab, w, cx);
        }
        Ok(())
    }

    pub(crate) fn sign_in_view(&self, p: Palette, cx: &Context<Self>) -> Div {
        let form = self.sign_in.as_ref().expect("sign-in dialog has an owner");
        let profile = &form.profile;
        let id = profile.id.clone();
        let row = || div().flex().flex_none().items_center().gap_2();
        let mut card = div()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .text_size(px(14.))
            .child(
                div()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr(cx, "Connect once")),
            )
            .child(div().whitespace_normal().child(visible(&format!(
                "{} · {}@{}:{}",
                profile.name, profile.username, profile.host, profile.port
            ))))
            .when_some(form.jump.as_ref(), |d, jump| {
                d.child(div().text_color(p.fg_dark).child(format!(
                    "{}: {}",
                    tr(cx, "Jump host"),
                    visible(jump)
                )))
            })
            .child(div().whitespace_normal().text_color(p.fg_dark).child(tr(
                cx,
                "This login is not saved. Post-login commands will not run.",
            )));
        if form.busy {
            card = card.child(tr(cx, "Working…"));
        } else {
            if form.uses_key {
                let name = form
                    .key_content
                    .as_ref()
                    .map(|_| tr(cx, "Pasted key").into())
                    .or_else(|| {
                        form.key
                            .as_deref()
                            .and_then(|p| p.file_name())
                            .map(|p| visible(&p.to_string_lossy()))
                    })
                    .unwrap_or_else(|| tr(cx, "No file chosen").into());
                card = card.child(
                    row()
                        .child(
                            button(cx, "Choose key…", p, false)
                                .debug_selector(|| "signin-choose".into())
                                .on_click(cx.listener(|s, _, _, cx| s.choose_login_key(cx))),
                        )
                        .child(div().flex_1().truncate().child(name)),
                );
                card = card.child(
                    button(cx, "Paste key…", p, false)
                        .debug_selector(|| "signin-paste".into())
                        .on_click(cx.listener(|s, _, _, cx| s.paste_login_key(cx))),
                );
            }
            card = card.child(
                row()
                    .child(tr(
                        cx,
                        if form.uses_key {
                            "Passphrase (optional)"
                        } else {
                            "Password"
                        },
                    ))
                    .child(input(&form.secret, p).debug_selector(|| "signin-secret".into())),
            );
        }
        card.when_some(form.error.as_ref(), |d, e| {
            d.child(
                div()
                    .whitespace_normal()
                    .text_color(p.red)
                    .child(visible(e)),
            )
        })
        .child(
            row()
                .when(!form.busy, |d| {
                    d.child(
                        button(cx, "Edit server", p, false)
                            .debug_selector(|| "signin-edit".into())
                            .on_click(cx.listener(move |s, _, w, cx| s.edit_server(&id, w, cx))),
                    )
                })
                .child(div().flex_1())
                .child(
                    button(cx, "Cancel", p, false)
                        .debug_selector(|| "signin-cancel".into())
                        .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                )
                .when(!form.busy, |d| {
                    d.child(
                        button(cx, "Connect once", p, true)
                            .debug_selector(|| "signin-connect".into())
                            .on_click(cx.listener(|s, _, w, cx| s.submit_login(w, cx))),
                    )
                }),
        )
    }
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
mod tests {
    use super::*;
    use crate::Theme;
    use gpui::{TestAppContext, VisualTestContext, size};
    use std::{
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };
    use vibeshell_native_core::{AddServerSpec, SshFixture};

    fn setup<'a>(
        cx: &'a mut TestAppContext,
        f: &SshFixture,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(Theme("paper-white".into()));
        });
        let (ws, cx) = cx
            .add_window_view(|w, cx| Workspace::new(Ok(f.backend.clone()), None, Ok(None), w, cx));
        cx.simulate_accessibility_activation();
        cx.simulate_resize(size(px(1200.), px(820.)));
        cx.run_until_parked();
        (ws, cx)
    }

    #[track_caller]
    fn wait(cx: &mut VisualTestContext, mut ready: impl FnMut(&mut VisualTestContext) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(9);
        while !ready(cx) {
            assert!(
                Instant::now() < deadline,
                "expected SSH state did not arrive"
            );
            std::thread::sleep(Duration::from_millis(10));
            cx.executor().advance_clock(Duration::from_millis(32));
            cx.run_until_parked();
        }
    }

    #[track_caller]
    fn click(cx: &mut VisualTestContext, id: &'static str) {
        wait(cx, |cx| cx.debug_bounds(id).is_some());
        let bounds = cx.debug_bounds(id).unwrap();
        cx.simulate_click(bounds.center(), Default::default());
        cx.run_until_parked();
    }

    fn launcher(cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("ctrl-shift-o");
        cx.run_until_parked();
    }

    #[gpui::test]
    fn tag_search_keeps_original_targets_in_grid_and_list(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let backend = vibeshell_native_core::Backend::open_at(temp.path()).unwrap();
        let add = |name: &str, user: &str, port, tags: &[&str]| {
            backend
                .add_profile(AddServerSpec {
                    name: name.into(),
                    host: "node.invalid".into(),
                    username: user.into(),
                    port,
                    tags: tags.iter().map(|s| s.to_string()).collect(),
                    auth_type: "password".into(),
                    ..Default::default()
                })
                .unwrap()
        };
        let first = add("Alpha", "ops", 22, &[]);
        let second = add("Beta", "qa", 3124, &["Shared", "Étage Nord"]);
        let third = add("Gamma", "dev", 2222, &["shared"]);
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(crate::terminal::Preferences {
                language: crate::i18n::Language::En,
                ..Default::default()
            });
            cx.set_global(Theme("paper-white".into()));
        });
        let (ws, cx) =
            cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx));
        cx.simulate_resize(size(px(1200.), px(820.)));
        cx.run_until_parked();
        launcher(cx);
        let cards = ["open-profile-0", "open-profile-1", "open-profile-2"];
        cx.read_entity(&ws, |s, _| {
            assert_eq!(s.profiles, [first, second.clone(), third.clone()]);
        });
        for (needle, expected) in [
            ("   ", [true, true, true]),
            ("OPs", [true, false, false]),
            ("312", [false, true, false]),
            ("  étAGE n  ", [false, true, false]),
            ("shared étage", [false; 3]),
            ("3124 shared", [false; 3]),
            ("beta qa", [false; 3]),
            ("  HaRe  ", [false, true, true]),
        ] {
            cx.update(|w, cx| {
                ws.read(cx).search.clone().update(cx, |input, cx| {
                    input.set_value(needle, w, cx);
                });
            });
            cx.run_until_parked();
            assert_eq!(cards.map(|id| cx.debug_bounds(id).is_some()), expected);
        }
        for (mode, card, expected) in [
            ("toolbar-List", "open-profile-2", &third),
            ("toolbar-Grid", "open-profile-1", &second),
        ] {
            click(cx, mode);
            assert_eq!(
                cards.map(|id| cx.debug_bounds(id).is_some()),
                [false, true, true]
            );
            click(cx, card);
            cx.read_entity(&ws, |s, cx| {
                assert_eq!(s.dialog, Some(Dialog::SignIn));
                assert_eq!(&s.sign_in.as_ref().unwrap().profile, expected);
                assert!(s.tabs.is_empty());
                assert!(!format!("{:?}", s.profiles).contains("Étage"));
                assert!(
                    !serde_json::to_string(&s.snapshot(cx))
                        .unwrap()
                        .contains("Étage")
                );
            });
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            launcher(cx);
            click(cx, "launcher-search");
            cx.simulate_input("SHARED");
            cx.run_until_parked();
        }
        // A search hit cannot approve a route changed after the cards were shown.
        let edit = backend.edit_profile(&second.id).unwrap();
        let tags = edit.server.tags.clone();
        backend
            .update_profile(
                edit,
                AddServerSpec {
                    name: second.name,
                    username: second.username,
                    port: second.port,
                    host: second.host,
                    auth_type: "password".into(),
                    tags,
                    agent_forwarding: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(cx.debug_bounds("fresh-server-1").is_none());
        click(cx, "remove-server-1");
        assert!(cx.debug_bounds("removal-panel").is_none());
        cx.read_entity(&ws, |s, _| {
            assert!(s.notice.as_ref().unwrap().contains("changed"))
        });
        click(cx, "open-profile-1");
        cx.read_entity(&ws, |s, _| {
            assert_eq!(s.dialog, Some(Dialog::Launcher));
            assert!(s.notice.as_ref().unwrap().contains("changed"));
            assert!(s.sign_in.is_none() && s.tabs.is_empty());
        });
    }

    #[gpui::test]
    fn open_focus_attach_and_explicit_new_never_repeat_login_implicitly(cx: &mut TestAppContext) {
        let f = SshFixture::new();
        let edit = f.backend.edit_profile(&f.profile.id).unwrap();
        f.backend
            .update_profile(
                edit,
                AddServerSpec {
                    name: f.profile.name.clone(),
                    host: f.profile.host.clone(),
                    port: f.profile.port,
                    username: f.profile.username.clone(),
                    auth_type: "password".into(),
                    post_login_command: Some("login-once".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let (ws, cx) = setup(cx, &f);
        launcher(cx);
        click(cx, "open-profile-0");
        click(cx, "trust-and-connect");
        wait(cx, |cx| {
            cx.read_entity(&ws, |s, cx| {
                s.current()
                    .unwrap()
                    .read(cx)
                    .terminal
                    .read(cx)
                    .visible_text_for_test()
                    .contains("login-once")
            })
        });
        let (id, tab) = cx.read_entity(&ws, |s, cx| {
            (
                s.current().unwrap().read(cx).connected.clone().unwrap(),
                s.active.unwrap(),
            )
        });
        launcher(cx);
        click(cx, "open-profile-0");
        cx.read_entity(&ws, |s, _| {
            assert_eq!(s.tabs.len(), 1);
            assert_eq!(s.active, Some(tab));
        });
        cx.update(|w, cx| ws.update(cx, |s, cx| s.ask_close(tab, w, cx)));
        cx.run_until_parked();
        click(cx, "detach-session");
        wait(cx, |_| !f.backend.is_displayed(&id));
        launcher(cx);
        click(cx, "open-profile-0");
        wait(cx, |cx| {
            cx.read_entity(&ws, |s, cx| {
                s.current()
                    .is_some_and(|t| t.read(cx).connected.as_ref() == Some(&id))
            })
        });
        assert_eq!(f.auth.load(Ordering::SeqCst), 1);
        cx.read_entity(&ws, |s, cx| {
            let tab = s.current().unwrap().read(cx);
            assert_eq!(
                tab.terminal
                    .read(cx)
                    .visible_text_for_test()
                    .matches("login-once")
                    .count(),
                1
            );
            assert!(tab.reviewed_profile().is_some());
            assert!(s.snapshot(cx).tabs[0].route_revision.is_none());
        });
        launcher(cx);
        click(cx, "fresh-server-0");
        wait(cx, |cx| {
            cx.read_entity(&ws, |s, cx| {
                s.tabs.len() == 2
                    && s.current()
                        .unwrap()
                        .read(cx)
                        .connected
                        .as_ref()
                        .is_some_and(|active| active != &id)
            })
        });
        assert_eq!(f.auth.load(Ordering::SeqCst), 2);
        assert_eq!(f.backend.live_sessions().unwrap().len(), 2);
    }

    #[gpui::test]
    fn one_time_login_is_dismissible_and_never_persists_or_replays(cx: &mut TestAppContext) {
        let f = SshFixture::new();
        f.backend
            .database()
            .credential_delete(&f.profile.name)
            .unwrap();
        let (ws, cx) = setup(cx, &f);
        launcher(cx);
        click(cx, "open-profile-0");
        cx.simulate_input("not retained");
        cx.run_until_parked();
        let old = cx.read_entity(&ws, |s, _| s.sign_in.as_ref().unwrap().secret.downgrade());
        cx.update(|w, _| assert!(!w.debug_a11y_tree_json().unwrap().contains("not retained")));
        click(cx, "signin-cancel");
        cx.run_until_parked();
        assert!(old.upgrade().is_none());
        assert_eq!(f.auth.load(Ordering::SeqCst), 0);
        launcher(cx);
        click(cx, "open-profile-0");
        cx.simulate_input(" test fixture ");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        click(cx, "trust-and-connect");
        wait(cx, |cx| cx.debug_bounds("active-ssh-connected").is_some());
        cx.read_entity(&ws, |s, cx| {
            assert!(s.sign_in.is_none());
            let layout = s.snapshot(cx);
            assert!(layout.tabs[0].route_revision.is_none());
            assert!(
                !serde_json::to_string(&layout)
                    .unwrap()
                    .contains("test fixture")
            );
            s.current().unwrap().read(cx).disconnect_for_test();
        });
        click(cx, "reconnect-session");
        cx.read_entity(&ws, |s, cx| {
            assert!(
                s.sign_in
                    .as_ref()
                    .unwrap()
                    .secret
                    .read(cx)
                    .value()
                    .is_empty()
            )
        });
        assert_eq!(f.auth.load(Ordering::SeqCst), 1);
        assert!(
            f.backend
                .database()
                .credential_get(&f.profile.name)
                .unwrap()
                .is_none()
        );
    }

    #[gpui::test]
    fn rejected_saved_login_can_retry_without_overwriting_it(cx: &mut TestAppContext) {
        let f = SshFixture::new();
        f.backend
            .database()
            .credential_save(&f.profile.name, "password", "wrong", None, None)
            .unwrap();
        let (ws, cx) = setup(cx, &f);
        launcher(cx);
        click(cx, "open-profile-0");
        click(cx, "trust-and-connect");
        wait(cx, |cx| cx.debug_bounds("reconnect-session").is_some());
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "alternate-login");
        cx.simulate_input(" test fixture ");
        click(cx, "signin-connect");
        wait(cx, |cx| cx.debug_bounds("active-ssh-connected").is_some());
        cx.read_entity(&ws, |w, _| assert_eq!(w.tabs.len(), 1));
        assert_eq!(f.auth.load(Ordering::SeqCst), 2);
        let stored = f
            .backend
            .database()
            .credential_get(&f.profile.name)
            .unwrap()
            .unwrap();
        assert!(stored.credential == "wrong");
    }
}
