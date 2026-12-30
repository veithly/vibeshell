use super::*;
use crate::{Theme, Workspace, panels};
use gpui::{TestAppContext, VisualTestContext, point, size};
use std::{sync::atomic::Ordering, time::Instant};
use vibeshell_native_core::{SshFixture, Target};

fn wait(cx: &mut VisualTestContext, selector: &'static str) {
    let start = Instant::now();
    while cx.debug_bounds(selector).is_none() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "missing {selector}"
        );
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(35));
        cx.run_until_parked();
    }
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    wait(cx, selector);
    let point = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_click(point, Default::default());
    cx.run_until_parked();
}

#[test]
fn review_is_a_fresh_parser_not_a_live_terminal() {
    let preview = transcript(b"\x1b[31mred\x1b[0m\x1b]52;c;QUJD\x07\r\n\x1b[6nend");
    assert!(preview.contains("red") && preview.contains("end"));
    assert!(!preview.contains("QUJD") && !preview.contains('\x1b'));
}

#[gpui::test]
fn explicit_recording_and_review_on_existing_ssh_channel(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (workspace, cx) = cx.add_window_view(|w, cx| {
        Workspace::new(
            Ok(fixture.backend.clone()),
            Some(cx.weak_entity()),
            Ok(None),
            w,
            cx,
        )
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.update(|window, cx| {
        workspace.update(cx, |w, cx| {
            w.launch(
                fixture.profile.name.clone(),
                Target::Saved(fixture.profile.id.clone()),
                window,
                cx,
            )
        })
    });
    cx.run_until_parked();
    click(cx, "trust-and-connect");
    wait(cx, "active-ssh-connected");
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Recordings");
    click(cx, "Record SSH output");
    click(cx, "Cancel");
    assert!(
        fixture
            .backend
            .database()
            .recording_list(None)
            .unwrap()
            .is_empty()
    );
    click(cx, "Record SSH output");
    click(cx, "Start recording");
    wait(cx, "Stop recording");
    wait(cx, "recording-indicator");
    let panel = cx.read_entity(&workspace, |w, cx| {
        w.current().unwrap().read(cx).panels.clone()
    });
    cx.read_entity(&panel, |p, _| assert!(p.is_dirty()));
    click(cx, "Close");
    cx.simulate_click(point(px(220.), px(230.)), Default::default());
    cx.simulate_input("QA_MARKER");
    cx.run_until_parked();
    // The test SSH fixture echoes input without a command interpreter.
    for _ in 0..12 {
        std::thread::sleep(Duration::from_millis(10));
        cx.executor().advance_clock(Duration::from_millis(30));
        cx.run_until_parked();
    }
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Recordings");
    click(cx, "Stop recording");
    wait(cx, "recording-view-0");
    assert!(cx.debug_bounds("recording-indicator").is_none());
    let log = fixture
        .backend
        .database()
        .recording_list(None)
        .unwrap()
        .remove(0);
    assert!(log.ended_at.is_some());
    assert!(
        std::fs::read_to_string(&log.file_path)
            .unwrap()
            .contains("QA_MARKER")
    );
    // Dismiss a view before the foreground callback can run. Reopening the
    // same owner must not display the result of the previous request.
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.recording(Action::View(log.id.clone()), cx);
            assert!(p.recordings.busy);
            p.hide_recording_review();
            p.set_recordings(
                fixture.backend.clone(),
                p.recordings.owner.clone(),
                fixture.profile.name.clone(),
                Action::List,
                cx,
            );
        });
    });
    cx.run_until_parked();
    wait(cx, "recording-view-0");
    cx.read_entity(&panel, |p, _| assert!(p.recordings.transcript.is_none()));
    click(cx, "recording-view-0");
    wait(cx, "Back to recordings");
    cx.read_entity(&panel, |p, _| {
        assert!(!p.is_dirty());
        assert!(
            p.recordings
                .transcript
                .as_deref()
                .unwrap()
                .contains("QA_MARKER")
        );
    });
    click(cx, "Back to recordings");
    click(cx, "recording-delete-0");
    click(cx, "Cancel");
    assert!(std::path::Path::new(&log.file_path).exists());
    click(cx, "recording-delete-0");
    click(cx, "Delete log");
    wait(cx, "Record SSH output");
    assert!(
        fixture
            .backend
            .database()
            .recording_list(None)
            .unwrap()
            .is_empty()
    );
    assert!(!std::path::Path::new(&log.file_path).exists());
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn browse_export_from_global_history_without_connecting(cx: &mut TestAppContext) {
    use super::legacy::View;
    use std::fs;
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().to_owned();
    #[cfg(unix)]
    let base = base.canonicalize().unwrap();
    let root = base.join("recordings");
    let folder = root.join("09afbb21-eddd-4d91-817e-30ac445dddee");
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join("2024-02-29_23-59-59.log");
    let raw = "\x1b[31mreview\x1b[0m\r\n你\u{202e}\x1b]52;c;QUJD\x07\x1b[6n";
    fs::write(&file, raw).unwrap();
    let backend = Backend::open_at(&base.join("native")).unwrap();
    let modern = base.join("native/recordings");
    assert!(backend.browse_recording_export(&modern).is_err());
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (workspace, cx) = cx.add_window_view(|w, cx| {
        Workspace::new(Ok(backend.clone()), Some(cx.weak_entity()), Ok(None), w, cx)
    });
    cx.simulate_resize(size(px(1200.), px(850.)));
    cx.run_until_parked();
    let panel = cx.read_entity(&workspace, |w, _| w.panels.clone());
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Recordings");
    click(cx, "Browse exported recordings");
    click(cx, "Choose recordings copy");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|spec| {
        assert!(!spec.files && !spec.multiple && spec.directories);
        None
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |p, _| {
        assert!(matches!(p.recordings.export, Some(View::Instructions)))
    });
    click(cx, "Choose recordings copy");
    cx.simulate_keystrokes("escape");
    cx.simulate_path_prompt_response(|_| Some(vec![root.clone()]));
    cx.run_until_parked();
    cx.read_entity(&panel, |p, _| assert!(p.recordings.export.is_none()));
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Recordings");
    click(cx, "Browse exported recordings");
    click(cx, "Choose recordings copy");
    cx.simulate_path_prompt_response(|_| Some(vec![root.clone()]));
    cx.run_until_parked();
    click(cx, "legacy-review-0");
    wait(cx, "Back to export");
    cx.read_entity(&panel, |p, _| {
        let Some(View::Summary { screen, digest, .. }) = &p.recordings.export else {
            panic!("missing preview")
        };
        assert!(screen.contains("review") && screen.contains("你"));
        assert!(!screen.contains("QUJD") && !screen.contains(['\u{202e}', '\x1b']));
        assert_eq!(digest.len(), 64);
    });
    assert!(cx.debug_bounds("Delete").is_none());
    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    cx.run_until_parked();
    cx.read_entity(&panel, |p, _| assert!(p.recordings.export.is_none()));
    click(cx, "Browse exported recordings");
    click(cx, "Choose recordings copy");
    cx.simulate_path_prompt_response(|_| Some(vec![root.clone()]));
    cx.run_until_parked();
    click(cx, "legacy-review-0");
    wait(cx, "Back to export");
    click(cx, "Back to export");
    // Dismiss during a review, before the foreground completion can run.
    cx.update(|w, cx| {
        panel.update(cx, |p, cx| {
            let Some(View::List(source)) = &p.recordings.export else {
                panic!("missing export")
            };
            p.review_recording_copy(&source.clone(), 0, w, cx);
            assert!(matches!(p.recordings.export, Some(View::Waiting)));
            p.hide_recording_review();
            p.set_recording_history(backend.clone(), cx);
        })
    });
    cx.run_until_parked();
    wait(cx, "Browse exported recordings");
    cx.read_entity(&panel, |p, _| assert!(p.recordings.export.is_none()));
    assert!(backend.database().recording_list(None).unwrap().is_empty());
    assert_eq!(fs::read(&file).unwrap(), raw.as_bytes());
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    drop(panel);
    drop(workspace);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    drop(backend);
}

