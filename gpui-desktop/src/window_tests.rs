//! Cold-start and close paths exercised through real GPUI test windows.
//! PTY cases must be named explicitly with a disposable HOME and profile.
use crate::{
    Dialog, Theme, Workspace,
    layout::{Axis, Node},
    panels,
    snapshot::{self, DetachedWindow, SavedTab, Snapshot, WindowGeometry},
    terminal::Preferences,
};
use gpui::prelude::*;
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use std::{
    fs,
    time::{Duration, Instant},
};
use vibeshell_native_core::{Backend, SshFixture, Target};

mod chrome_actions;
mod connections;
mod plugin_restore;

fn local(id: u64) -> SavedTab {
    SavedTab {
        id,
        profile_id: None,
        route_revision: None,
        local_file: None,
        remote_file: None,
        plugin: None,
    }
}
fn child(id: u64) -> DetachedWindow {
    DetachedWindow {
        id,
        tabs: vec![local(id)],
        active: Some(id),
        groups: vec![Node::Pane(id)],
        geometry: None,
    }
}
fn layout() -> Snapshot {
    Snapshot {
        theme: "paper-white".into(),
        tabs: vec![],
        active: None,
        groups: vec![],
        detached: vec![child(9)],
    }
}
fn mount(
    cx: &mut TestAppContext,
    b: Backend,
    saved: Option<Snapshot>,
) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences {
            remember_local_files: true,
            remember_remote_files: true,
            language: crate::i18n::Language::En,
            ..Default::default()
        });
    });
    let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(Ok(b), None, Ok(saved), w, cx));
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    (ws, cx)
}
#[track_caller]
fn wait(cx: &mut VisualTestContext, mut ready: impl FnMut(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !ready(cx) {
        assert!(Instant::now() < deadline, "GPUI did not settle");
        std::thread::sleep(Duration::from_millis(10));
        cx.executor().advance_clock(Duration::from_millis(40));
        cx.run_until_parked();
    }
}
#[track_caller]
fn click(cx: &mut VisualTestContext, name: &'static str) {
    wait(cx, |cx| cx.debug_bounds(name).is_some());
    let pos = cx.debug_bounds(name).unwrap().center();
    cx.simulate_click(pos, Default::default());
    cx.run_until_parked();
}
fn detach(cx: &mut VisualTestContext) -> (Entity<Workspace>, VisualTestContext) {
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Open in a separate window");
    acknowledge(cx)
}
fn acknowledge(cx: &mut VisualTestContext) -> (Entity<Workspace>, VisualTestContext) {
    let main = cx.update(|w, _| w.window_handle());
    let other = cx.windows().into_iter().find(|h| *h != main).unwrap();
    acknowledge_window(cx, other)
}
fn acknowledge_window(
    cx: &mut VisualTestContext,
    other: gpui::AnyWindowHandle,
) -> (Entity<Workspace>, VisualTestContext) {
    let mut child = VisualTestContext::from_window(other, cx);
    let target = child.update(|w, cx| {
        w.simulate_next_frame(cx);
        w.draw(cx).clear(cx);
        w.root::<Workspace>().unwrap().unwrap()
    });
    child.run_until_parked();
    (target, child)
}
fn listen_for_files(
    cx: &mut VisualTestContext,
    incoming: async_channel::Receiver<std::path::PathBuf>,
) {
    cx.update(|window, cx| {
        crate::native::init_menus(cx);
        let main = window.window_handle().downcast::<Workspace>().unwrap();
        cx.spawn(async move |cx| crate::native::receive_files(main, incoming, cx).await)
            .detach();
    });
    cx.run_until_parked();
}

fn file_url(path: &std::path::Path) -> String {
    url::Url::from_file_path(path).unwrap().into()
}

#[gpui::test]
fn native_open_repeated_cold_events_leave_room_for_next_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [a, b] = ["a.txt", "b.txt"].map(|name| dir.path().join(name));
    fs::write(&a, "one").unwrap();
    fs::write(&b, "two").unwrap();
    let (mut send, rx) = crate::native::file_events();
    send(vec![file_url(&a); 128]);
    send(vec![file_url(&b)]);
    let (ws, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), None);
    listen_for_files(cx, rx);
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order, [1, 2]);
        assert_eq!(s.active_editor().unwrap().read(cx).value().as_ref(), "two");
    });
}

#[gpui::test]
fn native_open_picker_overrides_earlier_batch_for_input_and_save(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [a, b] = ["a.txt", "b.txt"].map(|name| dir.path().join(name));
    fs::write(&a, "AAA").unwrap();
    fs::write(&b, "BBB").unwrap();
    let (ws, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), None);
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    cx.dispatch_action(crate::native::OpenFiles);
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    send(vec![file_url(&a), file_url(&b)]);
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| {
        assert!(s.page_order.is_empty() && s.opening_files())
    });
    cx.simulate_path_prompt_response(|_| Some(vec![a.clone()]));
    cx.run_until_parked();
    cx.simulate_input("edit-");
    cx.run_until_parked();
    assert_eq!(fs::read(&a).unwrap(), b"AAA");
    assert_eq!(fs::read(&b).unwrap(), b"BBB");
    cx.dispatch_action(crate::native::SaveFile);
    wait(cx, |cx| {
        cx.read_entity(&ws, |s, _| s.documents.pending().is_none())
    });
    assert_eq!(
        (fs::read(&a).unwrap(), fs::read(&b).unwrap()),
        (b"edit-AAA".to_vec(), b"BBB".to_vec())
    );
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.page_order, [1, 2]);
        assert_eq!(s.active, Some(1));
    });
}

#[gpui::test]
fn native_open_picker_cancel_and_last_valid_choice(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [a, b, missing] = ["a.txt", "b.txt", "missing.txt"].map(|name| dir.path().join(name));
    fs::write(&a, "AAA").unwrap();
    fs::write(&b, "BBB").unwrap();
    let (ws, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), None);
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    for (choice, expected) in [
        (None, 2),
        (Some(vec![b.clone(), a.clone(), missing.clone()]), 1),
        (Some(vec![missing.clone()]), 2),
    ] {
        cx.dispatch_action(crate::native::OpenFiles);
        cx.run_until_parked();
        send(vec![file_url(&a), file_url(&b), file_url(&a)]);
        cx.run_until_parked();
        cx.simulate_path_prompt_response(|_| choice);
        cx.run_until_parked();
        cx.read_entity(&ws, |s, _| {
            assert_eq!(s.page_order, [1, 2]);
            assert_eq!(s.active, Some(expected));
        });
    }
}

#[cfg(unix)]
#[gpui::test]
fn native_open_picker_reuses_dirty_alias_in_full_queue(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [a, alias, b, over] =
        ["a.txt", "alias.txt", "b.txt", "over.txt"].map(|name| dir.path().join(name));
    fs::write(&a, "AAA").unwrap();
    fs::write(&b, "BBB").unwrap();
    fs::write(&over, "not admitted").unwrap();
    std::os::unix::fs::symlink(&a, &alias).unwrap();
    let (ws, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), None);
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    send(vec![file_url(&a)]);
    cx.run_until_parked();
    let editor = cx.read_entity(&ws, |s, _| s.active_editor().unwrap().entity_id());
    cx.simulate_input("keep-");
    cx.run_until_parked();
    cx.dispatch_action(crate::native::OpenFiles);
    cx.run_until_parked();
    // Skipped inputs must not shift the selection onto the next valid file.
    let mut batch: Vec<_> = (0..crate::documents::MAX_FILES - 2)
        .map(|i| file_url(&dir.path().join(format!("missing-{i}"))))
        .collect();
    batch.extend([file_url(&alias), file_url(&b)]);
    send(batch);
    cx.run_until_parked();
    cx.simulate_path_prompt_response(|_| Some(vec![over.clone(), alias.clone()]));
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order, [1, 2]);
        assert_eq!(s.active, Some(1));
        assert_eq!(s.active_editor().unwrap().entity_id(), editor);
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "keep-AAA"
        );
    });
    cx.simulate_input("edit-");
    cx.run_until_parked();
    assert_eq!(fs::read(&a).unwrap(), b"AAA");
    cx.dispatch_action(crate::native::SaveFile);
    wait(cx, |v| {
        v.read_entity(&ws, |s, _| s.documents.pending().is_none())
    });
    assert_eq!(fs::read(&a).unwrap(), b"keep-edit-AAA");
    assert_eq!(fs::read(&b).unwrap(), b"BBB");
    assert_eq!(fs::read(&over).unwrap(), b"not admitted");
}

