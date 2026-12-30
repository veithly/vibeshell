//! GPUI test-platform dispatch. These assertions do not simulate the OS window manager.
use crate::{Dialog, Theme, Workspace, panels, terminal::Preferences};
use gpui::{Entity, MouseButton, TestAppContext, VisualTestContext, point, prelude::*, px, size};

/// Open the real overflow. Detached windows expose the same actions from
/// the caption context menu, without a second toolbar.
#[track_caller]
pub(crate) fn open_more(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    if let Some(more) = cx.debug_bounds("toolbar-More actions") {
        cx.simulate_click(more.center(), Default::default());
    } else {
        let gutter = cx
            .debug_bounds("workspace-caption-gutter")
            .expect("caption");
        cx.simulate_mouse_down(gutter.center(), MouseButton::Right, Default::default());
        cx.simulate_mouse_up(gutter.center(), MouseButton::Right, Default::default());
    }
    cx.run_until_parked();
    assert!(cx.debug_bounds("chrome-menu").is_some(), "workspace menu");
}

/// Native-only actions live behind a secondary click on More. The child
/// caption menu includes both sets of commands.
#[track_caller]
pub(crate) fn open_workspace_tools(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    let Some(more) = cx.debug_bounds("toolbar-More actions") else {
        return open_more(cx);
    };
    cx.simulate_mouse_down(more.center(), MouseButton::Right, Default::default());
    cx.simulate_mouse_up(more.center(), MouseButton::Right, Default::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("chrome-menu").is_some(), "workspace tools");
}

/// Unlike a persistent toolbar, an open menu is bound to the state at
/// pointer-down. Wait for the connected tab before opening it.
#[track_caller]
pub(crate) fn wait_for_ssh(cx: &mut VisualTestContext) {
    use std::time::{Duration, Instant};
    let start = Instant::now();
    while cx.debug_bounds("active-ssh-connected").is_none() {
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "active SSH session"
        );
        std::thread::sleep(Duration::from_millis(10));
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
    }
}

fn workspace(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences {
            language: crate::i18n::Language::En,
            ..Default::default()
        });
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
fn accessible_launcher_with_migration_and_translated_controls(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let db = vibeshell_native_core::Backend::open_at(dir.path()).unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences {
            language: crate::i18n::Language::Zh,
            ..Default::default()
        });
    });
    let (workspace, cx) = cx.add_window_view(|w, cx| Workspace::new(Ok(db), None, Ok(None), w, cx));
    cx.simulate_resize(size(px(1200.), px(820.)));
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    for ssh in [false, true] {
        cx.update(|w, cx| workspace.update(cx, |s, cx| s.show_launcher(ssh, w, cx)));
        cx.run_until_parked();
        cx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().expect("screen reader activated");
            assert!(
                tree.contains("档案与迁移") && tree.contains("本地终端"),
                "launcher labels missing"
            );
        });
    }
    cx.update(|w, cx| workspace.update(cx, |s, cx| s.show_migration(w, cx)));
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.read_entity(&workspace, |s, _| assert!(s.dialog.is_none()));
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
    // The connecting banner consumes terminal rows until the PTY is ready.
    // Do not confuse its removal with a drag-preview resize.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        cx.run_until_parked();
        if cx.read_entity(&workspace, |view, cx| {
            view.tabs
                .iter()
                .all(|t| t.session.read(cx).connected.is_some())
        }) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "both PTYs connected");
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(40));
    }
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
    eprintln!("PTY preview and Escape {original:?}; committed split {split:?}");
    // A committed split adds the release's 34px caption to each pane.
    // The preview and Escape assertions above must still see the old size.
    assert_eq!(
        cx.debug_bounds("pane-caption-1").unwrap().size.height,
        px(34.)
    );
    assert!(split.0 < original.0 && split.1 < original.1 && split.1 + 3 >= original.1);

    // Terminal's own click handling stops propagation. The enclosing pane
    // still must become the current target for Files and reviewed plugins.
    let (left_id, right_id) = cx.read_entity(&workspace, |view, _| match view.groups[0].root() {
        Node::Split { first, second, .. } => match (&**first, &**second) {
            (Node::Pane(left), Node::Pane(right)) => (*left, *right),
            _ => panic!("expected two panes"),
        },
        _ => panic!("expected a split"),
    });
    cx.simulate_click(point(px(920.), px(300.)), Default::default());
    cx.read_entity(&workspace, |view, _| {
        assert_eq!(view.active, Some(right_id))
    });
    cx.simulate_click(point(px(300.), px(300.)), Default::default());
    cx.read_entity(&workspace, |view, _| assert_eq!(view.active, Some(left_id)));
    cx.simulate_click(point(px(920.), px(300.)), Default::default());
    cx.read_entity(&workspace, |view, _| {
        assert_eq!(view.active, Some(right_id))
    });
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

