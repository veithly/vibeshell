use super::{PanelEvent, Panels, button, field, input, row};
use crate::i18n::tr;
use crate::theme::Palette;
use gpui::{App, Context, Div, Entity, PathPromptOptions, Window, div, prelude::*, px};
use gpui_base::input::InputState;
use std::path::PathBuf;
use vibeshell_native_core::{AddServerSpec, profile_edit::ProfileEdit, storage::AuthType};

mod direct;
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

#[derive(Clone)]
struct JumpHostChoice {
    id: String,
    name: String,
    host: String,
    port: u16,
}

pub(super) struct ProfileForm {
    edit: Option<ProfileEdit>,
    name: Field,
    host: Field,
    port: Field,
    user: Field,
    password: Field,
    passphrase: Field,
    key_path: Option<PathBuf>,
    key_content: Option<String>,
    key_revision: u64,
    change_passphrase: bool,
    proxy: Field,
    group: Field,
    groups: Option<groups::Manager>,
    selected_group: Option<(String, String)>,
    selected_jump: Option<(String, String)>,
    jump_candidates: Option<Vec<JumpHostChoice>>,
    tags: Field,
    jump_host: Field,
    post_login: Field,
    auth: Authentication,
    agent_forwarding: bool,
    advanced: bool,
    saving: bool,
    confirming_removal: bool,
    picking_import: bool,
    queue: Option<import::Queue>,
    direct: Option<direct::Stage>,
    export: export::Flow,
    error: Option<String>,
}

fn item(cx: &gpui::App, label: &'static str, state: &Field, p: Palette) -> Div {
    row()
        .flex_none()
        .child(div().w(px(110.)).text_color(p.fg_dark).child(tr(cx, label)))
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
            key_content: None,
            key_revision: 0,
            change_passphrase: true,
            proxy: field("Teleport proxy", "", false, window, cx),
            group: field("Group", "", false, window, cx),
            groups: None,
            selected_group: None,
            selected_jump: None,
            jump_candidates: None,
            tags: field("Tags", "", false, window, cx),
            jump_host: field("Jump host", "", false, window, cx),
            post_login: field("Post-login command", "", false, window, cx),
            key_path: None,
            auth: Authentication::Password,
            advanced: false,
            agent_forwarding: false,
            saving: false,
            confirming_removal: false,
            picking_import: false,
            queue: None,
            direct: None,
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
        f.selected_jump = s.jump_host_id.clone().zip(edit.jump.clone());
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
        // Editing keeps the saved passphrase unless explicitly enabled.
        f.change_passphrase = false;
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
            Authentication::Password => pane.child(item(cx, "Password", &self.password, p)),
            Authentication::Key => pane
                .child(
                    row()
                        .flex_none()
                        .child(button(cx, p, "Choose key…", |this, _, cx| {
                            this.pick_key(cx)
                        }))
                        .child(button(cx, p, "Paste key…", |this, _, cx| {
                            this.paste_key(cx)
                        }))
                        .child(div().flex_1().min_w_0().truncate().child(
                            if self.key_content.is_some() {
                                tr(cx, "Pasted key").into()
                            } else {
                                self.key_path
                                    .as_deref()
                                    .and_then(|path| path.file_name())
                                    .map(|name| name.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| tr(cx, "No file chosen").into())
                            },
                        )),
                )
                .when(self.edit.is_none(), |pane| {
                    pane.child(item(cx, "Passphrase", &self.passphrase, p))
                })
                .when(self.edit.is_some(), |pane| {
                    pane.child(button(
                        cx,
                        p,
                        if self.change_passphrase {
                            "Change passphrase: on"
                        } else {
                            "Change passphrase: off"
                        },
                        |this, _, _| {
                            if let Some(form) = &mut this.profile {
                                form.change_passphrase = !form.change_passphrase;
                                form.error = None;
                            }
                        },
                    ))
                    .when(self.change_passphrase, |pane| {
                        pane.child(item(cx, "Passphrase", &self.passphrase, p))
                    })
                }),
            Authentication::Teleport => pane
                .when(self.queue.is_none(), |pane| {
                    pane.child(item(cx, "Teleport proxy", &self.proxy, p))
                })
                .child(
                    div()
                        .text_color(p.fg_dark)
                        .child(tr(cx, "Uses your existing tsh login.")),
                ),
        }
    }

    fn spec(&self, cx: &App) -> Result<AddServerSpec, String> {
        let value = |field: &Field| field.read(cx).value().to_string();
        let mut spec = AddServerSpec {
            name: value(&self.name).trim().into(),
            host: value(&self.host).trim().into(),
            username: value(&self.user).trim().into(),
            port: if self.auth == Authentication::Teleport {
                22
            } else {
                value(&self.port)
                    .trim()
                    .parse::<u16>()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or(tr(cx, "Enter a port between 1 and 65535."))?
            },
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
            return Err(tr(cx, "Name, host and username are required.").into());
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
                    return Err(tr(cx, "Enter a password.").into());
                }
            }
            Authentication::Key => {
                let passphrase = value(&self.passphrase);
                spec.passphrase = if self.edit.is_some() {
                    self.change_passphrase.then_some(passphrase)
                } else {
                    optional(passphrase)
                };
                if let Some(key) = &self.key_content {
                    spec.credential = Some(key.clone());
                    // An explicitly pasted key replaces a selected/saved path.
                    // The empty path is meaningful to the reviewed updater.
                    spec.key_path = self.edit.as_ref().map(|_| String::new());
                }
                if let Some(key) = &self.key_path {
                    spec.key_path = Some(key.to_str().ok_or("The key path must be UTF-8.")?.into());
                } else if self.key_content.is_none() && self.edit.is_none() {
                    return Err(tr(cx, "Choose a private key file.").into());
                }
                // Legacy key records are normalized to the unified key family.
                spec.auth_type = "key_with_passphrase".into();
            }
            Authentication::Teleport => {
                spec.connection_kind = Some("teleport".into());
                let proxy = value(&self.proxy);
                let proxy = proxy.trim();
                vibeshell_native_core::teleport::TeleportTarget::new(
                    proxy,
                    &spec.username,
                    &spec.host,
                )
                .map_err(|e| e.to_string())?;
                spec.teleport_proxy = Some(proxy.into());
            }
        }
        if self.auth != Authentication::Teleport {
            let jump = value(&self.jump_host).trim().to_owned();
            if let Some((id, name)) = &self.selected_jump {
                if jump == *name {
                    spec.jump_host_id = Some(id.clone());
                } else {
                    spec.jump_host = optional(jump);
                }
            } else {
                spec.jump_host = optional(jump);
            }
            spec.agent_forwarding = self.agent_forwarding;
        }
        Ok(spec)
    }
}