#[gpui::test]
fn native_open_picker_does_not_override_later_arrivals_during_review(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [a, b, later] = ["a.txt", "b.txt", "later.txt"].map(|name| dir.path().join(name));
    fs::write(&a, "AAA").unwrap();
    fs::write(&b, "BBB").unwrap();
    fs::write(&later, "later").unwrap();
    let (ws, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), None);
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    cx.dispatch_action(crate::native::OpenFiles);
    cx.run_until_parked();
    send(vec![file_url(&a), file_url(&b)]);
    cx.run_until_parked();
    cx.update(|_, cx| {
        ws.update(cx, |s, cx| {
            s.dialog = Some(Dialog::Services);
            cx.notify();
        })
    });
    cx.simulate_path_prompt_response(|_| Some(vec![a.clone()]));
    cx.run_until_parked();
    send(vec![file_url(&later)]);
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| assert!(s.page_order.is_empty()));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order, [1, 2, 3]);
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "later"
        );
    });
}

#[gpui::test]
fn native_open_picker_reuses_dirty_child(cx: &mut TestAppContext) {
    check_picker_split(cx, false);
}

#[gpui::test]
fn native_open_picker_reuses_dirty_returned_split(cx: &mut TestAppContext) {
    check_picker_split(cx, true);
}

fn check_picker_split(cx: &mut TestAppContext, hand_back: bool) {
    let dir = tempfile::tempdir().unwrap();
    let saved = local_split(dir.path());
    let [five, seven] = [5, 7].map(|id| dir.path().join(format!("page-{id}.txt")));
    let (ws, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), Some(saved));
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 2);
    let (target, mut child) = acknowledge(cx);
    child.update(|w, _| w.activate_window());
    click(&mut child, "document-tab-5");
    let editor = child.read_entity(&target, |s, _| s.active_editor().unwrap().entity_id());
    child.simulate_input("keep-");
    child.run_until_parked();
    click(&mut child, "document-tab-7");
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    cx.dispatch_action(crate::native::OpenFiles);
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    for path in [&five, &seven] {
        send(vec![file_url(path)]);
        cx.run_until_parked();
    }
    if hand_back {
        assert!(child.simulate_close());
        child.update(|w, _| w.remove_window());
        cx.run_until_parked();
        cx.read_entity(&ws, |s, _| assert_eq!(s.active, Some(7)));
    }
    cx.simulate_path_prompt_response(|_| Some(vec![five.clone()]));
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| assert_eq!(s.snapshot(cx).file_count(), 2));
    let (owner, view) = if hand_back {
        (ws, cx)
    } else {
        (target, &mut child)
    };
    view.read_entity(&owner, |s, cx| {
        assert_eq!(cx.active_window(), Some(s.window_handle));
        assert_eq!(s.page_order, [7, 5]);
        assert_eq!(s.active, Some(5));
        assert_eq!(s.documents.pending(), Some(5));
        assert_eq!(s.active_editor().unwrap().entity_id(), editor);
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "keep-file 5"
        );
    });
    view.simulate_input("edit-");
    view.run_until_parked();
    assert_eq!(fs::read(&five).unwrap(), b"file 5");
    assert_eq!(fs::read(&seven).unwrap(), b"file 7");
    view.dispatch_action(crate::native::SaveFile);
    wait(view, |v| {
        v.read_entity(&owner, |s, _| s.documents.pending().is_none())
    });
    assert_eq!(fs::read(&five).unwrap(), b"keep-edit-file 5");
    assert_eq!(fs::read(&seven).unwrap(), b"file 7");
}

#[derive(Clone, Copy, PartialEq)]
enum ReturnRequest {
    None,
    Existing,
    New,
}

#[gpui::test]
fn native_open_owner_review_survives_return_without_request(cx: &mut TestAppContext) {
    check_owner_review(cx, ReturnRequest::None);
}

#[gpui::test]
fn native_open_owner_review_defers_returned_editor_until_trust(cx: &mut TestAppContext) {
    check_owner_review(cx, ReturnRequest::Existing);
}

#[gpui::test]
fn native_open_owner_review_defers_new_read_until_cancel(cx: &mut TestAppContext) {
    check_owner_review(cx, ReturnRequest::New);
}

fn launch_main_review(
    cx: &mut VisualTestContext,
    ws: &Entity<Workspace>,
    fixture: &SshFixture,
) -> Entity<crate::Session> {
    cx.update(|w, cx| {
        w.activate_window();
        ws.update(cx, |s, cx| {
            s.launch(
                fixture.profile.name.clone(),
                Target::Saved(fixture.profile.id.clone()),
                w,
                cx,
            )
        });
    });
    wait(cx, |v| v.debug_bounds("trust-and-connect").is_some());
    cx.read_entity(ws, |s, _| s.current().unwrap().clone())
}

#[gpui::test]
fn detaching_the_active_ssh_tab_leaves_the_main_terminal_typeable(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let (ws, cx) = mount(cx, f.backend.clone(), None);
    let first = launch_main_review(cx, &ws, &f);
    assert!(cx.read_entity(&first, |s, _| {
        s.challenge.as_ref().unwrap().ends_with(&f.fingerprint)
    }));
    click(cx, "trust-and-connect");
    let text = |cx: &mut VisualTestContext, tab: &Entity<crate::Session>| {
        cx.read_entity(tab, |s, cx| s.terminal.read(cx).visible_text_for_test())
    };
    wait(cx, |cx| text(cx, &first) == "pty:80x24");
    cx.simulate_keystrokes("ctrl-shift-o");
    click(cx, "fresh-server-0");
    let second = cx.read_entity(&ws, |s, _| s.current().unwrap().clone());
    assert_ne!(first, second);
    wait(cx, |cx| text(cx, &second) == "pty:80x24");
    let (_, mut child) = detach(cx);
    child.update(|w, _| w.activate_window());
    child.run_until_parked();
    child.simulate_input("child");
    wait(&mut child, |cx| text(cx, &second).ends_with("child"));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    cx.simulate_input("main");
    wait(cx, |cx| text(cx, &first).ends_with("main"));
    assert!(child.simulate_close());
    child.update(|w, _| w.remove_window());
    cx.run_until_parked();
    cx.simulate_input("back");
    wait(cx, |cx| text(cx, &second) == "pty:80x24childback");
    assert_eq!(text(cx, &first), "pty:80x24main");
    assert_eq!(f.auth.load(std::sync::atomic::Ordering::SeqCst), 2);
}