#[cfg(debug_assertions)]
#[gpui::test]
fn documents_from_toolbar_and_shortcut(cx: &mut TestAppContext) {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha.txt");
    let beta = dir.path().join("测试.md");
    let invalid = dir.path().join("binary.dat");
    fs::write(&alpha, "alpha\r\n").unwrap();
    fs::write(&beta, "beta\n").unwrap();
    fs::write(&invalid, [0xff]).unwrap();
    let (workspace, cx) = workspace(cx);
    let click = |cx: &mut VisualTestContext, selector| {
        let target = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        cx.simulate_click(target.center(), Default::default());
        cx.run_until_parked();
    };
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Open local files");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && options.multiple && !options.directories);
        Some(vec![
            alpha.clone(),
            invalid.clone(),
            beta.clone(),
            beta.clone(),
        ])
    });
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, cx| {
        assert!(w.tabs.is_empty());
        assert_eq!(w.groups.len(), 2);
        assert!(w.groups[0].root().contains(1) && w.groups[1].root().contains(2));
        assert_eq!(w.page_ids().collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(w.active, Some(2));
        assert_eq!(
            w.active_editor().unwrap().read(cx).value().as_ref(),
            "beta\n"
        );
        assert!(
            w.notice.as_deref().is_some_and(|s| s.contains("1 skipped")),
            "{:?}",
            w.notice
        );
    });

    // Ctrl+Shift+Tab must navigate backwards, not reach the editor or a PTY.
    cx.simulate_keystrokes("ctrl-shift-tab");
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| assert_eq!(w.active, Some(1)));
    cx.simulate_input("new");
    cx.run_until_parked();
    assert!(!cx.simulate_close(), "dirty tab must block window close");
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    let saved = fs::read_to_string(&alpha).unwrap();
    assert!(
        saved.contains("new") && saved.contains("alpha") && saved.contains("\r\n"),
        "{saved:?}"
    );
    assert_eq!(fs::read(&beta).unwrap(), b"beta\n");
    cx.read_entity(&workspace, |w, _| assert_eq!(w.documents.pending(), None));
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    cx.simulate_input("dirty");
    cx.run_until_parked();
    fs::write(&beta, "external").unwrap();
    cx.simulate_keystrokes("ctrl-o");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![beta.clone()]));
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, cx| {
        assert_eq!(w.page_ids().count(), 2);
        assert!(
            w.active_editor()
                .unwrap()
                .read(cx)
                .value()
                .contains("dirty")
        );
    });
    click(cx, "save-document");
    assert_eq!(fs::read(&beta).unwrap(), b"external");
    cx.read_entity(&workspace, |w, _| {
        assert_eq!(w.documents.pending(), Some(2))
    });
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert!(cx.debug_bounds("discard-document").is_some());
    cx.simulate_input("x");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("discard-document").is_none(),
        "more typing cancels stale confirmation"
    );
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    click(cx, "discard-document");
    cx.read_entity(&workspace, |w, _| {
        assert_eq!(w.active, Some(1));
        assert_eq!(w.documents.pending(), None);
    });
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| assert_eq!(w.page_ids().count(), 0));
    assert_eq!(fs::read(&beta).unwrap(), b"external");
}

#[gpui::test]
fn split_editors_keep_their_targets_after_reorder_and_close(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("first.txt");
    let b = dir.path().join("second.txt");
    std::fs::write(&a, "alpha").unwrap();
    std::fs::write(&b, "beta").unwrap();
    let (ws, cx) = workspace(cx);
    cx.simulate_keystrokes("ctrl-o");
    cx.simulate_path_prompt_response(|_| Some(vec![a.clone(), b.clone()]));
    cx.run_until_parked();
    let drag = |cx: &mut VisualTestContext, end| {
        let start = cx.debug_bounds("document-tab-1").unwrap().center();
        cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
        cx.simulate_mouse_move(end, MouseButton::Left, Default::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
        cx.run_until_parked();
    };
    let target = cx.debug_bounds("document-tab-2").unwrap();
    drag(cx, target.center() + point(px(20.), px(0.)));
    cx.read_entity(&ws, |w, _| assert_eq!(w.page_order, vec![2, 1]));
    drag(cx, point(px(7.), px(390.)));
    cx.simulate_input("one");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-tab");
    cx.simulate_input("two");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(a).unwrap(), "alpha");
    assert!(std::fs::read_to_string(b).unwrap().contains("two"));
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    cx.read_entity(&ws, |w, cx| {
        assert_eq!(w.active, Some(1));
        assert_eq!(w.groups.len(), 1);
        assert_eq!(w.groups[0].root(), &crate::layout::Node::Pane(1));
        assert!(w.active_editor().unwrap().read(cx).value().contains("one"));
    });
}

#[gpui::test]
fn documents_picker_cancellation_and_shortcuts(cx: &mut TestAppContext) {
    let (workspace, cx) = workspace(cx);
    cx.simulate_keystrokes("ctrl-o");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| {
        assert!(w.active.is_none() && w.notice.is_none())
    });
    cx.simulate_keystrokes("ctrl-shift-o");
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| {
        assert!(w.ssh && w.dialog == Some(Dialog::Launcher))
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| {
        assert_eq!(w.dialog, Some(Dialog::Settings))
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-n");
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| {
        assert_eq!(w.dialog, Some(Dialog::AddProfile))
    });
}

