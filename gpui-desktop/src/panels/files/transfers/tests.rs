//! GPUI test-platform pointer/picker dispatch across a real protocol loopback.
//! No configured host, shell, snapshot, home directory or real picker is used.
use super::*;
use crate::{Theme, Workspace, panels};
use gpui::{Modifiers, TestAppContext, VisualTestContext, size};
use std::{fs, sync::atomic::Ordering, time::Instant};
use vibeshell_native_core::{SshFixture, Target};

#[track_caller]
fn wait(cx: &mut VisualTestContext, mut ready: impl FnMut(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while !ready(cx) {
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for SFTP panel"
        );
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
fn confirm_and_download_batches_on_one_session(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    cx.update(|cx| {
        panels::init(cx);
        cx.update_global::<crate::terminal::Preferences, _>(|p, _| {
            p.language = crate::i18n::Language::En
        });
        cx.set_global(Theme("paper-white".into()));
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        // A detached owner sentinel suppresses snapshot autosave.
        Workspace::new(
            Ok(fixture.backend.clone()),
            Some(cx.weak_entity()),
            Ok(None),
            window,
            cx,
        )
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
        });
    });
    cx.run_until_parked();
    click(cx, "trust-and-connect");
    let session = cx.read_entity(&workspace, |view, _| view.current().unwrap().clone());
    wait(cx, |cx| {
        cx.read_entity(&session, |s, _| s.connected.is_some())
    });
    let panel = cx.read_entity(&session, |s, _| s.panels.clone());
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Files");
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("a.txt");
    let b = tmp.path().join("b.bin");
    let bytes = vec![0xf8; 95_000];
    fs::write(&a, "你好\r\n").unwrap();
    fs::write(&b, &bytes).unwrap();
    let choose = |cx: &mut VisualTestContext| {
        click(cx, "Upload");
        assert!(cx.read_entity(&session, |s, cx| s.dirty(cx)));
        // Keep a pending picker, visit another action, then Close. Returning
        // to Files must discard that action as well as its visual review.
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "toolbar-Recordings");
        click(cx, "Record SSH output");
        assert!(cx.debug_bounds("Start recording").is_some());
        click(cx, "Close");
        assert!(cx.read_entity(&session, |s, _| s.panel == Some(panels::Page::Files)));
        assert!(cx.debug_bounds("Start recording").is_none());
        assert!(
            fixture
                .backend
                .database()
                .recording_list(None)
                .unwrap()
                .is_empty()
        );
        cx.simulate_path_prompt_response(|opts| {
            assert!(opts.files && opts.multiple && !opts.directories);
            Some(vec![a.clone(), b.clone()])
        });
        cx.run_until_parked();
    };
    choose(cx);
    click(cx, "Cancel");
    cx.read_entity(&panel, |p, _| {
        assert!(p.files.report.is_none() && p.files.entries.is_empty() && !p.files.busy());
    });
    choose(cx);
    click(cx, "Confirm upload");
    let ready = |cx: &mut VisualTestContext| cx.read_entity(&panel, |p, _| p.files.ready());
    wait(cx, ready);
    cx.read_entity(&panel, |p, _| {
        let receipt = p.files.report.as_ref().unwrap();
        assert!(receipt.failures.is_empty(), "{:?}", receipt.failures);
        assert_eq!(receipt.completed, 2);
        assert_eq!(p.files.entries.len(), 2);
        assert!(p.files.entries.iter().all(|e| !e.is_dir));
        assert_eq!(p.files.entries[1].size, bytes.len() as u64);
    });

    // A local collision must not affect the subsequent item or corrupt either.
    let dest = tmp.path().join("received");
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join("a.txt"), "untouched").unwrap();
    click(cx, "files-row-0");
    let bounds = cx.debug_bounds("files-row-1").unwrap();
    cx.simulate_click(
        bounds.center(),
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    cx.run_until_parked();
    click(cx, "Download files");
    cx.simulate_path_prompt_response(|opts| {
        assert!(!opts.files && !opts.multiple && opts.directories);
        Some(vec![dest.clone()])
    });
    cx.run_until_parked();
    assert_eq!(dest.read_dir().unwrap().count(), 1);
    click(cx, "Confirm download");
    wait(cx, ready);
    cx.read_entity(&panel, |p, _| {
        let receipt = p.files.report.as_ref().unwrap();
        assert_eq!(receipt.completed, 1);
        assert_eq!(receipt.failures.len(), 1);
        assert!(receipt.failures[0].starts_with("a.txt:"));
    });
    assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"untouched");
    assert_eq!(fs::read(dest.join("b.bin")).unwrap(), bytes);
    assert_eq!(dest.read_dir().unwrap().count(), 2);
    // An explicit directory picker and review are required in both directions.
    let tree = tmp.path().join("tree");
    fs::create_dir_all(tree.join("图/empty")).unwrap();
    fs::write(tree.join("图/.payload"), &bytes).unwrap();
    let choose_folder = |cx: &mut VisualTestContext, folder: &PathBuf| {
        cx.simulate_path_prompt_response(|opts| {
            assert!(opts.directories && !opts.multiple && !opts.files);
            Some(vec![folder.clone()])
        });
        cx.run_until_parked();
        cx.read_entity(&panel, |p, cx| {
            let Some(Prompt::Transfer(plan)) = &p.files.prompt else {
                panic!("Missing folder confirmation")
            };
            let review = plan.review(cx);
            assert!(review.contains("including hidden files") && review.contains("/fixture/tree"));
        });
    };
    click(cx, "Upload folder");
    choose_folder(cx, &tree);
    click(cx, "Cancel");
    assert_eq!(cx.read_entity(&panel, |p, _| p.files.entries.len()), 2);
    click(cx, "Upload folder");
    choose_folder(cx, &tree);
    click(cx, "Confirm upload");
    wait(cx, ready);
    cx.read_entity(&panel, |p, _| {
        let receipt = p.files.report.as_ref().unwrap();
        assert!(receipt.failures.is_empty(), "{:?}", receipt.failures);
        assert_eq!(receipt.completed, 1);
        assert!(p.files.entries[0].is_dir && p.files.entries[0].name == "tree");
    });
    click(cx, "files-row-0");
    click(cx, "Download folder");
    choose_folder(cx, &dest);
    assert!(!dest.join("tree").exists());
    click(cx, "Confirm download");
    wait(cx, ready);
    cx.read_entity(&panel, |p, _| {
        let receipt = p.files.report.as_ref().unwrap();
        assert!(receipt.failures.is_empty(), "{:?}", receipt.failures);
        assert_eq!(receipt.completed, 1);
    });
    assert_eq!(fs::read(dest.join("tree/图/.payload")).unwrap(), bytes);
    assert!(dest.join("tree/图/empty").is_dir());
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    assert!(!cx.read_entity(&session, |s, cx| s.dirty(cx)));
}