fn check_owner_review(cx: &mut TestAppContext, request: ReturnRequest) {
    use std::sync::atomic::Ordering;
    let fixture = SshFixture::new();
    let dir = tempfile::tempdir().unwrap();
    let saved = local_split(dir.path());
    let new = dir.path().join("new.txt");
    fs::write(&new, "before decision").unwrap();
    let (ws, cx) = mount(cx, fixture.backend.clone(), Some(saved.clone()));
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 2);
    let (target, mut child) = acknowledge(cx);
    click(&mut child, "document-tab-5");
    let editor = child.read_entity(&target, |s, _| s.active_editor().unwrap().entity_id());
    click(&mut child, "document-tab-7");
    let session = launch_main_review(cx, &ws, &fixture);
    let focus = cx.update(|w, cx| w.focused(cx).expect("review has keyboard focus"));
    match request {
        ReturnRequest::Existing => send(vec![file_url(&dir.path().join("page-5.txt"))]),
        ReturnRequest::New => send(vec![file_url(&new)]),
        ReturnRequest::None => {}
    }
    cx.run_until_parked();
    assert!(child.simulate_close());
    child.update(|w, _| w.remove_window());
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(cx.active_window(), Some(s.window_handle));
        assert_eq!(s.current(), Some(&session));
        assert!(session.read(cx).challenge.is_some());
        assert_eq!(s.page_order, [1, 7, 5]);
        assert_eq!(s.snapshot(cx).groups[1], saved.detached[0].groups[0]);
        assert!(!s.opening_files());
    });
    assert!(cx.debug_bounds("trust-and-connect").is_some());
    assert!(cx.update(|w, _| focus.is_focused(w)));
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.sftp_counts(), (0, 0, 0));
    fs::write(&new, "after return before decision").unwrap();
    let trust = request == ReturnRequest::Existing;
    click(
        cx,
        if trust {
            "trust-and-connect"
        } else {
            "cancel-host-review"
        },
    );
    wait(cx, |v| {
        v.read_entity(&session, |s, _| {
            s.challenge.is_none()
                && if trust {
                    s.connected.is_some()
                } else {
                    s.ended
                }
        })
    });
    cx.read_entity(&ws, |s, cx| match request {
        ReturnRequest::None => assert_eq!(s.current(), Some(&session)),
        ReturnRequest::Existing => {
            assert_eq!(s.active, Some(5));
            assert_eq!(s.active_editor().unwrap().entity_id(), editor);
        }
        ReturnRequest::New => {
            assert_eq!(s.page_order, [1, 7, 5, 2]);
            assert_eq!(
                s.active_editor().unwrap().read(cx).value().as_ref(),
                "after return before decision"
            );
        }
    });
    click(cx, "document-tab-7");
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| assert_eq!(s.active, Some(7)));
    assert_eq!(fixture.auth.load(Ordering::SeqCst), usize::from(trust));
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.sftp_counts(), (0, 0, 0));
}

#[gpui::test]
fn native_open_return_ignores_an_unrelated_background_challenge(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let fixture = SshFixture::new();
    let dir = tempfile::tempdir().unwrap();
    let saved = local_split(dir.path());
    let main = dir.path().join("main.txt");
    fs::write(&main, "main").unwrap();
    let (ws, cx) = mount(cx, fixture.backend.clone(), Some(saved.clone()));
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 2);
    let (_, mut child) = acknowledge(cx);
    send(vec![file_url(&main)]);
    cx.run_until_parked();
    let session = launch_main_review(cx, &ws, &fixture);
    click(cx, "document-tab-1");
    assert!(child.simulate_close());
    child.update(|w, _| w.remove_window());
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.active, Some(7));
        assert_eq!(s.snapshot(cx).groups[2], saved.detached[0].groups[0]);
        assert!(session.read(cx).challenge.is_some());
    });
    send(vec![file_url(&dir.path().join("page-5.txt"))]);
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.active, Some(5));
        assert!(session.read(cx).challenge.is_some());
    });
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.sftp_counts(), (0, 0, 0));
}

#[gpui::test]
fn native_open_busy_child_resumes_once(cx: &mut TestAppContext) {
    check_busy_child(cx, false);
}

#[gpui::test]
fn native_open_busy_child_returns_before_dismissal(cx: &mut TestAppContext) {
    check_busy_child(cx, true);
}

fn check_busy_child(cx: &mut TestAppContext, close: bool) {
    let dir = tempfile::tempdir().unwrap();
    let saved = local_split(dir.path());
    let five = dir.path().join("page-5.txt");
    let (ws, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), Some(saved));
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 2);
    let (sub, mut child) = acknowledge(cx);
    child.update(|w, _| w.activate_window());
    click(&mut child, "document-tab-5");
    let editor = child.read_entity(&sub, |s, _| s.active_editor().unwrap().entity_id());
    child.simulate_input("keep");
    child.run_until_parked();
    click(&mut child, "document-tab-7");
    child.dispatch_action(crate::native::Settings);
    child.run_until_parked();
    for _ in 0..2 {
        send(vec![file_url(&five)]);
        cx.run_until_parked();
        child.read_entity(&sub, |s, _| {
            assert_eq!(s.dialog, Some(Dialog::Settings));
            assert_eq!(s.active, Some(7));
        });
    }
    cx.read_entity(&ws, |s, _| {
        assert!(s.page_order.is_empty() && !s.opening_files())
    });
    fs::write(&five, "changed while waiting").unwrap();
    let (target, view) = if close {
        assert!(child.simulate_close());
        child.update(|w, _| w.remove_window());
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        (ws, cx)
    } else {
        child.simulate_keystrokes("escape");
        child.run_until_parked();
        (sub, &mut child)
    };
    view.read_entity(&target, |s, cx| {
        assert_eq!(s.dialog, None);
        assert_eq!(s.page_order, [7, 5]);
        assert_eq!(s.active, Some(5));
        assert_eq!(s.documents.pending(), Some(5));
        assert_eq!(s.active_editor().unwrap().entity_id(), editor);
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "keepfile 5"
        );
    });
    click(view, "document-tab-7");
    view.dispatch_action(crate::native::Settings);
    view.run_until_parked();
    view.simulate_keystrokes("escape");
    view.executor().advance_clock(Duration::from_secs(2));
    view.run_until_parked();
    view.read_entity(&target, |s, _| assert_eq!(s.active, Some(7)));
    assert_eq!(fs::read_to_string(five).unwrap(), "changed while waiting");
}

#[gpui::test]
fn native_open_later_batch_keeps_foreground_and_order(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let saved = local_split(dir.path());
    let (ws, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), Some(saved));
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 2);
    let (sub, mut child) = acknowledge(cx);
    child.update(|w, _| w.activate_window());
    child.dispatch_action(crate::native::Settings);
    child.run_until_parked();
    send(vec![file_url(&dir.path().join("page-5.txt"))]);
    cx.run_until_parked();
    let main = cx.update(|w, _| {
        w.activate_window();
        w.window_handle()
    });
    let [a, b] = ["first.txt", "second.txt"].map(|name| dir.path().join(name));
    fs::write(&a, "first").unwrap();
    fs::write(&b, "second").unwrap();
    send(vec![file_url(&a), file_url(&b), file_url(&a)]);
    cx.run_until_parked();
    child.read_entity(&sub, |s, _| {
        assert_eq!(s.dialog, Some(Dialog::Settings));
        assert_eq!(s.active, Some(7));
    });
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order.len(), 2);
        assert_eq!(s.active, s.page_order.last().copied());
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "second"
        );
    });
    child.simulate_keystrokes("escape");
    cx.run_until_parked();
    child.read_entity(&sub, |s, cx| {
        assert_eq!(s.active, Some(5));
        assert_eq!(cx.active_window(), Some(main));
    });
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.snapshot(cx).file_count(), 4);
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "second"
        );
    });
}

#[gpui::test]
fn native_open_return_does_not_override_a_newer_main_selection(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let saved = local_split(dir.path());
    let (ws, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), Some(saved));
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 2);
    let (_, mut child) = acknowledge(cx);
    child.update(|w, _| w.activate_window());
    child.dispatch_action(crate::native::Settings);
    child.run_until_parked();
    send(vec![file_url(&dir.path().join("page-5.txt"))]);
    cx.run_until_parked();
    cx.update(|w, _| w.activate_window());
    cx.dispatch_action(crate::native::Settings);
    cx.run_until_parked();
    assert!(child.simulate_close());
    child.update(|w, _| w.remove_window());
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.dialog, Some(Dialog::Settings));
        assert_eq!(s.page_order, [7, 5]);
        assert_eq!(s.active, Some(7));
    });
    let latest = dir.path().join("latest.txt");
    fs::write(&latest, "latest").unwrap();
    send(vec![file_url(&latest)]);
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order.len(), 3);
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "latest"
        );
    });
}

#[derive(Clone, Copy, PartialEq)]
enum SiblingReview {
    Settings,
    Host,
    Agent,
}

#[gpui::test]
fn native_open_sibling_settings_retains_focus(cx: &mut TestAppContext) {
    check_sibling_review(cx, SiblingReview::Settings);
}

#[gpui::test]
fn native_open_sibling_host_challenge_retains_focus(cx: &mut TestAppContext) {
    check_sibling_review(cx, SiblingReview::Host);
}

#[gpui::test]
fn native_open_sibling_agent_review_retains_focus(cx: &mut TestAppContext) {
    check_sibling_review(cx, SiblingReview::Agent);
}