// Use the test platform to check the cross-window hand-off and retained
// transports deterministically. This is not an OS pointer-capture test.
#[gpui::test]
#[ignore = "starts two local PTYs; requires an isolated desktop profile"]
fn detached_tab_drag_return(cx: &mut TestAppContext) {
    use crate::layout::{Axis, Node};
    use vibeshell_native_core::Target;
    let data = std::env::var_os("VIBESHELL_GPUI_DATA_DIR").expect("provide a disposable profile");
    assert!(std::path::Path::new(&data).is_absolute());
    let (workspace, cx) = workspace(cx);
    cx.simulate_resize(size(px(1800.), px(1200.)));
    let (main, original, origin) = cx.update(|window, cx| {
        workspace.update(cx, |view, cx| {
            for title in ["First", "Second"] {
                view.launch(title.into(), Target::Local, window, cx);
            }
            (
                window.window_handle(),
                view.tabs[0].session.entity_id(),
                window.bounds().origin,
            )
        })
    });
    cx.run_until_parked();
    let left = MouseButton::Left;
    let tab = point(
        px(if cfg!(target_os = "macos") { 120. } else { 48. }),
        px(24.),
    );
    let outside = point(px(80.), px(-24.));
    cx.simulate_mouse_down(tab, left, Default::default());
    cx.simulate_mouse_up(outside, left, Default::default());
    cx.run_until_parked();
    let receiver = cx.windows().into_iter().find(|w| *w != main).unwrap();
    let mut child = VisualTestContext::from_window(receiver, cx);
    let offset = child.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
        origin - window.bounds().origin
    });
    child.run_until_parked();
    assert!(child.debug_bounds("toolbar-New session").is_none());
    assert!(child.debug_bounds("toolbar-More actions").is_none());
    #[cfg(target_os = "macos")]
    {
        let width = child.debug_bounds("workspace-titlebar").unwrap().size.width;
        for (index, key) in [
            "toolbar-Return to main window",
            "toolbar-Minimize",
            "toolbar-Enter fullscreen",
            "toolbar-Close and return",
        ]
        .into_iter()
        .enumerate()
        {
            let button = child.debug_bounds(key).unwrap();
            assert_eq!(button.size, size(px(32.), px(32.)));
            assert_eq!(button.left(), width - px(160. - 40. * index as f32));
            eprintln!("detached {key} {button:?}");
        }
    }
    // The 880px-wide child cannot cover this center-right owner point.
    let middle = offset + point(px(1080.), px(600.));
    let far = offset + point(px(2100.), px(-50.));
    for (cancel, release) in [
        (true, middle),
        (false, far),
        (false, point(px(-1.), px(-1.))),
        (false, point(px(250.), px(200.))),
    ] {
        child.simulate_mouse_down(tab, left, Default::default());
        child.simulate_mouse_move(middle, left, Default::default());
        if cancel {
            child.simulate_keystrokes("escape");
        }
        // A stale hover must not win over the actual release point.
        child.simulate_mouse_up(release, left, Default::default());
        child.run_until_parked();
        cx.read_entity(&workspace, |view, _| {
            assert!(view.detached.contains_key(&1));
            assert_eq!(view.tabs.len(), 1);
            assert!(matches!(view.groups[0].root(), Node::Pane(2)));
        });
        assert!(cx.windows().contains(&receiver));
    }
    child.simulate_mouse_down(tab, left, Default::default());
    child.simulate_mouse_move(middle, left, Default::default());
    child.simulate_mouse_up(middle, left, Default::default());
    child.run_until_parked();
    cx.read_entity(&workspace, |view, _| {
        assert_eq!(view.active, Some(1));
        assert_eq!(view.tabs.len(), 2);
        assert!(view.detached.is_empty());
        assert_eq!(view.current().unwrap().entity_id(), original);
        assert_eq!(view.groups.len(), 1);
        assert!(matches!(view.groups[0].root(), Node::Split {
            axis:Axis::Horizontal, first, second, ..
        } if **first==Node::Pane(2) && **second==Node::Pane(1)));
    });
    assert!(!cx.windows().contains(&receiver));
}

#[gpui::test]
fn documents_cold_start_waits_for_modal_and_never_launches_a_shell(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("run.sh"), "exit 1\n").unwrap();
    std::fs::write(dir.path().join("--flag"), "not a document").unwrap();
    let (workspace, cx) = workspace(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |w, cx| {
            // A modal may own focus before the main window has drawn.
            w.dialog = Some(Dialog::Settings);
            w.queue_documents(
                dir.path(),
                ["--flag".into(), "https://invalid/".into(), "run.sh".into()],
                window,
                cx,
            );
            assert!(w.page_ids().next().is_none());
        });
    });
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| assert_eq!(w.active, None));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, cx| {
        assert!(w.tabs.is_empty());
        assert_eq!(w.page_ids().count(), 1);
        assert!(w.notice.is_none());
        assert_eq!(
            w.active_editor().unwrap().read(cx).value().as_ref(),
            "exit 1\n"
        );
    });
}

