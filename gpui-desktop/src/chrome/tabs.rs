//! One title row for all page types. The visual order follows SessionTabs;
//! the persisted workspace keeps its full, lossless handoff order.
use super::Tool;
use crate::{
    Workspace,
    i18n::tr,
    icon::{self, icon},
    launcher::tool,
    layout::PageId,
    panels::Page,
    theme::Palette,
    workspace::single,
};
use gpui::{
    App, Context, CursorStyle, Div, FontWeight, MouseButton, Role, Stateful, Window, div,
    prelude::*, px,
};
use vibeshell_native_core::Target;

#[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
pub(crate) enum Kind {
    Session,
    File,
    Plugin,
}

struct Label {
    title: String,
    glyph: &'static str,
    color: gpui::Rgba,
    recording: bool,
    dirty: bool,
    reconnect: bool,
    disconnected: bool,
}

impl Workspace {
    pub(crate) fn tab_kind(&self, id: PageId) -> Kind {
        if self.plugin_pages.contains_key(&id) {
            Kind::Plugin
        } else if self.tabs.iter().any(|t| t.id == id) {
            Kind::Session
        } else {
            Kind::File
        }
    }

    /// Group newly opened pages like the release, but never re-sort the
    /// user's explicit cross-kind reorders, restores or window handoffs.
    pub(crate) fn insert_new_page(&mut self, id: PageId) {
        let kind = self.tab_kind(id);
        let index = self
            .page_order
            .iter()
            .rposition(|&page| self.tab_kind(page) <= kind)
            .map_or(0, |i| i + 1);
        self.page_order.insert(index, id);
    }

    pub(super) fn chrome_title(&self, id: PageId, cx: &App) -> String {
        self.tab_label(
            id,
            crate::theme::palette(&cx.global::<crate::Theme>().0),
            cx,
        )
        .title
    }

    fn tab_label(&self, id: PageId, p: Palette, cx: &App) -> Label {
        let mut label = Label {
            title: String::new(),
            glyph: icon::DOCUMENT,
            color: p.fg,
            recording: false,
            dirty: false,
            reconnect: false,
            disconnected: false,
        };
        if let Some(tab) = self.tabs.iter().find(|t| t.id == id) {
            let s = tab.session.read(cx);
            let local = s.target == Target::Local;
            let agent = s.agent_workspace().is_some();
            label.title = if local && !agent && s.title == "Local Shell" {
                tr(cx, "Local Shell").into()
            } else {
                s.title.clone()
            };
            label.glyph = if s.failed() {
                label.color = p.red;
                icon::ALERT_CIRCLE
            } else if s.ended {
                label.disconnected = !agent;
                label.color = p.fg_dark;
                icon::CODE
            } else if s.connected.is_none() {
                label.color = p.yellow;
                icon::LOADING
            } else if agent {
                icon::CODE
            } else if local {
                icon::MONITOR
            } else {
                icon::WIFI
            };
            label.recording = s.panels.read(cx).is_recording();
            label.reconnect = s.ended
                && !agent
                && s.container.is_none()
                && (local || s.reviewed_profile().is_some());
        } else if let Some(page) = self.plugin_pages.get(&id) {
            label.title = page.title(cx);
            label.glyph = page.glyph;
        } else {
            (label.title, label.dirty) = self.document_label(id);
        }
        label
    }