fn check_sibling_review(cx: &mut TestAppContext, review: SiblingReview) {
    use std::sync::atomic::Ordering;
    let dir = tempfile::tempdir().unwrap();
    let mut saved = local_split(dir.path());
    let mut front = child(9);
    let fixture = (review != SiblingReview::Settings).then(SshFixture::new);
    let backend = if let Some(f) = &fixture {
        front.tabs[0].profile_id = Some(f.profile.id.clone());
        front.tabs[0].route_revision = Some(f.profile.revision);
        f.backend.clone()
    } else {
        let path = dir.path().join("front.txt");
        fs::write(&path, "front").unwrap();
        front.tabs[0].local_file = Some(path.canonicalize().unwrap());
        Backend::open_at(dir.path()).unwrap()
    };
    saved.detached.push(front);
    snapshot::save(&Ok(backend.clone()), &saved).unwrap();
    let saved = snapshot::load_from(backend.profile_path(), Some(&backend)).unwrap();
    let (ws, cx) = mount(cx, backend, saved);
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    let main = cx.update(|w, _| w.window_handle());
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 3);
    let mut children: Vec<_> = cx
        .windows()
        .into_iter()
        .filter(|h| *h != main)
        .map(|h| acknowledge_window(cx, h))
        .collect();
    children.sort_by_key(|(entity, _)| cx.read_entity(entity, |s, _| s.active));
    let (front, mut review_window) = children.pop().unwrap();
    let (target, mut split) = children.pop().unwrap();
    if fixture.is_some() {
        wait(&mut review_window, |cx| {
            cx.debug_bounds("trust-and-connect").is_some()
        });
    }
    let active = review_window.update(|w, _| {
        w.activate_window();
        w.window_handle()
    });
    review_window.run_until_parked();
    match review {
        SiblingReview::Settings => {
            review_window.dispatch_action(crate::native::Settings);
            review_window.run_until_parked();
        }
        SiblingReview::Host => {}
        SiblingReview::Agent => {
            // Only this case explicitly trusts the synthetic loopback host.
            click(&mut review_window, "trust-and-connect");
            crate::ui_tests::wait_for_ssh(&mut review_window);
            crate::ui_tests::open_workspace_tools(&mut review_window);
            click(&mut review_window, "toolbar-Agent review");
            click(&mut review_window, "Enable read requests");
            assert!(review_window.debug_bounds("Stop link").is_some());
        }
    }
    let extra = dir.path().join("new.txt");
    fs::write(&extra, "new").unwrap();
    send(vec![file_url(&extra)]);
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order.len(), 1);
        assert_eq!(cx.active_window(), Some(active));
    });
    send(vec![file_url(&dir.path().join("page-5.txt"))]);
    cx.run_until_parked();
    review_window.read_entity(&front, |s, cx| {
        assert_eq!(cx.active_window(), Some(active));
        assert_eq!(s.active, Some(9));
        if let Some(f) = &fixture {
            let session = s.current().unwrap().read(cx);
            if review == SiblingReview::Host {
                assert!(session.challenge.is_some());
                assert_eq!(f.auth.load(Ordering::SeqCst), 0);
            } else {
                assert!(session.panels.read(cx).has_agent_link());
                assert_eq!(f.auth.load(Ordering::SeqCst), 1);
            }
            assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
            assert_eq!(f.sftp_counts(), (0, 0, 0));
        } else {
            assert_eq!(s.dialog, Some(Dialog::Settings));
        }
    });
    split.read_entity(&target, |s, _| assert_eq!(s.active, Some(7)));
    match review {
        SiblingReview::Host => return, // no answer, no authentication
        SiblingReview::Settings => review_window.simulate_keystrokes("escape"),
        SiblingReview::Agent => click(&mut review_window, "Stop link"),
    }
    cx.run_until_parked();
    split.read_entity(&target, |s, cx| {
        assert_eq!(s.active, Some(5));
        assert_eq!(cx.active_window(), Some(s.window_handle));
    });
    click(&mut split, "document-tab-7");
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    split.read_entity(&target, |s, _| assert_eq!(s.active, Some(7)));
}

#[gpui::test]
fn native_menu_tracks_language_and_routes_picker_save_and_quit(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("文 档 #1.txt");
    fs::write(&path, "hello").unwrap();
    let (ws, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), None);
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    for (language, menu, open, prompt) in [
        (
            crate::i18n::Language::En,
            "Workspace",
            "Open Files…",
            "Open files",
        ),
        (crate::i18n::Language::Zh, "工作区", "打开文件…", "打开文件"),
    ] {
        cx.update(|_, cx| cx.global_mut::<Preferences>().language = language);
        cx.run_until_parked();
        cx.update(|w, cx| {
            let menus = cx.get_menus().unwrap();
            assert_eq!(menus[1].name.as_ref(), menu);
            let gpui::OwnedMenuItem::Action { name, action, .. } = &menus[1].items[0] else {
                panic!("missing open action");
            };
            assert_eq!(name, open);
            assert!(w.is_action_available(action.as_ref(), cx));
            w.dispatch_action(action.boxed_clone(), cx);
        });
        cx.run_until_parked();
        assert!(cx.did_prompt_for_paths());
        cx.dispatch_action(crate::native::OpenFiles);
        if language == crate::i18n::Language::Zh {
            // Do not lose incoming OS events behind the native picker.
            send(vec![file_url(&path)]);
            cx.run_until_parked();
            cx.read_entity(&ws, |s, _| assert!(s.page_order.is_empty()));
        }
        cx.simulate_path_prompt_response(|options| {
            assert!(options.files && !options.directories && options.multiple);
            assert_eq!(options.prompt.as_deref(), Some(prompt));
            None
        });
        cx.run_until_parked();
        assert!(!cx.did_prompt_for_paths());
    }
    cx.simulate_input("edit");
    cx.run_until_parked();
    cx.dispatch_action(crate::native::Quit);
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.documents.pending(), Some(1));
        assert_eq!(s.page_order, [1]);
        assert!(s.tabs.is_empty());
        assert!(s.notice.is_some());
    });
    assert_eq!(fs::read(&path).unwrap(), b"hello");
    cx.dispatch_action(crate::native::SaveFile);
    wait(cx, |cx| {
        cx.read_entity(&ws, |s, _| s.documents.pending().is_none())
    });
    assert_eq!(fs::read_to_string(&path).unwrap(), "edithello");
    cx.simulate_keystrokes("cmd-o");
    assert!(cx.did_prompt_for_paths());
    let other = dir.path().join("next.md");
    fs::write(&other, "# Title").unwrap();
    cx.simulate_path_prompt_response(|_| Some(vec![path.clone(), other.clone()]));
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order, [1, 2]);
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "# Title"
        );
    });
}

#[gpui::test]
fn native_open_waits_for_restore_and_reuses_the_dirty_detached_editor(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let saved = local_split(dir.path());
    let five = dir.path().join("page-5.txt");
    let extra = dir.path().join("额外 100% #.txt");
    fs::write(&extra, "before").unwrap();
    let (mut send, rx) = crate::native::file_events();
    send(vec![file_url(&extra), file_url(&five)]);
    let (ws, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), Some(saved));
    listen_for_files(cx, rx);
    cx.dispatch_action(crate::native::OpenFiles);
    cx.run_until_parked();
    assert!(!cx.did_prompt_for_paths());
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.dialog, Some(Dialog::Restore));
        assert!(s.page_order.is_empty() && !s.opening_files());
    });
    fs::write(&extra, "after").unwrap();
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 2);
    let (target, mut child) = acknowledge(cx);
    wait(cx, |cx| cx.read_entity(&ws, |s, _| s.page_order.len() == 1));
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "after"
        );
        assert_eq!(s.snapshot(cx).file_count(), 3);
    });
    child.run_until_parked();
    let editor = child.read_entity(&target, |s, _| {
        assert_eq!(s.active, Some(5));
        s.active_editor().unwrap().entity_id()
    });
    child.simulate_input("keep");
    child.run_until_parked();
    click(&mut child, "document-tab-7");
    fs::write(&five, "changed on disk").unwrap();
    send(vec![file_url(&five), file_url(&five)]);
    child.run_until_parked();
    child.read_entity(&target, |s, cx| {
        assert_eq!(s.page_order, [7, 5]);
        assert_eq!(s.active, Some(5));
        assert_eq!(s.documents.pending(), Some(5));
        assert_eq!(s.active_editor().unwrap().entity_id(), editor);
        assert!(s.active_editor().unwrap().read(cx).value().contains("keep"));
    });
    child.dispatch_action(crate::native::OpenFiles);
    child.run_until_parked();
    assert!(child.did_prompt_for_paths());
    let third = dir.path().join("third.txt");
    fs::write(&third, "third").unwrap();
    child.simulate_path_prompt_response(|_| Some(vec![third.clone()]));
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order.len(), 2);
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "third"
        );
        assert_eq!(s.snapshot(cx).file_count(), 4);
    });
    assert!(!cx.simulate_close(), "child still has unsaved edits");
    assert_eq!(fs::read_to_string(five).unwrap(), "changed on disk");
}