#[gpui::test]
fn reconnect_rejects_an_edited_profile_and_keeps_the_old_tab(cx: &mut TestAppContext) {
    use std::{
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };
    use vibeshell_native_core::{AddServerSpec, SshFixture, Target};
    let fixture = SshFixture::new();
    let (workspace, cx) = workspace(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |view, cx| {
            view.backend = Ok(fixture.backend.clone());
            // Do not persist test workspace state.
            view.restore = Some(crate::snapshot::Snapshot {
                theme: "paper-white".into(),
                tabs: vec![],
                groups: vec![],
                detached: vec![],
                active: None,
            });
            view.launch(
                fixture.profile.name.clone(),
                Target::Saved(fixture.profile.id.clone()),
                window,
                cx,
            );
        });
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let wait = |cx: &mut VisualTestContext, name: &'static str| {
        while cx.debug_bounds(name).is_none() {
            assert!(Instant::now() < deadline, "missing {name}");
            std::thread::sleep(Duration::from_millis(5));
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
        }
    };
    wait(cx, "trust-and-connect");
    let old = cx.read_entity(&workspace, |view, _| view.current().unwrap().clone());
    let edit = fixture.backend.edit_profile(&fixture.profile.id).unwrap();
    fixture
        .backend
        .update_profile(
            edit,
            AddServerSpec {
                name: "Other server".into(),
                host: fixture.profile.host.clone(),
                username: fixture.profile.username.clone(),
                port: fixture.profile.port,
                auth_type: "password".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let click = |cx: &mut VisualTestContext, name: &'static str| {
        let bounds = cx.debug_bounds(name).unwrap();
        cx.simulate_click(bounds.center(), Default::default());
        cx.run_until_parked();
    };
    click(cx, "trust-and-connect");
    wait(cx, "reconnect-session");
    click(cx, "reconnect-session");
    cx.read_entity(&workspace, |w, cx| {
        assert_eq!(w.current(), Some(&old));
        assert!(old.read(cx).ended);
        assert!(w.notice.as_deref().is_some_and(|s| s.contains("changed")));
    });
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 0);
    assert!(fixture.backend.trusted_hosts().unwrap().is_empty());
}

#[gpui::test]
fn restore_unknown_and_changed_routes_requires_fresh_launcher_review(cx: &mut TestAppContext) {
    use crate::{
        layout::Node,
        snapshot::{SavedTab, Snapshot},
    };
    use std::sync::atomic::Ordering;
    use vibeshell_native_core::SshFixture;
    let fixture = SshFixture::new();
    let saved = Snapshot {
        theme: "paper-white".into(),
        tabs: vec![
            SavedTab {
                id: 1,
                remote_file: None,
                plugin: None,
                local_file: None,
                profile_id: Some(fixture.profile.id.clone()),
                route_revision: None,
            },
            SavedTab {
                id: 2,
                remote_file: None,
                plugin: None,
                local_file: None,
                profile_id: Some(fixture.profile.id.clone()),
                route_revision: Some([0; 32]),
            },
        ],
        active: Some(1),
        groups: vec![Node::Pane(1), Node::Pane(2)],
        detached: vec![],
    };
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Preferences {
            language: crate::i18n::Language::En,
            ..Preferences::default()
        });
        cx.set_global(Theme("paper-white".into()));
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(
            Ok(fixture.backend.clone()),
            None,
            Ok(Some(saved)),
            window,
            cx,
        )
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.run_until_parked();
    let bounds = cx.debug_bounds("dialog-confirm-Restore").unwrap();
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
    cx.read_entity(&workspace, |view, _| {
        assert!(view.dialog == Some(Dialog::Launcher));
        assert!(view.ssh);
        assert_eq!(view.profiles, [fixture.profile.clone()]);
        assert!(view.tabs.is_empty());
        assert!(
            view.notice
                .as_deref()
                .is_some_and(|s| s.contains("Skipped 2"))
        );
    });
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 0);
    assert!(fixture.backend.trusted_hosts().unwrap().is_empty());
}

#[track_caller]
fn chrome_click(cx: &mut VisualTestContext, key: &'static str) {
    let pos = cx
        .debug_bounds(key)
        .unwrap_or_else(|| panic!("missing {key}"))
        .center();
    cx.simulate_click(pos, Default::default());
    cx.run_until_parked();
}

