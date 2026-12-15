//! Platform window affordances. Only a blank gutter can arm an OS drag.
//! A tab drag, split resize, terminal selection or toolbar press never bubbles
//! through the gutter, even if the pointer subsequently moves across it.
use crate::{Workspace, theme::Palette};
use gpui::{
    App, Bounds, Context, CursorStyle, Decorations, Div, MouseButton, MouseMoveEvent, Pixels,
    Point, ResizeEdge, TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowDecorations,
    WindowOptions, div, point, prelude::*, px, size,
};

pub const HEIGHT: f32 = 48.;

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

pub fn controls(window: &Window, p: Palette, cx: &Context<Workspace>) -> Div {
    let mut bar = div().h_full().flex().flex_none().items_center();
    let linux = cfg!(target_os = "linux");
    if cfg!(target_os = "macos")
        || (linux && matches!(window.window_decorations(), Decorations::Server))
    {
        return bar;
    }
    if linux {
        bar = bar.gap(px(4.)).px(px(8.));
    }
    for (id, label) in [
        ("min", "−"),
        ("max", if window.is_maximized() { "❐" } else { "□" }),
        ("close", "×"),
    ] {
        bar = bar.child(
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(16.))
                .when(linux, |d| {
                    d.size(px(28.))
                        .rounded_full()
                        .border_1()
                        .border_color(p.bg_hl)
                        .bg(p.bg)
                })
                .when(!linux, |d| d.h_full().w(px(44.)))
                .hover(move |s| {
                    if id == "close" {
                        s.bg(p.red).text_color(p.on_accent)
                    } else {
                        s.bg(p.bg_hl)
                    }
                })
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| match id {
                    "min" => window.minimize_window(),
                    "max" => window.zoom_window(),
                    _ => this.request_close(window, cx),
                })),
        );
    }
    bar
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