#[gpui::test]
fn native_open_serializes_busy_arrivals_and_preserves_review_focus(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("run.sh");
    let b = dir.path().join("菜单 文档.txt");
    fs::write(&a, "exit 1\n").unwrap();
    fs::write(&b, "initial").unwrap();
    let (ws, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), None);
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    cx.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.queue_documents(dir.path(), ["run.sh".into()], w, cx);
            assert!(s.opening_files());
            s.queue_local_paths([b.clone()], w, cx);
            s.dialog = Some(Dialog::Services);
            s.notice = Some("review in progress".into());
            cx.notify();
        })
    });
    cx.run_until_parked();
    send(vec![file_url(&a), file_url(&b), "ssh://host/".into()]);
    cx.run_until_parked();
    for dialog in [Dialog::Services, Dialog::Quit, Dialog::SaveFailed] {
        cx.update(|_, cx| {
            ws.update(cx, |s, cx| {
                s.dialog = Some(dialog);
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.dispatch_action(crate::native::OpenFiles);
        cx.dispatch_action(crate::native::Settings);
        cx.dispatch_action(crate::native::Quit);
        cx.run_until_parked();
        assert!(!cx.did_prompt_for_paths());
        cx.read_entity(&ws, |s, _| {
            assert_eq!(s.dialog, Some(dialog));
            assert_eq!(s.notice.as_deref(), Some("review in progress"));
            assert!(s.page_order.is_empty() && !s.opening_files());
        });
    }
    fs::write(&b, "latest").unwrap();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order, [1, 2]);
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "latest"
        );
        assert!(s.tabs.is_empty());
    });
    send(vec![
        file_url(dir.path()),
        file_url(&dir.path().join("missing")),
        file_url(&a),
    ]);
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order, [1, 2]);
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "exit 1\n"
        );
        assert!(s.notice.as_deref().unwrap().contains("2 skipped"));
    });
}

#[gpui::test]
fn native_open_never_answers_host_review_or_runs_a_command(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let fixture = SshFixture::new();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("script.sh");
    fs::write(&file, "exit 1").unwrap();
    let (ws, cx) = mount(cx, fixture.backend.clone(), None);
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    cx.update(|w, cx| {
        ws.update(cx, |s, cx| {
            // A separate, explicit user action is the only source of an SSH tab.
            s.launch(
                fixture.profile.name.clone(),
                Target::Saved(fixture.profile.id.clone()),
                w,
                cx,
            );
        })
    });
    wait(cx, |cx| cx.debug_bounds("trust-and-connect").is_some());
    send(vec!["sftp://host/fixture".into(), file_url(&file)]);
    cx.dispatch_action(crate::native::OpenFiles);
    cx.run_until_parked();
    assert!(!cx.did_prompt_for_paths());
    cx.read_entity(&ws, |s, cx| {
        assert!(s.current().unwrap().read(cx).challenge.is_some());
        assert_eq!(s.page_order, [1]);
        assert!(!s.opening_files());
    });
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.sftp_counts(), (0, 0, 0));
}

#[gpui::test]
fn native_open_does_not_retarget_orphaned_children(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let saved = local_split(dir.path());
    let (_, cx) = mount(cx, Backend::open_at(dir.path()).unwrap(), Some(saved));
    let (mut send, rx) = crate::native::file_events();
    listen_for_files(cx, rx);
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 2);
    let (target, mut child) = acknowledge(cx);
    assert!(cx.simulate_close());
    // simulate_close runs should_close only, not the platform's close callback.
    cx.update(|w, _| w.remove_window());
    child.run_until_parked();
    assert_eq!(child.windows().len(), 1);
    let file = dir.path().join("not-in-child.txt");
    fs::write(&file, "must not open").unwrap();
    send(vec![file_url(&file)]);
    child.dispatch_action(crate::native::OpenFiles);
    child.run_until_parked();
    assert!(!child.did_prompt_for_paths());
    child.read_entity(&target, |s, _| {
        assert_eq!(s.page_order, [7, 5]);
        assert_eq!(s.active, Some(7));
    });
}