#[gpui::test]
fn chrome_fixed_actions_and_history_across_widths(cx: &mut TestAppContext) {
    let (root, cx) = workspace(cx);
    let data = tempfile::tempdir().unwrap();
    let db = vibeshell_native_core::Backend::open_at(data.path()).unwrap();
    db.database()
        .record_history_action("user", "input", "fixture", "echo test", true)
        .unwrap();
    cx.update(|_, cx| {
        root.update(cx, |s, cx| {
            s.backend = Ok(db);
            cx.notify()
        })
    });
    for (width, height) in [(800., 600.), (1200., 800.)] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        let bar = cx.debug_bounds("workspace-titlebar").unwrap();
        assert_eq!(bar.size, size(px(width), px(48.)));
        let plus = cx.debug_bounds("toolbar-New session").unwrap();
        assert_eq!(plus.size, size(px(34.), px(34.)));
        let actions = [
            "toolbar-SFTP",
            "toolbar-Performance monitor",
            "toolbar-Command history",
            "toolbar-More actions",
        ];
        for (i, key) in actions.into_iter().enumerate() {
            let b = cx.debug_bounds(key).unwrap();
            assert_eq!(b.size, size(px(34.), px(34.)));
            #[cfg(target_os = "macos")]
            assert_eq!(b.left(), px(width - 156. + 38. * i as f32));
            eprintln!("width={width}: {key} {b:?}");
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(plus.left(), px(85.));
            for (key, x) in [
                ("toolbar-Close", 16.),
                ("toolbar-Minimize", 36.),
                ("toolbar-Enter fullscreen", 56.),
            ] {
                let b = cx.debug_bounds(key).unwrap();
                assert_eq!(b.size, size(px(12.), px(12.)));
                assert_eq!(b.left(), px(x));
                eprintln!("width={width}: {key} {b:?}");
            }
        }
        for key in &actions[..2] {
            chrome_click(cx, key);
            cx.read_entity(&root, |s, _| {
                assert!(s.dialog.is_none() && s.chrome_menu.is_none())
            });
        }
        cx.simulate_keystrokes("ctrl-shift-m");
        cx.run_until_parked();
        assert!(cx.debug_bounds("chrome-menu").is_some());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        chrome_click(cx, actions[2]);
        assert_eq!(
            cx.debug_bounds("history-sidebar").unwrap().size.width,
            px(320.)
        );
        eprintln!(
            "sidebar {:?}, close {:?}",
            cx.debug_bounds("history-sidebar"),
            cx.debug_bounds("close-history")
        );
        chrome_click(cx, "close-history");
        cx.read_entity(&root, |s, _| {
            assert!(!s.history_visible(), "{:?}", s.dialog)
        });
        assert!(cx.debug_bounds("history-sidebar").is_none());
        open_more(cx);
        for key in ["enter", "space"] {
            let menu = cx.debug_bounds("chrome-menu").unwrap();
            assert_eq!(menu.size, size(px(240.), px(216.)));
            assert!(cx.debug_bounds("desktop-services").is_none());
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert!(cx.debug_bounds("chrome-menu").is_none());
            cx.update(|w, cx| assert!(root.read(cx).more_focus.is_focused(w)));
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert!(cx.debug_bounds("chrome-menu").is_some());
        }
        cx.simulate_click(point(px(144.), px(110.)), Default::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("chrome-menu").is_none());
        open_more(cx);
        cx.simulate_keystrokes("home enter");
        cx.run_until_parked();
        assert!(cx.debug_bounds("chrome-menu").is_none());
        cx.read_entity(&root, |s, _| {
            assert!(s.dialog.is_none());
            assert_eq!(
                s.notice.as_deref(),
                Some("Select a connected SSH tab to manage tunnels.")
            );
        });
        open_more(cx);
        cx.simulate_keystrokes("home down enter");
        cx.run_until_parked();
        assert!(cx.debug_bounds("Add snippet").is_some());
        chrome_click(cx, "Close");
        cx.simulate_keystrokes("ctrl-shift-u");
        cx.run_until_parked();
        assert!(cx.debug_bounds("desktop-services").is_some());
        assert!(cx.debug_bounds("toolbar-Settings").is_none());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        chrome_click(cx, "toolbar-New session");
        cx.read_entity(&root, |s, _| assert_eq!(s.dialog, Some(Dialog::Launcher)));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
    }
}

