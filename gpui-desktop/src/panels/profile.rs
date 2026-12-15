use super::{PanelEvent, Panels, button, field, input, row};
use crate::theme::Palette;
use gpui::{App, Context, Div, Entity, PathPromptOptions, Window, div, prelude::*, px};
use gpui_base::input::InputState;
use std::{io::Read, path::PathBuf};
use vibeshell_native_core::{AddServerSpec, profile_edit::ProfileEdit, storage::AuthType};

mod export;
mod groups;
mod import;

#[derive(PartialEq, Eq, Clone, Copy)]
enum Authentication {
    Password,
    Key,
    Teleport,
}

type Field = Entity<InputState>;

pub(super) struct ProfileForm {
    edit: Option<ProfileEdit>,
    name: Field,
    host: Field,
    port: Field,
    user: Field,
    password: Field,
    passphrase: Field,
    key_path: Option<PathBuf>,
    proxy: Field,
    group: Field,
    groups: Option<groups::Manager>,
    selected_group: Option<(String, String)>,
    tags: Field,
    jump_host: Field,
    post_login: Field,
    auth: Authentication,
    agent_forwarding: bool,
    advanced: bool,
    saving: bool,
    picking_import: bool,
    queue: Option<import::Queue>,
    export: export::Flow,
    error: Option<String>,
}

fn item(label: &'static str, state: &Field, p: Palette) -> Div {
    row()
        .flex_none()
        .child(div().w(px(110.)).text_color(p.fg_dark).child(label))
        .child(input(state, p).debug_selector(move || format!("profile-{label}")))
}

fn optional(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

impl ProfileForm {
    fn new(window: &mut Window, cx: &mut Context<Panels>) -> Self {
        let prefs = cx.global::<crate::terminal::Preferences>().clone();
        Self {
            edit: None,
            name: field("Name", "", false, window, cx),
            host: field("Host", "", false, window, cx),
            port: field("Port", &prefs.default_port.to_string(), false, window, cx),
            user: field("Username", &prefs.default_username, false, window, cx),
            password: field("Password", "", true, window, cx),
            passphrase: field("Passphrase", "", true, window, cx),
            proxy: field("Teleport proxy", "", false, window, cx),
            group: field("Group", "", false, window, cx),
            groups: None,
            selected_group: None,
            tags: field("Tags", "", false, window, cx),
            jump_host: field("Jump host", "", false, window, cx),
            post_login: field("Post-login command", "", false, window, cx),
            key_path: None,
            auth: Authentication::Password,
            advanced: false,
            agent_forwarding: false,
            saving: false,
            picking_import: false,
            queue: None,
            export: Default::default(),
            error: None,
        }
    }

    fn for_edit(edit: ProfileEdit, window: &mut Window, cx: &mut Context<Panels>) -> Self {
        let s = &edit.server;
        let mut f = Self::new(window, cx);
        f.name = field("Name", &s.name, false, window, cx);
        f.host = field("Host", &s.host, false, window, cx);
        f.port = field("Port", &s.port.to_string(), false, window, cx);
        f.user = field("Username", &s.username, false, window, cx);
        f.group = field(
            "Group",
            edit.group.as_deref().unwrap_or(""),
            false,
            window,
            cx,
        );
        f.selected_group = s.group_id.clone().zip(edit.group.clone());
        f.tags = field("Tags", &s.tags.join(", "), false, window, cx);
        f.jump_host = field(
            "Jump host",
            edit.jump.as_deref().unwrap_or(""),
            false,
            window,
            cx,
        );
        f.post_login = field(
            "Post-login command",
            s.post_login_command.as_deref().unwrap_or(""),
            false,
            window,
            cx,
        );
        f.agent_forwarding = s.agent_forwarding;
        f.proxy = field(
            "Teleport proxy",
            s.teleport_proxy.as_deref().unwrap_or(""),
            false,
            window,
            cx,
        );
        f.auth = if s.is_teleport() {
            Authentication::Teleport
        } else if s.auth_type == AuthType::Password {
            Authentication::Password
        } else {
            Authentication::Key
        };
        f.advanced =
            s.post_login_command.is_some() || s.agent_forwarding || s.jump_host_id.is_some();
        f.edit = Some(edit);
        f
    }

    fn auth_fields(
        &self,
        pane: gpui::Stateful<Div>,
        p: Palette,
        cx: &Context<Panels>,
    ) -> gpui::Stateful<Div> {
        match self.auth {
            Authentication::Password => pane.child(item("Password", &self.password, p)),
            Authentication::Key => pane
                .child(
                    row()
                        .flex_none()
                        .child(button(cx, p, "Choose key…", |this, _, cx| {
                            this.pick_key(cx)
                        }))
                        .child(
                            div().flex_1().min_w_0().truncate().child(
                                self.key_path
                                    .as_deref()
                                    .and_then(|path| path.file_name())
                                    .map(|name| name.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| "No file chosen".into()),
                            ),
                        ),
                )
                .child(item("Passphrase", &self.passphrase, p)),
            Authentication::Teleport => pane
                .when(self.queue.is_none(), |pane| {
                    pane.child(item("Teleport proxy", &self.proxy, p))
                })
                .child(
                    div()
                        .text_color(p.fg_dark)
                        .child("Uses your existing tsh login."),
                ),
        }
    }

    fn spec(&self, cx: &App) -> Result<AddServerSpec, String> {
        let value = |field: &Field| field.read(cx).value().to_string();
        let mut spec = AddServerSpec {
            name: value(&self.name).trim().into(),
            host: value(&self.host).trim().into(),
            username: value(&self.user).trim().into(),
            port: value(&self.port)
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|&n| n > 0)
                .ok_or("Enter a port between 1 and 65535.")?,
            group_name: optional(value(&self.group).trim().into()),
            tags: value(&self.tags)
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
            post_login_command: optional(value(&self.post_login)),
            auth_type: "password".into(),
            ..Default::default()
        };
        if let Some((id, name)) = &self.selected_group
            && spec.group_name.as_ref() == Some(name)
        {
            spec.group_name = None;
            spec.group_id = Some(id.clone());
        }
        if spec.name.is_empty() || spec.host.is_empty() || spec.username.is_empty() {
            return Err("Name, host and username are required.".into());
        }
        if let Some(edit) = &self.edit
            && value(&self.tags) == edit.server.tags.join(", ")
        {
            spec.tags = edit.server.tags.clone();
        }
        match self.auth {
            Authentication::Password => {
                spec.credential = optional(value(&self.password));
                if spec.credential.is_none() && self.edit.is_none() {
                    return Err("Enter a password.".into());
                }
            }
            Authentication::Key => {
                spec.passphrase = optional(value(&self.passphrase));
                if let Some(key) = &self.key_path {
                    spec.key_path = Some(key.to_str().ok_or("The key path must be UTF-8.")?.into());
                } else if self.edit.is_none() || spec.passphrase.is_some() {
                    return Err("Choose a private key file.".into());
                }
                spec.auth_type = if spec.passphrase.is_some() {
                    "key_with_passphrase"
                } else {
                    "key"
                }
                .into();
            }
            Authentication::Teleport => {
                spec.connection_kind = Some("teleport".into());
                spec.teleport_proxy = optional(value(&self.proxy).trim().into());
            }
        }
        if self.auth != Authentication::Teleport {
            spec.jump_host = optional(value(&self.jump_host).trim().into());
            spec.agent_forwarding = self.agent_forwarding;
        }
        Ok(spec)
    }
}