#[gpui::test]
fn detached_only_offers_restore(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let b = Backend::open_at(dir.path()).unwrap();
    snapshot::save(&Ok(b.clone()), &layout()).unwrap();
    let saved = snapshot::load_from(b.profile_path(), Some(&b))
        .unwrap()
        .unwrap();
    assert_eq!(saved.detached.len(), 1);
    let (ws, cx) = mount(cx, b, Some(saved));
    cx.read_entity(&ws, |s, _| {
        assert_eq!(
            s.dialog,
            Some(Dialog::Restore),
            "valid detached-only layout was dropped"
        )
    });
}
#[gpui::test]
#[ignore = "starts local PTYs; requires an isolated HOME and GPUI profile"]
fn skipped_main_preserves_child(cx: &mut TestAppContext) {
    isolated_profile();
    let dir = tempfile::tempdir().unwrap();
    let b = Backend::open_at(dir.path()).unwrap();
    let mut snap = layout();
    snap.tabs.push(SavedTab {
        profile_id: Some("missing".into()),
        ..local(1)
    });
    snap.active = Some(1);
    snap.groups.push(Node::Pane(1));
    snapshot::save(&Ok(b.clone()), &snap).unwrap();
    let (ws, cx) = mount(cx, b, Some(snap));
    click(cx, "dialog-confirm-Restore");
    assert_eq!(cx.windows().len(), 2);
    acknowledge(cx);
    cx.read_entity(&ws, |s, _| {
        assert!(s.opening_windows.is_empty() && s.page_order.is_empty() && s.tabs.is_empty());
        assert!(s.detached.contains_key(&9));
        assert_eq!(s.dialog, None);
    })
}
#[gpui::test]
fn detached_dirty_blocks_parent_close(cx: &mut TestAppContext) {
    pending_file(cx, false)
}
#[gpui::test]
fn detached_saving_blocks_parent_close(cx: &mut TestAppContext) {
    pending_file(cx, true)
}
fn pending_file(cx: &mut TestAppContext, save: bool) {
    let dir = tempfile::tempdir().unwrap();
    let b = Backend::open_at(dir.path()).unwrap();
    let path = dir.path().join("draft.txt");
    fs::write(&path, "before").unwrap();
    let (ws, cx) = mount(cx, b, None);
    cx.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.queue_documents(dir.path(), [path.clone().into_os_string()], w, cx)
        })
    });
    cx.run_until_parked();
    let (target, mut other) = detach(cx);
    other.simulate_input("draft");
    other.run_until_parked();
    other.read_entity(&target, |s, _| assert_eq!(s.documents.pending(), Some(1)));
    assert_eq!(fs::read_to_string(&path).unwrap(), "before");
    if save {
        other.update(|_, cx| {
            target.update(cx, |s, cx| {
                s.save_document(cx);
                assert!(!s.return_to_owner(cx), "fixture did not enter saving state");
            })
        });
    }
    cx.read_entity(&ws, |s, _| assert_eq!(s.detached.len(), 1));
    let close = cx.simulate_close();
    assert!(!close, "parent allowed close with outstanding child work");
    if save {
        wait(&mut other, |cx| {
            cx.read_entity(&target, |s, _| s.documents.pending().is_none())
        });
        assert!(fs::read_to_string(&path).unwrap().contains("draft"));
        assert!(
            cx.simulate_close(),
            "a completed save must release the close guard"
        );
    }
}
#[gpui::test]
fn save_failure_cancellable(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let b = Backend::open_at(dir.path()).unwrap();
    let path = dir.path().join("opened.txt");
    fs::write(&path, "before").unwrap();
    fs::create_dir(dir.path().join("gpui-workspace-v1.json")).unwrap();
    let (ws, cx) = mount(cx, b, None);
    cx.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.queue_documents(dir.path(), [path.into_os_string()], w, cx)
        })
    });
    cx.run_until_parked();
    assert!(!cx.simulate_close());
    cx.read_entity(&ws, |s, _| assert_eq!(s.dialog, Some(Dialog::SaveFailed)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.dialog, None);
        assert_eq!(s.page_order, vec![1]);
    });
}
#[gpui::test]
fn child_recording_blocks_confirmed_quit(cx: &mut TestAppContext) {
    pending_session(cx, true)
}
#[gpui::test]
fn child_upload_blocks_confirmed_quit(cx: &mut TestAppContext) {
    pending_session(cx, false)
}
fn pending_session(cx: &mut TestAppContext, recording: bool) {
    let f = SshFixture::new();
    let (ws, cx) = mount(cx, f.backend.clone(), None);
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
    click(cx, "trust-and-connect");
    wait(cx, |cx| {
        cx.read_entity(&ws, |s, cx| {
            s.current().unwrap().read(cx).connected.is_some()
        })
    });
    let (target, mut other) = detach(cx);
    other.simulate_resize(size(px(1200.), px(800.)));
    other.run_until_parked();
    // A previously clean child may start work while the quit dialog is up.
    let main = cx.update(|w, _| w.window_handle());
    assert!(!cx.simulate_close());
    cx.read_entity(&ws, |s, _| assert_eq!(s.dialog, Some(Dialog::Quit)));
    let tmp = tempfile::tempdir().unwrap();
    crate::ui_tests::open_more(&mut other);
    if recording {
        for name in ["toolbar-Recordings", "Record SSH output", "Start recording"] {
            click(&mut other, name);
        }
        wait(&mut other, |cx| cx.debug_bounds("Stop recording").is_some());
    } else {
        click(&mut other, "toolbar-Files");
        click(&mut other, "Upload");
        let path = tmp.path().join("upload.bin");
        fs::write(&path, vec![0x5a; 2_000_000]).unwrap();
        other.simulate_path_prompt_response(|_| Some(vec![path]));
        other.run_until_parked();
        click(&mut other, "Confirm upload");
        assert!(
            other.debug_bounds("Cancel transfer").is_some(),
            "no active upload"
        );
    }
    other.read_entity(&target, |s, cx| {
        assert!(
            s.current().unwrap().read(cx).dirty(cx),
            "child must have pending work"
        )
    });
    click(cx, "dialog-confirm-Quit");
    assert!(
        cx.windows().contains(&main),
        "owner closed during active work"
    );
    cx.read_entity(&ws, |s, _| assert_eq!(s.dialog, Some(Dialog::Quit)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!cx.simulate_close());
    cx.read_entity(&ws, |s, _| assert_eq!(s.dialog, None));
    other.read_entity(&target, |s, cx| {
        assert!(
            s.current().unwrap().read(cx).dirty(cx),
            "operation finished before assertion"
        )
    });
}
#[gpui::test]
fn protected_detached_files_confirmation(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let b = Backend::open_at(dir.path()).unwrap();
    let mut snap = layout();
    snap.tabs.push(local(1));
    snap.groups.push(Node::Pane(1));
    snap.active = Some(1);
    snap.detached.push(child(10));
    for item in &mut snap.detached {
        let p = dir.path().join(format!("file-{}.txt", item.id));
        fs::write(&p, "fixture").unwrap();
        item.tabs[0].local_file = Some(p);
    }
    snapshot::save(&Ok(b.clone()), &snap).unwrap();
    let saved = snapshot::load_from(b.profile_path(), Some(&b)).unwrap();
    let (ws, cx) = mount(cx, b, saved);
    assert!(cx.debug_bounds("dialog-confirm-Restore").is_some());
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    cx.update(|w, _| {
        let tree = w.debug_a11y_tree_json().unwrap();
        for label in [
            "Local shells: 1",
            "Saved SSH sessions: 0",
            "Separate windows: 2",
            "Local files: 2",
        ] {
            assert!(tree.contains(label), "missing {label}");
        }
    });
    cx.read_entity(&ws, |s, _| {
        let counts = s.restore.as_ref().unwrap().counts();
        assert_eq!(
            (counts.shells, counts.ssh, counts.files, counts.remote),
            (1, 0, 2, 0)
        );
        assert!(s.tabs.is_empty() && s.documents.ids().next().is_none());
    });
}

#[gpui::test]
#[ignore = "starts local PTYs; requires an isolated HOME and GPUI profile"]
fn restore_child_closed_before_frame(cx: &mut TestAppContext) {
    isolated_profile();
    let dir = tempfile::tempdir().unwrap();
    let b = Backend::open_at(dir.path()).unwrap();
    let mut snap = layout();
    snap.tabs.push(local(1));
    snap.groups.push(Node::Pane(1));
    snap.active = Some(1);
    let (ws, cx) = mount(cx, b, Some(snap));
    let main = cx.update(|w, _| w.window_handle());
    click(cx, "dialog-confirm-Restore");
    let other = cx.windows().into_iter().find(|h| *h != main).unwrap();
    let mut receiver = VisualTestContext::from_window(other, cx);
    assert!(receiver.simulate_close());
    receiver.update(|w, _| w.remove_window());
    cx.run_until_parked();
    assert!(!cx.windows().contains(&other));
    cx.read_entity(&ws, |s, _| {
        assert!(
            s.opening_windows.is_empty() && s.page_order.contains(&9),
            "early close stranded the pending page"
        );
    });
}
#[gpui::test]
#[ignore = "starts local PTYs; requires an isolated HOME and GPUI profile"]
fn single_child_explicit_restore_then_return(cx: &mut TestAppContext) {
    isolated_profile();
    let dir = tempfile::tempdir().unwrap();
    let b = Backend::open_at(dir.path()).unwrap();
    let mut snap = layout();
    snap.tabs.push(local(1));
    snap.groups.push(Node::Pane(1));
    snap.active = Some(1);
    let (ws, cx) = mount(cx, b, Some(snap));
    let main = cx.update(|w, _| w.window_handle());
    assert_eq!(cx.windows().len(), 1);
    cx.read_entity(&ws, |s, _| {
        assert!(s.tabs.is_empty());
        assert_eq!(s.dialog, Some(Dialog::Restore));
    });
    click(cx, "dialog-confirm-Restore");
    let original = cx.read_entity(&ws, |s, _| {
        s.tabs
            .iter()
            .find(|t| t.id == 9)
            .unwrap()
            .session
            .entity_id()
    });
    let other = cx.windows().into_iter().find(|h| *h != main).unwrap();
    let mut receiver = VisualTestContext::from_window(other, cx);
    receiver.update(|w, cx| {
        w.simulate_next_frame(cx);
        w.draw(cx).clear(cx);
    });
    receiver.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.snapshot(cx).detached.len(), 1);
        assert!(s.opening_windows.is_empty());
    });
    assert!(receiver.simulate_close());
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order, vec![1, 9]);
        assert_eq!(s.active, Some(9));
        assert_eq!(s.current().unwrap().entity_id(), original);
        assert!(s.snapshot(cx).detached.is_empty());
    });
}