#[gpui::test]
fn chrome_overflow_scroll_split_and_unpin(cx: &mut TestAppContext) {
    let (root, cx) = workspace(cx);
    cx.simulate_resize(size(px(800.), px(600.)));
    let dir = tempfile::tempdir().unwrap();
    let paths: Vec<_> = (1..=9)
        .map(|i| {
            let path = dir.path().join(format!("fixture-{i}.txt"));
            std::fs::write(&path, "untouched").unwrap();
            path
        })
        .collect();
    cx.update(|w, cx| root.update(cx, |s, cx| s.queue_local_paths(paths, w, cx)));
    cx.run_until_parked();
    let rail = cx.debug_bounds("workspace-tabs").unwrap();
    let pinned = cx.debug_bounds("toolbar-More actions").unwrap();
    assert!(rail.right() < pinned.left());
    let last = cx.debug_bounds("document-tab-9").unwrap();
    assert!(
        last.right() <= rail.right(),
        "active tab must scroll into view: {rail:?} {last:?}"
    );
    let scroll = |cx: &mut VisualTestContext, dy| {
        cx.simulate_event(gpui::ScrollEvent {
            position: rail.center(),
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        });
        cx.run_until_parked();
    };
    scroll(cx, -500.);
    assert!(cx.debug_bounds("toolbar-New session").unwrap().right() <= rail.right());
    scroll(cx, 3000.);
    assert!(cx.debug_bounds("document-tab-1").unwrap().left() >= rail.left());
    assert_eq!(pinned, cx.debug_bounds("toolbar-More actions").unwrap());
    let start = cx.debug_bounds("document-tab-1").unwrap().center();
    let end = point(px(4.), px(300.));
    cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(end, MouseButton::Left, Default::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
    cx.run_until_parked();
    assert_eq!(
        cx.debug_bounds("pane-caption-1").unwrap().size.height,
        px(34.)
    );
    chrome_click(cx, "pane-remove-1");
    assert!(cx.debug_bounds("pane-caption-1").is_none());
    cx.read_entity(&root, |s, _| {
        assert_eq!(s.page_order.len(), 9);
        assert_eq!(s.groups.len(), 9);
        assert_eq!(s.active, Some(9));
    });
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    cx.read_entity(&root, |s, _| assert_eq!(s.active, Some(1)));
    // The action on an inactive tab must not select or drag the tab.
    chrome_click(cx, "close-document-2");
    cx.read_entity(&root, |s, _| {
        assert_eq!(s.active, Some(1));
        assert!(!s.page_order.contains(&2));
        assert!(!s.dock.active() && !s.window_drag.armed());
    });
    cx.simulate_input("unsaved");
    cx.run_until_parked();
    chrome_click(cx, "close-document-1");
    cx.read_entity(&root, |s, _| {
        assert_eq!(s.active, Some(1));
        assert_eq!(s.documents.pending(), Some(1));
    });
}

#[gpui::test]
fn launcher_keyboard_geometry_and_category_memory(cx: &mut TestAppContext) {
    use gpui::Focusable;
    use vibeshell_native_core::{AddServerSpec, Backend};
    let tmp = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(tmp.path()).unwrap();
    backend
        .add_profile(AddServerSpec {
            host: "test.invalid".into(),
            name: "Fixture".into(),
            port: 2222,
            username: "ops".into(),
            group_name: Some("Lab".into()),
            tags: vec!["staging".into()],
            auth_type: "password".into(),
            ..Default::default()
        })
        .unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences {
            language: crate::i18n::Language::En,
            ..Default::default()
        });
        cx.set_global(crate::terminal::PreferenceStore(Ok(tmp.path().to_owned())));
    });
    let key = |cx: &mut VisualTestContext, key: &'static str| {
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
    };
    {
        let (ws, cx) =
            cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx));
        for (width, height, x, card_width, card_height) in [
            (800., 600., 24., 752., 504.),
            (1200., 800., 88., 1024., 704.),
        ] {
            cx.simulate_resize(size(px(width), px(height)));
            cx.run_until_parked();
            chrome_click(cx, "toolbar-New session");
            let bounds = cx.debug_bounds("launcher").unwrap();
            assert_eq!(bounds.origin, point(px(x), px(80.)));
            assert_eq!(bounds.size, size(px(card_width), px(card_height)));
            cx.update(|w, cx| {
                let s = ws.read(cx);
                assert!(s.search.focus_handle(cx).is_focused(w));
                assert!(s.tabs.is_empty() && !s.ssh && !s.grid);
            });
            cx.simulate_input("definitely-no-match");
            assert!(cx.debug_bounds("launcher-empty").is_some());
            key(cx, "escape");
            cx.update(|w, cx| assert!(ws.read(cx).launcher.plus.is_focused(w)));
        }
        key(cx, "enter");
        assert!(cx.debug_bounds("launcher").is_some());
        key(cx, "tab");
        key(cx, "tab");
        key(cx, "space");
        cx.read_entity(&ws, |s, _| assert!(s.grid));
        chrome_click(cx, "launcher-search");
        key(cx, "shift-tab");
        key(cx, "shift-tab");
        key(cx, "enter");
        cx.read_entity(&ws, |s, _| assert!(s.ssh));
        chrome_click(cx, "launcher-search");
        cx.simulate_input("staging");
        assert!(cx.debug_bounds("open-profile-0").is_some());
        chrome_click(cx, "remove-server-0");
        assert!(cx.debug_bounds("removal-panel").is_some());
        cx.read_entity(&ws, |s, _| assert_eq!(s.dialog, Some(Dialog::Launcher)));
        key(cx, "escape");
        cx.read_entity(&ws, |s, cx| {
            assert_eq!(s.dialog, Some(Dialog::Launcher));
            assert_eq!(s.search.read(cx).value().as_ref(), "staging");
            assert_eq!(s.profile_tags.group(&s.profiles[0].id), Some("Lab"));
            assert!(s.tabs.is_empty());
        });
        chrome_click(cx, "launcher-Coding Agent");
        assert!(cx.debug_bounds("agent-prompt").is_some());
        chrome_click(cx, "launcher-SSH");
        cx.read_entity(&ws, |s, cx| {
            assert_eq!(s.search.read(cx).value().as_ref(), "staging")
        });
        cx.simulate_click(point(px(12.), px(56.)), Default::default());
        cx.run_until_parked();
        cx.read_entity(&ws, |s, _| assert!(s.tabs.is_empty() && s.dialog.is_none()));
    }
    let (ws, cx) =
        cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx));
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    chrome_click(cx, "toolbar-New session");
    cx.read_entity(&ws, |s, cx| {
        assert!(s.tabs.is_empty() && s.ssh && s.grid);
        assert!(s.search.read(cx).value().is_empty());
    });
    for _ in 0..20 {
        key(cx, "tab");
        cx.update(|w, cx| assert!(!ws.read(cx).launcher.plus.is_focused(w)));
    }
    key(cx, "escape");
    assert!(backend.live_sessions().unwrap().is_empty());
}