pub(crate) fn read_key(path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    let io_error = "Could not read the selected private key.";
    if !std::fs::metadata(path).map_err(|_| io_error)?.is_file() {
        return Err(io_error.into());
    }
    let file = std::fs::File::open(path).map_err(|_| io_error)?;
    let mut key = String::new();
    file.take(1024 * 1024 + 1)
        .read_to_string(&mut key)
        .map_err(|_| io_error)?;
    validate_key_content(key)
}

pub(crate) fn validate_key_content(key: String) -> Result<String, String> {
    if key.is_empty() || key.len() > 1024 * 1024 || !key.contains("PRIVATE KEY-----") {
        return Err("Choose a UTF-8 PEM or OpenSSH private key up to 1 MiB.".into());
    }
    Ok(key)
}

// Only open the explicit file selected via the OS picker, off the GUI thread.
// Preserve private key line endings and never include secret content in errors.
fn load_key(mut spec: AddServerSpec) -> Result<AddServerSpec, String> {
    if spec.credential.is_none() {
        if let Some(path) = &spec.key_path {
            // An empty key path is the reviewed edit marker used when a
            // pasted key replaces the previous path. It is not a filesystem
            // path and must not be opened by the picker loader.
            if path.is_empty() {
                return Ok(spec);
            }
            let key = read_key(std::path::Path::new(path))?;
            spec.credential = Some(key);
        }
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

    fn review_removal(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.profile
            && form.edit.is_some()
            && !form.saving
        {
            form.confirming_removal = true;
            form.error = None;
            cx.notify();
        }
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

    pub(crate) fn saving_profile(&self) -> bool {
        self.profile.as_ref().is_some_and(|form| form.saving)
    }

    fn pick_key(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.profile else {
            return;
        };
        if form.saving || form.picking_import {
            return;
        }
        form.key_revision = form.key_revision.wrapping_add(1);
        let revision = form.key_revision;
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
                let Some(form) = this.profile.as_mut().filter(|f| {
                    f.name.entity_id() == owner && !f.saving && f.key_revision == revision
                }) else {
                    return;
                };
                match choice {
                    Ok(Ok(Some(paths))) => {
                        form.key_path = paths.into_iter().next();
                        form.key_content = None;
                    }
                    Ok(Ok(None)) => return,
                    _ => form.error = Some("The system file picker is unavailable.".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn paste_key(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.profile else {
            return;
        };
        if form.saving || form.picking_import {
            return;
        }
        form.key_revision = form.key_revision.wrapping_add(1);
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            form.error = Some("The clipboard has no text private key.".into());
            return;
        };
        match validate_key_content(text) {
            Ok(key) => {
                form.key_path = None;
                form.key_content = Some(key);
                form.error = None;
            }
            Err(error) => form.error = Some(error),
        }
    }

    fn open_jump_picker(&mut self, _cx: &mut Context<Panels>) {
        let Some(backend) = self.profile_backend.clone() else {
            return;
        };
        let current_id = self
            .profile
            .as_ref()
            .and_then(|form| form.edit.as_ref())
            .map(|edit| edit.server.id.clone());
        let choices = match backend.database().server_list(None, None) {
            Ok(servers) => servers
                .into_iter()
                .filter(|server| {
                    Some(server.id.as_str()) != current_id.as_deref()
                        && !server.is_teleport()
                        && server.jump_host_id.is_none()
                })
                .map(|server| JumpHostChoice {
                    id: server.id,
                    name: server.name,
                    host: server.host,
                    port: server.port,
                })
                .collect(),
            Err(error) => {
                if let Some(form) = &mut self.profile {
                    form.error = Some(error.to_string());
                }
                return;
            }
        };
        if let Some(form) = &mut self.profile {
            form.jump_candidates = Some(choices);
            form.error = None;
        }
    }

    fn choose_jump_host(
        &mut self,
        choice: Option<JumpHostChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = &mut self.profile else {
            return;
        };
        form.selected_jump = choice
            .as_ref()
            .map(|choice| (choice.id.clone(), choice.name.clone()));
        form.jump_host = field(
            "Jump host",
            choice.as_ref().map_or("", |choice| choice.name.as_str()),
            false,
            window,
            cx,
        );
        form.jump_candidates = None;
        form.error = None;
        form.advanced = true;
    }

    fn remove_profile(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.profile else {
            return;
        };
        if !form.confirming_removal || form.saving {
            return;
        }
        let (Some(backend), Some(edit)) = (self.profile_backend.clone(), form.edit.clone()) else {
            return;
        };
        form.saving = true;
        form.error = None;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { backend.remove_profile(&edit) })
                .await;
            let _ = this.update(cx, |this, cx| this.profile_result(result, cx));
        })
        .detach();
    }

    fn save_profile(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.profile else {
            return;
        };
        if form.saving
            || form.confirming_removal
            || form.picking_import
            || form.queue.is_some()
            || form.direct.is_some()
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
        if let Some(edit) = &form.edit
            && form.confirming_removal
        {
            let saved = &edit.server;
            let label = crate::agent_services::visible(&format!(
                "{} · {}@{}:{}",
                saved.name, saved.username, saved.host, saved.port
            ));
            return div().id("remove-profile").flex().flex_col().gap_3().p_4().size_full().overflow_y_scroll()
                .child(div().text_size(px(17.)).child(tr(cx, "Remove this saved server?")))
                .child(label)
                .child(div().text_color(p.fg_dark).child(tr(cx, "This removes its saved login, tunnel configurations and command history. Recordings and trusted host keys stay on this device. If sync is configured, the deletion will sync too.")))
                .when_some(form.error.clone(),|d,e|d.child(div().text_color(p.red).child(e)))
                .when(form.saving,|d|d.child(tr(cx, "Removing…")))
                .when(!form.saving,|d|d.child(row()
                    .child(button(cx,p,"Keep server",|s,_,_|if let Some(form)=&mut s.profile { form.confirming_removal=false; form.error=None; }))
                    .child(button(cx,p,"Remove saved server",|s,_,cx|s.remove_profile(cx)).text_color(p.red))));
        }
        if let Some(stage) = &form.direct {
            return stage.view(p, cx);
        }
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
                            .child(button(cx, p, "Import SSH file…", |this, _, _| {
                                if let Some(form) = this
                                    .profile
                                    .as_mut()
                                    .filter(|f| !f.picking_import && !f.saving)
                                {
                                    form.direct = Some(direct::Stage::Choose(None));
                                }
                            }))
                            .child(button(cx, p, "Import from Tauri…", |this, window, cx| {
                                this.pick_import(import::Source::Desktop, window, cx)
                            }))
                            .child(button(
                                cx,
                                p,
                                "Import profile JSON…",
                                |this, window, cx| {
                                    this.pick_import(import::Source::Cli, window, cx)
                                },
                            ))
                            .child(div().text_size(px(12.)).text_color(p.fg_dark).child(tr(
                                cx,
                                if form.picking_import {
                                    "Reading profiles…"
                                } else {
                                    "OpenSSH, PuTTY or Tabby · importing replaces this draft"
                                },
                            ))),
                    )
                },
            )
            .when(form.edit.is_some() && !form.saving, |pane| {
                pane.child(
                    row()
                        .flex_none()
                        .child(button(cx, p, "Export saved profile…", |this, _, _| {
                            this.review_export()
                        }))
                        .child(div().flex_1())
                        .child(
                            button(cx, p, "Remove server…", |this, _, cx| {
                                this.review_removal(cx)
                            })
                            .text_color(p.red),
                        ),
                )
            })
            .when(form.export.saved, |pane| {
                pane.child(
                    div()
                        .text_color(p.fg_dark)
                        .child(tr(cx, "Private profile metadata file saved.")),
                )
            })
            .child(item(cx, "Name", &form.name, p))
            .child(item(cx, "Host", &form.host, p))
            .when(form.auth != Authentication::Teleport, |row| {
                row.child(item(cx, "Port", &form.port, p))
            })
            .child(item(cx, "Username", &form.user, p));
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
                tr(cx, if form.auth == Authentication::Key && form.change_passphrase {
                    "A blank passphrase clears the saved one. Select a key if you change the endpoint, route or login."
                } else {
                    "Leave credentials blank to keep them. Changing endpoint, route or login requires new credentials."
                })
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
                .child(item(cx, "Group", &form.group, p))
                .child(item(cx, "Tags (comma)", &form.tags, p))
                .child(item(cx, "After login", &form.post_login, p));
            if form.auth != Authentication::Teleport {
                pane = pane.child(
                    row()
                        .child(item(cx, "Jump host", &form.jump_host, p))
                        .child(button(cx, p, "Choose jump…", |this, _, cx| {
                            this.open_jump_picker(cx)
                        }))
                        .child(button(cx, p, "Direct", |this, w, cx| {
                            this.choose_jump_host(None, w, cx)
                        })),
                );
                if let Some(choices) = form.jump_candidates.clone() {
                    for choice in choices {
                        let label = format!("{} ({}:{})", choice.name, choice.host, choice.port);
                        pane = pane.child(
                            button(cx, p, "Select jump", move |this, w, cx| {
                                this.choose_jump_host(Some(choice.clone()), w, cx)
                            })
                            .child(label),
                        );
                    }
                }
                pane = pane.child(row().flex_none().child(button(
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
                )));
            }
        }
        pane.when(form.auth != Authentication::Teleport, |pane| {
            pane.child(div().text_color(p.fg_dark).text_size(px(12.)).child(tr(
                cx,
                "Credentials are encrypted and saved on this device.",
            )))
        })
        .when_some(form.error.clone(), |pane, error| {
            pane.child(div().text_color(p.red).child(error))
        })
        .when(form.saving, |pane| pane.child(tr(cx, "Saving…")))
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

    #[test]
    fn pasted_private_key_uses_the_same_bounded_validation_as_a_file() {
        assert!(
            validate_key_content(
                "-----BEGIN PRIVATE KEY-----\nfixture\n-----END PRIVATE KEY-----".into()
            )
            .is_ok()
        );
        assert!(validate_key_content("not a key".into()).is_err());
        assert!(validate_key_content("x".repeat(1024 * 1024 + 1)).is_err());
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
                assert!(form.spec(cx).is_err());
                form.proxy.update(cx, |field, cx| {
                    field.set_value("proxy.example.invalid:443", window, cx)
                });
                let teleport = form.spec(cx).unwrap();
                assert_eq!(teleport.port, 22);
                assert_eq!(form.port.read(cx).value().as_str(), "2222");
                assert!(
                    teleport.credential.is_none()
                        && teleport.passphrase.is_none()
                        && teleport.key_path.is_none()
                );
                let dir = tempfile::tempdir().unwrap();
                let backend = vibeshell_native_core::Backend::open_at(dir.path()).unwrap();
                let saved = backend.add_profile(teleport).unwrap();
                let server = backend.edit_profile(&saved.id).unwrap().server;
                assert!(server.is_teleport());
                assert_eq!(server.port, 22);
                assert_eq!(
                    server.teleport_proxy.as_deref(),
                    Some("proxy.example.invalid:443")
                );
                form.port
                    .update(cx, |field, cx| field.set_value("", window, cx));
                assert_eq!(form.spec(cx).unwrap().port, 22);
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
                tags: vec!["Old Tag".into()],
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
        cx.simulate_accessibility_activation();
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
                f.tags
                    .update(cx, |field, cx| field.set_value("New Tag, team", window, cx));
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
        for (needle, visible) in [("old tag", false), ("new TAG", true)] {
            cx.update(|window, cx| {
                workspace.read(cx).search.clone().update(cx, |field, cx| {
                    field.set_value(needle, window, cx);
                });
            });
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("open-profile-0").is_some(), visible);
        }
        assert_eq!(
            db.database()
                .credential_get("After")
                .unwrap()
                .unwrap()
                .credential,
            " saved "
        );
        click(cx, "edit-server-0");
        click(cx, "Remove server…");
        click(cx, "Keep server");
        assert_eq!(db.profiles().unwrap().len(), 1);
        click(cx, "Remove server…");
        click(cx, "Remove saved server");
        cx.run_until_parked();
        cx.read_entity(&workspace, |s, _| {
            assert!(s.dialog == Some(Dialog::Launcher) && s.profiles.is_empty())
        });
        assert!(db.database().credential_get("After").unwrap().is_none());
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
        cx.simulate_accessibility_activation();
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

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    #[ignore = "requires Metal or Vulkan and an empty VS_FILE_FRAMES directory"]
    fn capture_passphrase_editor() {
        use crate::{i18n::Language, terminal::Preferences, visual_tests};

        let out = PathBuf::from(std::env::var_os("VS_FILE_FRAMES").unwrap());
        assert!(out.is_absolute() && std::fs::read_dir(&out).unwrap().next().is_none());
        let root = tempfile::tempdir().unwrap();
        let b = Backend::open_at(root.path()).unwrap();
        let target = b
            .add_profile(AddServerSpec {
                name: "Build".into(),
                host: "127.0.0.1".into(),
                port: 2222,
                username: "fixture".into(),
                auth_type: "key_with_passphrase".into(),
                ..Default::default()
            })
            .unwrap();
        for (lang, theme, width, height, name) in [
            (Language::En, "paper-white", 1200, 800, "en"),
            (Language::Zh, "ink-black", 800, 600, "zh"),
        ] {
            let mut cx = visual_tests::context();
            cx.update(|cx| {
                cx.set_global(Theme(theme.into()));
                cx.set_global(Preferences {
                    language: lang,
                    theme: Some(theme.into()),
                    follow_system: false,
                    glass_enabled: false,
                    ..Default::default()
                });
                panels::input_colors(theme, cx);
            });
            let view = cx
                .open_window(size(px(width as f32), px(height as f32)), |w, cx| {
                    cx.new(|cx| Workspace::new(Ok(b.clone()), None, Ok(None), w, cx))
                })
                .unwrap();
            cx.simulate_window_scale_factor_change(view.into(), 1.);
            view.update(&mut cx, |s, w, cx| {
                s.edit_server(&target.id, w, cx);
                s.panels.update(cx, |p, cx| {
                    p.profile.as_mut().unwrap().change_passphrase = true;
                    cx.notify();
                });
            })
            .unwrap();
            visual_tests::capture(&mut cx, view.into(), &out, name, (width, height));
        }
    }
}
