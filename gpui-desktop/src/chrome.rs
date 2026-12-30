//! Platform window affordances. Only a blank gutter can arm an OS drag.
//! A tab drag, split resize, terminal selection or toolbar press never bubbles
//! through the gutter, even if the pointer subsequently moves across it.
mod controls;
mod menu;
mod tabs;
use crate::Workspace;
pub(crate) use controls::controls;
use gpui::{
    App, Bounds, Context, CursorStyle, Decorations, Div, MouseButton, MouseMoveEvent, Pixels,
    Point, ResizeEdge, TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowDecorations,
    WindowOptions, div, point, prelude::*, px, size,
};
pub(crate) use menu::{Menu, Tool};

pub const HEIGHT: f32 = 48.;

impl Workspace {
    /// Deliberately narrower than session_tabs: a window may only operate
    /// on its own terminals, never a source moved to another window.
    pub(crate) fn chrome_target(
        &self,
        page: Option<crate::PageId>,
        cx: &App,
    ) -> Option<&crate::Tab> {
        let id = page?;
        if let Some(tab) = self.tabs.iter().find(|t| t.id == id) {
            return Some(tab);
        }
        let origin = if let Some(plugin) = self.plugin_pages.get(&id) {
            plugin.origin()?
        } else {
            self.document_terminal(id, cx)?
        };
        self.tabs.iter().find(|t| {
            let s = t.session.read(cx);
            t.session.entity_id() == origin && !s.ended && s.connected.is_some()
        })
    }
}

pub fn options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
    WindowOptions {
        window_background: crate::material::current(cx).background(),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(800.), px(600.))),
        titlebar: Some(TitlebarOptions {
            title: Some("VibeShell".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(16.), px(17.))),
        }),
        app_owns_titlebar_drag: true,
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    }
}

#[derive(Default)]
pub struct WindowDrag(Option<Point<Pixels>>);

impl WindowDrag {
    #[cfg(all(test, feature = "ui-tests"))]
    pub fn armed(&self) -> bool {
        self.0.is_some()
    }
    pub fn reset(&mut self) {
        self.0 = None;
    }

    fn take_if_moved(&mut self, mouse: &MouseMoveEvent) -> bool {
        if mouse.pressed_button != Some(MouseButton::Left) {
            self.reset();
            return false;
        }
        if let Some(start) = self.0 {
            let delta = mouse.position - start;
            if delta.x.abs().max(delta.y.abs()) >= px(3.) {
                self.reset();
                return true;
            }
        }
        false
    }
}

pub fn frame(cx: &Context<Workspace>) -> Div {
    div()
        .size_full()
        .relative()
        .flex()
        .flex_col()
        .on_mouse_move(cx.listener(|this, event, window, _| {
            if this.window_drag.take_if_moved(event) {
                window.start_window_move();
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, _| this.window_drag.reset()),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, _, _, _| this.window_drag.reset()),
        )
}

pub fn gutter(cx: &Context<Workspace>) -> Div {
    div()
        .h_full()
        .min_w(px(8.))
        // Let Win32 provide the caption hit test and system drag/snap behavior.
        .when(cfg!(target_os = "windows"), |d| {
            d.window_control_area(WindowControlArea::Drag)
        })
        .when(!cfg!(target_os = "windows"), |d| {
            d.on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, mouse: &gpui::MouseDownEvent, window, _| {
                    if mouse.click_count == 2 {
                        this.window_drag.reset();
                        if cfg!(target_os = "macos") {
                            window.titlebar_double_click()
                        } else {
                            window.zoom_window()
                        }
                    } else {
                        this.window_drag.0 = Some(mouse.position);
                    }
                }),
            )
        })
}