#[gpui::test]
#[ignore = "isolated SHELL=/bin/sh, starts only the selected POSIX shell"]
fn launcher_chooses_the_displayed_shell(cx: &mut TestAppContext) {
    assert_eq!(std::env::var("SHELL").unwrap(), "/bin/sh");
    assert!(std::env::var_os("VIBESHELL_GPUI_DATA_DIR").is_some());
    let (ws, cx) = workspace(cx);
    chrome_click(cx, "toolbar-New session");
    cx.simulate_input("/bin/sh");
    cx.run_until_parked();
    assert!(cx.debug_bounds("open-profile-1").is_none());
    chrome_click(cx, "open-profile-0");
    cx.read_entity(&ws, |s, cx| {
        let session = s.current().unwrap().read(cx);
        let shell = session.selected_shell.as_ref().unwrap();
        assert_eq!((&*shell.id, &*shell.path), ("sh", "/bin/sh"));
        assert!(s.dialog.is_none() && s.tabs.len() == 1);
    });
}

#[gpui::test]
fn launcher_removal_keeps_the_filtered_list_and_button(cx: &mut TestAppContext) {
    use std::time::Duration;
    use vibeshell_native_core::{AddServerSpec, Backend};
    let tmp = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(tmp.path()).unwrap();
    for i in 0..26 {
        backend
            .add_profile(AddServerSpec {
                name: format!("Fixture {i:02}"),
                host: "host.invalid".into(),
                port: 22,
                username: "ops".into(),
                auth_type: "password".into(),
                tags: if i == 0 {
                    vec![]
                } else {
                    vec!["shared".into()]
                },
                ..Default::default()
            })
            .unwrap();
    }
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences {
            language: crate::i18n::Language::En,
            ..Default::default()
        });
    });
    let (ws, cx) =
        cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx));
    for (width, height, layout) in [(800., 600., "toolbar-List"), (1200., 800., "toolbar-Grid")] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        chrome_click(cx, "toolbar-New session");
        chrome_click(cx, "launcher-SSH");
        chrome_click(cx, layout);
        chrome_click(cx, "launcher-search");
        cx.simulate_input("shared");
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(950));
        cx.run_until_parked();
        assert!(cx.debug_bounds("open-profile-0").is_none());
        assert!(cx.debug_bounds("fresh-server-25").is_none());
        let scroll = |cx: &mut VisualTestContext, dy| {
            cx.simulate_event(gpui::ScrollEvent {
                position: point(px(260.), px(380.)),
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(dy))),
                ..Default::default()
            });
            cx.run_until_parked();
        };
        let start = cx.debug_bounds("remove-server-25").unwrap();
        scroll(cx, -4000.);
        let source = cx.debug_bounds("remove-server-25").unwrap();
        assert!(source.top() < start.top() && source.bottom() < px(height));
        let mut origin = None;
        for path in ["cancel", "escape", "close", "backdrop"] {
            cx.simulate_mouse_down(source.center(), MouseButton::Left, Default::default());
            let clicked = cx.update(|w, cx| w.focused(cx).unwrap());
            if let Some(previous) = &origin {
                assert_eq!(&clicked, previous);
            }
            origin = Some(clicked.clone());
            cx.simulate_mouse_up(source.center(), MouseButton::Left, Default::default());
            cx.run_until_parked();
            cx.update(|w, cx| {
                let s = ws.read(cx);
                assert_eq!(
                    s.launcher.removal_with_cancel_focused(w),
                    Some(s.profiles[25].id.as_str())
                );
            });
            let bounds = cx.debug_bounds("removal-panel").expect("Nested review");
            assert_eq!(bounds.size.width, px(416.));
            assert_eq!(bounds.center(), point(px(width / 2.), px(height / 2.)));
            let focus = |cx: &mut VisualTestContext| cx.update(|w, cx| w.focused(cx).unwrap());
            let cancel = focus(cx);
            assert_ne!(clicked, cancel);
            cx.simulate_keystrokes("tab");
            let delete = focus(cx);
            cx.simulate_keystrokes("tab");
            let close = focus(cx);
            assert!(cancel != delete && delete != close && close != cancel);
            cx.simulate_keystrokes("tab");
            assert_eq!(focus(cx), cancel);
            cx.simulate_keystrokes("shift-tab");
            assert_eq!(focus(cx), close);
            scroll(cx, 4000.);
            match path {
                "cancel" => chrome_click(cx, "removal-cancel"),
                "escape" => cx.simulate_keystrokes("escape"),
                "close" => chrome_click(cx, "removal-close"),
                _ => cx.simulate_click(point(px(10.), px(50.)), Default::default()),
            }
            cx.run_until_parked();
            assert!(cx.debug_bounds("removal-panel").is_none());
            assert_eq!(cx.debug_bounds("remove-server-25").unwrap(), source);
            assert_eq!(focus(cx), clicked);
            cx.read_entity(&ws, |s, cx| {
                assert_eq!(s.dialog, Some(Dialog::Launcher));
                assert_eq!(s.search.read(cx).value().as_ref(), "shared");
                assert!(s.ssh && s.tabs.is_empty());
            });
        }
        cx.simulate_keystrokes("escape");
        cx.update(|w, cx| assert!(ws.read(cx).launcher.plus.is_focused(w)));
    }
    chrome_click(cx, "toolbar-New session");
    chrome_click(cx, "edit-server-1");
    chrome_click(cx, "Remove server…");
    chrome_click(cx, "Keep server");
    assert!(cx.debug_bounds("profile-Name").is_some());
    cx.read_entity(&ws, |s, _| assert_eq!(s.dialog, Some(Dialog::AddProfile)));
    assert_eq!(backend.profiles().unwrap().len(), 26);
    assert!(backend.live_sessions().unwrap().is_empty());
}

