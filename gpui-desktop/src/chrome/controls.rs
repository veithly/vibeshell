use crate::{
    Workspace,
    i18n::tr,
    icon::{self, icon},
    theme::{Palette, TRAFFIC_LIGHTS},
};
use gpui::{Context, Decorations, Div, MouseButton, Role, Window, div, prelude::*, px, rgb};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
enum Control {
    Close,
    Minimize,
    Expand,
    Return,
}

impl Control {
    fn activate(self, root: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        match self {
            Self::Close | Self::Return => root.request_close(window, cx),
            Self::Minimize => window.minimize_window(),
            Self::Expand if cfg!(target_os = "macos") => window.toggle_fullscreen(),
            Self::Expand => window.zoom_window(),
        }
    }
}

pub(crate) fn controls(
    window: &Window,
    detached: bool,
    p: Palette,
    cx: &Context<Workspace>,
) -> Div {
    use Control::*;
    let mac = cfg!(target_os = "macos");
    let linux = cfg!(target_os = "linux");
    let native = linux && matches!(window.window_decorations(), Decorations::Server);
    let lights = mac && !detached;
    let expanded = if mac {
        window.is_fullscreen()
    } else {
        window.is_maximized()
    };
    let mut bar = div()
        .h_full()
        .flex()
        .flex_none()
        .items_center()
        .when(lights, |d| {
            d.group("traffic").pl(px(16.)).pr(px(8.)).gap(px(8.))
        })
        .when(detached, |d| d.gap(px(8.)))
        .when(linux && !native && !detached, |d| d.gap(px(4.)).pr(px(8.)));
    let actions: &[Control] = match (native, detached, lights) {
        (true, true, _) => &[Return],
        (true, false, _) => &[],
        (_, true, _) => &[Return, Minimize, Expand, Close],
        (_, _, true) => &[Close, Minimize, Expand],
        _ => &[Minimize, Expand, Close],
    };
    for (i, &action) in actions.iter().enumerate() {
        let (label, glyph) = match action {
            Close => (
                if detached {
                    "Close and return"
                } else {
                    "Close"
                },
                icon::CLOSE,
            ),
            Minimize => ("Minimize", icon::MINIMIZE),
            Expand => (
                if !mac {
                    "Maximize"
                } else if expanded {
                    "Exit fullscreen"
                } else {
                    "Enter fullscreen"
                },
                if expanded && !detached {
                    icon::RESTORE
                } else {
                    icon::MAXIMIZE
                },
            ),
            Return => ("Return to main window", icon::RETURN),
        };
        let mut button = div()
            .id(("caption-control", i))
            .role(Role::Button)
            .aria_label(tr(cx, label))
            .debug_selector(move || format!("toolbar-{label}"))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .tab_stop(true)
            .focusable()
            .focus_visible(move |s| s.border_1().border_color(p.ink()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |root, _, window, cx| {
                if lights && window.is_fullscreen() && action != Expand {
                    window.toggle_fullscreen();
                    cx.spawn_in(window, async move |weak, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(700))
                            .await;
                        let _ = weak.update_in(cx, |root, w, cx| action.activate(root, w, cx));
                    })
                    .detach();
                } else {
                    action.activate(root, window, cx);
                }
            }));
        button = if lights {
            button.size(px(12.)).rounded_full().bg(p.bg_hl).child(
                div()
                    .size(px(10.))
                    .rounded_full()
                    .bg(rgb(TRAFFIC_LIGHTS[i]))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .opacity(0.)
                            .group_hover("traffic", |s| s.opacity(0.7))
                            .child(icon::stroke(glyph, 8., p.bg_dark, 3.)),
                    ),
            )
        } else {
            button
                .when(detached, |d| d.size(px(32.)).rounded(px(8.)))
                .when(!detached && linux, |d| {
                    d.size(px(28.))
                        .rounded_full()
                        .border_1()
                        .border_color(p.bg_hl)
                        .bg(p.bg)
                })
                .when(!detached && !linux, |d| d.h_full().w(px(44.)))
                .hover(move |d| {
                    d.bg(if action == Close && !detached {
                        p.red
                    } else {
                        p.fg.alpha(0.1)
                    })
                })
                .child(icon(
                    glyph,
                    if detached && matches!(action, Return | Close) {
                        16.
                    } else {
                        14.
                    },
                    p.fg_dark,
                ))
        };
        bar = bar.child(button);
    }
    bar
}
