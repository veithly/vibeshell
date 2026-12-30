//! Optional secondary pane bound to the same Panels entity and approved
//! session. No worker, timer or extra connection belongs to this view.
use super::{Panels, Plugins, Prompt, button, performance::is_status_reader};
use crate::i18n::tr;
use crate::{Workspace, panels::Page, theme::Palette};
use gpui::{
    App, Context, CursorStyle, Div, FocusHandle, FontWeight, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Role, Window, div, prelude::*, px,
};

const MIN: f32 = 150.;
const MAX: f32 = 420.;

pub(super) struct Dock {
    pub(super) attached: bool,
    collapsed: bool,
    height: Pixels,
    grip: Option<FocusHandle>,
    drag: Option<(Pixels, Pixels)>,
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            attached: false,
            collapsed: false,
            height: px(230.),
            grip: None,
            drag: None,
        }
    }
}

impl Dock {
    fn set(&mut self, height: Pixels) {
        self.height = height.clamp(px(MIN), px(MAX));
    }
    fn cancel_drag(&mut self) {
        if let Some((_, height)) = self.drag.take() {
            self.height = height;
        }
    }
}

impl Plugins {
    pub(super) fn review_action(&mut self, cx: &Context<Panels>) {
        if self.prompt.is_some() || self.busy.is_some() || self.monitor.is_some() {
            return;
        }
        self.notice = None;
        match self.prepare(cx) {
            Ok(review) => self.prompt = Some(Prompt::Review(review)),
            Err(error) => self.notice = Some(Err(error)),
        }
    }

    pub(in crate::panels) fn suspend(&mut self) {
        self.cancel_review();
        if self.db_profiles.open {
            self.db_profiles = Default::default();
            self.generation = self.generation.wrapping_add(1);
        }
        self.dock.cancel_drag();
        // An already dispatched action may complete remotely. Discard its
        // response; it cannot repaint a hidden pane or cause another request.
        if self.busy.take().is_some() {
            self.generation = self.generation.wrapping_add(1);
        }
        if self.snapshot.take().is_some() {
            self.result = None;
        }
    }
}

impl Workspace {
    /// Includes still-rendered *inactive* split panes. is_rendered alone
    /// cannot detect a change of foreground session.
    pub(crate) fn suspend_hidden_plugins(&self, hidden: bool, cx: &mut App) {
        // The launcher catalog also uses a Panels entity. Escape and another
        // modal can unmount it without going through Panels::close.
        if (hidden || self.dialog != Some(crate::Dialog::Settings))
            && self.panels.read(cx).plugins.db_profiles.open
        {
            self.panels.update(cx, |p, cx| {
                p.plugins.suspend();
                cx.notify();
            });
        }
        let sidebars = self.tabs.iter().filter_map(|tab| {
            let session = tab.session.read(cx);
            (session.panel == Some(Page::Plugins)).then(|| (tab.id, session.panels.clone()))
        });
        let pages = self
            .plugin_pages
            .iter()
            .filter_map(|(&id, page)| Some((id, page.panel()?.clone())));
        let dock = self
            .session_dock
            .as_ref()
            .map(|dock| (dock.page, dock.panel.clone()));
        let panels: Vec<_> = sidebars.chain(pages).chain(dock).collect();
        for (id, panel) in panels {
            if !hidden && Some(id) == self.active && self.dialog.is_none() {
                continue;
            }
            let s = &panel.read(cx).plugins;
            if s.monitor.is_some()
                || s.prompt.is_some()
                || s.busy.is_some()
                || s.snapshot.is_some()
                || s.dock.drag.is_some()
                || s.db_profiles.open
            {
                panel.update(cx, |p, cx| {
                    p.plugins.suspend();
                    cx.notify();
                });
            }
        }
    }
}

impl Panels {
    /// A moved terminal stays connected, but the previous window's review
    /// and any secret-bearing profile form are not part of the terminal.
    pub(crate) fn suspend_plugins_for_handoff(&mut self, cx: &mut Context<Self>) {
        self.plugins.suspend();
        cx.notify();
    }

    // Review in the full sidebar rather than clipping a command in a
    // collapsed or short dock. Cancel, or run once, returns to the dock.
    pub(crate) fn performance_geometry(&self) -> Option<(Pixels, bool)> {
        let s = &self.plugins;
        let d = &s.dock;
        if self.page != Page::Plugins
            || !d.attached
            || s.prompt.is_some()
            || s.target.is_none()
            || s.action != Some(0)
            || !s.record().is_some_and(is_status_reader)
        {
            return None;
        }
        Some((
            if d.collapsed { px(40.) } else { d.height },
            d.drag.is_some(),
        ))
    }

