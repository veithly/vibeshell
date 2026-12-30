//! GPUI event dispatch plus an ephemeral SSH/SFTP server. Never loads a
//! developer's workspace, key files, real remote sessions or shell startup.
use super::*;
use crate::{Theme, panels, snapshot::Snapshot};
use gpui::{MouseButton, TestAppContext, VisualTestContext, size};
use std::{
    fs,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use vibeshell_native_core::{SftpCommand as Cmd, SftpResponse as Reply, SshFixture, Target};

#[track_caller]
fn wait(cx: &mut VisualTestContext, ready: impl FnMut(&mut VisualTestContext) -> bool) {
    wait_with_limit(cx, Duration::from_secs(12), ready);
}

#[track_caller]
fn wait_with_limit(
    cx: &mut VisualTestContext,
    max_wait: Duration,
    mut ready: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + max_wait;
    while !ready(cx) {
        assert!(Instant::now() < deadline, "GPUI did not settle");
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
    }
}

#[track_caller]
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    wait(cx, |cx| cx.debug_bounds(selector).is_some());
    let bounds = cx.debug_bounds(selector).unwrap();
    assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
}

const ORIGINAL: &str = "你好\r\n";

fn multi_chunk() -> String {
    "fixture edit line with bounded width and a newline\n".repeat(690)
}

fn open_fixture<'a>(
    cx: &'a mut TestAppContext,
    fixture: &SshFixture,
    profile: &tempfile::TempDir,
    path: &Path,
) -> (
    Entity<Workspace>,
    &'a mut VisualTestContext,
    vibeshell_native_core::Sftp,
) {
    let large;
    let initial = if path.ends_with("large.md") {
        large = "line of text...\n".repeat(vibeshell_native_core::EDIT_LIMIT / 16 + 1);
        large.as_str()
    } else if path.ends_with("interrupt.txt") {
        large = multi_chunk();
        large.as_str()
    } else {
        ORIGINAL
    };
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(crate::terminal::PreferenceStore(Ok(profile
            .path()
            .to_owned())));
        cx.set_global(Theme("paper-white".into()));
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        let mut ws = Workspace::new(Ok(fixture.backend.clone()), None, Ok(None), window, cx);
        // Suppress snapshot autosave for this synthetic workspace.
        ws.restore = Some(Snapshot {
            theme: "paper-white".into(),
            tabs: vec![],
            groups: vec![],
            detached: vec![],
            active: None,
        });
        ws
    });
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.update(|window, cx| {
        workspace.update(cx, |view, cx| {
            view.launch(
                fixture.profile.name.clone(),
                Target::Saved(fixture.profile.id.clone()),
                window,
                cx,
            );
        })
    });
    cx.run_until_parked();
    click(cx, "trust-and-connect");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, cx| {
            w.current().unwrap().read(cx).connected.is_some()
        })
    });
    click(cx, "toolbar-Files");
    fs::write(path, initial).unwrap();
    click(cx, "Upload");
    cx.simulate_path_prompt_response(|_| Some(vec![path.to_owned()]));
    cx.run_until_parked();
    click(cx, "Confirm upload");
    click(cx, "files-row-0");
    click(cx, "Open in tab");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.active == Some(2))
    });
    let queue = cx.read_entity(&workspace, |w, cx| {
        assert_eq!(w.page_ids().count(), 2);
        assert_eq!(
            w.active_editor().unwrap().read(cx).value().as_ref(),
            &initial[..initial.len().min(vibeshell_native_core::EDIT_LIMIT)]
        );
        w.documents.tabs[0].remote.as_ref().unwrap().queue.clone()
    });
    (workspace, cx, queue)
}

#[gpui::test]
fn remote_large_markdown_preview_never_becomes_a_writable_document(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("large.md");
    let (workspace, cx, queue) = open_fixture(cx, &fixture, &temp, &path);
    let before = fixture.sftp_counts();
    cx.read_entity(&workspace, |w, _| {
        assert!(w.active_editor().is_some());
        assert!(w.documents.tabs[0].preview.read_only());
    });
    cx.simulate_input("must not write");
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, cx| {
        assert_eq!(
            w.active_editor().unwrap().read(cx).value().len(),
            vibeshell_native_core::EDIT_LIMIT
        );
        assert!(w.documents.pending().is_none());
        assert!(w.documents.tabs[0].confirm_remote.is_none());
    });
    assert!(
        cx.debug_bounds("save-document").is_none() && cx.debug_bounds("preview-mode").is_none()
    );
    assert_eq!(before, fixture.sftp_counts());
    let out = temp.path().join("copy");
    queue
        .request(Cmd::Download {
            remote: "/fixture/large.md".into(),
            local: out.clone(),
        })
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert!(fs::read(out).unwrap() == fs::read(path).unwrap());
}