    pub(crate) fn strip_tab(&self, id: PageId, p: Palette, cx: &Context<Self>) -> Stateful<Div> {
        let kind = self.tab_kind(id);
        let name = match kind {
            Kind::Session => "session",
            Kind::Plugin => "plugin",
            Kind::File => "document",
        };
        let active = self.active == Some(id);
        let context = self
            .chrome_menu
            .as_ref()
            .is_some_and(|menu| menu.for_tab(id));
        let detached = self.owner.is_some();
        let label = self.tab_label(id, p, cx);
        let active_ssh = active
            && self.current().is_some_and(|s| {
                let s = s.read(cx);
                s.connected.is_some()
                    && s.container.is_none()
                    && matches!(s.target, Target::Saved(_))
            });
        let color = if active { p.fg } else { p.fg_dark };
        let tab = div()
            .id(("page-tab", id))
            .debug_selector(move || format!("{name}-tab-{id}"))
            .role(Role::Tab)
            .aria_selected(active)
            .aria_label(label.title.clone())
            .focusable()
            .tab_stop(true)
            .group("page-tab")
            .flex()
            .items_center()
            .min_w_0()
            .cursor(CursorStyle::OpenHand)
            .on_key_down(cx.listener(move |s, e: &gpui::KeyDownEvent, w, cx| {
                if matches!(e.keystroke.key.as_str(), "enter" | "space")
                    && !e.keystroke.modifiers.modified()
                {
                    cx.stop_propagation();
                    s.activate(id, w, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &gpui::MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    s.open_chrome_menu(Some((id, e.position)), w, cx);
                }),
            );
        let recording = || {
            div()
                .debug_selector(|| "recording-indicator".into())
                .size(px(10.))
                .flex_none()
                .rounded_full()
                .bg(p.red)
        };
        if detached && self.page_order.len() == 1 {
            let title = if label.dirty {
                format!("● {}", label.title)
            } else {
                label.title
            };
            return tab
                .h_full()
                .w(px(220.))
                .text_size(px(12.))
                .gap(px(8.))
                .when(label.recording, |d| d.child(recording()))
                .when(kind == Kind::Plugin, |d| {
                    d.child(icon(label.glyph, 16., color))
                })
                .child(
                    div()
                        .truncate()
                        .when(active_ssh, |d| {
                            d.debug_selector(|| "active-ssh-connected".into())
                        })
                        .child(title),
                );
        }
        let action = |name, path| {
            crate::launcher::tool_icon(
                cx,
                name,
                path,
                p,
                14.,
                if path == icon::OUT { p.fg_dark } else { color },
            )
            .size(px(24.))
            .hover(move |s| s.bg(p.fg.alpha(0.06)))
            .opacity(if context { 1. } else { 0. })
            .group_hover("page-tab", |s| s.opacity(1.))
            .focus_visible(move |s| s.opacity(1.).border_1().border_color(p.ink()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        let detach = || {
            action("Open in a separate window", icon::OUT).on_click(cx.listener(
                move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.detach(id, w, cx)
                },
            ))
        };
        let close = match kind {
            Kind::Session => "Close session",
            Kind::File => "Close file",
            Kind::Plugin => "Close plugin",
        };
        // Match the intrinsic width of the 14px system face and reserve
        // the trailing action slots even while their icons are invisible.
        let wide = label
            .title
            .chars()
            .any(|c| unicode_width::UnicodeWidthChar::width(c) == Some(2));
        let mut tab = tab
            .flex_none()
            .min_w(px(120.))
            .max_w(px(if kind == Kind::Session { 220. } else { 240. }))
            .h(px(36.))
            .px(px(10.))
            .gap(px(8.))
            .rounded(px(9.))
            .border_1()
            .border_color(gpui::transparent_black())
            .text_color(color)
            .when(active, |d| {
                d.bg(if p.is_light() {
                    p.bg.alpha(0.56)
                } else {
                    p.fg.alpha(0.08)
                })
                .border_color(p.fg.alpha(0.13))
                .child(
                    div()
                        .absolute()
                        .left(px(7.))
                        .right(px(7.))
                        .top_0()
                        .h(px(1.))
                        .bg(if p.is_light() {
                            p.bg.alpha(0.78)
                        } else {
                            p.fg.alpha(0.08)
                        }),
                )
            })
            .when(!active || p.is_light(), |d| {
                d.when(context, |d| d.bg(p.fg.alpha(0.1)))
                    .hover(move |d| d.bg(p.fg.alpha(0.1)).text_color(p.fg))
            })
            .focus_visible(move |s| s.border_color(p.ink()))
            .child(
                div()
                    .flex_none()
                    .when(active_ssh, |d| {
                        d.debug_selector(|| "active-ssh-connected".into())
                    })
                    // SessionTabs wraps an empty inline span for a normal
                    // disconnect. Only an error reserves a 12px warning glyph.
                    .when(label.disconnected, |d| {
                        d.w(px(0.)).debug_selector(|| "session-disconnected".into())
                    })
                    .when(!label.disconnected, |d| {
                        d.when(label.glyph == icon::ALERT_CIRCLE, |d| {
                            d.debug_selector(|| "session-error".into())
                        })
                        .child(icon(
                            label.glyph,
                            match kind {
                                Kind::Session => 12.,
                                Kind::File => 16.,
                                Kind::Plugin => 14.,
                            },
                            label.color,
                        ))
                    }),
            )
            .when(!detached && kind == Kind::File, |d| d.child(detach()))
            .child(
                div()
                    .min_w_0()
                    .flex_grow(1.)
                    .pr(px(if wide {
                        0.
                    } else if kind == Kind::Session {
                        if p.is_light() { 1. } else { 0. }
                    } else {
                        2.
                    }))
                    .truncate()
                    .text_size(px(if wide { 13.5 } else { 14. }))
                    .font_weight(if p.is_light() {
                        FontWeight::NORMAL
                    } else {
                        FontWeight::LIGHT
                    })
                    .child(label.title),
            )
            .when(label.dirty, |d| {
                d.child(div().size(px(8.)).flex_none().rounded_full().bg(p.orange))
            })
            .when(label.recording, |d| d.child(recording()))
            .when(!detached && kind == Kind::Plugin, |d| d.child(detach()));
        if !detached && label.reconnect {
            tab = tab.child(
                action("Reconnect", icon::RECONNECT)
                    .when(active, |d| d.debug_selector(|| "reconnect-session".into()))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.reconnect(id, w, cx)
                    })),
            );
        }
        if !detached || kind == Kind::Plugin {
            tab = tab.child(
                action(close, icon::CLOSE)
                    .when(kind == Kind::File, |d| {
                        d.debug_selector(move || format!("close-document-{id}"))
                    })
                    .when(active && kind == Kind::Session, |d| {
                        d.debug_selector(|| "active-session-close".into())
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        if kind == Kind::File {
                            s.close_document(id, false, w, cx)
                        } else {
                            s.ask_close(id, w, cx)
                        }
                    })),
            );
        }
        tab
    }

