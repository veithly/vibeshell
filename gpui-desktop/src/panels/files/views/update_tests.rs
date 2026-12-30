//! Only new files in disposable, per-login memory stores may be replaced.
use super::*;
use std::path::Path;

fn pick(cx: &mut VisualTestContext, source: &Path, action: &'static str) {
    click(cx, action);
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files && !options.multiple);
        Some(vec![source.to_owned()])
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("Compare files").is_some());
    assert!(cx.debug_bounds("Replace files").is_none());
}

fn compare(cx: &mut VisualTestContext, panel: &Entity<Panels>) -> String {
    click(cx, "Compare files");
    wait(cx, |cx| cx.read_entity(panel, |p, _| !p.files.busy()));
    cx.read_entity(panel, |p, cx| {
        let Some(Prompt::Update(review)) = &p.files.prompt else {
            panic!(
                "missing manifest: {:?} {:?}",
                p.files.notice,
                p.files.report.as_ref().map(|r| &r.notes)
            )
        };
        let text = format!("{}\n{}", review.warning(cx), review.details(cx));
        eprintln!("{text}");
        text
    })
}

fn receipt(cx: &mut VisualTestContext, panel: &Entity<Panels>, success: bool) -> Vec<String> {
    wait(cx, |cx| {
        cx.read_entity(panel, |p, _| p.files.ready() && p.files.report.is_some())
    });
    cx.read_entity(panel, |p, cx| {
        let report = p.files.report.as_ref().unwrap();
        let (heading, warning) = report.sync.as_ref().unwrap().text(cx);
        eprintln!("sync receipt: {heading} {warning:?} {:?}", report.notes);
        assert!(report.failures.is_empty());
        assert_eq!(warning.is_none(), success);
        if let Some(warning) = warning {
            vec![format!("{heading}\n{warning}\n{}", report.notes.join("\n"))]
        } else {
            report.notes.clone()
        }
    })
}

fn assert_heading(cx: &mut VisualTestContext, panel: &Entity<Panels>, expected: &str) {
    cx.read_entity(panel, |p, cx| {
        let receipt = p.files.report.as_ref().unwrap().sync.as_ref().unwrap();
        assert_eq!(receipt.text(cx).0, expected);
    });
}

