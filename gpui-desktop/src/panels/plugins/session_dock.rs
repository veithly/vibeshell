//! The workspace owns an open/closed strip, not a command authority. The
//! runner below it is replaced whenever the selected transport changes.
use super::{Panels, PluginEntry, PluginSessionType, button, dashboards};
use crate::{
    Theme, Workspace,
    i18n::{plugin_name, tr},
    icon::{self, icon},
    launcher::tool_icon,
    layout::PageId,
    panels::Page,
    theme::Palette,
};
use gpui::{
    Context, Div, Entity, EntityId, FontWeight, Role, Window, div, prelude::*, px, relative,
};
use vibeshell_native_core::Target;

pub(crate) struct SessionDock {
    pub(super) page: PageId,
    origin: EntityId,
    // Pinning moves the runner out of the dock. Keep only its identity
    // until the next terminal view rebuilds from the live catalog.
    pub(super) return_plugin: Option<String>,
    pub(super) panel: Entity<Panels>,
}

impl SessionDock {
    pub(crate) fn suspend(&self, cx: &mut gpui::App) {
        self.panel
            .update(cx, |p, cx| p.suspend_plugins_for_handoff(cx));
    }
}

impl Workspace {
    pub(crate) fn open_plugin_marketplace(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.session_dock = None;
        self.panel(Page::Plugins, w, cx);
        cx.notify();
    }

    pub(crate) fn toggle_session_dock(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(dock) = self.session_dock.take() {
            self.last_dock_plugin = dock
                .panel
                .read(cx)
                .plugins
                .record()
                .map(|r| r.manifest.id.clone());
        } else {
            self.bind_session_dock(self.last_dock_plugin.clone(), w, cx);
        }
        self.refocus(w, cx);
        cx.notify();
    }

    fn bind_session_dock(
        &mut self,
        selected: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(page), Some(session)) = (self.active, self.current()) else {
            return;
        };
        let origin = session.entity_id();
        let s = session.read(cx);
        let local = s.target == Target::Local;
        let target = s.connected.clone().map(|id| (id, local, s.title.clone()));
        let sidebar = s.panels.clone();
        if s.panel == Some(Page::Plugins) {
            sidebar.update(cx, |p, cx| p.close(cx));
        }
        let panel = cx.new(|cx| {
            let mut p = Panels::new(cx);
            p.page = Page::Plugins;
            p.theme = cx.global::<Theme>().0.clone();
            p.set_plugins(&self.backend, target);
            let kind = if local {
                PluginSessionType::Local
            } else {
                PluginSessionType::Ssh
            };
            let s = &mut p.plugins;
            s.session_dock = true;
            s.records
                .retain(|r| r.installed && r.enabled && r.manifest.session_types.contains(&kind));
            if !s.records.is_empty() {
                let index = s
                    .records
                    .iter()
                    .position(|r| Some(&r.manifest.id) == selected.as_ref())
                    .unwrap_or(0);
                p.select_dock_plugin(index, w, cx);
            }
            p
        });
        self.session_dock = Some(SessionDock {
            page,
            origin,
            return_plugin: None,
            panel,
        });
    }

    pub(crate) fn bound_session_dock(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Panels>> {
        let dock = self.session_dock.as_ref()?;
        if self.tabs.is_empty() {
            self.session_dock = None;
            return None;
        }
        // A full workspace page hides the terminal area, including its dock.
        let current = self.current()?;
        let state = &dock.panel.read(cx).plugins;
        if dock.return_plugin.is_some()
            || dock.origin != current.entity_id()
            || state.target.as_ref().map(|t| &t.id) != current.read(cx).connected.as_ref()
        {
            let selected = dock
                .return_plugin
                .clone()
                .or_else(|| state.record().map(|r| r.manifest.id.clone()));
            self.bind_session_dock(selected, w, cx);
        }
        self.session_dock.as_ref().map(|d| d.panel.clone())
    }
}

impl Panels {
    fn select_dock_plugin(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let s = &mut self.plugins;
        if index >= s.records.len() || s.selected == Some(index) {
            return;
        }
        s.suspend();
        s.select(Some(index));
        if s.target.is_some() {
            let first = dashboards::entry(&s.records[index]).unwrap_or(0);
            self.pick_action(first, w, cx);
        }
        cx.notify();
    }

    fn dock_command(&mut self, market: bool, w: &mut Window, cx: &mut Context<Self>) {
        let panel = cx.entity();
        w.defer(cx, move |w, cx| {
            if let Some(root) = w.root::<Workspace>().flatten() {
                root.update(cx, |s, cx| {
                    if s.dialog.is_none()
                        && s.session_dock
                            .as_ref()
                            .is_some_and(|d| d.panel == panel && Some(d.page) == s.active)
                    {
                        if market {
                            s.open_plugin_marketplace(w, cx);
                        } else {
                            s.toggle_session_dock(w, cx);
                        }
                    }
                });
            }
        });
    }