#[gpui::test]
fn restore_local_split_is_opt_in_and_reads_only_after_review(cx: &mut TestAppContext) {
    use crate::{layout::Node, snapshot, terminal::PreferenceStore};
    use vibeshell_native_core::Backend;
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().canonicalize().unwrap();
    let backend = Backend::open_at(&root).unwrap();
    let paths = [
        root.join("project-notes.txt"),
        root.join("配置.txt"),
        root.join("missing.txt"),
    ];
    for path in &paths {
        fs::write(path, "old").unwrap();
    }
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(PreferenceStore(Ok(root.clone())));
        cx.set_global(Theme("paper-white".into()));
    });
    let (ws, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(Ok(backend.clone()), None, Ok(None), window, cx)
    });
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.simulate_keystrokes("ctrl-o");
    cx.simulate_path_prompt_response(|_| Some(paths.to_vec()));
    cx.run_until_parked();
    cx.read_entity(&ws, |w, cx| {
        assert_eq!(w.page_order, vec![1, 2, 3]);
        assert!(w.snapshot(cx).tabs.is_empty());
    });
    cx.update(|cx_window, cx| {
        let prefs = Preferences {
            remember_local_files: true,
            ..Preferences::default()
        };
        prefs.save(cx.global::<PreferenceStore>()).unwrap();
        cx.set_global(prefs);
        ws.update(cx, |w, cx| w.activate(2, cx_window, cx));
    });
    cx.run_until_parked();
    let tab = cx.debug_bounds("document-tab-1").unwrap().center();
    let edge = gpui::point(px(10.), px(390.));
    cx.simulate_mouse_down(tab, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(edge, MouseButton::Left, Default::default());
    cx.simulate_mouse_up(edge, MouseButton::Left, Default::default());
    cx.run_until_parked();
    assert!(cx.simulate_close());
    let bytes = fs::read_to_string(root.join("gpui-workspace-v1.json")).unwrap();
    assert!(!bytes.contains("project-notes.txt") && !bytes.contains("配置"));
    let restart = Backend::open_at(&root).unwrap();
    let saved = snapshot::load_from(&root, Some(&restart)).unwrap().unwrap();
    assert_eq!(saved.file_count(), 3);
    let other = tempfile::tempdir().unwrap();
    let other_profile = Backend::open_at(other.path()).unwrap();
    // A different profile cannot open a copied layout or generate a replacement key.
    snapshot::store_bytes(other_profile.profile_path(), bytes.as_bytes()).unwrap();
    assert!(snapshot::load_from(other_profile.profile_path(), Some(&other_profile)).is_err());
    assert!(
        !other_profile
            .profile_path()
            .join("gpui_workspace.key")
            .exists()
    );
    assert!(matches!(saved.groups[0], Node::Split { .. }));
    let (w2, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(Ok(restart), None, Ok(Some(saved)), window, cx)
    });
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    cx.read_entity(&w2, |w, _| assert!(w.page_order.is_empty()));
    fs::write(&paths[0], "changed after launch").unwrap();
    fs::remove_file(&paths[2]).unwrap();
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.read_entity(&w2, |w, _| w.dialog.is_none()));
    cx.read_entity(&w2, |w, cx| {
        assert!(w.tabs.is_empty());
        assert_eq!(w.page_order, vec![1, 2]);
        assert_eq!(w.active, Some(1));
        assert_eq!(w.groups.len(), 1);
        assert!(matches!(w.groups[0].root(), Node::Split { .. }));
        assert_eq!(
            w.active_editor().unwrap().read(cx).value().as_ref(),
            "changed after launch"
        );
        assert!(w.notice.is_some());
    });
}