#[gpui::test]
fn partial_capture_is_discardable_only_after_writer_releases_lock(cx: &mut TestAppContext) {
    use std::fs;
    use vibeshell_native_core::storage::{Recording, SyncStatus};
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let session = "09afbb21-eddd-4d91-817e-30ac445dddee";
    let id = "ed1fab21-aadd-42b1-a222-fecb00aa4400";
    let dir = root
        .path()
        .canonicalize()
        .unwrap()
        .join("recordings")
        .join(session);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("1970-01-01_00-00-00_{id}.capture.log"));
    let writer = fs::File::create_new(&path).unwrap();
    writer.try_lock().unwrap();
    backend
        .database()
        .recording_add(&mut Recording {
            id: id.into(),
            session_id: session.into(),
            server_id: "test".into(),
            started_at: 0,
            ended_at: None,
            file_path: path.to_str().unwrap().into(),
            sync_status: SyncStatus::Local,
        })
        .unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (_ws, cx) = cx.add_window_view(|w, cx| {
        Workspace::new(Ok(backend.clone()), Some(cx.weak_entity()), Ok(None), w, cx)
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.run_until_parked();
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Recordings");
    wait(cx, "Refresh");
    assert!(cx.debug_bounds("recording-discard-0").is_none());
    drop(writer);
    click(cx, "Refresh");
    click(cx, "recording-discard-0");
    assert!(cx.debug_bounds("recording-view-0").is_none());
    click(cx, "Cancel");
    assert!(path.exists());
    click(cx, "recording-discard-0");
    click(cx, "Discard log");
    wait(cx, "Refresh");
    assert!(backend.database().recording_list(None).unwrap().is_empty());
    assert!(!path.exists());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Panels {
    pub(in crate::panels) fn capture_recording_review(&mut self, backend: Backend) {
        self.recordings.backend = Some(backend);
        self.recordings.label = "Loopback".into();
        self.recordings.review = Some(Action::Start);
    }
}
