//! Only the temporary profile database, GPUI clipboard and echo-only loopback.
use super::*;
use crate::{Theme, panels};
use gpui::{TestAppContext, VisualTestContext, size};
use std::time::{Duration, Instant};
use vibeshell_native_core::{SshFixture, Target};

#[track_caller]
fn wait(cx: &mut VisualTestContext, mut ready: impl FnMut(&mut VisualTestContext) -> bool) {
    let start = Instant::now();
    while !ready(cx) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timeout waiting for snippets"
        );
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(32));
        cx.run_until_parked();
    }
}
#[track_caller]
fn click(cx: &mut VisualTestContext, id: &'static str) {
    wait(cx, |cx| cx.debug_bounds(id).is_some());
    let rect = cx.debug_bounds(id).unwrap();
    assert!(rect.size.width > px(0.) && rect.size.height > px(0.));
    cx.simulate_click(rect.center(), Default::default());
    cx.run_until_parked();
}
fn setup<'a>(
    cx: &'a mut TestAppContext,
    b: &Backend,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (ws, cx) = cx.add_window_view(|w, cx| {
        Workspace::new(Ok(b.clone()), Some(cx.weak_entity()), Ok(None), w, cx)
    });
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    (ws, cx)
}

#[gpui::test]
fn snippets_from_toolbar_without_a_terminal(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    let db = b.database();
    let (_, cx) = setup(cx, &b);
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Snippets");
    click(cx, "Add snippet");
    for (id, text) in [
        ("snippet-Name", "Example"),
        ("snippet-command", "fixture text"),
        ("snippet-Category", "Demo"),
        ("snippet-Tags (comma)", "one, two"),
    ] {
        click(cx, id);
        cx.simulate_input(text);
        cx.run_until_parked();
    }
    click(cx, "Save snippet");
    let mut saved = db.snippet_list(None).unwrap().remove(0);
    assert_eq!(saved.name, "Example");
    assert_eq!(saved.command, "fixture text");
    assert_eq!(saved.tags, ["one", "two"]);
    assert!(cx.debug_bounds("snippet-review-0").is_none());
    click(cx, "snippet-category-0");
    click(cx, "snippet-copy-0");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("fixture text")
    );
    click(cx, "snippet-edit-0");
    click(cx, "snippet-Description");
    cx.simulate_input("new description");
    click(cx, "Save snippet");
    let fresh = db.snippet_list(None).unwrap().remove(0);
    assert_eq!(fresh.description, "new description");
    assert_eq!(fresh.id, saved.id);
    assert!(db.snippet_update_reviewed(&saved, Some(&saved)).is_err());
    assert!(db.snippet_delete_reviewed(&saved.id, Some(&saved)).is_err());
    click(cx, "snippet-Search");
    cx.simulate_input("missing");
    cx.run_until_parked();
    assert!(cx.debug_bounds("snippet-copy-0").is_none());
    click(cx, "Close");
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Snippets");
    click(cx, "snippet-delete-0");
    click(cx, "Cancel");
    assert_eq!(db.snippet_list(None).unwrap().len(), 1);
    click(cx, "snippet-delete-0");
    saved.command = "updated elsewhere".into();
    db.snippet_update(&saved).unwrap();
    click(cx, "Delete snippet");
    assert_eq!(
        db.snippet_list(None).unwrap()[0].command,
        "updated elsewhere"
    );
    click(cx, "Refresh");
    click(cx, "snippet-delete-0");
    click(cx, "Delete snippet");
    assert!(db.snippet_list(None).unwrap().is_empty());
}