#[gpui::test]
#[ignore = "starts local PTYs; requires an isolated HOME and GPUI profile"]
fn geometry_survives_bad_capture_and_clean_quit(cx: &mut TestAppContext) {
    isolated_profile();
    let dir = tempfile::tempdir().unwrap();
    let b = Backend::open_at(dir.path()).unwrap();
    let mut snap = layout();
    snap.tabs.push(local(1));
    snap.groups.push(Node::Pane(1));
    snap.active = Some(1);
    snap.detached[0].geometry =
        WindowGeometry::from_values(-5500., 9000., 877., 630., Some("missing-monitor".into()));
    let (ws, cx) = mount(cx, b.clone(), Some(snap));
    let main = cx.update(|w, _| w.window_handle());
    click(cx, "dialog-confirm-Restore");
    let other = cx.windows().into_iter().find(|h| *h != main).unwrap();
    let mut receiver = VisualTestContext::from_window(other, cx);
    receiver.update(|w, cx| {
        w.simulate_next_frame(cx);
        w.draw(cx).clear(cx);
        let g = w.bounds();
        let d = w.display(cx).unwrap().visible_bounds();
        assert!(
            g.left() >= d.left()
                && g.top() >= d.top()
                && g.right() <= d.right()
                && g.bottom() <= d.bottom()
        );
    });
    receiver.run_until_parked();
    for (w, h) in [(832., 611.), (863., 654.), (0., 0.)] {
        receiver.simulate_resize(size(px(w), px(h)));
        receiver.run_until_parked();
        let geo = cx.read_entity(&ws, |s, cx| {
            s.snapshot(cx).detached[0].geometry.clone().unwrap()
        });
        if w > 0. {
            assert_eq!((geo.width, geo.height), (w, h));
        } else {
            assert_eq!((geo.width, geo.height), (863., 654.));
        }
    }
    assert!(!cx.simulate_close());
    click(cx, "dialog-confirm-Quit");
    assert!(!cx.windows().contains(&main) && cx.windows().contains(&other));
    let saved = snapshot::load_from(b.profile_path(), Some(&b))
        .unwrap()
        .unwrap();
    let geo = saved.detached[0].geometry.as_ref().unwrap();
    assert_eq!((geo.width, geo.height), (863., 654.));
}
#[gpui::test]
fn detached_ssh_needs_review_and_manual_read(cx: &mut TestAppContext) {
    detached_bookmark(cx, false)
}

#[gpui::test]
fn reconnect_same_page_does_not_inherit_bookmark(cx: &mut TestAppContext) {
    detached_bookmark(cx, true)
}

fn detached_bookmark(cx: &mut TestAppContext, reconnect: bool) {
    use std::sync::atomic::Ordering;
    let f = SshFixture::new();
    let mut snap = layout();
    snap.detached[0].tabs[0] = SavedTab {
        profile_id: Some(f.profile.id.clone()),
        route_revision: Some(f.profile.revision),
        ..local(9)
    };
    snap.active = Some(1);
    snap.groups.push(Node::Pane(1));
    snap.tabs.push(SavedTab {
        remote_file: Some(crate::snapshot::SavedRemote {
            origin: 9,
            path: "/fixture/read.txt".into(),
        }),
        ..local(1)
    });
    let b = f.backend.clone();
    snapshot::save(&Ok(b.clone()), &snap).unwrap();
    let saved = snapshot::load_from(b.profile_path(), Some(&b)).unwrap();
    let (ws, cx) = mount(cx, b, saved);
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    cx.update(|w, _| {
        let tree = w.debug_a11y_tree_json().unwrap();
        assert!(tree.contains("Saved SSH sessions: 1") && tree.contains("SFTP tabs: 1"));
    });
    assert_eq!(f.auth.load(Ordering::SeqCst), 0);
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
    assert_eq!(f.sftp_counts(), (0, 0, 0));
    click(cx, "dialog-confirm-Restore");
    let (target, mut receiver) = acknowledge(cx);
    assert_eq!(f.auth.load(Ordering::SeqCst), 0);
    click(&mut receiver, "trust-and-connect");
    wait(&mut receiver, |cx| {
        cx.read_entity(&target, |s, cx| {
            s.current().unwrap().read(cx).connected.is_some()
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("reopen-sftp-1").is_some());
    cx.read_entity(&ws, |s, cx| assert_eq!(s.snapshot(cx).file_count(), 1));
    assert_eq!(
        (
            f.auth.load(Ordering::SeqCst),
            f.exec_requests.load(Ordering::SeqCst),
            f.sftp_counts()
        ),
        (1, 0, (0, 0, 0))
    );
    click(cx, "bookmark-ssh-1");
    let id = receiver.read_entity(&target, |s, cx| {
        s.current().unwrap().read(cx).connected.clone().unwrap()
    });
    if reconnect {
        // Keep the old entity alive: upgrading a WeakEntity alone is not proof
        // that the original Session still owns this page.
        let original = receiver.read_entity(&target, |s, _| s.current().unwrap().clone());
        receiver.read_entity(&original, |s, _| s.disconnect_for_test());
        wait(&mut receiver, |cx| {
            cx.read_entity(&original, |s, _| s.ended)
        });
        receiver.update(|w, cx| target.update(cx, |s, cx| s.reconnect(9, w, cx)));
        wait(&mut receiver, |cx| {
            cx.read_entity(&target, |s, cx| {
                let current = s.current().unwrap();
                current.entity_id() != original.entity_id() && current.read(cx).connected.is_some()
            })
        });
        cx.run_until_parked();
        assert_eq!(f.auth.load(Ordering::SeqCst), 2);
        assert!(cx.debug_bounds("reopen-sftp-1").is_none());
        assert!(cx.debug_bounds("bookmark-ssh-1").is_none());
        cx.read_entity(&ws, |s, cx| {
            assert_eq!(s.snapshot(cx).file_count(), 0);
            assert!(s.active_editor().is_none());
        });
        assert!(receiver.simulate_close());
        cx.run_until_parked();
        click(cx, "document-tab-1");
        assert!(cx.debug_bounds("reopen-sftp-1").is_none());
        assert_eq!(f.sftp_counts(), (0, 0, 0));
        return;
    }
    let queue = f.backend.sftp(&id).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("seed.txt");
    fs::write(&path, "original connection").unwrap();
    queue
        .request(vibeshell_native_core::SftpCommand::Upload {
            local: path,
            remote: "/fixture/read.txt".into(),
        })
        .unwrap()
        .recv_timeout(Duration::from_secs(8))
        .unwrap()
        .unwrap();
    click(cx, "reopen-sftp-1");
    wait(cx, |cx| cx.read_entity(&ws, |s, _| !s.opening_files()));
    cx.read_entity(&ws, |s, cx| {
        assert!(s.notice.is_none(), "{:?}", s.notice);
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "original connection"
        );
        assert_eq!(s.snapshot(cx).file_count(), 1);
    });
    cx.simulate_input("edited");
    cx.run_until_parked();
    click(cx, "save-document");
    click(cx, "confirm-remote-save");
    wait(cx, |cx| {
        cx.read_entity(&ws, |s, _| s.documents.pending().is_none())
    });
    let result = queue
        .request(vibeshell_native_core::SftpCommand::Read(
            "/fixture/read.txt".into(),
        ))
        .unwrap()
        .recv_timeout(Duration::from_secs(8))
        .unwrap()
        .unwrap();
    let vibeshell_native_core::SftpResponse::Data(bytes) = result else {
        panic!("missing file")
    };
    assert!(String::from_utf8(bytes).unwrap().contains("edited"));
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
    assert!(receiver.simulate_close());
    cx.run_until_parked();
    click(cx, "document-tab-1");
    cx.read_entity(&ws, |s, cx| assert_eq!(s.snapshot(cx).file_count(), 1));
}

// No shell required: exercise split admission and the SaveFailed "Quit anyway"
// path against real documents in a detached-only layout.
fn local_split(dir: &std::path::Path) -> Snapshot {
    let mut saved = multi();
    saved.tabs.clear();
    saved.groups.clear();
    saved.active = None;
    let child = &mut saved.detached[0];
    child.tabs.reverse(); // rail order is independent of split leaf order
    for tab in &mut child.tabs {
        let path = dir.join(format!("page-{}.txt", tab.id));
        fs::write(&path, format!("file {}", tab.id)).unwrap();
        tab.local_file = Some(path.canonicalize().unwrap());
    }
    saved
}

#[gpui::test]
fn dirty_split_rechecks_quit_anyway_and_returns_intact(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(dir.path()).unwrap();
    let saved = local_split(dir.path());
    fs::create_dir(dir.path().join("gpui-workspace-v1.json")).unwrap();
    let (ws, cx) = mount(cx, backend, Some(saved.clone()));
    let main = cx.update(|w, _| w.window_handle());
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 2);
    let (target, mut child) = acknowledge(cx);
    child.read_entity(&target, |s, cx| {
        assert_eq!(s.page_order, [7, 5]);
        assert_eq!(s.active, Some(7));
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "file 7"
        );
    });
    assert!(!cx.simulate_close());
    cx.read_entity(&ws, |s, _| assert_eq!(s.dialog, Some(Dialog::SaveFailed)));
    child.simulate_input("keep");
    child.run_until_parked();
    child.read_entity(&target, |s, _| assert_eq!(s.documents.pending(), Some(7)));
    click(&mut child, "document-tab-5");
    click(cx, "dialog-confirm-Quit anyway");
    assert!(cx.windows().contains(&main));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!cx.simulate_close());
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.dialog, None);
        let layout = s.snapshot(cx);
        assert_eq!(layout.detached[0].active, Some(5));
        assert_eq!(layout.detached[0].groups, saved.detached[0].groups);
        assert_eq!(layout.file_count(), 2);
    });
    assert!(child.simulate_close());
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.page_order, [7, 5]);
        assert_eq!(s.active, Some(5));
        assert_eq!(s.documents.pending(), Some(7));
    });
    click(cx, "document-tab-7");
    cx.read_entity(&ws, |s, cx| {
        assert!(s.active_editor().unwrap().read(cx).value().contains("keep"))
    });
}