#[gpui::test]
fn chrome_remote_tools_do_not_retarget_another_login(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("source.txt");
    let (root, cx, _queue) = open_fixture(cx, &fixture, &profile, &path);
    crate::ui_tests::open_more(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|w, cx| assert!(root.read(cx).more_focus.is_focused(w)));
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    assert!(cx.debug_bounds("chrome-menu").is_some());
    cx.read_entity(&root, |s, cx| {
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            ORIGINAL
        )
    });
    cx.simulate_keystrokes("escape");
    cx.update(|w, cx| {
        root.update(cx, |s, cx| {
            s.launch(
                fixture.profile.name.clone(),
                Target::Saved(fixture.profile.id.clone()),
                w,
                cx,
            );
        })
    });
    crate::ui_tests::wait_for_ssh(cx);
    click(cx, "document-tab-2");
    click(cx, "toolbar-Performance monitor");
    cx.read_entity(&root, |s, cx| {
        assert_eq!(s.active, Some(1));
        assert!(s.tabs[0].session.read(cx).panel == Some(panels::Page::Plugins));
        assert!(s.tabs[1].session.read(cx).panel.is_none());
    });
    click(cx, "document-tab-2");
    crate::ui_tests::open_more(cx);
    cx.update(|_, cx| {
        root.update(cx, |s, cx| {
            s.remove_tab(1, cx);
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("chrome-menu").is_none());
    assert!(cx.debug_bounds("toolbar-Files").is_none());
    click(cx, "toolbar-Performance monitor");
    cx.read_entity(&root, |s, cx| {
        assert_eq!(s.active, Some(2));
        assert!(s.tabs[0].session.read(cx).panel.is_none());
    });
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.status_reads.load(Ordering::SeqCst), 0);
}

#[gpui::test]
fn mixed_split_tear_out_and_return_keep_the_editor_and_ssh_owner(cx: &mut TestAppContext) {
    use crate::layout::Node;
    use gpui::{MouseButton, point};
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("mixed.txt");
    let (workspace, cx, queue) = open_fixture(cx, &fixture, &profile, &path);
    cx.simulate_input("before");
    cx.run_until_parked();
    let (session, editor) = cx.read_entity(&workspace, |w, _| {
        (
            w.tabs[0].session.entity_id(),
            w.active_editor().unwrap().entity_id(),
        )
    });
    click(cx, "session-tab-1");
    let tab = cx.debug_bounds("document-tab-2").unwrap().center();
    let edge = point(px(1192.), px(380.));
    cx.simulate_mouse_down(tab, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(edge, MouseButton::Left, Default::default());
    cx.simulate_mouse_up(edge, MouseButton::Left, Default::default());
    cx.run_until_parked();
    let terminal = cx.debug_bounds("workspace-page-1").unwrap();
    let document = cx.debug_bounds("workspace-page-2").unwrap();
    assert!(terminal.right() <= document.left());
    cx.read_entity(&workspace, |w, cx| {
        assert_eq!(w.active, Some(2));
        assert_eq!(w.groups.len(), 1);
        assert_eq!(w.snapshot(cx).groups, vec![Node::Pane(1)]);
        assert!(w.documents.tabs[0].dirty);
    });
    // A command issued after clicking the terminal must not save a visible editor.
    cx.simulate_click(terminal.center(), Default::default());
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| {
        assert_eq!(w.current().unwrap().entity_id(), session)
    });
    click(cx, "save-document");
    assert!(cx.debug_bounds("confirm-remote-save").is_some());
    let main = cx.update(|window, _| window.window_handle());
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Open in a separate window");
    let handle = cx.windows().into_iter().find(|w| *w != main).unwrap();
    let mut child = VisualTestContext::from_window(handle, cx);
    let child_workspace = child.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
        window.root::<Workspace>().unwrap().unwrap()
    });
    child.run_until_parked();
    assert!(child.debug_bounds("confirm-remote-save").is_none());
    child.read_entity(&child_workspace, |w, _| {
        assert_eq!(w.active_editor().unwrap().entity_id(), editor);
    });
    cx.read_entity(&workspace, |w, cx| {
        assert!(w.pending_document_for(w.current().unwrap().read(cx).connected.as_ref()));
        assert_eq!(w.groups.len(), 1);
        assert_eq!(w.groups[0].root(), &Node::Pane(1));
    });
    child.simulate_input("after");
    child.run_until_parked();
    click(&mut child, "save-document");
    click(&mut child, "confirm-remote-save");
    wait(&mut child, |cx| {
        cx.read_entity(&child_workspace, |w, _| w.documents.pending().is_none())
    });
    let Reply::Data(bytes) = queue
        .request(Cmd::Read("/fixture/mixed.txt".into()))
        .unwrap()
        .recv_timeout(Duration::from_secs(8))
        .unwrap()
        .unwrap()
    else {
        panic!("missing file")
    };
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("before") && text.contains("after"));
    assert_eq!(fs::read_to_string(path).unwrap(), ORIGINAL);
    child.simulate_input("unsaved");
    child.run_until_parked();
    child.read_entity(&child_workspace, |w, _| {
        assert_eq!(w.documents.pending(), Some(2))
    });
    assert!(child.simulate_close());
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, cx| {
        assert!(w.detached.is_empty());
        assert_eq!(w.tabs[0].session.entity_id(), session);
        assert_eq!(w.active_editor().unwrap().entity_id(), editor);
        assert!(
            w.active_editor()
                .unwrap()
                .read(cx)
                .value()
                .contains("unsaved")
        );
        assert_eq!(w.documents.pending(), Some(2));
    });
}

