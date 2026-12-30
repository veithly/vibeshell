//! Native marketplace + per-session action panel. All grants are explicit;
//! browsing, installing and choosing an action never run a command.
mod dashboards;
mod db_profiles;
mod dock;
mod manifests;
mod performance;
mod runner;
mod session_dock;
pub(crate) use session_dock::SessionDock;
mod workspace;
pub(crate) use workspace::{PluginKey, PluginPage};
#[cfg(all(test, feature = "ui-tests"))]
mod tests;

use super::{Panels, button, field, input, row};
use crate::i18n::tr;
use crate::theme::Palette;
use gpui::{Context, Div, Entity, FontWeight, Role, Stateful, Window, div, prelude::*, px};
use gpui_base::input::{InputEvent, InputState};
use std::collections::BTreeSet;
use vibeshell_native_core::{
    Backend, PluginChange, PluginReview,
    plugins::{
        PluginEntry, PluginExecutionResult, PluginManifest, PluginPermission, PluginRecord,
        PluginSessionType, PluginSource,
    },
};

struct Target {
    id: String,
    local: bool,
    title: String,
}

#[derive(Default)]
pub(super) struct Plugins {
    pub(super) standalone: bool,
    pub(super) session_dock: bool,
    advanced: bool,
    host: Option<Backend>,
    target: Option<Target>,
    /// Restored SSH tabs must retain the exact route through action review
    /// and each approved monitor tick, even across catalog/window changes.
    restored_profile: Option<vibeshell_native_core::Profile>,
    records: Vec<PluginRecord>,
    search: Option<Entity<InputState>>,
    category: Option<String>,
    installed: bool,
    selected: Option<usize>,
    preferences: Option<Entity<InputState>>,
    prompt: Option<Prompt>,
    action: Option<usize>,
    fields: Vec<Entity<InputState>>,
    result: Option<PluginExecutionResult>,
    snapshot: Option<performance::Snapshot>,
    dashboard: dashboards::Dashboard,
    db_profiles: db_profiles::Profiles,
    dock: dock::Dock,
    monitor: Option<gpui::Task<()>>,
    visibility: Option<gpui::FocusHandle>,
    busy: Option<&'static str>,
    notice: Option<Result<String, String>>,
    generation: u64,
}

enum Prompt {
    Grant,
    Uninstall,
    Import(PluginManifest),
    Review(PluginReview),
}

// Invalidate the other windows immediately, even during a long poll interval.
// The database checks still apply to changes from other processes and sync.
struct RevokedInstance([u8; 16]);
impl gpui::Global for RevokedInstance {}

pub(super) fn watch_revocations(cx: &mut Context<Panels>) {
    db_profiles::watch_profiles(cx);
    cx.observe_global::<RevokedInstance>(|panel, cx| {
        let s = &mut panel.plugins;
        if s.monitor.is_none() && !matches!(s.prompt, Some(Prompt::Review(_))) {
            return;
        }
        let revoked = cx.global::<RevokedInstance>().0;
        if s.record()
            .and_then(|r| r.lifetime)
            .is_some_and(|l| l.instance == revoked)
        {
            s.cancel_review();
            s.snapshot = None;
            s.result = None;
            s.notice = Some(Err(crate::i18n::localized!(
                cx,
                "Permissions revoked. Reopen the enabled plugin and review the action again.",
                "权限已撤销。请在插件启用后重新打开，并再次审阅操作。"
            )));
            cx.notify();
        }
    })
    .detach();
}

impl Plugins {
    fn select(&mut self, index: Option<usize>) {
        self.selected = index;
        self.advanced = false;
        self.preferences = None;
        self.action = None;
        self.fields.clear();
        self.cancel_review();
        self.result = None;
        self.snapshot = None;
        self.dashboard = Default::default();
        self.db_profiles = Default::default();
        self.dock = Default::default();
        self.notice = None;
    }

