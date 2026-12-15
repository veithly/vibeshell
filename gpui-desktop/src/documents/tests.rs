//! GPUI event dispatch plus an ephemeral SSH/SFTP server. Never loads a
//! developer's workspace, key files, real remote sessions or shell startup.
use super::*;
use crate::{Theme, panels, snapshot::Snapshot};
use gpui::{TestAppContext, VisualTestContext, size};
use std::{
    fs,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use vibeshell_native_core::{SftpCommand as Cmd, SftpResponse as Reply, SshFixture, Target};

#[track_caller]
fn wait(cx: &mut VisualTestContext, mut ready: impl FnMut(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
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

#[gpui::test]
fn ssh_document_tab_save_conflict_and_cancel(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let profile = tempfile::tempdir().unwrap();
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
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("draft.md");
    let initial = "你好\r\n";
    fs::write(&path, initial).unwrap();
    click(cx, "Upload");
    cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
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
            initial
        );
        w.documents.tabs[0].remote.as_ref().unwrap().queue.clone()
    });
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
    let _ = request(Cmd::Write {
        path: "/fixture/draft.md".into(),
        data: b"external".to_vec(),
    });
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
            active: None,
        });
        ws
    });
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    let open = |cx: &mut VisualTestContext, path: &Path| {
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
    click(cx, "recover-drafts");
    click(cx, "delete-draft");
    assert_eq!(draft::list(&root).unwrap().len(), 1);
    click(cx, "confirm-draft-delete");
    wait(cx, |_| draft::list(&root).unwrap().is_empty());
    click(cx, "close-drafts");
}