// Only open the explicit file selected via the OS picker, off the GUI thread.
// Preserve private key line endings and never include secret content in errors.
fn load_key(mut spec: AddServerSpec) -> Result<AddServerSpec, String> {
    if let Some(path) = &spec.key_path {
        let io_error = "Could not read the selected private key.";
        if !std::fs::metadata(path).map_err(|_| io_error)?.is_file() {
            return Err(io_error.into());
        }
        let file = std::fs::File::open(path).map_err(|_| io_error)?;
        let mut key = String::new();
        file.take(1024 * 1024 + 1)
            .read_to_string(&mut key)
            .map_err(|_| io_error)?;
        if key.len() > 1024 * 1024 || !key.contains("PRIVATE KEY-----") {
            return Err("Choose a UTF-8 PEM or OpenSSH private key up to 1 MiB.".into());
        }
        spec.credential = Some(key);
    }
    Ok(spec)
}

impl Panels {
    pub(crate) fn edit_profile(
        &mut self,
        edit: Result<ProfileEdit, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.profile = Some(match edit {
            Ok(edit) => ProfileForm::for_edit(edit, window, cx),
            Err(error) => {
                let mut form = ProfileForm::new(window, cx);
                form.error = Some(error);
                form
            }
        });
        cx.notify();
    }

    pub(crate) fn abandon_profile(&mut self) {
        if !self.saving_profile() {
            // Dropping these fields also invalidates outstanding picker owners.
            self.profile = None;
        }
    }

    pub(super) fn editing_profile(&self) -> bool {
        self.profile
            .as_ref()
            .is_some_and(|form| form.edit.is_some())
    }

    pub(super) fn saving_profile(&self) -> bool {
        self.profile.as_ref().is_some_and(|form| form.saving)
    }