#[gpui::test]
fn reviewed_sync_mixed_current_directory_is_read_only_until_confirmed(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    cx.update(|_, cx| {
        cx.update_global::<Preferences, _>(|p, _| p.language = crate::i18n::Language::En)
    });
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    let initial = tmp.path().join("initial");
    let source = tmp.path().join("changes");
    let old = vec![0u8; 131073];
    let mut new = old.clone();
    *new.last_mut().unwrap() = 255;
    for root in [&initial, &source] {
        fs::create_dir_all(root.join("nested")).unwrap();
        fs::write(root.join("same"), b"abc").unwrap();
        fs::write(
            root.join("nested/late.bin"),
            if root == &initial { &old } else { &new },
        )
        .unwrap();
        fs::write(
            root.join("size"),
            if root == &initial {
                b"x".as_slice()
            } else {
                b"larger".as_slice()
            },
        )
        .unwrap();
    }
    fs::write(initial.join("extra"), b"remote-only").unwrap();
    fs::write(initial.join("conflict"), b"keep").unwrap();
    fs::write(initial.join("secret.log"), b"excluded").unwrap();
    fs::create_dir(source.join("conflict")).unwrap();
    fs::create_dir(source.join("empty")).unwrap();
    fs::write(source.join(".gitignore"), "*.log\n").unwrap();
    fs::write(source.join("secret.log"), b"no").unwrap();
    fs::write(source.join("added"), b"added").unwrap();
    send(cx, &panel, "Sync here", initial);
    let originals = || {
        bytes(&q, "nested/late.bin", &old);
        bytes(&q, "size", b"x");
        bytes(&q, "extra", b"remote-only");
        bytes(&q, "same", b"abc");
        bytes(&q, "conflict", b"keep");
        bytes(&q, "secret.log", b"excluded");
        assert!(
            q.request(Command::Read("/fixture/added".into()))
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .is_err()
        );
        assert_eq!(f.sftp_counts().1, 0);
    };
    for cancel in [true, false] {
        pick(cx, &source, "Review updates…");
        originals();
        let text = compare(cx, &panel);
        for item in [
            "To: /fixture",
            "Add 3 · Replace 2 · Skip 1 · Conflicts 1",
            "Replace · /fixture/nested/late.bin",
            "Replace · /fixture/size",
            "Skip identical · /fixture/same",
            "Type conflict, keep · /fixture/conflict",
            "Add · /fixture/added",
            "Add folder · /fixture/empty/",
        ] {
            assert!(text.contains(item), "{item}");
        }
        assert!(!text.contains("secret.log") && !text.contains("extra\n"));
        originals();
        if cancel {
            click(cx, "Cancel");
            originals();
        }
    }
    click(cx, "Replace & add");
    let notes = receipt(cx, &panel, true);
    assert_heading(cx, &panel, "Sync complete · 5 items written");
    assert_eq!(notes[0], "Add 3 · Replace 2 · Skip 1 · Conflicts 1");
    bytes(&q, "nested/late.bin", &new);
    for (path, data) in [
        ("size", "larger"),
        ("extra", "remote-only"),
        ("same", "abc"),
        ("conflict", "keep"),
        ("secret.log", "excluded"),
        ("added", "added"),
        (".gitignore", "*.log\n"),
    ] {
        bytes(&q, path, data.as_bytes());
    }
    names(&q, "empty", &[]);
    assert_eq!(f.sftp_counts().1, 2);
    check_ssh(&f);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn reviewed_sync_refuses_unreadable_or_unsafe_targets(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    cx.update(|_, cx| {
        cx.update_global::<Preferences, _>(|p, _| p.language = crate::i18n::Language::En)
    });
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    for (name, error) in [
        ("replaced.mp4", "Cannot compare"),
        ("legacy.txt", "Atomic replacement is unavailable"),
    ] {
        let seed = tmp.path().join(name);
        fs::write(&seed, b"old").unwrap();
        send(cx, &panel, "Upload", seed);
        let source = tmp.path().join(format!("local-{name}"));
        fs::create_dir(&source).unwrap();
        fs::write(source.join(name), b"new").unwrap();
        pick(cx, &source, "Review updates…");
        bytes(&q, name, b"old");
        click(cx, "Compare files");
        assert!(receipt(cx, &panel, false)[0].contains(error));
        bytes(&q, name, b"old");
    }
    assert_eq!(f.sftp_counts().1, 0);
    check_ssh(&f);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn reviewed_sync_lost_reply_is_not_retried(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    cx.update(|_, cx| {
        cx.update_global::<Preferences, _>(|p, _| p.language = crate::i18n::Language::En)
    });
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    let name = "disconnect.txt";
    let seed = tmp.path().join(name);
    fs::write(&seed, b"old").unwrap();
    send(cx, &panel, "Upload", seed);
    let source = tmp.path().join("changes");
    fs::create_dir(&source).unwrap();
    fs::write(source.join(name), b"new").unwrap();
    fs::write(source.join("aaa"), b"first").unwrap();
    fs::write(source.join("remaining"), b"not sent").unwrap();
    pick(cx, &source, "Review updates…");
    bytes(&q, name, b"old");
    compare(cx, &panel);
    bytes(&q, name, b"old");
    click(cx, "Replace & add");
    let result = receipt(cx, &panel, false);
    assert_heading(cx, &panel, "Sync stopped · Verified writes: 1");
    assert!(result[0].contains("Write unconfirmed: /fixture/disconnect.txt"));
    assert!(result[0].contains("Not started: 1"));
    assert!(result[0].contains("Written · /fixture/aaa"));
    assert!(!result[0].contains("Not written:"));
    bytes(&q, "aaa", b"first");
    bytes(&q, name, b"new");
    assert_eq!(f.sftp_counts(), (3, 1, 1));
    pick(cx, &source, "Review updates…");
    assert!(compare(cx, &panel).contains("Add 1 · Replace 0 · Skip 2"));
    click(cx, "Add only");
    receipt(cx, &panel, true);
    bytes(&q, name, b"new");
    bytes(&q, "remaining", b"not sent");
    assert_heading(cx, &panel, "Sync complete · 1 item written");
    pick(cx, &source, "Review updates…");
    assert!(compare(cx, &panel).contains("Add 0 · Replace 0 · Skip 3"));
    click(cx, "Done");
    receipt(cx, &panel, true);
    assert_heading(cx, &panel, "Sync complete · 0 items written");
    assert_eq!(f.sftp_counts().1, 1);
    check_ssh(&f);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn reviewed_sync_preflight_and_unconfirmed_first_write_are_distinct(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    cx.update(|_, cx| {
        cx.update_global::<Preferences, _>(|p, _| p.language = crate::i18n::Language::Zh)
    });
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    let name = "disconnect.txt";
    let seed = tmp.path().join(name);
    fs::write(&seed, b"old").unwrap();
    send(cx, &panel, "Upload", seed);
    let source = tmp.path().join("changes");
    fs::create_dir(&source).unwrap();
    fs::write(source.join(name), b"new").unwrap();
    pick(cx, &source, "Review updates…");
    compare(cx, &panel);
    fs::write(source.join("later"), b"not sent").unwrap();
    click(cx, "Replace files");
    let preflight = receipt(cx, &panel, false);
    assert_heading(cx, &panel, "同步已停止 · 已写入 0 项");
    assert!(preflight[0].contains("1 项未处理。请核对远端后重新比较。"));
    assert!(!preflight[0].contains("写入未确认"));
    bytes(&q, name, b"old");
    assert_eq!(f.sftp_counts().1, 0);

    pick(cx, &source, "Review updates…");
    compare(cx, &panel);
    click(cx, "Replace & add");
    let stopped = receipt(cx, &panel, false);
    assert_heading(cx, &panel, "同步已停止 · 已确认写入 0 项");
    assert!(stopped[0].contains("写入未确认：/fixture/disconnect.txt"));
    assert!(stopped[0].contains("后续 1 项未处理。请核对远端后重新比较。"));
    bytes(&q, name, b"new");
    assert_eq!(f.sftp_counts().1, 1);
    check_ssh(&f);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn reviewed_sync_must_recheck_both_sides_and_origin(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let (q, id) = cx.read_entity(&panel, |p, _| {
        (p.files.session.clone().unwrap(), p.files.id.clone())
    });
    let seed = tmp.path().join("value");
    fs::write(&seed, b"old").unwrap();
    send(cx, &panel, "Upload", seed);
    let alt = f.backend.sftp(&id).unwrap();
    request(&alt, Command::List("/fixture".into()));
    let compare_plan = |queue: &Sftp, root: &Path| {
        let Response::FolderReview(review) = request(
            queue,
            Command::CompareFolder {
                local: root.to_owned(),
                remote: "/fixture".into(),
                revision: queue.listing_revision(),
            },
        ) else {
            panic!("missing review")
        };
        review
    };
    let fail = |queue: &Sftp, plan| {
        let result = queue
            .request(Command::ApplyFolder(plan))
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        eprintln!("expired: {result:?}");
        assert!(result.unwrap_err().contains("Compare again"));
    };
    let source = tmp.path().join("source");
    let other = tmp.path().join("other");
    for (root, data) in [(&source, b"new"), (&other, b"alt")] {
        fs::create_dir(root).unwrap();
        fs::write(root.join("value"), data).unwrap();
    }
    fail(&alt, compare_plan(&q, &source));
    bytes(&q, "value", b"old");
    let stale = compare_plan(&q, &source);
    request(&q, Command::List("/fixture".into()));
    fail(&q, stale);
    bytes(&q, "value", b"old");
    let stale = compare_plan(&q, &source);
    fs::write(source.join("late"), b"added later").unwrap();
    fail(&q, stale);
    bytes(&q, "value", b"old");
    let stale = compare_plan(&q, &source);
    request(&alt, Command::Mkdir("/fixture/late".into()));
    fail(&q, stale);
    bytes(&q, "value", b"old");
    let stale = compare_plan(&q, &source);
    let rival = compare_plan(&alt, &other);
    assert!(matches!(
        request(&alt, Command::ApplyFolder(rival)),
        Response::FolderUpdated { written: 1 }
    ));
    bytes(&q, "value", b"alt");
    fail(&q, stale);
    bytes(&q, "value", b"alt");
    assert_eq!(f.sftp_counts().1, 1);
    check_ssh(&f);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn reviewed_sync_stage_failure_preserves_original(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    let name = "interrupt.txt";
    let seed = tmp.path().join(name);
    fs::write(&seed, b"old").unwrap();
    send(cx, &panel, "Upload", seed);
    let source = tmp.path().join("changes");
    fs::create_dir(&source).unwrap();
    cx.update(|_, cx| {
        cx.update_global::<Preferences, _>(|p, _| p.language = crate::i18n::Language::Zh)
    });
    fs::write(source.join("aaa"), b"first").unwrap();
    fs::write(source.join(name), vec![127; 70000]).unwrap();
    fs::write(source.join("tail"), b"later").unwrap();
    pick(cx, &source, "Review updates…");
    bytes(&q, name, b"old");
    compare(cx, &panel);
    bytes(&q, name, b"old");
    click(cx, "Replace & add");
    let result = receipt(cx, &panel, false);
    assert_heading(cx, &panel, "同步已停止 · 已确认写入 1 项");
    assert!(result[0].contains("未写入：/fixture/interrupt.txt"));
    assert!(result[0].contains("后续 1 项未处理。请核对远端后重新比较。"));
    assert!(result[0].contains("Not published") && result[0].contains(".part"));
    bytes(&q, "aaa", b"first");
    assert!(
        q.request(Command::Read("/fixture/tail".into()))
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .is_err()
    );
    bytes(&q, name, b"old");
    assert_eq!(f.sftp_counts().1, 0);
    check_ssh(&f);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn reviewed_sync_narrow_split_needs_fresh_press(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    let seed = tmp.path().join("tree");
    let source = tmp.path().join("changes");
    for root in [&seed, &source] {
        fs::create_dir(root).unwrap();
        for i in 0..9 {
            fs::write(
                root.join(format!("file-{i}")),
                if root == &seed { b"old" } else { b"new" },
            )
            .unwrap();
        }
    }
    send(cx, &panel, "Upload folder", seed);
    click(cx, "Dismiss");
    cx.update(|_, cx| {
        cx.update_global::<Preferences, _>(|p, _| p.language = crate::i18n::Language::Zh)
    });
    cx.simulate_resize(size(px(800.), px(600.)));
    split_top(cx, &ws, &f);
    let resize = |cx: &mut VisualTestContext, share| {
        cx.update(|_, cx| {
            ws.update(cx, |w, cx| {
                w.groups[0].resize(&[], share).unwrap();
                cx.notify();
            })
        });
        cx.run_until_parked();
    };
    resize(cx, 8000);
    click(cx, "files-row-0");
    pick(cx, &source, "Review updates…");
    bytes(&q, "tree/file-8", b"old");
    let text = compare(cx, &panel);
    assert!(text.contains("替换 9") && text.contains("目标：/fixture/tree"));
    bytes(&q, "tree/file-8", b"old");
    resize(cx, 4000);
    let apply = cx.debug_bounds("Replace files").unwrap();
    let warning = cx.debug_bounds("file-prompt-warning").unwrap();
    let paths = cx.debug_bounds("file-prompt-paths").unwrap();
    assert!(
        paths.size.height >= px(38.)
            && warning.bottom() <= paths.top()
            && paths.bottom() <= apply.top()
    );
    cx.simulate_event(gpui::ScrollEvent {
        position: paths.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-2000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    let last = cx.debug_bounds("file-prompt-objects").unwrap();
    eprintln!("sync: {warning:?} {paths:?} {last:?} {apply:?}");
    assert!((last.bottom() - paths.bottom()).abs() <= px(1.));
    assert_eq!(cx.debug_bounds("file-prompt-warning"), Some(warning));
    cx.simulate_mouse_down(apply.center(), MouseButton::Left, Modifiers::none());
    resize(cx, 2000);
    assert!(cx.debug_bounds("Replace files").is_none());
    assert!(cx.debug_bounds("Cancel").is_some());
    cx.update(|w, cx| panel.update(cx, |p, cx| p.confirm(w, cx)));
    resize(cx, 4000);
    assert_eq!(cx.debug_bounds("Replace files"), Some(apply));
    cx.simulate_mouse_up(apply.center(), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.read_entity(&panel, |p, _| matches!(
        p.files.prompt,
        Some(Prompt::Update(_))
    ) && !p.files.busy()));
    bytes(&q, "tree/file-8", b"old");
    assert_eq!(f.sftp_counts().1, 0);
    click(cx, "Replace files");
    receipt(cx, &panel, true);
    for i in 0..9 {
        bytes(&q, &format!("tree/file-{i}"), b"new");
    }
    assert_eq!(f.sftp_counts().1, 9);
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn reviewed_sync_context_review_rejects_late_same_size_edit(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    let name = "competing.txt";
    let seed = tmp.path().join(name);
    fs::write(&seed, b"old").unwrap();
    send(cx, &panel, "Upload", seed);
    click(cx, "Dismiss");
    let source = tmp.path().join("changes");
    fs::create_dir(&source).unwrap();
    fs::write(source.join(name), b"new").unwrap();
    right_click(cx, "files-blank-None");
    pick(cx, &source, "file-menu-updates");
    bytes(&q, name, b"old");
    compare(cx, &panel);
    bytes(&q, name, b"old");
    click(cx, "Replace files");
    let result = receipt(cx, &panel, false);
    assert!(result[0].contains("Not published") && result[0].contains("Compare again"));
    assert!(cx.read_entity(&panel, |p, _| matches!(
        &p.files.report.as_ref().unwrap().sync,
        Some(updates::Receipt::Stopped {
            written: 0,
            remaining: 0,
            unconfirmed: false,
            ..
        })
    )));
    // The disposable peer simulates another writer during FSETSTAT.
    bytes(&q, name, b"zzz");
    assert_eq!(f.sftp_counts().1, 0);
    check_ssh(&f);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn reviewed_sync_rejects_links_and_drops_stale_review(cx: &mut TestAppContext) {
    let f = SshFixture::with_delete_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    let source = tmp.path().join("changes");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("a.txt"), b"new").unwrap();
    pick(cx, &source, "Review updates…");
    bytes(&q, "a.txt", b"a.txt");
    compare(cx, &panel);
    bytes(&q, "a.txt", b"a.txt");
    request(&q, Command::List("/fixture".into()));
    click(cx, "Replace files");
    assert!(cx.read_entity(&panel, |p, _| p.files.prompt.is_none() && !p.files.busy()));
    bytes(&q, "a.txt", b"a.txt");
    click(cx, "Refresh");
    at(cx, &panel, "/fixture");
    fs::write(source.join("link"), b"never").unwrap();
    pick(cx, &source, "Review updates…");
    bytes(&q, "Kept/safe.txt", b"Kept/safe.txt");
    click(cx, "Compare files");
    assert!(receipt(cx, &panel, false)[0].contains("Links"));
    bytes(&q, "a.txt", b"a.txt");
    bytes(&q, "Kept/safe.txt", b"Kept/safe.txt");
    assert_eq!(f.sftp_counts().1, 0);
    check_ssh(&f);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn reviewed_sync_first_toolbar_visit_revokes_comparison_and_press(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    let seed = tmp.path().join("sample");
    fs::write(&seed, b"old").unwrap();
    send(cx, &panel, "Upload", seed);
    click(cx, "Dismiss");
    let source = tmp.path().join("changes");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("sample"), b"new").unwrap();

    // Hold the first comparison at the fixture's REALPATH barrier. A tiny
    // comparison can otherwise finish before the click helper returns.
    let paused = tmp.path().join("paused");
    fs::create_dir(&paused).unwrap();
    let barrier = paused.join("observe-paused.txt");
    fs::write(&barrier, b"same").unwrap();
    request(
        &q,
        Command::Upload {
            local: barrier,
            remote: "/fixture/observe-paused.txt".into(),
        },
    );
    fs::write(paused.join("sample"), b"new").unwrap();

    // No file row, keyboard selection or context menu before either gesture.
    for during_compare in [true, false] {
        pick(
            cx,
            if during_compare { &paused } else { &source },
            "Review updates…",
        );
        bytes(&q, "sample", b"old");
        let held = if during_compare {
            let channels = f.sftp_counts().0;
            click(cx, "Compare files");
            wait(cx, |_| f.sftp_counts().0 > channels);
            assert!(cx.read_entity(&panel, |p, _| p.files.busy()));
            None
        } else {
            compare(cx, &panel);
            bytes(&q, "sample", b"old");
            let at = cx.debug_bounds("Replace files").unwrap().center();
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
            Some(at)
        };
        cx.deactivate_window();
        cx.run_until_parked();
        assert!(!cx.update(|w, _| w.is_window_active()));
        assert!(cx.read_entity(&panel, |p, _| p.files.prompt.is_none()));
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        if let Some(at) = held {
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
        } else {
            f.release_observation();
            receipt(cx, &panel, false);
            assert!(cx.read_entity(&panel, |p, _| p.files.report.as_ref().unwrap().stopped));
            click(cx, "Dismiss");
        }
        assert!(cx.read_entity(&panel, |p, _| p.files.ready()));
        bytes(&q, "sample", b"old");
        assert_eq!(f.sftp_counts().1, 0);
    }
    pick(cx, &source, "Review updates…");
    compare(cx, &panel);
    click(cx, "Replace files");
    receipt(cx, &panel, true);
    bytes(&q, "sample", b"new");
    assert_eq!(f.sftp_counts().1, 1);
    check_ssh(&f);
    assert!(f.removal_requests().is_empty());
}

#[gpui::test]
fn reviewed_sync_progress_keeps_cancel_and_checks_new_ancestor_rules(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let q = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    let seed = tmp.path().join("slow");
    fs::create_dir(&seed).unwrap();
    fs::write(seed.join("zz"), b"old").unwrap();
    send(cx, &panel, "Upload folder", seed);
    click(cx, "Dismiss");
    let source = tmp.path().join("changes");
    fs::create_dir_all(source.join("slow")).unwrap();
    // The disposable peer delays every write after the first 32 KiB.
    cx.update(|_, cx| {
        cx.update_global::<Preferences, _>(|p, _| p.language = crate::i18n::Language::En)
    });
    fs::write(source.join("aaa"), b"first").unwrap();
    fs::write(source.join("slow/zz"), vec![9; 131073]).unwrap();
    for cancel in [true, false] {
        if !cancel {
            fs::write(source.join("bbb"), b"later").unwrap();
        }
        pick(cx, &source, "Review updates…");
        bytes(&q, "slow/zz", b"old");
        compare(cx, &panel);
        bytes(&q, "slow/zz", b"old");
        click(cx, "Replace & add");
        let button = cx.debug_bounds("Cancel transfer").unwrap();
        wait(cx, |cx| {
            cx.read_entity(&panel, |p, _| {
                p.files
                    .running
                    .as_ref()
                    .is_some_and(|r| r.progress.progress().0 > 5)
            })
        });
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        eprintln!(
            "Cancel: {button:?} after progress: {:?}",
            cx.debug_bounds("Cancel transfer")
        );
        assert_eq!(cx.debug_bounds("Cancel transfer"), Some(button));
        if cancel {
            cx.simulate_click(button.center(), Modifiers::none());
            cx.run_until_parked();
            let result = receipt(cx, &panel, false);
            assert_heading(cx, &panel, "Sync stopped · Verified writes: 1");
            assert!(result[0].contains("Not written: /fixture/slow/zz"));
            assert!(result[0].contains("Not started: 0"));
            assert!(cx.read_entity(&panel, |p, _| p.files.report.as_ref().unwrap().stopped));
        } else {
            use std::io::Write;
            fs::File::create_new(source.join(".gitignore"))
                .unwrap()
                .write_all(b"slow/zz\n")
                .unwrap();
            let failures = receipt(cx, &panel, false);
            assert_heading(cx, &panel, "Sync stopped · Verified writes: 1");
            assert!(failures[0].contains("Written · /fixture/bbb"));
            assert!(!failures[0].contains("Written · /fixture/aaa"));
            bytes(&q, "bbb", b"later");
            assert!(failures[0].contains(".gitignore") && failures[0].contains("Compare again"));
        }
        bytes(&q, "aaa", b"first");
        bytes(&q, "slow/zz", b"old");
        assert_eq!(f.sftp_counts().1, 0);
        click(cx, "Dismiss");
    }
    pick(cx, &source, "Review updates…");
    assert!(!compare(cx, &panel).contains("/fixture/slow/zz"));
    click(cx, "Cancel");
    bytes(&q, "slow/zz", b"old");
    check_ssh(&f);
    assert!(f.removal_requests().is_empty());
}