    pub(super) fn cancel_review(&mut self) {
        if self.monitor.take().is_some() {
            // A channel already dispatched can finish, but must not replace
            // the last completed frame or become another run's baseline.
            self.generation = self.generation.wrapping_add(1);
            self.busy = None;
        }
        self.prompt = None;
    }

    fn record(&self) -> Option<&PluginRecord> {
        self.records.get(self.selected?)
    }

    fn host(&self) -> Result<&Backend, String> {
        self.host
            .as_ref()
            .ok_or_else(|| "Plugin store unavailable.".into())
    }

    fn refresh(&mut self, focus: Option<&str>) {
        self.select(None);
        self.records.clear();
        match self.host().and_then(Backend::plugins) {
            Ok(records) => {
                self.selected = records
                    .iter()
                    .position(|r| Some(r.manifest.id.as_str()) == focus);
                self.records = records;
            }
            Err(e) => self.notice = Some(Err(e)),
        }
    }

    fn apply(&mut self, change: PluginChange, cx: &mut Context<Panels>) {
        self.cancel_review();
        let Some(record) = self.record() else { return };
        let focus = record.manifest.id.clone();
        let revoked = matches!(
            change,
            PluginChange::Enable(false) | PluginChange::Uninstall
        );
        match self.host().and_then(|b| b.change_plugin(record, change)) {
            Err(e) => self.notice = Some(Err(e)),
            Ok(()) => {
                if revoked && let Some(lifetime) = record.lifetime {
                    cx.set_global(RevokedInstance(lifetime.instance));
                }
                self.refresh(Some(&focus));
                if self.notice.is_none() {
                    self.notice = Some(Ok(tr(cx, "Saved to this workspace.").into()));
                }
            }
        }
    }

    fn save_preferences(&mut self, cx: &mut Context<Panels>) {
        let Some(editor) = &self.preferences else {
            return;
        };
        match serde_json::from_str(editor.read(cx).value().as_ref()) {
            Ok(value) => self.apply(PluginChange::Preferences(value), cx),
            Err(_) => self.notice = Some(Err("Enter valid JSON, e.g. {}.".into())),
        }
    }
}