    fn session_strip(&self, w: &Window, p: Palette, cx: &Context<Self>) -> Div {
        let main_window = w
            .root::<Workspace>()
            .flatten()
            .is_some_and(|root| root.read(cx).owner.is_none());
        let mut tabs = div()
            .id("session-plugins-strip")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(4.))
            .overflow_x_scroll();
        let s = &self.plugins;
        for (i, record) in s.records.iter().enumerate() {
            let m = &record.manifest;
            let id = m.id.clone();
            let name = plugin_name(cx, &m.id, &m.name).to_owned();
            let active = s.selected == Some(i);
            let ink = if active { p.fg } else { p.fg_dark };
            let can_pin = main_window
                && s.target.is_some()
                && s.prompt.is_none()
                && s.busy.is_none()
                && s.monitor.is_none()
                && !s.db_profiles.open;
            let title = crate::i18n::localized!(
                cx,
                "Open {} in a workspace tab",
                "在工作区标签页中打开 {}",
                name
            );
            tabs = tabs.child(
                div()
                    .id(("dock-tab", i))
                    .group("dock-tab")
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(32.))
                    .pl(px(10.))
                    .pr(px(4.))
                    .gap(px(4.))
                    .rounded_md()
                    .text_size(px(12.))
                    .text_color(ink)
                    .when(active, |d| d.bg(p.ink().alpha(0.10)))
                    .hover(move |d| d.bg(p.ink().alpha(0.12)))
                    .child(
                        div()
                            .id(("select", i))
                            .role(Role::Tab)
                            .aria_label(name.clone())
                            .aria_selected(active)
                            .debug_selector(move || format!("dock-plugin-{id}"))
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .h(px(24.))
                            .whitespace_nowrap()
                            .child(icon(icon::plugin(&m.id, &m.icon), 16., ink))
                            .child(name)
                            .on_click(
                                cx.listener(move |p, _, w, cx| p.select_dock_plugin(i, w, cx)),
                            ),
                    )
                    .when(can_pin, |d| {
                        d.child(
                            tool_icon(cx, "Open in tab", icon::PANEL_TOP, p, 14., p.fg_dark)
                                .debug_selector(move || format!("dock-pin-{i}"))
                                .aria_label(title)
                                .size(px(24.))
                                .opacity(0.)
                                .group_hover("dock-tab", |d| d.opacity(1.))
                                .focus_visible(|d| d.opacity(1.))
                                .on_click(cx.listener(move |p, _, w, cx| {
                                    p.select_dock_plugin(i, w, cx);
                                    p.open_plugin_tab(w, cx);
                                })),
                        )
                    }),
            );
        }
        div()
            .flex()
            .items_center()
            .flex_none()
            .px(px(8.))
            .h(px(40.))
            .bg(crate::material::current(cx).chrome(p))
            .border_b_1()
            .border_color(p.fg.alpha(0.13))
            .child(tabs)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_none()
                    .gap(px(4.))
                    .ml(px(8.))
                    .pl(px(8.))
                    .border_l_1()
                    .border_color(p.fg.alpha(0.13))
                    .child(
                        tool_icon(cx, "Plugin Marketplace", icon::STORE, p, 16., p.fg_dark)
                            .debug_selector(|| "dock-marketplace".into())
                            .size(px(28.))
                            .hover(move |d| d.bg(p.ink().alpha(0.08)))
                            .on_click(cx.listener(|p, _, w, cx| p.dock_command(true, w, cx))),
                    )
                    .child(
                        tool_icon(cx, "Close", icon::CLOSE, p, 16., p.fg_dark)
                            .debug_selector(|| "dock-close".into())
                            .size(px(28.))
                            .hover(move |d| d.bg(p.ink().alpha(0.08)))
                            .on_click(cx.listener(|p, _, w, cx| p.dock_command(false, w, cx))),
                    ),
            )
    }

    fn dock_dashboard(&self, p: Palette, cx: &Context<Self>) -> Option<Div> {
        let s = &self.plugins;
        let r = s.record()?;
        let first = dashboards::entry(r)?;
        let PluginEntry::Commands { actions } = &r.manifest.entry else {
            return None;
        };
        let m = &r.manifest;
        let mut tabs = div()
            .id("dock-dashboard-tabs")
            .min_w_0()
            .flex()
            .items_center()
            .overflow_x_scroll()
            .gap(px(2.))
            .p(px(2.))
            .rounded_lg()
            .bg(p.ink().alpha(0.06))
            .border_1()
            .border_color(p.fg.alpha(0.13));
        for &(id, label) in dashboards::tabs(r) {
            let Some(index) = actions.iter().position(|a| a.id == id) else {
                continue;
            };
            let label = tr(
                cx,
                match (m.id.as_str(), id) {
                    ("disk-usage", "filesystems") => "Filesystems",
                    ("disk-usage", "current-directory") => "Directory usage",
                    _ => label,
                },
            );
            let selected = s.action == Some(index);
            tabs = tabs.child(
                div()
                    .id(("dashboard", index))
                    .role(Role::Tab)
                    .aria_selected(selected)
                    .aria_label(label)
                    .focusable()
                    .tab_stop(true)
                    .debug_selector(move || format!("dock-dashboard-{index}"))
                    .h(px(25.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(9.))
                    .rounded(px(5.))
                    .text_color(p.fg_dark)
                    .text_size(px(12.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .when(selected, |d| {
                        d.bg(p.ink().alpha(0.18))
                            .border_color(p.ink().alpha(0.34))
                            .text_color(p.fg)
                    })
                    .hover(move |d| d.text_color(p.fg))
                    .cursor_pointer()
                    .child(label)
                    .on_click(cx.listener(move |p, _, w, cx| {
                        if p.plugins.action != Some(index) {
                            p.pick_action(index, w, cx);
                            cx.notify();
                        }
                    })),
            );
        }
        let title = plugin_name(cx, &m.id, &m.name).to_owned();
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(48.))
                .px(px(12.))
                .gap(px(12.))
                .border_b_1()
                .border_color(p.fg.alpha(0.13))
                .bg(crate::material::current(cx).chrome(p))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .font_weight(if p.is_light() {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_size(px(14.))
                        .child(icon(icon::plugin(&m.id, &m.icon), 16., p.fg))
                        .child(title),
                )
                .when(!s.advanced, |d| d.child(tabs))
                .child(div().flex_1())
                .when(!s.advanced, |d| {
                    d.child(
                        tool_icon(cx, "Refresh", icon::RECONNECT, p, 14., p.fg_dark)
                            .aria_label(tr(cx, "Review action"))
                            .debug_selector(|| "dock-review".into())
                            .size(px(28.))
                            .hover(move |d| d.bg(p.ink().alpha(0.08)))
                            .on_click(cx.listener(|p, _, _, cx| {
                                p.plugins.review_action(cx);
                                cx.notify();
                            })),
                    )
                })
                .child(
                    div()
                        .id("dock-mode")
                        .debug_selector(|| "dock-mode".into())
                        .role(Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .flex_none()
                        .text_color(p.fg_dark)
                        .hover(move |d| d.text_color(p.fg))
                        .text_size(px(11.))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .px(px(5.))
                        .child(if s.advanced {
                            tr(cx, "Back to dashboard")
                        } else {
                            tr(cx, "Advanced (raw actions)")
                        })
                        .when(!s.advanced, |d| {
                            d.child(icon(icon::CHEVRON_DOWN, 10., p.fg_dark))
                        })
                        .on_click(cx.listener(move |p, _, w, cx| {
                            if p.plugins.advanced {
                                p.plugins.advanced = false;
                                p.pick_action(first, w, cx);
                            } else {
                                let selected = p.plugins.selected;
                                p.plugins.select(selected);
                                p.plugins.advanced = true;
                            }
                            cx.notify();
                        })),
                ),
        )
    }

    pub(in crate::panels) fn session_dock_view(
        &mut self,
        w: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut dock = div()
            .debug_selector(|| "session-plugin-dock".into())
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .min_w_0()
            .overflow_hidden()
            .max_h(relative(0.7))
            .font_weight(if p.is_light() {
                FontWeight::NORMAL
            } else {
                FontWeight::LIGHT
            })
            .text_size(px(13.))
            .text_color(p.fg)
            .border_t_1()
            .border_color(p.fg.alpha(0.13))
            .bg(crate::material::current(cx).panel(p))
            .child(self.session_strip(w, p, cx));
        let s = &self.plugins;
        let center = || {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.))
                .text_color(p.fg_dark)
        };
        if s.records.is_empty() {
            let text = match &s.notice {
                Some(Err(e)) => e.clone(),
                _ => tr(cx, "No enabled plugins support this session.").to_owned(),
            };
            return dock.h(px(201.)).child(
                center()
                    .debug_selector(|| "dock-empty".into())
                    .text_size(px(14.))
                    .child(text)
                    .child(button(cx, p, "Open marketplace", |p, w, cx| {
                        p.dock_command(true, w, cx)
                    })),
            );
        }
        if s.target.is_none() {
            return dock.h(px(139.)).child(
                center()
                    .debug_selector(|| "dock-disconnected".into())
                    .child(tr(cx, "Session disconnected.")),
            );
        }
        if s.busy.is_none()
            && s.prompt.is_none()
            && s.monitor.is_none()
            && !s.db_profiles.open
            && let Some(header) = self.dock_dashboard(p, cx)
        {
            dock = dock.child(header);
            if !s.advanced && s.result.is_none() && s.notice.is_none() && s.fields.is_empty() {
                // The web dashboard fetches on mount. GPUI must review even
                // read-only command templates before any session I/O.
                return dock.h(px(139.)).child(center().child(button(
                    cx,
                    p,
                    "Review action",
                    |p, _, cx| {
                        p.plugins.review_action(cx);
                    },
                )));
            }
        }
        dock.h(px(341.))
            .child(div().flex_1().min_h_0().child(self.plugin_view(w, p, cx)))
    }
}
