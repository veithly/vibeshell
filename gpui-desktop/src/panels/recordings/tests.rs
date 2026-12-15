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
    wait(cx, "toolbar-SSH Tunnels");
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
