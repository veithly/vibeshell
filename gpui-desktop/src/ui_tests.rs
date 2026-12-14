//! GPUI test-platform dispatch. These assertions do not simulate the OS window manager.
use crate::{Dialog, Theme, Workspace, panels, terminal::Preferences};
use gpui::{Entity, MouseButton, TestAppContext, VisualTestContext, point, prelude::*, px, size};

fn workspace(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences::default());
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(
            Err("No backend in UI test".into()),
            None,
            Ok(None),
            window,
            cx,
        )
    });
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    (workspace, cx)
}

#[gpui::test]
fn launcher_open_and_escape(cx: &mut TestAppContext) {
    let (workspace, cx) = workspace(cx);
    let x = if cfg!(target_os = "macos") { 100. } else { 24. };
    cx.simulate_click(point(px(x), px(23.)), Default::default());
    cx.run_until_parked();
    cx.read_entity(&workspace, |view, _| {
        assert_eq!(view.dialog, Some(Dialog::Launcher));
        assert!(view.tabs.is_empty());
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.read_entity(&workspace, |view, _| assert_eq!(view.dialog, None));
}

#[gpui::test]
fn titlebar_space_excludes_actions_and_page(cx: &mut TestAppContext) {
    let (workspace, cx) = workspace(cx);
    let x = if cfg!(target_os = "macos") { 100. } else { 24. };
    for (x, y, should_arm) in [
        (550., 300., false),
        (x, 20., false),
        (550., 20., !cfg!(target_os = "windows")),
    ] {
        let at = point(px(x), px(y));
        cx.simulate_mouse_down(at, MouseButton::Left, Default::default());
        cx.read_entity(&workspace, |view, _| {
            assert_eq!(view.window_drag.armed(), should_arm)
        });
        cx.simulate_mouse_up(at, MouseButton::Left, Default::default());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.read_entity(&workspace, |view, _| assert!(!view.window_drag.armed()));
    }
}