#[gpui::test]
fn dropped_receiver_recovers_all_files_before_first_frame(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(dir.path()).unwrap();
    let saved = local_split(dir.path());
    let (ws, cx) = mount(cx, backend, Some(saved.clone()));
    let main = cx.update(|w, _| w.window_handle());
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 2);
    let handle = cx.windows().into_iter().find(|h| *h != main).unwrap();
    let mut child = VisualTestContext::from_window(handle, cx);
    child.update(|w, _| w.remove_window());
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert!(s.opening_windows.is_empty() && s.detached.is_empty());
        assert_eq!(s.page_order, [7, 5]);
        assert_eq!(s.active, Some(7));
        assert_eq!(s.snapshot(cx).groups, saved.detached[0].groups);
        assert_eq!(s.snapshot(cx).file_count(), 2);
    });
    assert!(cx.simulate_close());
}

#[gpui::test]
fn second_child_blocks_close_and_pending_ids_cannot_be_reused(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(dir.path()).unwrap();
    let mut saved = layout();
    saved.detached = vec![child(1), child(2)];
    for child in &mut saved.detached {
        let path = dir.path().join(format!("{}.txt", child.id));
        fs::write(&path, "before").unwrap();
        child.tabs[0].local_file = Some(path.canonicalize().unwrap());
    }
    let (ws, cx) = mount(cx, backend, Some(saved));
    let main = cx.update(|w, _| w.window_handle());
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 3);
    ws.update(cx, |s, _| assert_eq!(s.allocate_page(), 3));
    let mut edited = None;
    for h in cx.windows().into_iter().filter(|h| *h != main) {
        let mut child = VisualTestContext::from_window(h, cx);
        let id = child.update(|w, cx| {
            w.simulate_next_frame(cx);
            w.draw(cx).clear(cx);
            w.root::<Workspace>()
                .unwrap()
                .unwrap()
                .read(cx)
                .active
                .unwrap()
        });
        child.run_until_parked();
        if id == 2 {
            edited = Some(child);
        }
    }
    let mut edited = edited.unwrap();
    edited.simulate_input("draft");
    edited.run_until_parked();
    assert!(!cx.simulate_close());
    cx.read_entity(&ws, |s, cx| {
        assert!(s.opening_windows.is_empty());
        assert_eq!(s.snapshot(cx).detached.len(), 2);
        assert_eq!(s.dialog, None);
    });
    assert!(edited.simulate_close());
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order, [2]);
        assert_eq!(s.documents.pending(), Some(2));
        assert_eq!(s.snapshot(cx).detached.len(), 1);
    });
}

fn isolated_profile() {
    let data = std::env::var_os("VIBESHELL_GPUI_DATA_DIR").expect("disposable profile required");
    assert!(std::path::Path::new(&data).is_absolute());
}

fn multi() -> Snapshot {
    let mut saved = layout();
    saved.tabs = vec![local(1)];
    saved.groups = vec![Node::Pane(1)];
    saved.active = Some(1);
    saved.detached[0] = DetachedWindow {
        id: 5,
        tabs: vec![local(5), local(7)],
        active: Some(7),
        groups: vec![Node::Split {
            axis: Axis::Vertical,
            first_share: 3600,
            first: Box::new(Node::Pane(5)),
            second: Box::new(Node::Pane(7)),
        }],
        geometry: WindowGeometry::from_values(
            -5500.,
            9000.,
            877.,
            630.,
            Some("missing-fixture-monitor".into()),
        ),
    };
    saved
}

#[gpui::test]
#[ignore = "starts local PTYs; requires an isolated HOME and GPUI profile"]
fn restore_split_and_return_every_session(cx: &mut TestAppContext) {
    isolated_profile();
    let dir = tempfile::tempdir().unwrap();
    let b = Backend::open_at(dir.path()).unwrap();
    let saved = multi();
    snapshot::save(&Ok(b.clone()), &saved).unwrap();
    let loaded = snapshot::load_from(b.profile_path(), Some(&b)).unwrap();
    let (ws, cx) = mount(cx, b, loaded);
    click(cx, "dialog-confirm-Restore");
    let sessions = cx.read_entity(&ws, |s, _| {
        s.tabs
            .iter()
            .map(|t| t.session.entity_id())
            .collect::<Vec<_>>()
    });
    let (target, mut child) = acknowledge(cx);
    child.read_entity(&target, |s, _| {
        assert_eq!(s.page_order, [5, 7]);
        assert_eq!(s.active, Some(7));
        assert_eq!(s.groups[0].root(), &saved.detached[0].groups[0]);
        assert_eq!(s.current().unwrap().entity_id(), sessions[2]);
    });
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order, [1]);
        assert_eq!(s.tabs.len(), 1);
        let layout = s.snapshot(cx);
        let detached = &layout.detached[0];
        assert_eq!(detached.tabs, saved.detached[0].tabs);
        assert_eq!(detached.groups, saved.detached[0].groups);
        assert_eq!(detached.active, Some(7));
        let bounds = detached.geometry.as_ref().unwrap();
        assert_eq!((bounds.width, bounds.height), (877., 630.));
        assert!(bounds.x >= 0. && bounds.y < 9000.);
    });
    assert!(child.simulate_close());
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order, [1, 5, 7]);
        assert_eq!(s.active, Some(7));
        assert_eq!(
            s.tabs
                .iter()
                .map(|t| t.session.entity_id())
                .collect::<Vec<_>>(),
            sessions
        );
        assert!(s.detached.is_empty() && s.snapshot(cx).detached.is_empty());
        assert_eq!(s.groups[1].root(), &saved.detached[0].groups[0]);
    });
}

#[gpui::test]
#[ignore = "starts local PTYs; requires an isolated HOME and GPUI profile"]
fn cancel_split_before_ack_rejects_late_frame(cx: &mut TestAppContext) {
    isolated_profile();
    let dir = tempfile::tempdir().unwrap();
    let b = Backend::open_at(dir.path()).unwrap();
    let mut saved = multi();
    saved.tabs.clear();
    saved.groups.clear();
    saved.active = None;
    let (ws, cx) = mount(cx, b, Some(saved.clone()));
    let main = cx.update(|w, _| w.window_handle());
    click(cx, "dialog-confirm-Restore");
    let other = cx.windows().into_iter().find(|h| *h != main).unwrap();
    let mut child = VisualTestContext::from_window(other, cx);
    assert!(!cx.simulate_close());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    child.update(|w, cx| w.simulate_next_frame(cx));
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert!(s.opening_windows.is_empty() && s.detached.is_empty());
        assert_eq!(s.page_order, [5, 7]);
        assert_eq!(s.active, Some(7));
        assert_eq!(s.snapshot(cx).groups, saved.detached[0].groups);
        assert_eq!(s.tabs.len(), 2);
    });
}
