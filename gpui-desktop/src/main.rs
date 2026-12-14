#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod chrome;
pub mod theme;
use gpui::{App, Context, FocusHandle, Window, div, prelude::*, px};
use gpui_platform::application;

struct Workspace {
    focus: FocusHandle,
    window_drag: chrome::WindowDrag,
}

impl Workspace {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        cx.observe_window_activation(window, |this, _, _| this.window_drag.reset())
            .detach();
        Self {
            focus,
            window_drag: Default::default(),
        }
    }

    fn request_close(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        window.remove_window();
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette("paper-white");
        chrome::frame(cx)
            .track_focus(&self.focus)
            .text_size(px(14.))
            .bg(p.bg)
            .text_color(p.fg)
            .child(
                div()
                    .w_full()
                    .h(px(chrome::HEIGHT))
                    .flex_none()
                    .flex()
                    .items_center()
                    .bg(p.bg_dark)
                    .border_b_1()
                    .border_color(p.bg_hl)
                    .child(chrome::gutter(cx).w(px(if cfg!(target_os = "macos") {
                        84.
                    } else {
                        8.
                    })))
                    .child(chrome::gutter(cx).flex_1())
                    .child(chrome::controls(window, p, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(p.fg_dark)
                    .child("Drag a window here to return its tab, or open a new session."),
            )
            .children(chrome::resize_handles(window))
    }
}

fn main() {
    application().run(|cx: &mut App| {
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.open_window(chrome::options(cx), |window, cx| {
            cx.activate(true);
            cx.new(|cx| Workspace::new(window, cx))
        })
        .detach_and_log_err(cx);
    });
}