#[gpui::test]
fn ssh_document_tab_save_conflict_and_cancel(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("draft.md");
    let initial = ORIGINAL;
    let (workspace, cx, queue) = open_fixture(cx, &fixture, &profile, &path);
    let request = |command| {
        queue
            .request(command)
            .unwrap()
            .recv_timeout(Duration::from_secs(8))
            .unwrap()
            .unwrap()
    };
    let read = || match request(Cmd::Read("/fixture/draft.md".into())) {
        Reply::Data(bytes) => String::from_utf8(bytes).unwrap(),
        _ => panic!("missing text"),
    };
    click(cx, "preview-mode");
    cx.read_entity(&workspace, |w, _| {
        assert!(w.has_active_document() && w.active_editor().is_none())
    });
    click(cx, "split-mode");
    cx.simulate_input("first");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert!(cx.debug_bounds("confirm-remote-save").is_some());
    assert_eq!(read(), initial);
    cx.simulate_input(" second");
    cx.run_until_parked();
    assert!(cx.debug_bounds("confirm-remote-save").is_none());
    click(cx, "save-document");
    click(cx, "confirm-remote-save");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.documents.pending().is_none())
    });
    let sent = read();
    assert!(sent.contains("first second") && sent.contains(initial));
    assert_eq!(fs::read_to_string(path).unwrap(), initial);
    click(cx, "document-tab-2");
    cx.simulate_input("pending");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    click(cx, "Open in tab");
    cx.read_entity(&workspace, |w, cx| {
        assert_eq!(w.page_ids().count(), 2);
        assert_eq!(w.active, Some(2));
        assert!(
            w.active_editor()
                .unwrap()
                .read(cx)
                .value()
                .contains("pending")
        );
    });
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    click(cx, "keep-draft");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.documents.tabs.is_empty())
    });
    assert_eq!(read(), sent);
    cx.update(|_, cx| {
        workspace.update(cx, |w, cx| {
            w.notice = None;
            cx.notify();
        })
    });
    cx.run_until_parked();
    click(cx, "Open in tab");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.active == Some(3))
    });
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "recover-drafts");
    click(cx, "apply-draft");
    cx.read_entity(&workspace, |w, cx| {
        assert!(w.dialog.is_none(), "restore failed: {:?}", w.notice);
        assert_eq!(w.documents.pending(), Some(3));
        assert!(
            w.active_editor()
                .unwrap()
                .read(cx)
                .value()
                .contains("pending")
        );
    });
    assert_eq!(read(), sent);
    // Another reviewed editor saves first on the same session.
    assert!(matches!(
        request(Cmd::reviewed_document(
            "/fixture/draft.md".into(),
            sent.as_bytes().to_vec(),
            b"external".to_vec(),
            false,
        )),
        Reply::Done
    ));
    click(cx, "save-document");
    click(cx, "confirm-remote-save");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| {
            w.documents.tabs[0]
                .error
                .as_deref()
                .is_some_and(|m| m.contains("changed"))
        })
    });
    assert_eq!(read(), "external");
    cx.update(|window, cx| {
        workspace.update(cx, |w, cx| {
            w.ask_close(1, window, cx);
            assert!(w.dialog.is_none());
            assert!(w.notice.is_some());
            w.notice = None;
        })
    });
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    click(cx, "discard-document");
    cx.read_entity(&workspace, |w, _| {
        assert_eq!(w.active, Some(1));
        assert!(w.documents.tabs.is_empty());
    });
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn encrypted_local_draft_requires_a_matching_clean_tab(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let alpha = tmp.path().join("alpha.txt");
    let other = tmp.path().join("other.txt");
    let root = tmp.path().join("file-drafts-v1");
    for path in [&alpha, &other] {
        fs::write(path, b"hello\r\n").unwrap();
    }
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(crate::terminal::PreferenceStore(Ok(tmp.path().to_owned())));
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        let mut ws = Workspace::new(Err("fixture".into()), None, Ok(None), window, cx);
        ws.restore = Some(Snapshot {
            theme: "paper-white".into(),
            tabs: vec![],
            groups: vec![],
            detached: vec![],
            active: None,
        });
        ws
    });
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    let open = |cx: &mut VisualTestContext, path: &Path| {
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "toolbar-Open local files");
        cx.simulate_path_prompt_response(|_| Some(vec![path.to_owned()]));
        cx.run_until_parked();
    };
    open(cx, &alpha);
    cx.simulate_input("keep me");
    cx.run_until_parked();
    assert!(!root.exists());
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    click(cx, "keep-draft");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.documents.tabs.is_empty())
    });
    assert_eq!(draft::list(&root).unwrap().len(), 1);
    assert_eq!(fs::read(&alpha).unwrap(), b"hello\r\n");
    open(cx, &other);
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "recover-drafts");
    click(cx, "apply-draft");
    cx.read_entity(&workspace, |w, cx| {
        assert!(w.dialog.is_some());
        assert!(w.documents.pending().is_none());
        assert_eq!(
            w.active_editor().unwrap().read(cx).value().as_ref(),
            "hello\r\n"
        );
    });
    click(cx, "close-drafts");
    open(cx, &alpha);
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "recover-drafts");
    click(cx, "apply-draft");
    cx.read_entity(&workspace, |w, cx| {
        assert!(w.dialog.is_none());
        assert!(w.documents.pending().is_some());
        assert!(
            w.active_editor()
                .unwrap()
                .read(cx)
                .value()
                .contains("keep me")
        );
    });
    assert_eq!(fs::read(&alpha).unwrap(), b"hello\r\n");
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.documents.pending().is_none())
    });
    assert!(fs::read_to_string(&alpha).unwrap().contains("keep me"));
    assert_eq!(fs::read(&other).unwrap(), b"hello\r\n");
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "recover-drafts");
    click(cx, "delete-draft");
    assert_eq!(draft::list(&root).unwrap().len(), 1);
    click(cx, "confirm-draft-delete");
    wait(cx, |_| draft::list(&root).unwrap().is_empty());
    click(cx, "close-drafts");
}

fn reply(queue: &vibeshell_native_core::Sftp, command: Cmd) -> Result<Reply, String> {
    queue
        .request(command)
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
}

