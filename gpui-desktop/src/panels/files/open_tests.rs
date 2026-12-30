//! Actual Files pointer dispatch against a disposable SSH/SFTP loopback.
use super::*;
use crate::{Theme, Workspace, panels, snapshot::Snapshot};
use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext, size};
use std::{fs, time::Instant};
use vibeshell_native_core::{SshFixture, Target};

#[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
use crate::documents::pdf_worker::FIXTURE as PDF;

// One blank page with a real xref table; entirely ASCII (no NUL bytes).
#[cfg(not(any(target_os = "macos", all(windows, feature = "windows-pdf"))))]
const PDF: &str = concat!(
    "%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
    "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
    "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> >>\nendobj\n",
    "xref\n0 4\n0000000000 65535 f \n0000000009 00000 n \n0000000058 00000 n \n0000000115 00000 n \n",
    "trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n203\n%%EOF\n",
);

#[track_caller]
fn wait(cx: &mut VisualTestContext, mut ready: impl FnMut(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while !ready(cx) {
        assert!(Instant::now() < deadline, "Files did not settle");
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
    }
}

#[track_caller]
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    wait(cx, |cx| cx.debug_bounds(selector).is_some());
    let bounds = cx.debug_bounds(selector).unwrap();
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
}

fn double_click(cx: &mut VisualTestContext, selector: &'static str) {
    wait(cx, |cx| cx.debug_bounds(selector).is_some());
    let position = cx.debug_bounds(selector).unwrap().center();
    click(cx, selector);
    finish_double_click(cx, position);
}

fn finish_double_click(cx: &mut VisualTestContext, position: gpui::Point<gpui::Pixels>) {
    // simulate_click emits count=1 even on consecutive calls.
    cx.simulate_event(MouseDownEvent {
        position,
        button: MouseButton::Left,
        click_count: 2,
        modifiers: Default::default(),
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        button: MouseButton::Left,
        click_count: 2,
        modifiers: Default::default(),
    });
    cx.run_until_parked();
}

#[test]
fn binary_routes_reject_reused_row_indices() {
    let mut files = Files::default();
    files.entries.push(Entry {
        path: "/fixture/a.PDF".into(),
        name: "a.PDF".into(),
        is_dir: false,
        size: PDF.len() as u64,
        modified: None,
        permissions: None,
        identity: None,
    });
    assert!(files.matches_row(0, 0, "/fixture/a.PDF", false));
    assert!(!files.matches_row(1, 0, "/fixture/a.PDF", false));
    assert!(!files.matches_row(0, 0, "/fixture/a.PDF", true));
    assert!(!files.matches_row(0, 0, "/fixture/old.txt", false));
    assert!(!files.matches_row(0, 1, "/fixture/a.PDF", false));
}

fn connected_files<'a>(
    fixture: &SshFixture,
    tmp: &tempfile::TempDir,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, Entity<Panels>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(crate::terminal::PreferenceStore(Ok(tmp.path().to_owned())));
        cx.set_global(Theme("paper-white".into()));
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        let mut ws = Workspace::new(Ok(fixture.backend.clone()), None, Ok(None), window, cx);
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
        workspace.update(cx, |w, cx| {
            w.launch(
                fixture.profile.name.clone(),
                Target::Saved(fixture.profile.id.clone()),
                window,
                cx,
            );
        })
    });
    cx.run_until_parked();
    click(cx, "trust-and-connect");
    let session = cx.read_entity(&workspace, |w, _| w.current().unwrap().clone());
    wait(cx, |cx| {
        cx.read_entity(&session, |s, _| s.connected.is_some())
    });
    let panel = cx.read_entity(&session, |s, _| s.panels.clone());
    click(cx, "toolbar-Files");
    (workspace, panel, cx)
}