#[gpui::test]
fn echoed_history_is_bound_to_the_route_and_inserts_without_enter(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let (ws, cx) = setup(cx, &f.backend);
    let launch = |cx: &mut VisualTestContext| {
        cx.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.launch(
                    f.profile.name.clone(),
                    Target::Saved(f.profile.id.clone()),
                    w,
                    cx,
                )
            })
        });
        cx.run_until_parked();
    };
    launch(cx);
    click(cx, "trust-and-connect");
    wait(cx, |cx| cx.debug_bounds("active-ssh-connected").is_some());
    let id = cx.read_entity(&ws, |w, cx| {
        w.current().unwrap().read(cx).connected.clone().unwrap()
    });
    let db = f.backend.database();
    for (origin, session, line) in [
        ("cli", &id, "other agent"),
        ("user", &id, "[input not echoed]"),
        ("user", &id, "[sensitive input omitted]"),
        (
            "user",
            &id,
            "[interactive input: final command unavailable]",
        ),
        ("user", &id, "two\nlines"),
    ] {
        db.record_history_action(origin, "input", session, line, true)
            .unwrap();
    }
    db.record_history_action("user", "input", "other-session", "wrong tab", true)
        .unwrap();
    cx.simulate_input("echo native-history");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    wait(cx, |_| {
        f.backend
            .recent_commands(&id)
            .is_ok_and(|v| v == ["echo native-history"])
    });
    launch(cx);
    wait(cx, |cx| cx.debug_bounds("active-ssh-connected").is_some());
    let current = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    let new_id = cx.read_entity(&current, |s, _| s.connected.clone().unwrap());
    assert_ne!(id, new_id);
    cx.simulate_keystrokes("ctrl-shift-h");
    cx.run_until_parked();
    click(cx, "history-review-0");
    click(cx, "Insert text");
    wait(cx, |cx| {
        cx.read_entity(&current, |s, cx| {
            s.terminal
                .read(cx)
                .visible_text_for_test()
                .contains("echo native-history")
        })
    });
    cx.read_entity(&current, |s, cx| {
        assert!(s.panel.is_none());
        assert_eq!(
            s.terminal
                .read(cx)
                .visible_text_for_test()
                .matches("native-history")
                .count(),
            1
        );
    });
    cx.simulate_input("-continued");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    wait(cx, |cx| {
        cx.read_entity(&current, |s, cx| {
            s.terminal
                .read(cx)
                .visible_text_for_test()
                .contains("-continued")
        })
    });
    wait(cx, |_| {
        db.activity_page(None, None, 10, true)
            .unwrap()
            .iter()
            .any(|i| i.event.session_id.as_deref() == Some(&new_id))
    });
    assert_eq!(
        f.backend.recent_commands(&new_id).unwrap(),
        ["echo native-history-continued", "echo native-history"]
    );
    assert!(
        db.history_list(&f.profile.id, None, false, 10)
            .unwrap()
            .is_empty()
    );
}