fn grants(cx: &gpui::App, manifest: &PluginManifest) -> String {
    manifest
        .permissions
        .iter()
        .map(|p| match p {
            PluginPermission::LocalSystemRead => tr(cx, "Read system metrics"),
            PluginPermission::LocalExec => tr(cx, "Run local commands"),
            PluginPermission::RemoteExec => tr(cx, "Run SSH commands"),
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn tag(cx: &gpui::App, manifest: &PluginManifest) -> String {
    let types = manifest
        .session_types
        .iter()
        .map(|kind| match kind {
            PluginSessionType::Local => tr(cx, "Local"),
            PluginSessionType::Ssh => "SSH",
        })
        .collect::<Vec<_>>()
        .join(" / ");
    format!(
        "{}  ·  {}  ·  v{}",
        manifest.category, types, manifest.version
    )
}

fn stack() -> Div {
    div().flex().flex_col().flex_none().min_w_0().gap(px(8.))
}

fn chip(
    id: (&'static str, usize),
    label: String,
    selected: bool,
    p: Palette,
    cx: &Context<Panels>,
    click: impl Fn(&mut Panels, &mut Window, &mut Context<Panels>) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(|| format!("plugin-{}-{}", id.0, id.1))
        .role(Role::Button)
        .aria_label(label.clone())
        .px(px(8.))
        .py(px(5.))
        .rounded_md()
        .text_size(px(12.))
        .bg(if selected { p.accent } else { p.bg_dark })
        .text_color(if selected { p.on_accent } else { p.fg })
        .hover(move |d| d.bg(p.bg_hl).text_color(p.fg))
        .cursor_pointer()
        .child(label)
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            click(this, window, cx);
            cx.notify();
        }))
}

impl Panels {
    pub fn set_plugins(
        &mut self,
        backend: &Result<Backend, String>,
        session: Option<(String, bool, String)>,
    ) {
        let same_session = match (&self.plugins.target, &session) {
            (Some(a), Some((id, local, _))) => a.id == *id && a.local == *local,
            (None, None) => true,
            _ => false,
        };
        if same_session && self.plugins.busy.is_some() {
            return;
        }
        self.plugins = Plugins {
            host: backend.as_ref().ok().cloned(),
            target: session.map(|(id, local, title)| Target { id, local, title }),
            generation: self.plugins.generation.wrapping_add(1),
            ..Default::default()
        };
        self.plugins.refresh(None);
        if let Err(message) = backend {
            self.plugins.notice = Some(Err(format!("Plugin store unavailable: {message}")));
        }
    }

    /// Open the real catalog entry. Never install, enable, grant, review or
    /// execute as a side effect of clicking a toolbar shortcut.
    pub(crate) fn plugin_shortcut(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A disconnected session can still inspect the selected catalog
        // entry. can_run below requires an actual compatible transport.
        if self.plugins.busy.is_some() {
            return;
        }
        let Some(index) = self
            .plugins
            .records
            .iter()
            .position(|r| r.manifest.id == id)
        else {
            return;
        };
        self.plugins.select(Some(index));
        if let Some(record) = self.plugins.record().filter(|r| self.can_run(r)) {
            if performance::is_status_reader(record) {
                self.pick_action(0, window, cx);
                self.plugins.dock.attached = true;
            } else {
                self.open_plugin_tab(window, cx);
            }
        }
        cx.notify();
    }

    pub fn plugin_disconnected(&mut self, cx: &mut Context<Self>) {
        if self.plugins.target.take().is_some() {
            self.plugins.suspend();
            self.plugins.result = None;
            self.plugins.dashboard = Default::default();
            self.plugins.notice = Some(Err(tr(cx, "Session disconnected.").into()));
            cx.notify();
        }
    }

    fn catalog(&mut self, window: &mut Window, p: Palette, cx: &mut Context<Self>) -> Div {
        let s = &mut self.plugins;
        let search = s.search.get_or_insert_with(|| {
            let search = field("Search plugins", "", false, window, cx);
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            search
        });
        let query = search.read(cx).value().trim().to_lowercase();
        let mut pane = stack()
            .child(
                row()
                    .debug_selector(|| "plugin-search".into())
                    .child(tr(cx, "Search"))
                    .child(input(search, p)),
            )
            .child(
                row()
                    .child(
                        button(cx, p, "All", |this, _, _| this.plugins.installed = false)
                            .when(!s.installed, |d| d.bg(p.accent).text_color(p.on_accent)),
                    )
                    .child(
                        button(cx, p, "Installed", |this, _, _| {
                            this.plugins.installed = true
                        })
                        .when(s.installed, |d| d.bg(p.accent).text_color(p.on_accent)),
                    )
                    .child(button(cx, p, "Import JSON", |this, _, cx| {
                        this.import_manifest(cx)
                    }))
                    .child(button(cx, p, "Refresh", |this, _, _| {
                        this.plugins.refresh(None)
                    })),
            );
        let mut categories = row().child(chip(
            ("category", 0),
            tr(cx, "All categories").into(),
            s.category.is_none(),
            p,
            cx,
            |this, _, _| this.plugins.category = None,
        ));
        for (i, category) in s
            .records
            .iter()
            .map(|r| &r.manifest.category)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .enumerate()
        {
            let label = category.clone();
            categories = categories.child(chip(
                ("category", i + 1),
                category.clone(),
                s.category.as_ref() == Some(category),
                p,
                cx,
                move |this, _, _| this.plugins.category = Some(label.clone()),
            ));
        }
        pane = pane.child(categories);
        let mut count = 0;
        for (index, record) in s.records.iter().enumerate() {
            let m = &record.manifest;
            let title = crate::i18n::plugin_name(cx, &m.id, &m.name);
            if (s.installed && !record.installed)
                || s.category.as_ref().is_some_and(|c| c != &m.category)
                || ![
                    title,
                    &m.name,
                    &m.description,
                    &m.category,
                    &m.id,
                    &m.author,
                ]
                .iter()
                .any(|v| v.to_lowercase().contains(&query))
            {
                continue;
            }
            count += 1;
            let (status, color) = if record.enabled {
                ("Enabled", p.green)
            } else if record.installed {
                ("Disabled", p.orange)
            } else {
                ("View", p.accent)
            };
            pane = pane.child(
                stack()
                    .id(("plugin", index))
                    .debug_selector(|| format!("plugin-card-{}", m.id))
                    .role(Role::Button)
                    .aria_label(title.to_owned())
                    .p(px(12.))
                    .rounded_lg()
                    .border_1()
                    .border_color(p.bg_hl)
                    .hover(move |d| d.bg(p.bg_dark))
                    .cursor_pointer()
                    .child(
                        row()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title.to_owned()),
                            )
                            .child(div().text_color(color).child(tr(cx, status))),
                    )
                    .child(
                        div()
                            .text_color(p.fg_dark)
                            .text_size(px(12.))
                            .child(format!("{}  ·  {}", record.source.as_str(), tag(cx, m))),
                    )
                    .child(m.description.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.plugins.select(Some(index));
                        cx.notify();
                    })),
            );
        }
        if count == 0 {
            pane = pane.child(tr(cx, "No matching plugins."));
        }
        pane
    }

    fn plugin_details(&mut self, r: &PluginRecord, p: Palette, cx: &mut Context<Self>) -> Div {
        let m = &r.manifest;
        let mut pane = stack()
            .child(
                row()
                    .child(button(cx, p, "‹ Catalog", |this, _, _| {
                        this.plugins.select(None)
                    }))
                    .child(button(cx, p, "Export JSON", |this, _, cx| {
                        this.export_manifest(cx)
                    })),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(16.))
                    .child(crate::i18n::plugin_name(cx, &m.id, &m.name).to_owned()),
            )
            .child(div().text_color(p.fg_dark).child(format!(
                "{}  ·  {}  ·  {}",
                r.source.as_str(),
                m.author,
                m.id
            )))
            .child(tag(cx, m))
            .child(m.description.clone())
            .child(div().text_color(p.orange).child(grants(cx, m)));
        if r.source == PluginSource::External {
            pane = pane.child(tr(
                cx,
                "External manifest. Only enable commands from authors you trust.",
            ));
        }
        if matches!(self.plugins.prompt, Some(Prompt::Grant | Prompt::Uninstall)) {
            let remove = matches!(self.plugins.prompt, Some(Prompt::Uninstall));
            return pane
                .child(tr(cx, if remove {
                    "Remove this installation and its preferences?"
                } else {
                    "Grant the listed permissions and enable this plugin? Nothing runs on install."
                }))
                .child(
                    row()
                        .child(button(cx, p, "Cancel", |this, _, _| {
                            this.plugins.cancel_review()
                        }))
                        .child(
                            button(
                                cx,
                                p,
                                if remove {
                                    "Confirm removal"
                                } else {
                                    "Grant and enable"
                                },
                                move |this, _, cx| {
                                    let change = if remove {
                                        PluginChange::Uninstall
                                    } else if this.plugins.record().is_some_and(|r| r.installed) {
                                        PluginChange::Enable(true)
                                    } else {
                                        PluginChange::Install
                                    };
                                    this.plugins.apply(change, cx);
                                },
                            )
                            .text_color(if remove {
                                p.red
                            } else {
                                p.accent
                            }),
                        ),
                );
        }
        let mut controls = row();
        if r.enabled {
            controls = controls.child(button(cx, p, "Disable", |this, _, cx| {
                this.plugins.apply(PluginChange::Enable(false), cx)
            }));
        } else {
            controls = controls.child(
                button(
                    cx,
                    p,
                    if r.installed { "Enable" } else { "Install" },
                    |this, _, _| this.plugins.prompt = Some(Prompt::Grant),
                )
                .bg(p.accent)
                .text_color(p.on_accent),
            );
        }
        if r.installed {
            controls = controls
                .child(button(cx, p, "Preferences", |this, w, cx| {
                    let s = &mut this.plugins;
                    if let Some(record) = s.record() {
                        s.preferences = Some(field(
                            "Plugin settings JSON",
                            &record.settings.to_string(),
                            false,
                            w,
                            cx,
                        ));
                    }
                }))
                .child(
                    button(cx, p, "Uninstall", |this, _, _| {
                        this.plugins.prompt = Some(Prompt::Uninstall)
                    })
                    .text_color(p.red),
                );
        }
        pane = pane.child(controls);
        if let Some(editor) = &self.plugins.preferences {
            if let Some(controls) = self.plugins.status_controls(r, p, cx) {
                pane = pane.child(controls);
            }
            return pane
                .child(tr(
                    cx,
                    "Preferences · JSON object, 16 KiB max. Do not enter secrets.",
                ))
                .child(
                    row()
                        .debug_selector(|| "plugin-preferences".into())
                        .child(input(editor, p)),
                )
                .child(
                    row()
                        .child(button(cx, p, "Cancel", |this, _, _| {
                            this.plugins.preferences = None
                        }))
                        .child(button(cx, p, "Restore defaults", |this, w, cx| {
                            let s = &mut this.plugins;
                            if let Some(r) = s.record() {
                                s.preferences = Some(field(
                                    "Plugin settings JSON",
                                    &r.manifest.default_settings.to_string(),
                                    false,
                                    w,
                                    cx,
                                ));
                            }
                        }))
                        .child(
                            button(cx, p, "Save preferences", |this, _, cx| {
                                this.plugins.save_preferences(cx)
                            })
                            .text_color(p.accent),
                        ),
                );
        }
        // Editing device-local connection metadata needs no permission to
        // execute commands. The runner below still requires an enabled plugin.
        if r.source == PluginSource::Builtin && r.manifest.id == "database-inspector" {
            pane = pane.child(
                row().child(button(cx, p, "Database profiles", |this, _, _| {
                    this.open_database_profiles()
                })),
            );
        }
        pane.child(self.plugin_actions(r, p, cx))
    }

    fn can_run(&self, r: &PluginRecord) -> bool {
        r.enabled
            && self.plugins.target.as_ref().is_some_and(|t| {
                r.manifest.session_types.contains(&if t.local {
                    PluginSessionType::Local
                } else {
                    PluginSessionType::Ssh
                })
            })
    }

    fn plugin_actions(&self, r: &PluginRecord, p: Palette, cx: &Context<Self>) -> Div {
        let can_run = self.can_run(r);
        let mut pane = stack().child(
            div()
                .pt(px(6.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(tr(cx, "Actions")),
        );
        if r.enabled && self.plugins.target.is_none() {
            pane = pane.child(div().debug_selector(|| "plugin-reopen".into()).child(tr(
                cx,
                "No terminal linked. Reopen Plugins from a connected terminal to run actions.",
            )));
        } else if r.enabled && !can_run {
            pane = pane.child(tr(
                cx,
                "Open Plugins from a compatible connected session to run actions.",
            ));
        }
        if (self.plugins.session_dock || self.plugins.standalone)
            && r.source == PluginSource::Builtin
            && r.manifest.id == "database-inspector"
        {
            pane = pane.child(
                row().child(button(cx, p, "Database profiles", |this, _, _| {
                    this.open_database_profiles()
                })),
            );
        }
        if can_run
            && !self.plugins.session_dock
            && let Some(first) = dashboards::entry(r)
        {
            pane = pane.child(
                row().child(
                    button(cx, p, "Open dashboard", move |this, window, cx| {
                        this.pick_action(first, window, cx)
                    })
                    .bg(p.accent)
                    .text_color(p.on_accent),
                ),
            );
        }
        let actions = match &r.manifest.entry {
            PluginEntry::Native { .. } => vec![tr(cx, "Read server performance").to_string()],
            PluginEntry::Commands { actions } => actions.iter().map(|a| a.name.clone()).collect(),
        };
        for (i, name) in actions.into_iter().enumerate() {
            pane = if can_run {
                pane.child(chip(
                    ("action", i),
                    name,
                    false,
                    p,
                    cx,
                    move |this, w, cx| this.pick_action(i, w, cx),
                ))
            } else {
                pane.child(div().text_color(p.fg_dark).child(name))
            };
        }
        pane
    }

    pub(super) fn plugin_view(
        &mut self,
        window: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        self.plugins.db_profiles.watch_window(window, cx);
        let focus = self
            .plugins
            .visibility
            .get_or_insert_with(|| cx.focus_handle());
        if self.plugins.db_profiles.showing_console() {
            let focus = focus.clone();
            return self.database_console_view(p, cx).track_focus(&focus);
        }
        let mut pane = div()
            .track_focus(focus)
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.));
        if !self.plugins.db_profiles.open
            && !self.plugins.session_dock
            && let Some(target) = &self.plugins.target
        {
            let mut header = row().flex_none().child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(p.accent)
                    .child(format!(
                        "{}  ·  {}",
                        if target.local { tr(cx, "Local") } else { "SSH" },
                        target.title
                    )),
            );
            if self.tab_key().is_some()
                && window
                    .root::<crate::Workspace>()
                    .flatten()
                    .is_some_and(|root| root.read(cx).owner.is_none())
            {
                header = header.child(button(cx, p, "Open in tab", Self::open_plugin_tab));
            }
            pane = pane.child(header);
        }
        if self.plugins.monitor.is_some() {
            pane = pane.child(
                row()
                    .flex_none()
                    .child(tr(cx, "Monitoring metrics"))
                    .child(button(cx, p, "Stop monitoring", |this, _, _| {
                        this.plugins.cancel_review();
                    })),
            );
        }
        if !self.plugins.db_profiles.open
            && let Some(notice) = &self.plugins.notice
        {
            let (text, color) = match notice {
                Err(e) => (e, p.red),
                Ok(t) => (t, p.green),
            };
            pane = pane.child(
                div()
                    .flex_none()
                    .id("plugin-notice")
                    .debug_selector(|| "plugin-notice".into())
                    .max_h(px(84.))
                    .overflow_y_scroll()
                    .text_color(color)
                    .child(text.clone()),
            );
        }
        let (id, body) = if let Some(busy) = self.plugins.busy {
            let mut pending = stack().child(tr(cx, busy));
            if let Some(snapshot) = &self.plugins.snapshot {
                pending = pending.child(snapshot.render(cx, p, false));
            }
            ("plugin-busy", pending)
        } else if let Some(Prompt::Import(manifest)) = &self.plugins.prompt {
            ("plugin-import", self.import_review(manifest, p, cx))
        } else if self.plugins.db_profiles.open {
            ("database-profiles", self.database_profiles_view(p, cx))
        } else if let Some(r) = self.plugins.record().cloned() {
            if let Some(index) = self.plugins.action {
                ("plugin-runner", self.action_view(&r, index, p, cx))
            } else if self.plugins.standalone || self.plugins.session_dock {
                (
                    "plugin-actions",
                    stack()
                        .child(
                            div().font_weight(FontWeight::SEMIBOLD).child(
                                crate::i18n::plugin_name(cx, &r.manifest.id, &r.manifest.name)
                                    .to_owned(),
                            ),
                        )
                        .child(self.plugin_actions(&r, p, cx)),
                )
            } else {
                ("plugin-details", self.plugin_details(&r, p, cx))
            }
        } else {
            ("plugin-catalog", self.catalog(window, p, cx))
        };
        pane.child(
            div()
                .id(id)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(body),
        )
    }
}