    fn pick_key(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.profile else {
            return;
        };
        if form.saving || form.picking_import {
            return;
        }
        let owner = form.name.entity_id();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select private key".into()),
        });
        cx.spawn(async move |this, cx| {
            let choice = picker.await;
            let _ = this.update(cx, |this, cx| {
                let Some(form) = this
                    .profile
                    .as_mut()
                    .filter(|f| f.name.entity_id() == owner && !f.saving)
                else {
                    return;
                };
                match choice {
                    Ok(Ok(Some(paths))) => form.key_path = paths.into_iter().next(),
                    Ok(Ok(None)) => return,
                    _ => form.error = Some("The system file picker is unavailable.".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_profile(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.profile else {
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
        let spec = match form.spec(cx) {
            Ok(spec) => spec,
            Err(error) => {
                form.error = Some(error);
                return;
            }
        };
        form.saving = true;
        form.error = None;
        if let Some(edit) = form.edit.clone() {
            let backend = self.profile_backend.clone();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_spawn(async move {
                        let b = backend.ok_or("Profile store is unavailable.")?;
                        b.update_profile(edit, load_key(spec)?)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| this.profile_result(result, cx));
            })
            .detach();
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { load_key(spec) }).await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(spec) => cx.emit(PanelEvent::AddProfile(spec)),
                Err(error) => this.profile_result(Err(error), cx),
            });
        })
        .detach();
    }

    pub fn profile_result(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => {
                self.profile = None;
                cx.emit(PanelEvent::Close);
            }
            Err(error) => {
                if let Some(form) = &mut self.profile {
                    form.saving = false;
                    form.error = Some(error);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn profile_view(
        &mut self,
        window: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let form = self
            .profile
            .get_or_insert_with(|| ProfileForm::new(window, cx));
        if let Some(queue) = &form.queue {
            return queue.view(form, p, cx);
        }
        if form.export.active() {
            return export::view(form, p, cx);
        }
        if let Some(groups) = &form.groups {
            return groups.view(p, cx);
        }
        let mut pane = div()
            .id("profile-form")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .when(
                self.profile_backend.is_some() && !form.saving && form.edit.is_none(),
                |pane| {
                    pane.child(
                        row()
                            .flex_none()
                            .child(button(cx, p, "Import from Tauri…", |this, window, cx| {
                                this.pick_import(import::Source::Desktop, window, cx)
                            }))
                            .child(button(cx, p, "Import profile JSON…", |this, window, cx| {
                                this.pick_import(import::Source::Cli, window, cx)
                            }))
                            .child(div().text_size(px(12.)).text_color(p.fg_dark).child(
                                if form.picking_import {
                                    "Reading profiles…"
                                } else {
                                    "Closed vibeshell.db, profile export or CLI dry-run preview · replaces this draft"
                                },
                            )),
                    )
                },
            )
            .when(form.edit.is_some() && !form.saving, |pane| {
                pane.child(row().flex_none().child(button(
                    cx, p, "Export saved profile…", |this, _, _| this.review_export()
                )))
            })
            .when(form.export.saved, |pane| {
                pane.child(div().text_color(p.fg_dark).child("Private profile metadata file saved."))
            })
            .child(item("Name", &form.name, p))
            .child(item("Host", &form.host, p))
            .child(item("Port", &form.port, p))
            .child(item("Username", &form.user, p));
        let mut auth = row().flex_none();
        for (kind, label) in [
            (Authentication::Password, "Password"),
            (Authentication::Key, "Private key"),
            (Authentication::Teleport, "Teleport"),
        ] {
            if let Some(edit) = &form.edit
                && (kind == Authentication::Teleport) != edit.server.is_teleport()
            {
                continue;
            }
            auth = auth.child(
                button(cx, p, label, move |this, _, _| {
                    if let Some(f) = &mut this.profile {
                        f.auth = kind;
                        f.error = None;
                    }
                })
                .when(kind == form.auth, |b| {
                    b.bg(p.accent).text_color(p.on_accent)
                }),
            );
        }
        pane = pane.child(auth);
        pane = form.auth_fields(pane, p, cx);
        if form.edit.is_some() && form.auth != Authentication::Teleport {
            pane = pane.child(div().text_size(px(12.)).text_color(p.fg_dark).child(
                "Leave credentials blank to keep them. Changing endpoint, route or login requires new credentials."
            ));
        }
        pane = pane.child(
            row()
                .flex_none()
                .when(
                    self.profile_backend.is_some() && !form.saving && !form.picking_import,
                    |bar| {
                        bar.child(button(cx, p, "Manage groups", |this, w, cx| {
                            this.open_groups(true, w, cx)
                        }))
                    },
                )
                .child(button(
                    cx,
                    p,
                    if form.advanced {
                        "Hide advanced"
                    } else {
                        "Advanced"
                    },
                    |this, _, _| {
                        if let Some(form) = &mut this.profile {
                            form.advanced = !form.advanced;
                        }
                    },
                )),
        );
        if form.advanced {
            pane = pane
                .child(item("Group", &form.group, p))
                .child(item("Tags (comma)", &form.tags, p))
                .child(item("After login", &form.post_login, p));
            if form.auth != Authentication::Teleport {
                pane = pane.child(item("Jump host", &form.jump_host, p)).child(
                    row().flex_none().child(button(
                        cx,
                        p,
                        if form.agent_forwarding {
                            "Agent forwarding: on"
                        } else {
                            "Agent forwarding: off"
                        },
                        |this, _, _| {
                            if let Some(form) = &mut this.profile {
                                form.agent_forwarding = !form.agent_forwarding;
                            }
                        },
                    )),
                );
            }
        }
        pane.when(form.auth != Authentication::Teleport, |pane| {
            pane.child(
                div()
                    .text_color(p.fg_dark)
                    .text_size(px(12.))
                    .child("Credentials are encrypted and saved on this device."),
            )
        })
        .when_some(form.error.clone(), |pane, error| {
            pane.child(div().text_color(p.red).child(error))
        })
        .when(form.saving, |pane| pane.child("Saving…"))
        .when(!form.saving, |pane| {
            pane.child(
                row().flex_none().child(
                    button(
                        cx,
                        p,
                        if form.edit.is_some() {
                            "Save changes"
                        } else {
                            "Save server"
                        },
                        |this, _, cx| this.save_profile(cx),
                    )
                    .bg(p.accent)
                    .text_color(p.on_accent),
                ),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_truly_empty_secrets_are_absent() {
        assert_eq!(optional(String::new()), None);
        assert_eq!(optional("  ".into()).as_deref(), Some("  "));
        assert_eq!(optional(" 密码  ".into()).as_deref(), Some(" 密码  "));
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod ui_tests {
    use super::*;
    use crate::panels::{Page, init};

    #[gpui::test]
    fn settings_only_prefill_new_profiles(cx: &mut gpui::TestAppContext) {
        use crate::terminal::Preferences;
        cx.update(init);
        let panel = cx.add_window(|_, cx| Panels::new(cx));
        panel
            .update(cx, |_, window, cx| {
                let old = ProfileForm::new(window, cx);
                cx.set_global(Preferences {
                    default_username: "fixture".into(),
                    default_port: 2222,
                    ..Default::default()
                });
                let new = ProfileForm::new(window, cx);
                assert_eq!(old.port.read(cx).value().to_string(), "22");
                assert!(old.user.read(cx).value().is_empty());
                assert_eq!(new.port.read(cx).value().to_string(), "2222");
                assert_eq!(new.user.read(cx).value().to_string(), "fixture");
                assert!(new.password.read(cx).value().is_empty());
            })
            .unwrap();
    }

    #[gpui::test]
    fn profile_validates_and_isolates_authentication_fields(cx: &mut gpui::TestAppContext) {
        cx.update(init);
        let panel = cx.add_window(|_, cx| Panels::new(cx));
        panel
            .update(cx, |this, window, cx| {
                this.show(Page::Connect, "paper-white", cx);
                let mut form = ProfileForm::new(window, cx);
                assert!(form.spec(cx).is_err());
                for (field, value) in [
                    (&form.name, "Example"),
                    (&form.host, "localhost"),
                    (&form.user, "fixture"),
                    (&form.password, " test "),
                    (&form.port, "65536"),
                ] {
                    field.update(cx, |field, cx| field.set_value(value, window, cx));
                }
                assert!(form.spec(cx).is_err());
                form.port
                    .update(cx, |field, cx| field.set_value("2222", window, cx));
                let password = form.spec(cx).unwrap();
                assert_eq!(password.credential.as_deref(), Some(" test "));
                assert_eq!(password.port, 2222);
                form.auth = Authentication::Key;
                assert!(form.spec(cx).is_err());
                form.auth = Authentication::Teleport;
                let teleport = form.spec(cx).unwrap();
                assert!(
                    teleport.credential.is_none()
                        && teleport.passphrase.is_none()
                        && teleport.key_path.is_none()
                );
                this.profile = Some(form);
                this.show(Page::Settings, "ink-black", cx);
                assert!(this.profile.is_none());
            })
            .unwrap();
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod editor_tests {
    use super::*;
    use crate::{
        Dialog, Theme, Workspace,
        panels::{self, Page},
    };
    use gpui::{TestAppContext, VisualTestContext, size};
    use std::time::{Duration, Instant};
    use vibeshell_native_core::Backend;

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let b = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("no {selector}"));
        cx.simulate_click(b.center(), Default::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn launcher_edit_saves_original_profile_without_connecting(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let db = Backend::open_at(temp.path()).unwrap();
        let original = db
            .add_profile(AddServerSpec {
                name: "Before".into(),
                host: "127.0.0.1".into(),
                port: 2222,
                username: "fixture".into(),
                auth_type: "password".into(),
                credential: Some(" saved ".into()),
                ..Default::default()
            })
            .unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(Theme("paper-white".into()));
        });
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(Ok(db.clone()), None, Ok(None), window, cx)
        });
        cx.simulate_resize(size(px(1280.), px(900.)));
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-shift-o");
        cx.run_until_parked();
        click(cx, "edit-server-0");
        let panel = cx.read_entity(&workspace, |s, _| {
            assert_eq!(s.dialog, Some(Dialog::AddProfile));
            assert!(s.tabs.is_empty());
            s.panels.clone()
        });
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                let f = p.profile.as_ref().unwrap();
                assert!(f.password.read(cx).value().is_empty());
                assert_eq!(f.name.read(cx).value().as_ref(), "Before");
                f.name
                    .update(cx, |field, cx| field.set_value("After", window, cx));
            })
        });
        cx.run_until_parked();
        click(cx, "Save changes");
        let deadline = Instant::now() + Duration::from_secs(8);
        while !cx.read_entity(&workspace, |s, _| s.dialog == Some(Dialog::Launcher)) {
            assert!(Instant::now() < deadline, "save timed out");
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
        cx.read_entity(&workspace, |s, _| {
            assert!(s.tabs.is_empty());
            assert_eq!(s.profiles.len(), 1);
            assert_eq!(s.profiles[0].id, original.id);
            assert_eq!(s.profiles[0].name, "After");
        });
        assert_eq!(
            db.database()
                .credential_get("After")
                .unwrap()
                .unwrap()
                .credential,
            " saved "
        );
    }

    #[gpui::test]
    fn cancel_quit_cannot_restore_abandoned_profile_into_add(cx: &mut TestAppContext) {
        use vibeshell_native_core::{SshFixture, Target};
        let fixture = SshFixture::new();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(Theme("paper-white".into()));
        });
        let (workspace, cx) = cx.add_window_view(|w, cx| {
            Workspace::new(
                Ok(fixture.backend.clone()),
                Some(cx.weak_entity()),
                Ok(None),
                w,
                cx,
            )
        });
        cx.simulate_resize(size(px(1280.), px(900.)));
        cx.update(|w, cx| {
            workspace.update(cx, |view, cx| {
                // Suppress autosave during launch, then test main-window close.
                view.launch(
                    fixture.profile.name.clone(),
                    Target::Saved(fixture.profile.id.clone()),
                    w,
                    cx,
                );
                view.owner = None;
                assert_eq!(view.tabs.len(), 1);
                view.show_launcher(true, w, cx);
            })
        });
        cx.run_until_parked();
        click(cx, "edit-server-0");
        let panel = cx.read_entity(&workspace, |view, _| view.panels.clone());
        cx.update(|w, cx| {
            panel.update(cx, |p, cx| {
                let form = p.profile.as_ref().unwrap();
                assert!(form.edit.is_some());
                for field in [&form.password, &form.passphrase] {
                    field.update(cx, |s, cx| s.set_value("fixture-unsaved", w, cx));
                }
            });
            workspace.update(cx, |view, cx| view.request_close(w, cx));
        });
        cx.run_until_parked();
        cx.read_entity(&workspace, |view, _| {
            assert_eq!(view.dialog, Some(Dialog::Quit))
        });
        cx.read_entity(&panel, |p, _| assert!(p.profile.is_none()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|w, cx| {
            workspace.update(cx, |view, cx| {
                assert!(view.dialog.is_none());
                view.panel(Page::Connect, w, cx);
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("Save changes").is_none());
        cx.read_entity(&panel, |p, cx| {
            let form = p.profile.as_ref().unwrap();
            assert!(form.edit.is_none() && form.queue.is_none() && form.key_path.is_none());
            for field in [&form.name, &form.host, &form.password, &form.passphrase] {
                assert!(field.read(cx).value().is_empty());
            }
            assert!(form.spec(cx).is_err());
        });
        assert_eq!(fixture.backend.profiles().unwrap().len(), 1);
    }
}