    // During a resize, a temporary overlay spans just this session. It
    // avoids forwarding drag motion to a mouse-reporting terminal below.
    pub(crate) fn performance_drag(cx: &Context<Self>) -> Div {
        div()
            .absolute()
            .inset_0()
            .occlude()
            .cursor(CursorStyle::ResizeUpDown)
            .on_mouse_move(cx.listener(|p, e: &MouseMoveEvent, _, cx| {
                let d = &mut p.plugins.dock;
                let Some((y, h)) = d.drag else { return };
                if e.pressed_button == Some(MouseButton::Left) {
                    d.set(h + (y - e.position.y));
                } else {
                    d.cancel_drag();
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_resize))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_resize))
    }

    fn finish_resize(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let d = &mut self.plugins.dock;
        if let Some((y, h)) = d.drag.take() {
            if e.position.y == px(-1.) && e.position.x == px(-1.) {
                d.height = h;
            } else {
                d.set(h + (y - e.position.y));
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(in crate::panels) fn performance_dock(
        &mut self,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let s = &mut self.plugins;
        let d = &mut s.dock;
        let mut pane = div()
            .debug_selector(|| "performance-dock".into())
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .text_size(px(13.))
            .text_color(p.fg)
            .bg(crate::material::current(cx).panel(p));
        if !d.collapsed {
            let grip = d
                .grip
                .get_or_insert_with(|| cx.focus_handle().tab_stop(true));
            let handle = grip.clone();
            pane = pane.child(
                div()
                    .id("performance-resize")
                    .debug_selector(|| "performance-resize".into())
                    .role(Role::Splitter)
                    .aria_label(tr(cx, "Resize performance panel with Up or Down"))
                    .track_focus(grip)
                    .h(px(8.))
                    .w_full()
                    .flex_none()
                    .cursor(CursorStyle::ResizeUpDown)
                    .bg(p.bg_hl)
                    .hover(move |e| e.bg(p.accent))
                    .focus(move |e| e.bg(p.accent))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                            handle.focus(w, cx);
                            let d = &mut this.plugins.dock;
                            d.drag = Some((e.position.y, d.height));
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                        let d = &mut this.plugins.dock;
                        match e.keystroke.key.as_str() {
                            "up" => d.set(d.height + px(20.)),
                            "down" => d.set(d.height - px(20.)),
                            "escape" => d.cancel_drag(),
                            _ => return,
                        }
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        }
        let mut header = div()
            .id("performance-header")
            .flex()
            .items_center()
            .h(px(40.))
            .flex_none()
            .gap(px(6.))
            .px(px(8.))
            .overflow_x_scroll()
            .child(button(
                cx,
                p,
                if d.collapsed { "Expand" } else { "Collapse" },
                |this, _, _| {
                    let s = &mut this.plugins;
                    s.suspend();
                    s.dock.collapsed = !s.dock.collapsed;
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(90.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::i18n::localized!(
                        cx,
                        "Performance · {}",
                        "性能 · {}",
                        s.target
                            .as_ref()
                            .map(|t| t.title.as_str())
                            .unwrap_or_default()
                    )),
            );
        if !d.collapsed {
            if s.monitor.is_some() {
                header = header.child(button(cx, p, "Stop monitoring", |this, _, _| {
                    this.plugins.cancel_review()
                }));
            } else if s.busy.is_none() {
                header = header.child(button(cx, p, "Review action", |this, _, cx| {
                    this.plugins.review_action(cx)
                }));
            }
            header = header.child(button(cx, p, "Sidebar", |this, _, _| {
                this.plugins.dock.attached = false
            }));
        }
        pane = pane.child(header.child(button(cx, p, "Close", |this, _, cx| this.close(cx))));
        if d.collapsed {
            return pane;
        }
        let focus = s.visibility.get_or_insert_with(|| cx.focus_handle());
        let mut body = div()
            .id("performance-body")
            .track_focus(focus)
            .flex_1()
            .min_h_0()
            .p(px(8.))
            .overflow_y_scroll();
        if let Some(Err(reason)) = &s.notice {
            body = body.child(div().text_color(p.red).child(reason.clone()));
        }
        if let Some(snapshot) = &s.snapshot {
            body = body.child(snapshot.render(cx, p, true));
        } else {
            body = body.child(tr(
                cx,
                s.busy
                    .unwrap_or("Paused. Review the action before reading metrics."),
            ));
        }
        pane.child(body)
    }
}
