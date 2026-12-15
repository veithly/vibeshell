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

// Run only from a disposable HOME (shell startup files can run) with an
// isolated VIBESHELL_GPUI_DATA_DIR. No SSH profile or network is required.
#[gpui::test]
#[ignore = "starts two local PTYs; requires an isolated desktop profile"]
fn local_pane_gestures(cx: &mut TestAppContext) {
    use crate::layout::{Axis, Node};
    use vibeshell_native_core::Target;

    let data = std::env::var_os("VIBESHELL_GPUI_DATA_DIR").expect("provide a disposable profile");
    assert!(std::path::Path::new(&data).is_absolute());
    let (workspace, cx) = workspace(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |view, cx| {
            for title in ["First", "Second"] {
                view.launch(title.into(), Target::Local, window, cx);
            }
            assert_eq!(view.tabs.len(), 2);
            assert_eq!(view.active, Some(2));
        });
    });
    cx.run_until_parked();
    let terminal = cx.read_entity(&workspace, |view, cx| {
        view.tabs[1].session.read(cx).terminal.clone()
    });
    let original = cx.read_entity(&terminal, |t, _| t.dimensions());
    let left = MouseButton::Left;
    let offset = if cfg!(target_os = "macos") { 76. } else { 0. };
    let tab = point(px(48. + offset), px(24.));
    let edge = point(px(16.), px(370.));
    let top = point(px(920.), px(58.));

    cx.simulate_mouse_down(tab, left, Default::default());
    cx.simulate_mouse_move(edge, left, Default::default());
    cx.read_entity(&workspace, |view, _| {
        assert!(view.dock.active());
        assert_eq!(view.groups.len(), 2);
    });
    assert_eq!(original, cx.read_entity(&terminal, |t, _| t.dimensions()));
    cx.simulate_keystrokes("escape");
    cx.simulate_mouse_up(edge, left, Default::default());
    cx.read_entity(&workspace, |view, _| {
        assert!(!view.dock.active());
        assert_eq!(view.groups.len(), 2);
    });
    cx.simulate_mouse_down(tab, left, Default::default());
    cx.simulate_mouse_move(edge, left, Default::default());
    cx.simulate_mouse_up(edge, left, Default::default());
    cx.read_entity(&workspace, |view, _| {
        assert_eq!(view.groups.len(), 1);
        assert!(matches!(
            view.groups[0].root(),
            Node::Split {
                axis: Axis::Horizontal,
                ..
            }
        ));
    });
    let split = cx.read_entity(&terminal, |t, _| t.dimensions());
    assert!(split.0 < original.0 && split.1 == original.1);

    // Terminal's own click handling stops propagation. The enclosing pane
    // still must become the current target for Files and reviewed plugins.
    let (left_id, right_id) = cx.read_entity(&workspace, |view, _| {
        match view.groups[0].root() {
            Node::Split { first, second, .. } => match (&**first, &**second) {
                (Node::Pane(left), Node::Pane(right)) => (*left, *right),
                _ => panic!("expected two panes"),
            },
            _ => panic!("expected a split"),
        }
    });
    cx.simulate_click(point(px(920.), px(300.)), Default::default());
    cx.read_entity(&workspace, |view, _| assert_eq!(view.active, Some(right_id)));
    cx.simulate_click(point(px(300.), px(300.)), Default::default());
    cx.read_entity(&workspace, |view, _| assert_eq!(view.active, Some(left_id)));
    cx.simulate_click(point(px(920.), px(300.)), Default::default());
    cx.read_entity(&workspace, |view, _| assert_eq!(view.active, Some(right_id)));
    cx.simulate_mouse_down(tab, left, Default::default());
    cx.simulate_mouse_move(top, left, Default::default());
    assert_eq!(split, cx.read_entity(&terminal, |t, _| t.dimensions()));
    cx.simulate_mouse_up(top, left, Default::default());
    cx.read_entity(&workspace, |view, _| {
        assert!(matches!(
            view.groups[0].root(),
            Node::Split {
                axis: Axis::Vertical,
                ..
            }
        ));
    });

    let main = cx.update(|w, _| w.window_handle());
    let outside = point(px(60.), px(-20.));
    cx.simulate_mouse_down(tab, left, Default::default());
    cx.simulate_mouse_move(outside, left, Default::default());
    cx.simulate_mouse_up(outside, left, Default::default());
    cx.run_until_parked();
    let receiver = cx
        .windows()
        .into_iter()
        .find(|w| *w != main)
        .expect("tear-out created the receiver");
    let mut detached = VisualTestContext::from_window(receiver, cx);
    // A GPUI test window has no compositor: explicitly provide the
    // receiver's next frame. The source must not shrink before that ack.
    let original_id = cx.read_entity(&workspace, |view, _| {
        assert_eq!(view.tabs.len(), 2);
        assert_eq!(view.opening, Some(1));
        view.tabs[0].session.entity_id()
    });
    detached.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    detached.run_until_parked();
    cx.read_entity(&workspace, |view, _| {
        assert_eq!(view.tabs.len(), 1);
        assert!(view.detached.contains_key(&1));
    });
    let before = detached.update(|w, cx| {
        let view = w.root::<Workspace>().unwrap().unwrap();
        view.read(cx).tabs[0].session.entity_id()
    });
    assert_eq!(before, original_id);
    assert!(
        detached.simulate_close(),
        "OS close returns a detached session"
    );
    cx.read_entity(&workspace, |view, _| {
        assert_eq!(view.active, Some(1));
        assert_eq!(view.tabs.len(), 2);
        assert!(view.detached.is_empty());
        assert_eq!(view.current().unwrap().entity_id(), before);
    });
}
