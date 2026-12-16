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
    let initial = if path.ends_with("interrupt.txt") {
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
            initial
        );
        w.documents.tabs[0].remote.as_ref().unwrap().queue.clone()
    });
    (workspace, cx, queue)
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