/// Only Linux client decorations require our own resize hit boxes. Keep them
/// outside the toolbar actions and out of the terminal's text padding.
pub fn resize_handles(window: &Window) -> Vec<Div> {
    use ResizeEdge::*;
    if !cfg!(target_os = "linux")
        || window.is_fullscreen()
        || window.is_maximized()
        || !matches!(window.window_decorations(), Decorations::Client { .. })
    {
        return vec![];
    }
    let t = px(4.);
    let c = px(7.);
    [
        Top,
        Bottom,
        Left,
        Right,
        TopLeft,
        TopRight,
        BottomLeft,
        BottomRight,
    ]
    .into_iter()
    .map(|edge| {
        let d = div().absolute().occlude();
        match edge {
            Top => d.top_0().w_full().h(t).cursor(CursorStyle::ResizeUpDown),
            Bottom => d.bottom_0().w_full().h(t).cursor(CursorStyle::ResizeUpDown),
            Left => d
                .left_0()
                .h_full()
                .w(t)
                .cursor(CursorStyle::ResizeLeftRight),
            Right => d
                .right_0()
                .h_full()
                .w(t)
                .cursor(CursorStyle::ResizeLeftRight),
            TopLeft => d
                .top_0()
                .left_0()
                .size(c)
                .cursor(CursorStyle::ResizeUpLeftDownRight),
            TopRight => d
                .top_0()
                .right_0()
                .size(c)
                .cursor(CursorStyle::ResizeUpRightDownLeft),
            BottomLeft => d
                .bottom_0()
                .left_0()
                .size(c)
                .cursor(CursorStyle::ResizeUpRightDownLeft),
            BottomRight => d
                .bottom_0()
                .right_0()
                .size(c)
                .cursor(CursorStyle::ResizeUpLeftDownRight),
        }
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            window.start_window_resize(edge);
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn motion(x: f32, pressed_button: Option<MouseButton>) -> MouseMoveEvent {
        MouseMoveEvent {
            position: point(px(x), px(0.)),
            pressed_button,
            modifiers: Default::default(),
        }
    }

    #[test]
    fn drag_only_after_threshold_and_only_once() {
        let left = Some(MouseButton::Left);
        let mut drag = WindowDrag::default();
        assert!(!drag.take_if_moved(&motion(20., left)));
        drag.0 = Some(Point::default());
        assert!(!drag.take_if_moved(&motion(2., left)));
        assert!(drag.take_if_moved(&motion(-3., left)));
        assert!(!drag.take_if_moved(&motion(-5., left)));
    }

    #[test]
    fn missing_button_disarms_drag() {
        for button in [None, Some(MouseButton::Right)] {
            let mut drag = WindowDrag(Some(Point::default()));
            assert!(!drag.take_if_moved(&motion(20., button)));
            assert!(!drag.take_if_moved(&motion(25., Some(MouseButton::Left))));
        }
    }
}

impl Workspace {
    /// Full-window routes replace the tab strip and its hit targets, but keep
    /// platform controls (including return from a detached window).
    pub(crate) fn page_header(
        &self,
        title: &'static str,
        window: &Window,
        p: crate::theme::Palette,
        cx: &Context<Self>,
    ) -> Div {
        use crate::{i18n::tr, icon::icon};
        let lights = cfg!(target_os = "macos") && self.owner.is_none();
        let tint = crate::material::current(cx).chrome(p);
        let bar = |height| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(height))
                .bg(tint)
                .border_b_1()
                .border_color(p.fg.alpha(0.13))
        };
        let back = tr(cx, "Back");
        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(
                bar(HEIGHT)
                    .pr(px(8.))
                    .when(lights, |bar| bar.child(controls(window, false, p, cx)))
                    .child(
                        gutter(cx)
                            .flex_1()
                            .flex()
                            .items_center()
                            .pl(px(8.))
                            .child(tr(cx, title)),
                    )
                    .when(!lights, |bar| {
                        bar.child(controls(window, self.owner.is_some(), p, cx))
                    }),
            )
            .child(
                bar(44.).px(px(16.)).child(
                    div()
                        .id("page-back")
                        .debug_selector(|| "Close".into())
                        .role(gpui::Role::Button)
                        .aria_label(back)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |d| d.border_1().border_color(p.ink()))
                        .flex()
                        .items_center()
                        .h(px(34.))
                        .px(px(13.))
                        .gap(px(8.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .hover(move |d| d.bg(p.fg.alpha(0.08)))
                        .child(icon("M19 12H5m7-7-7 7 7 7", 16., p.fg))
                        .child(back)
                        .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                ),
            )
    }
}
