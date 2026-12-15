use super::{PanelEvent, Panels, button, field, input, row};
use crate::theme::Palette;
use gpui::{App, Context, Div, Entity, PathPromptOptions, Window, div, prelude::*, px};
use gpui_base::input::InputState;
use std::{io::Read, path::PathBuf};
use vibeshell_native_core::AddServerSpec;

mod import;

#[derive(PartialEq, Eq, Clone, Copy)]
enum Authentication {
    Password,
    Key,
    Teleport,
}

type Field = Entity<InputState>;

pub(super) struct ProfileForm {
    name: Field,
    host: Field,
    port: Field,
    user: Field,
    password: Field,
    passphrase: Field,
    key_path: Option<PathBuf>,
    proxy: Field,
    group: Field,
    tags: Field,
    jump_host: Field,
    post_login: Field,
    auth: Authentication,
    agent_forwarding: bool,
    advanced: bool,
    saving: bool,
    picking_import: bool,
    queue: Option<import::Queue>,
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
            name: field("Name", "", false, window, cx),
            host: field("Host", "", false, window, cx),
            port: field("Port", &prefs.default_port.to_string(), false, window, cx),
            user: field("Username", &prefs.default_username, false, window, cx),
            password: field("Password", "", true, window, cx),
            passphrase: field("Passphrase", "", true, window, cx),
            proxy: field("Teleport proxy", "", false, window, cx),
            group: field("Group", "", false, window, cx),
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
            error: None,
        }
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
        if spec.name.is_empty() || spec.host.is_empty() || spec.username.is_empty() {
            return Err("Name, host and username are required.".into());
        }
        match self.auth {
            Authentication::Password => {
                spec.credential = Some(optional(value(&self.password)).ok_or("Enter a password.")?);
            }
            Authentication::Key => {
                let key = self
                    .key_path
                    .as_deref()
                    .ok_or("Choose a private key file.")?;
                spec.key_path = Some(key.to_str().ok_or("The key path must be UTF-8.")?.into());
                spec.passphrase = optional(value(&self.passphrase));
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
        if form.saving || form.picking_import || form.queue.is_some() {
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
        let mut pane = div()
            .id("profile-form")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .when(self.profile_backend.is_some() && !form.saving, |pane| {
                pane.child(
                    row()
                        .flex_none()
                        .child(button(cx, p, "Import from Tauri…", |this, window, cx| {
                            this.pick_import(window, cx)
                        }))
                        .child(div().text_size(px(12.)).text_color(p.fg_dark).child(
                            if form.picking_import {
                                "Reading profiles…"
                            } else {
                                "Select a closed vibeshell.db · replaces this draft"
                            },
                        )),
                )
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
        pane = pane.child(row().flex_none().child(button(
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
        )));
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
                    button(cx, p, "Save server", |this, _, cx| this.save_profile(cx))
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