#[gpui::test]
fn second_chunk_failure_keeps_original_and_recoverable_edits(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let (workspace, cx, queue) = open_fixture(
        cx,
        &fixture,
        &profile,
        &profile.path().join("interrupt.txt"),
    );
    let edit = String::from("new prefix");
    cx.simulate_input(&edit);
    cx.run_until_parked();
    click(cx, "save-document");
    click(cx, "confirm-remote-save");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| !w.documents.tabs[0].saving)
    });
    cx.read_entity(&workspace, |w, cx| {
        let tab = &w.documents.tabs[0];
        assert!(
            tab.error
                .as_deref()
                .is_some_and(|e| e.contains("Staged edit was not published")),
            "{:?}",
            tab.error
        );
        assert!(tab.dirty && tab.editor.read(cx).value().contains(&edit));
        assert!(tab.confirm_remote.is_none());
    });
    assert!(
        matches!(reply(&queue, Cmd::Read("/fixture/interrupt.txt".into())).unwrap(), Reply::Data(bytes) if bytes == multi_chunk().as_bytes())
    );
    assert!(
        matches!(reply(&queue, Cmd::List(".".into())).unwrap(), Reply::Entries(items) if items.len() == 1 && items[0].name == "interrupt.txt")
    );
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    click(cx, "keep-draft");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.documents.tabs.is_empty())
    });
    let root = profile.path().join("file-drafts-v1");
    let records = draft::list(&root).unwrap();
    assert_eq!(records.len(), 1);
    assert!(
        draft::load(&root, records[0].clone())
            .unwrap()
            .draft
            .text
            .contains(&edit)
    );
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn legacy_server_requires_a_distinct_risk_confirmation(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let (workspace, cx, queue) =
        open_fixture(cx, &fixture, &profile, &profile.path().join("legacy.txt"));
    let read = || match reply(&queue, Cmd::Read("/fixture/legacy.txt".into())).unwrap() {
        Reply::Data(bytes) => String::from_utf8(bytes).unwrap(),
        _ => panic!("missing text"),
    };
    cx.simulate_input("changed");
    cx.run_until_parked();
    for cancel in [true, false] {
        click(cx, "save-document");
        click(cx, "confirm-remote-save");
        wait(cx, |cx| cx.debug_bounds("confirm-in-place").is_some());
        assert_eq!(read(), ORIGINAL);
        if cancel {
            click(cx, "cancel-remote-save");
            assert_eq!(read(), ORIGINAL);
            assert!(cx.debug_bounds("confirm-in-place").is_none());
        }
    }
    click(cx, "confirm-in-place");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.documents.pending().is_none())
    });
    let confirmed = read();
    assert!(confirmed.contains("changed"));
    // The existing inline Edit button must not bypass the same risk guard.
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    click(cx, "Edit");
    wait(cx, |cx| cx.debug_bounds("Back to files").is_some());
    cx.simulate_input(" inline edit");
    cx.run_until_parked();
    click(cx, "Save");
    click(cx, "Confirm save");
    wait(cx, |cx| cx.debug_bounds("Overwrite in place").is_some());
    assert_eq!(read(), confirmed);
    click(cx, "Cancel");
    assert_eq!(read(), confirmed);
    click(cx, "Save");
    click(cx, "Confirm save");
    click(cx, "Overwrite in place");
    wait(cx, |cx| cx.debug_bounds("Back to files").is_some());
    assert!(read().contains("inline edit"));
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn failed_status_after_publication_keeps_edits_unconfirmed(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let (workspace, cx, queue) =
        open_fixture(cx, &fixture, &profile, &profile.path().join("unknown.txt"));
    cx.simulate_input("pending-not-confirmed");
    cx.run_until_parked();
    click(cx, "save-document");
    click(cx, "confirm-remote-save");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| !w.documents.tabs[0].saving)
    });
    cx.read_entity(&workspace, |w, _| {
        let tab = &w.documents.tabs[0];
        assert!(
            tab.dirty
                && tab
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("not confirmed")),
            "{:?}",
            tab.error
        );
        assert!(tab.confirm_remote.is_none());
    });
    assert!(
        matches!(reply(&queue,Cmd::Read("/fixture/unknown.txt".into())).unwrap(), Reply::Data(bytes) if String::from_utf8_lossy(&bytes).contains("pending-not-confirmed"))
    );
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn channel_close_after_publication_keeps_edits_unconfirmed_without_retry(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let (workspace, cx, queue) = open_fixture(
        cx,
        &fixture,
        &profile,
        &profile.path().join("disconnect.txt"),
    );
    let (before, 0, 0) = fixture.sftp_counts() else {
        panic!("unexpected publication before review");
    };
    cx.simulate_input("unacknowledged edit");
    cx.run_until_parked();
    let edited = cx.read_entity(&workspace, |w, cx| {
        w.documents.tabs[0].editor.read(cx).value().to_string()
    });
    assert!(edited.contains("unacknowledged edit"));
    click(cx, "save-document");
    click(cx, "confirm-remote-save");
    // The raw SFTP client currently waits up to 10s for a pending reply even
    // after EOF. Give that bounded wait enough headroom on slow hosts.
    wait_with_limit(cx, Duration::from_secs(20), |cx| {
        cx.read_entity(&workspace, |w, _| !w.documents.tabs[0].saving)
    });
    cx.read_entity(&workspace, |w, cx| {
        let tab = &w.documents.tabs[0];
        assert!(
            tab.dirty
                && tab
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("not confirmed")),
            "{:?}",
            tab.error
        );
        assert_eq!(tab.original, ORIGINAL);
        assert_eq!(tab.editor.read(cx).value().as_ref(), edited);
        assert!(tab.confirm_remote.is_none());
    });
    assert!(
        matches!(reply(&queue, Cmd::Read("/fixture/disconnect.txt".into())).unwrap(), Reply::Data(bytes) if bytes == edited.as_bytes())
    );
    // Existing Files channel survives. Exactly one additional channel,
    // POSIX rename and close, with no reconnect or second publication.
    assert_eq!(fixture.sftp_counts(), (before + 1, 1, 1));
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    // No second rename/login, even though checking opens a fresh subsystem.
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert!(cx.debug_bounds("confirm-remote-save").is_none());
    assert_eq!(fixture.sftp_counts(), (before + 1, 1, 1));
    click(cx, "check-remote-document");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.documents.pending().is_none())
    });
    cx.read_entity(&workspace, |w, cx| {
        let doc = &w.documents.tabs[0];
        assert_eq!(doc.original, edited);
        assert_eq!(doc.editor.read(cx).value().as_ref(), edited);
        assert!(
            doc.observation
                .is_some_and(|m| m.contains("matches your edits"))
        );
    });
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert!(cx.debug_bounds("confirm-remote-save").is_none());
    assert_eq!(fixture.sftp_counts(), (before + 2, 1, 1));
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn reconcile_receipt_keeps_later_edit_even_when_it_matches_old_base(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let (workspace, cx, _) =
        open_fixture(cx, &fixture, &profile, &profile.path().join("unknown.txt"));
    let (channels, _, _) = fixture.sftp_counts();
    let attempted = submit_unknown(&workspace, cx);
    // Undo the edit using the editor while keeping the uncertain save record.
    cx.update(|window, cx| {
        workspace.update(cx, |w, cx| {
            w.documents.tabs[0].editor.update(cx, |editor, cx| {
                editor.replace_all(ORIGINAL.to_owned(), window, cx);
            });
        });
    });
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, cx| {
        let doc = &w.documents.tabs[0];
        assert!(!doc.dirty && w.documents.pending() == Some(2));
        assert_eq!(doc.editor.read(cx).value().as_ref(), ORIGINAL);
    });
    cx.simulate_keystrokes("ctrl-s ctrl-w");
    cx.run_until_parked();
    assert!(cx.debug_bounds("confirm-remote-save").is_none());
    assert!(cx.debug_bounds("discard-document").is_some());
    click(cx, "keep-editing-document");
    click(cx, "check-remote-document");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| {
            w.documents.tabs[0].remote_attempt.is_none()
        })
    });
    cx.read_entity(&workspace, |w, cx| {
        let doc = &w.documents.tabs[0];
        assert_eq!(doc.original, attempted);
        assert_eq!(doc.editor.read(cx).value().as_ref(), ORIGINAL);
        assert!(doc.dirty && doc.observation.unwrap().contains("newer edits"));
    });
    assert_eq!(fixture.sftp_counts(), (channels + 2, 1, 0));
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