#[gpui::test]
fn reviewed_insert_requires_the_same_live_tab_and_current_record(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let db = f.backend.database();
    let mut snippet = CommandSnippet {
        id: String::new(),
        name: "Test".into(),
        command: "marker-A".into(),
        category: String::new(),
        description: String::new(),
        tags: vec![],
        created_at: 0,
        updated_at: 0,
    };
    db.snippet_add(&mut snippet).unwrap();
    let (ws, cx) = setup(cx, &f.backend);
    let launch = |cx: &mut VisualTestContext| {
        cx.update(|w, cx| {
            ws.update(cx, |view, cx| {
                view.launch(
                    f.profile.name.clone(),
                    Target::Saved(f.profile.id.clone()),
                    w,
                    cx,
                )
            })
        });
        cx.run_until_parked();
    };
    launch(cx);
    click(cx, "trust-and-connect");
    wait(cx, |cx| cx.debug_bounds("active-ssh-connected").is_some());
    let first = cx.read_entity(&ws, |w, _| w.active.unwrap());
    let panel = cx.read_entity(&ws, |w, cx| w.current().unwrap().read(cx).panels.clone());
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Snippets");
    click(cx, "snippet-review-0");
    assert!(cx.debug_bounds("Insert text").is_some());
    launch(cx);
    wait(cx, |cx| cx.debug_bounds("active-ssh-connected").is_some());
    cx.read_entity(&panel, |p, _| assert!(p.snippets.review.is_none()));
    cx.update(|win, cx| ws.update(cx, |w, cx| w.activate(first, win, cx)));
    cx.run_until_parked();
    click(cx, "snippet-review-0");
    snippet.command = "changed externally".into();
    db.snippet_update(&snippet).unwrap();
    click(cx, "Insert text");
    cx.read_entity(&panel, |p, _| {
        assert!(p.snippets.notice.as_ref().unwrap().contains("changed"))
    });
    snippet.command = "multi\nline".into();
    db.snippet_update(&snippet).unwrap();
    click(cx, "Refresh");
    click(cx, "snippet-review-0");
    click(cx, "Insert text");
    cx.read_entity(&panel, |p, _| {
        assert!(
            p.snippets
                .notice
                .as_ref()
                .unwrap()
                .contains("single printable line")
        )
    });
    snippet.command = "marker-B".into();
    db.snippet_update(&snippet).unwrap();
    click(cx, "Refresh");
    click(cx, "snippet-review-0");
    click(cx, "Insert text");
    let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    wait(cx, |cx| {
        cx.read_entity(&session, |s, cx| {
            s.terminal
                .read(cx)
                .visible_text_for_test()
                .contains("marker-B")
        })
    });
    cx.read_entity(&session, |s, cx| {
        assert!(s.panel.is_none());
        let text = s.terminal.read(cx).visible_text_for_test();
        assert!(
            !text.contains("marker-A")
                && !text.contains("changed externally")
                && !text.contains("multi")
        );
        assert_eq!(text.matches("marker-B").count(), 1);
    });
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Snippets");
    click(cx, "snippet-review-0");
    session.update(cx, |s, cx| s.stop_agent_for_handoff(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("Insert text").is_none());
    cx.read_entity(&panel, |p, _| {
        assert!(p.snippets.review.is_none() && p.snippets.target.is_none())
    });
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Snippets");
    click(cx, "snippet-review-0");
    cx.read_entity(&session, |s, _| s.disconnect_for_test());
    wait(cx, |cx| cx.read_entity(&session, |s, _| s.ended));
    cx.read_entity(&panel, |p, _| {
        assert!(p.snippets.review.is_none() && p.snippets.target.is_none())
    });
    assert!(cx.debug_bounds("Insert text").is_none());
}

#[gpui::test]
fn inline_completion_uses_the_real_pty_echo_and_never_submits(cx: &mut TestAppContext) {
    let f = SshFixture::with_prompt(true);
    let (ws, cx) = setup(cx, &f.backend);
    // Unlike the detached panel harness, the main window owns the launcher.
    ws.update(cx, |s, _| s.owner = None);
    cx.update(|w, cx| {
        w.activate_window();
        ws.update(cx, |s, cx| {
            s.launch(
                f.profile.name.clone(),
                Target::Saved(f.profile.id.clone()),
                w,
                cx,
            )
        });
    });
    click(cx, "trust-and-connect");
    let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    let term = cx.read_entity(&session, |s, _| s.terminal.clone());
    let visible =
        |cx: &mut VisualTestContext| cx.read_entity(&term, |t, _| t.visible_text_for_test());
    let suffix = |cx: &mut VisualTestContext| {
        cx.read_entity(&term, |t, _| t.suggestion_for_test().map(str::to_owned))
    };
    wait(cx, |cx| visible(cx).contains("fixture $"));
    cx.simulate_input("git ch");
    wait(cx, |cx| suffix(cx).as_deref() == Some("eckout"));
    assert!(!visible(cx).contains("checkout"));
    cx.simulate_keystrokes("ctrl-space down");
    assert_eq!(suffix(cx).as_deref(), Some("erry-pick"));
    cx.simulate_keystrokes("tab");
    wait(cx, |cx| visible(cx).contains("git cherry-pick"));
    assert_eq!(visible(cx).matches("fixture $").count(), 1);
    assert!(suffix(cx).is_none());
    cx.simulate_input(" 中文");
    wait(cx, |cx| visible(cx).contains("git cherry-pick 中文"));
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| visible(cx).matches("fixture $").count() == 2);
    cx.simulate_input("git cherry-pick 中");
    wait(cx, |cx| suffix(cx).as_deref() == Some("文"));
    cx.simulate_keystrokes("escape");
    assert!(suffix(cx).is_none());
    cx.simulate_keystrokes("ctrl-space right");
    wait(cx, |cx| {
        visible(cx).matches("git cherry-pick 中文").count() == 2
    });
    assert_eq!(visible(cx).matches("fixture $").count(), 2);
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| visible(cx).matches("fixture $").count() == 3);
    cx.simulate_input("gi");
    wait(cx, |cx| suffix(cx).is_some());
    cx.update(|w, cx| ws.update(cx, |s, cx| s.show_launcher(true, w, cx)));
    cx.run_until_parked();
    assert!(suffix(cx).is_none());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(suffix(cx).is_none());
    cx.simulate_keystrokes("ctrl-space");
    assert!(suffix(cx).is_some());
    term.update(cx, |t, cx| t.set_suggestions(false, cx));
    cx.simulate_keystrokes("right");
    assert!(suffix(cx).is_none());
    // A disabled terminal must pass Right to the PTY. The fixture echoes
    // the actual escape sequence, moving the cursor back to the shell end.
    cx.simulate_input("!");
    wait(cx, |cx| visible(cx).ends_with("gi !"));
    assert_eq!(f.auth.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[gpui::test]
fn edited_snippet_is_recorded_without_enter_even_on_peer_loss(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let f = SshFixture::with_prompt(true);
    let backend = f.backend.clone();
    let (ws, cx) = setup(cx, &backend);
    cx.update(|window, cx| {
        ws.update(cx, |w, cx| {
            w.launch(
                f.profile.name.clone(),
                Target::Saved(f.profile.id.clone()),
                window,
                cx,
            )
        })
    });
    let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    wait(cx, |cx| cx.debug_bounds("trust-and-connect").is_some());
    cx.read_entity(&session, |s, _| {
        assert!(s.challenge.as_ref().unwrap().contains(&f.fingerprint))
    });
    click(cx, "trust-and-connect");
    let echoed = |cx: &VisualTestContext, text: &str| {
        cx.read_entity(&session, |s, cx| {
            s.terminal.read(cx).visible_text_for_test().contains(text)
        })
    };
    wait(cx, |cx| echoed(cx, "fixture $"));
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Recordings");
    click(cx, "Record SSH output");
    click(cx, "Start recording");
    wait(cx, |cx| cx.debug_bounds("Stop recording").is_some());
    click(cx, "Close");
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Snippets");
    click(cx, "Add snippet");
    click(cx, "snippet-Name");
    cx.simulate_input("Echo check");
    click(cx, "snippet-command");
    cx.simulate_input("before");
    click(cx, "Save snippet");
    click(cx, "snippet-edit-0");
    click(cx, "snippet-command");
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    cx.simulate_input("after");
    click(cx, "Save snippet");
    assert_eq!(
        backend.database().snippet_list(None).unwrap()[0].command,
        "after"
    );
    click(cx, "snippet-review-0");
    click(cx, "Insert text");
    wait(cx, |cx| echoed(cx, "after"));
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Snippets");
    click(cx, "snippet-delete-0");
    click(cx, "Delete snippet");
    assert!(backend.database().snippet_list(None).unwrap().is_empty());
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
    let _root = f.disconnect_peer();
    wait(cx, |cx| cx.read_entity(&session, |s, _| s.ended));
    assert!(cx.debug_bounds("recording-indicator").is_none());
    let log = backend.database().recording_list(None).unwrap().remove(0);
    assert!(log.ended_at.is_some());
    assert_eq!(std::fs::read(&log.file_path).unwrap(), b"after");
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Recordings");
    click(cx, "recording-view-0");
    click(cx, "Back to recordings");
    click(cx, "recording-delete-0");
    click(cx, "Delete log");
    wait(cx, |_| {
        backend.database().recording_list(None).unwrap().is_empty()
    });
    assert!(!std::path::Path::new(&log.file_path).exists());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Panels {
    pub(in crate::panels) fn capture_snippet_form(
        &mut self,
        backend: Backend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.snippets.backend = Some(backend);
        self.snippets.form = Some(Form::new(None, window, cx));
    }
}