#[gpui::test]
fn binary_routes_guard_edit_double_click_and_tab(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let pdf = tmp.path().join("a.PDF");
    let svg = tmp.path().join("b.SvG");
    let png = tmp.path().join("c.PNG");
    fs::write(&pdf, PDF).unwrap();
    fs::write(&svg, "<svg/>").unwrap();
    image::RgbaImage::from_pixel(3, 2, image::Rgba([255, 8, 72, 255]))
        .save_with_format(&png, image::ImageFormat::Png)
        .unwrap();
    let (workspace, panel, cx) = connected_files(&fixture, &tmp, cx);
    click(cx, "Upload");
    cx.simulate_path_prompt_response(|_| Some(vec![pdf.clone(), svg, png]));
    cx.run_until_parked();
    click(cx, "Confirm upload");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| p.files.ready() && p.files.entries.len() == 3)
    });

    #[cfg(not(any(target_os = "macos", all(windows, feature = "windows-pdf"))))]
    {
        // Both actions fail immediately, before a read, editor, picker or tab.
        let rejected = |cx: &mut VisualTestContext| {
            assert!(cx.debug_bounds("Edit").is_none());
            assert!(cx.debug_bounds("Download").is_some());
            assert!(!cx.did_prompt_for_paths());
            cx.read_entity(&panel, |p, _| {
                assert!(p.files.ready() && p.files.document.is_none());
                assert!(matches!(&p.files.notice, Some(Err(e)) if e == FileKind::NO_VIEWER));
            });
            cx.read_entity(&workspace, |w, _| assert_eq!(w.page_ids().count(), 1));
        };
        double_click(cx, "files-row-0");
        rejected(cx);
        click(cx, "files-row-0"); // clear the previous notice
        click(cx, "Open in tab");
        rejected(cx);
    }
    #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
    let original_counts = fixture.sftp_counts();
    #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
    for double in [true, false] {
        if double {
            double_click(cx, "files-row-0");
        } else {
            click(cx, "files-row-0");
            assert!(cx.debug_bounds("Edit").is_none());
            click(cx, "Open in tab");
        }
        wait(cx, |cx| cx.debug_bounds("pdf-pixels").is_some());
        cx.read_entity(&workspace, |w, _| w.assert_pdf_fixture(1, true));
        click(cx, "pdf-next");
        wait(cx, |cx| cx.debug_bounds("pdf-prev").is_some());
        cx.read_entity(&workspace, |w, _| w.assert_pdf_fixture(2, true));
        click(cx, "pdf-prev");
        wait(cx, |cx| cx.debug_bounds("pdf-next").is_some());
        cx.read_entity(&workspace, |w, _| w.assert_pdf_fixture(1, true));
        cx.simulate_keystrokes("ctrl-s ctrl-w");
        cx.run_until_parked();
        cx.read_entity(&workspace, |w, _| assert_eq!(w.page_ids().count(), 1));
    }
    #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
    {
        // Reject truncated or stale listing data before the PDF decoder.
        cx.update(|_, cx| panel.update(cx, |p, _| p.files.entries[0].size += 1));
        double_click(cx, "files-row-0");
        wait(cx, |cx| {
            cx.read_entity(&workspace, |w, _| {
                w.notice
                    .as_ref()
                    .is_some_and(|n| n.contains("Remote file size changed"))
            })
        });
        cx.read_entity(&workspace, |w, _| assert_eq!(w.page_ids().count(), 1));
        // Dismiss the notice covering the bottom action row.
        cx.simulate_click(gpui::point(px(600.), px(765.)), Default::default());
        cx.run_until_parked();
        cx.read_entity(&workspace, |w, _| assert!(w.notice.is_none()));
        assert_eq!(fixture.sftp_counts(), original_counts);
        assert_eq!(fixture.auth.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
    click(cx, "files-row-1");
    click(cx, "Edit");
    click(cx, "Back to files");
    // The pending action cannot follow a changed selection before defer runs.
    cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.open_file_tab(window, cx);
            p.files.clear_selection();
            p.files.selected.insert(2);
            cx.notify();
        });
    });
    cx.run_until_parked();
    double_click(cx, "files-row-2");
    wait(cx, |cx| cx.debug_bounds("raster-pixels").is_some());
    cx.read_entity(&workspace, |w, _| {
        assert!(w.has_active_document() && w.active_editor().is_none());
        assert_eq!(w.page_ids().count(), 2);
    });
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    click(cx, "files-row-1");
    click(cx, "Open in tab");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.active_editor().is_some())
    });
    cx.read_entity(&workspace, |w, cx| {
        assert_eq!(
            w.active_editor().unwrap().read(cx).value().as_ref(),
            "<svg/>"
        );
    });
    assert_eq!(fs::read_to_string(pdf).unwrap(), PDF);
}

#[path = "detach_tests.rs"]
mod detach_tests;
#[path = "selection_tests.rs"]
mod selection_tests;