fn submit_unknown(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    cx.simulate_input("attempt ");
    cx.run_until_parked();
    let attempted = cx.read_entity(workspace, |w, cx| {
        w.documents.tabs[0].editor.read(cx).value().to_string()
    });
    click(cx, "save-document");
    click(cx, "confirm-remote-save");
    wait(cx, |cx| {
        cx.read_entity(workspace, |w, _| {
            let doc = &w.documents.tabs[0];
            !doc.saving && doc.remote_attempt.is_some()
        })
    });
    attempted
}

#[gpui::test]
fn old_base_observation_never_resubmits_the_save(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let (workspace, cx, queue) = open_fixture(
        cx,
        &fixture,
        &profile,
        &profile.path().join("observe-base.txt"),
    );
    let (channels, _, _) = fixture.sftp_counts();
    let attempted = submit_unknown(&workspace, cx);
    click(cx, "check-remote-document");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| {
            w.documents.tabs[0].remote_attempt.is_none()
        })
    });
    cx.read_entity(&workspace, |w, cx| {
        let doc = &w.documents.tabs[0];
        assert_eq!(doc.original, ORIGINAL);
        assert_eq!(doc.editor.read(cx).value().as_ref(), attempted);
        assert!(doc.dirty && doc.observation.unwrap().contains("timing is unknown"));
        assert!(doc.confirm_remote.is_none());
    });
    assert!(
        matches!(reply(&queue, Cmd::Read("/fixture/observe-base.txt".into())).unwrap(),
            Reply::Data(bytes) if bytes == ORIGINAL.as_bytes())
    );
    click(cx, "save-document");
    assert!(cx.debug_bounds("confirm-remote-save").is_some());
    assert_eq!(fixture.sftp_counts(), (channels + 2, 1, 0));
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn different_contents_keep_the_save_unconfirmed(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let (workspace, cx, queue) = open_fixture(
        cx,
        &fixture,
        &profile,
        &profile.path().join("observe-conflict.txt"),
    );
    let (channels, _, _) = fixture.sftp_counts();
    let attempted = submit_unknown(&workspace, cx);
    click(cx, "check-remote-document");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| {
            w.documents.tabs[0]
                .error
                .as_ref()
                .is_some_and(|e| e.contains("neither version"))
        })
    });
    cx.read_entity(&workspace, |w, cx| {
        let doc = &w.documents.tabs[0];
        assert_eq!(doc.original, ORIGINAL);
        assert_eq!(doc.editor.read(cx).value().as_ref(), attempted);
        assert_eq!(
            doc.remote_attempt.as_ref().unwrap().bytes.as_ref(),
            attempted
        );
    });
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert!(cx.debug_bounds("confirm-remote-save").is_none());
    assert!(
        matches!(reply(&queue, Cmd::Read("/fixture/observe-conflict.txt".into())).unwrap(),
            Reply::Data(bytes) if bytes == b"independent contents")
    );
    assert_eq!(fixture.sftp_counts(), (channels + 2, 1, 0));
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn changing_tabs_and_returning_invalidates_a_delayed_check(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let (workspace, cx, queue) = open_fixture(
        cx,
        &fixture,
        &profile,
        &profile.path().join("observe-paused.txt"),
    );
    let (channels, _, _) = fixture.sftp_counts();
    let attempted = submit_unknown(&workspace, cx);
    click(cx, "check-remote-document");
    wait(cx, |_| fixture.sftp_counts().0 == channels + 2);
    cx.simulate_keystrokes("ctrl-tab ctrl-tab");
    cx.run_until_parked();
    fixture.release_observation();
    // This ordinary queued read proves the earlier check left the queue.
    assert!(
        matches!(reply(&queue, Cmd::Read("/fixture/observe-paused.txt".into())).unwrap(),
            Reply::Data(bytes) if bytes == attempted.as_bytes())
    );
    cx.executor().advance_clock(Duration::from_millis(50));
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, cx| {
        assert_eq!(w.active, Some(2));
        let doc = &w.documents.tabs[0];
        assert_eq!(doc.original, ORIGINAL);
        assert_eq!(doc.editor.read(cx).value().as_ref(), attempted);
        assert!(
            doc.remote_attempt
                .as_ref()
                .is_some_and(|a| a.checking.is_none())
        );
    });
    assert_eq!(fixture.sftp_counts(), (channels + 2, 1, 0));
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn changed_reviewed_profile_does_not_open_a_check_channel(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let (workspace, cx, _) =
        open_fixture(cx, &fixture, &profile, &profile.path().join("unknown.txt"));
    submit_unknown(&workspace, cx);
    let traffic = fixture.sftp_counts();
    let mut updated = fixture
        .backend
        .database()
        .server_get(&fixture.profile.id)
        .unwrap()
        .unwrap();
    updated.port = fixture.destination;
    fixture.backend.database().server_update(&updated).unwrap();
    click(cx, "check-remote-document");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| {
            let doc = &w.documents.tabs[0];
            doc.remote_attempt
                .as_ref()
                .is_some_and(|a| a.checking.is_none())
                && doc
                    .error
                    .as_ref()
                    .is_some_and(|m| m.contains("Profile or jump host changed"))
        })
    });
    assert_eq!(fixture.sftp_counts(), traffic);
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn another_live_session_for_the_same_profile_cannot_reconcile(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let (workspace, cx, _) =
        open_fixture(cx, &fixture, &profile, &profile.path().join("unknown.txt"));
    let attempted = submit_unknown(&workspace, cx);
    cx.update(|window, cx| {
        workspace.update(cx, |w, cx| {
            let removed = w.remove_tab(1, cx);
            assert!(removed.is_some());
            w.launch(
                fixture.profile.name.clone(),
                Target::Saved(fixture.profile.id.clone()),
                window,
                cx,
            );
        });
    });
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, cx| {
            w.current().is_some_and(|s| s.read(cx).connected.is_some())
        })
    });
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 2);
    let traffic = fixture.sftp_counts();
    click(cx, "document-tab-2");
    click(cx, "check-remote-document");
    cx.read_entity(&workspace, |w, cx| {
        let doc = &w.documents.tabs[0];
        assert_eq!(doc.original, ORIGINAL);
        assert_eq!(doc.editor.read(cx).value().as_ref(), attempted);
        assert!(
            doc.remote_attempt.is_some()
                && doc
                    .error
                    .as_ref()
                    .is_some_and(|e| e.contains("original verified SSH route"))
        );
    });
    assert_eq!(fixture.sftp_counts(), traffic);
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 2);
}