    pub(crate) fn split_caption(&self, id: PageId, p: Palette, cx: &Context<Self>) -> Div {
        let label = self.tab_label(id, p, cx);
        let kind = self.tab_kind(id);
        let mut row = div()
            .flex()
            .w_full()
            .flex_none()
            .items_center()
            .h(px(34.))
            .pl(px(12.))
            .pr(px(8.))
            .gap(px(3.))
            .bg(crate::material::current(cx).chrome(p))
            .border_b_1()
            .border_color(p.fg.alpha(0.13))
            .debug_selector(move || format!("pane-caption-{id}"));
        let title = div()
            .flex()
            .items_center()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(px(8.))
            .when(kind != Kind::Plugin, |d| {
                d.child(
                    div()
                        .size(px(6.))
                        .flex_none()
                        .rounded_full()
                        .bg(p.ink().alpha(0.75)),
                )
            })
            .when(kind == Kind::Plugin, |d| {
                d.child(icon(label.glyph, 14., p.ink()))
            })
            .child(
                div()
                    .truncate()
                    .text_size(px(12.))
                    .font_weight(if p.is_light() {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .child(label.title),
            );
        row = row.child(self.drag_handle(title, id, cx));
        let button = |label, path| {
            let close = path == icon::CLOSE;
            let accent = if close { p.red } else { p.ink() };
            crate::launcher::tool_icon(cx, label, path, p, 14., p.fg_dark)
                .size(px(27.))
                .bg(p.fg.alpha(0.05))
                .border_1()
                .border_color(gpui::transparent_black())
                .hover(move |s| {
                    s.bg(accent.alpha(if close { 0.16 } else { 0.13 }))
                        .border_color(accent.alpha(if close { 0.30 } else { 0.26 }))
                })
        };
        if self.owner.is_none() && kind != Kind::Session {
            row = row.child(
                button("Open in a separate window", icon::OUT)
                    .debug_selector(move || format!("pane-detach-{id}"))
                    .on_click(cx.listener(move |s, _, w, cx| s.detach(id, w, cx))),
            );
        }
        row.child(
            button("Remove pane", icon::CLOSE)
                .debug_selector(move || format!("pane-remove-{id}"))
                .on_click(cx.listener(move |s, _, w, cx| {
                    // Remove from the split, never close or kill the page.
                    if s.dialog.is_none()
                        && s.opening.is_none()
                        && let Some(next) = s.remove_from_group(id)
                    {
                        s.groups.push(single(id));
                        s.activate(next, w, cx);
                    }
                })),
        )
    }

    pub(crate) fn pinned_actions(&self, p: Palette, cx: &Context<Self>) -> Div {
        let target = self.chrome_target(self.active, cx);
        let session = target.map(|tab| tab.session.read(cx));
        let binding = target.map(|tab| (self.active, tab.session.entity_id()));
        let connected = session.is_some_and(|s| s.connected.is_some());
        let files = connected && session.is_some_and(|s| s.container.is_none());
        let files_open = session.is_some_and(|s| s.panel == Some(Page::Files));
        let monitor = session.is_some_and(|s| {
            s.panel == Some(Page::Plugins) && s.panels.read(cx).performance_geometry().is_some()
        });
        let menu = self.chrome_menu.as_ref().is_some_and(super::Menu::overflow);
        let action = |id, name, path, pressed: bool, enabled: bool| {
            tool(cx, name, path, p)
                .relative()
                .aria_toggled(pressed.into())
                .when(enabled, |d| d.child(self.dock.measure_tool(id)))
                .when(pressed, |d| {
                    d.bg(p.ink().alpha(0.13))
                        .border_2()
                        .border_color(p.ink().alpha(0.29))
                })
                .when(!enabled, |d| {
                    d.opacity(0.45).cursor_default().tab_stop(false)
                })
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .pl(px(6.))
            .child(
                action(Tool::Files, "SFTP", icon::FILES, files_open, files).when(files, |d| {
                    d.debug_selector(|| "toolbar-Files".into()).on_click(
                        cx.listener(move |s, _, w, cx| s.pinned_click(binding, Page::Files, w, cx)),
                    )
                }),
            )
            .child(
                action(
                    Tool::Performance,
                    "Performance monitor",
                    icon::PERFORMANCE,
                    monitor,
                    connected,
                )
                .when(connected, |d| {
                    d.on_click(
                        cx.listener(move |s, _, w, cx| {
                            s.pinned_click(binding, Page::Plugins, w, cx)
                        }),
                    )
                }),
            )
            .child(
                action(
                    Tool::History,
                    "Command history",
                    icon::HISTORY,
                    self.history_visible(),
                    true,
                )
                .on_click(cx.listener(|s, _, w, cx| s.show_activity_history(w, cx))),
            )
            .child(
                action(
                    Tool::More,
                    "More actions",
                    icon::MORE,
                    menu || self.session_dock.is_some(),
                    true,
                )
                .when(menu || self.session_dock.is_some(), |d| {
                    d.bg(p.ink().alpha(if menu { 0.06 } else { 0.13 }))
                        .border_2()
                        .border_color(p.ink().alpha(0.29))
                })
                .track_focus(&self.more_focus)
                .aria_expanded(menu)
                .on_key_down(cx.listener(|s, e: &gpui::KeyDownEvent, w, cx| {
                    if matches!(e.keystroke.key.as_str(), "enter" | "space")
                        && !e.keystroke.modifiers.modified()
                        && !e.is_held
                    {
                        w.prevent_default();
                        cx.stop_propagation();
                        s.keyboard_menu(false, w, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|s, _, w, cx| {
                        cx.stop_propagation();
                        s.open_workspace_tools(w, cx)
                    }),
                )
                .relative()
                .when(self.pending_review(), |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(2.))
                            .right(px(2.))
                            .size(px(8.))
                            .rounded_full()
                            .bg(p.red),
                    )
                })
                .on_click(cx.listener(|s, _, w, cx| s.open_chrome_menu(None, w, cx))),
            )
    }

    fn pinned_click(
        &mut self,
        binding: Option<(Option<PageId>, gpui::EntityId)>,
        page: Page,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .chrome_target(self.active, cx)
            .map(|tab| (self.active, tab.session.entity_id()))
            == binding
        {
            self.toggle_session_tool(page, w, cx);
        }
    }

    pub(crate) fn toggle_session_tool(
        &mut self,
        page: Page,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog.is_some() || self.dock.active() || self.opening.is_some() {
            return;
        }
        let Some(tab) = self.chrome_target(self.active, cx) else {
            return;
        };
        let id = tab.id;
        let s = tab.session.read(cx);
        if s.ended || s.connected.is_none() || (page == Page::Files && s.container.is_some()) {
            return;
        }
        let panels = s.panels.clone();
        let open = s.panel == Some(page);
        if page == Page::Plugins {
            self.session_dock = None;
        }
        if page == Page::Files && self.history_visible() {
            self.services.dismiss();
            cx.notify();
        }
        let switching = self.active != Some(id);
        if switching {
            self.activate(id, w, cx);
        }
        if open
            && !switching
            && (page == Page::Files || panels.read(cx).performance_geometry().is_some())
        {
            panels.update(cx, |p, cx| p.close(cx));
        } else {
            self.panel(page, w, cx);
            if page == Page::Plugins {
                panels.update(cx, |p, cx| p.plugin_shortcut("server-performance", w, cx));
            }
        }
    }
}