#[gpui::test]
fn launcher_motion_staggers_cards_and_pauses_on_hover(cx: &mut TestAppContext) {
    use std::time::Duration;
    use vibeshell_native_core::{AddServerSpec, Backend};
    let tmp = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(tmp.path()).unwrap();
    for name in ["Alpha", "Beta", "Gamma"] {
        backend
            .add_profile(AddServerSpec {
                name: name.into(),
                host: "example.invalid".into(),
                port: 22,
                username: "demo".into(),
                auth_type: "password".into(),
                ..Default::default()
            })
            .unwrap();
    }
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("ink-black".into()));
        cx.set_reduce_motion(false);
    });
    let (_, cx) = cx.add_window_view(|w, cx| Workspace::new(Ok(backend), None, Ok(None), w, cx));
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-shift-o");
    cx.run_until_parked();
    let tick = |cx: &mut VisualTestContext, ms| {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.update(|w, cx| {
            w.simulate_next_frame(cx);
            w.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    };
    let position = |cx: &mut VisualTestContext| {
        [
            cx.debug_bounds("marquee-track").unwrap().left(),
            cx.debug_bounds("connection-card-0").unwrap().top(),
            cx.debug_bounds("connection-card-2").unwrap().top(),
        ]
    };
    let start = position(cx);
    tick(cx, 60);
    let entering = position(cx);
    assert!(
        entering[1] < start[1] && entering[2] == start[2],
        "{start:?} -> {entering:?}"
    );
    tick(cx, 940);
    let settled = position(cx);
    assert_eq!(start[1] - settled[1], px(26.));
    assert_eq!(start[2] - settled[2], px(26.));
    assert!(settled[0] < start[0], "{start:?} -> {settled:?}");
    cx.simulate_mouse_move(point(px(80.), px(150.)), None, Default::default());
    cx.run_until_parked();
    tick(cx, 1000);
    assert_eq!(settled, position(cx));
    cx.simulate_mouse_move(point(px(10.), px(60.)), None, Default::default());
    cx.run_until_parked();
    tick(cx, 1000);
    assert!(position(cx)[0] < settled[0]);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    chrome_click(cx, "toolbar-Grid");
    tick(cx, 10);
    let reduced = position(cx);
    assert_eq!(reduced[0], start[0]);
    tick(cx, 1000);
    assert_eq!(reduced, position(cx));
}

/// Seed only the disposable profile supplied by the test or capture.
pub(crate) fn seed_recording(
    backend: &vibeshell_native_core::Backend,
    root: &tempfile::TempDir,
    index: usize,
    end: Option<i64>,
) -> std::path::PathBuf {
    use vibeshell_native_core::storage::{Recording, SyncStatus};
    let session = "09afbb21-eddd-4d91-817e-30ac445dddee";
    let id = format!("ed1fab21-aadd-42b1-a222-fecb00aa44{index:02}");
    let dir = root
        .path()
        .canonicalize()
        .unwrap()
        .join("recordings")
        .join(session);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("1970-01-01_00-00-00_{id}.capture.log"));
    std::fs::File::create_new(&path).unwrap();
    backend
        .database()
        .recording_add(&mut Recording {
            id,
            session_id: session.into(),
            server_id: "fixture-private".into(),
            started_at: 0,
            ended_at: end,
            file_path: path.to_str().unwrap().into(),
            sync_status: SyncStatus::Local,
        })
        .unwrap();
    path
}