#[gpui::test]
fn concurrent_same_size_edit_during_staging_is_not_overwritten(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let (workspace, cx, queue) = open_fixture(
        cx,
        &fixture,
        &profile,
        &profile.path().join("competing.txt"),
    );
    cx.simulate_input("pending");
    cx.run_until_parked();
    click(cx, "save-document");
    click(cx, "confirm-remote-save");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| !w.documents.tabs[0].saving)
    });
    cx.read_entity(&workspace, |w, _| {
        let doc = &w.documents.tabs[0];
        assert!(
            doc.dirty && doc.error.as_deref().is_some_and(|e| e.contains("changed")),
            "{:?}",
            doc.error
        );
        assert!(doc.confirm_remote.is_none());
    });
    assert!(
        matches!(reply(&queue,Cmd::Read("/fixture/competing.txt".into())).unwrap(), Reply::Data(bytes) if bytes == vec![b'z';ORIGINAL.len()])
    );
    assert!(
        matches!(reply(&queue,Cmd::List(".".into())).unwrap(), Reply::Entries(entries) if entries.len() == 1)
    );
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn inconsistent_staging_metadata_does_not_publish(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let (_, _, queue) = open_fixture(cx, &fixture, &profile, &profile.path().join("test.txt"));
    for marker in ["owner", "group", "mode"] {
        let path = format!("/fixture/{marker}.txt");
        reply(
            &queue,
            Cmd::Upload {
                local: profile.path().join("test.txt"),
                remote: path.clone(),
            },
        )
        .unwrap();
        let saved = reply(
            &queue,
            Cmd::reviewed_document(
                "/fixture/test.txt".into(),
                ORIGINAL.as_bytes().to_vec(),
                b"not allowed".to_vec(),
                false,
            ),
        );
        assert!(saved.unwrap_err().contains("ownership"));
        assert!(
            matches!(reply(&queue,Cmd::Read("/fixture/test.txt".into())).unwrap(), Reply::Data(bytes) if bytes == ORIGINAL.as_bytes())
        );
        reply(&queue, Cmd::RemoveFile(path)).unwrap();
        assert!(
            matches!(reply(&queue,Cmd::List(".".into())).unwrap(), Reply::Entries(entries) if entries.len() == 1)
        );
    }
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn restore_sftp_bookmark_requires_the_original_route_and_a_new_read(cx: &mut TestAppContext) {
    use crate::{layout::Node, snapshot};
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
    let name = "reopen-remote.txt";
    let path = profile.path().join(name);
    let (first, cx, _) = open_fixture(cx, &fixture, &profile, &path);
    let backend = &fixture.backend;
    let order = cx.read_entity(&first, |s, cx| {
        let default = s.snapshot(cx);
        assert_eq!(default.tabs.len(), 1);
        assert_eq!(default.file_count(), 0);
        s.page_order.clone()
    });
    cx.update(|_, cx| {
        cx.set_global(Preferences {
            remember_remote_files: true,
            ..Preferences::default()
        })
    });
    cx.run_until_parked();
    click(cx, "session-tab-1");
    let tab = cx.debug_bounds("document-tab-2").unwrap().center();
    cx.simulate_mouse_down(tab, MouseButton::Left, Default::default());
    cx.simulate_mouse_up(
        gpui::point(px(1192.), px(355.)),
        MouseButton::Left,
        Default::default(),
    );
    cx.run_until_parked();
    let saved = cx.read_entity(&first, |s, cx| s.snapshot(cx));
    assert_eq!(saved.file_count(), 1);
    assert!(matches!(saved.groups[0], Node::Split { .. }));
    let (stale, skipped) = saved.reviewed(&[]);
    assert_eq!(skipped, 1);
    assert!(stale.tabs.is_empty() && stale.groups.is_empty() && stale.active.is_none());
    let bytes = snapshot::encode(&saved, Some(backend)).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains(name));
    snapshot::store_bytes(backend.profile_path(), &bytes).unwrap();
    let saved = snapshot::load_from(backend.profile_path(), Some(backend)).unwrap();
    let (restored, cx) =
        cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(saved), w, cx));
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    let before = fixture.sftp_counts();
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.debug_bounds("reopen-sftp-2").is_some());
    let id = cx.read_entity(&restored, |s, cx| {
        assert_eq!(s.page_order, order);
        assert_eq!(s.active, Some(2));
        assert!(s.active_editor().is_none());
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.snapshot(cx).file_count(), 1);
        s.tabs[0].session.read(cx).connected.clone().unwrap()
    });
    assert_eq!(fixture.sftp_counts(), before, "restore must not touch SFTP");
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 0);

    // Each fixture login has an isolated filesystem. Place a different file
    // on the new connection; neither the first channel nor local disk may win.
    let queue = backend.sftp(&id).unwrap();
    let remote = format!("/fixture/{name}");
    let seed = profile.path().join("second-login.txt");
    fs::write(&seed, "new connection").unwrap();
    reply(
        &queue,
        Cmd::Upload {
            local: seed,
            remote: remote.clone(),
        },
    )
    .unwrap();
    click(cx, "reopen-sftp-2");
    wait(cx, |cx| {
        cx.read_entity(&restored, |s, _| !s.documents.opening)
    });
    cx.read_entity(&restored, |s, cx| {
        assert!(s.notice.is_none(), "{:?}", s.notice);
        assert_eq!(s.page_order, order);
        assert_eq!(s.document_count(), 1);
        assert!(s.documents.bookmarks.is_empty());
        assert_eq!(
            s.active_editor().unwrap().read(cx).value().as_ref(),
            "new connection"
        );
        assert_eq!(s.documents.tabs[0].remote.as_ref().unwrap().id, id);
    });
    cx.simulate_input("edited");
    cx.run_until_parked();
    click(cx, "save-document");
    click(cx, "confirm-remote-save");
    wait(cx, |cx| {
        cx.read_entity(&restored, |s, _| s.documents.pending().is_none())
    });
    let Reply::Data(bytes) = reply(&queue, Cmd::Read(remote)).unwrap() else {
        panic!("missing SFTP data")
    };
    assert!(String::from_utf8(bytes).unwrap().contains("edited"));
    assert_eq!(fs::read_to_string(path).unwrap(), ORIGINAL);
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 2);
}

