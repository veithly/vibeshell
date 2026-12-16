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
        assert!(w.tabs.is_empty() && w.groups.is_empty());
        assert_eq!(w.page_ids().collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(w.active, Some(2));
        assert_eq!(
            w.active_editor().unwrap().read(cx).value().as_ref(),
            "beta\n"
        );
        assert!(w.notice.as_deref().is_some_and(|s| s.contains("1 skipped")));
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
                profile_id: Some(fixture.profile.id.clone()),
                route_revision: None,
            },
            SavedTab {
                id: 2,
                profile_id: Some(fixture.profile.id.clone()),
                route_revision: Some([0; 32]),
            },
        ],
        active: Some(1),
        groups: vec![Node::Pane(1), Node::Pane(2)],
    };
    cx.update(|cx| {
        panels::init(cx);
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