#[gpui::test]
fn cancelled_tear_out_cannot_steal_a_new_attempt_or_a_saving_editor(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("handoff.txt");
    fs::write(&path, "before").unwrap();
    let backend = vibeshell_native_core::Backend::open_at(root.path()).unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Preferences {
            remember_local_files: true,
            ..Preferences::default()
        });
        cx.set_global(Theme("paper-white".into()));
    });
    let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(Ok(backend), None, Ok(None), w, cx));
    cx.simulate_resize(size(px(1200.), px(800.)));
    let main = cx.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.queue_documents(root.path(), [path.clone().into_os_string()], w, cx)
        });
        w.window_handle()
    });
    cx.run_until_parked();
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Open in a separate window");
    let first = cx.windows().into_iter().find(|h| *h != main).unwrap();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| assert!(s.opening.is_none()));
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Open in a separate window");
    let second = cx
        .windows()
        .into_iter()
        .find(|h| *h != first && *h != main)
        .unwrap();
    let mut old = VisualTestContext::from_window(first, cx);
    old.update(|w, cx| {
        w.simulate_next_frame(cx);
    });
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.opening, Some(1));
        assert!(s.detached.is_empty());
        assert_eq!(s.document_count(), 1);
    });
    let mut child = VisualTestContext::from_window(second, cx);
    let target = child.update(|w, cx| {
        w.simulate_next_frame(cx);
        w.draw(cx).clear(cx);
        w.root::<Workspace>().unwrap().unwrap()
    });
    child.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.snapshot(cx).file_count(), 1);
        assert_eq!(s.document_bytes(), 6);
    });
    cx.update(|w, cx| ws.update(cx, |s, cx| s.queue_local_paths([path.clone()], w, cx)));
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| {
        assert!(s.page_order.is_empty());
        assert!(s.notice.is_some());
    });
    child.simulate_input("new");
    child.run_until_parked();
    child.update(|_, cx| {
        target.update(cx, |s, cx| {
            s.save_document(cx);
            assert!(s.documents.tabs[0].saving);
            assert!(
                !s.return_to_owner(cx),
                "move must wait for the save receipt"
            );
            assert_eq!(ws.read(cx).document_bytes(), 9);
        })
    });
    wait(&mut child, |cx| {
        cx.read_entity(&target, |s, _| !s.documents.tabs[0].saving)
    });
    assert_eq!(fs::read_to_string(path).unwrap().len(), 9);
    cx.read_entity(&ws, |s, _| assert_eq!(s.document_bytes(), 9));
    assert!(child.simulate_close());
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.document_count(), 1);
        assert!(s.detached.is_empty());
        assert_eq!(s.document_bytes(), 9);
    });
}
