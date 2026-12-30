//! Click the real browser against the fixed, non-shell archive fixture.
use super::*;
use crate::i18n::Language;
use ArchiveOutcome::*;
use std::process::Command as Tool;

fn request(queue: &Sftp, command: Command) -> Response {
    queue
        .request(command)
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap()
}

fn read(queue: &Sftp, name: &str) -> Vec<u8> {
    let Response::Data(data) = request(queue, Command::Read(format!("/fixture/{name}"))) else {
        panic!("expected data")
    };
    data
}

fn results(cx: &mut VisualTestContext, panel: &Entity<Panels>) -> Vec<(String, ArchiveOutcome)> {
    wait(cx, |cx| {
        cx.read_entity(panel, |p, _| p.files.ready() && p.files.archived.is_some())
    });
    assert!(cx.debug_bounds("archive-results").is_some());
    cx.read_entity(panel, |p, cx| {
        let receipt = p.files.archived.as_ref().unwrap();
        eprintln!("{}: {:?}", receipt.summary(cx), receipt.items);
        receipt.items.clone()
    })
}

#[gpui::test]
fn archive_compression_verifies_remote_bytes_and_members(cx: &mut TestAppContext) {
    let f = SshFixture::with_archive_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let queue = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    for (zip, name, members) in [
        (true, "archive.zip", ["D/a.txt", "note.txt"]),
        (false, "archive.tar.gz", ["./D/a.txt", "./E/b.txt"]),
    ] {
        click(cx, "files-row-0");
        if zip {
            modified_click(cx, "files-row-7", Modifiers::command());
            click(cx, "Compress .zip");
            cx.simulate_keystrokes("cmd-a");
            cx.simulate_input("../outside");
            click(cx, "Compress");
            assert!(cx.read_entity(&panel, |p, _| p.files.prompt.is_some()
                && p.files.notice.is_some()));
            check_ssh(&f);
            click(cx, "Cancel");
            click(cx, "Compress .zip");
        } else {
            modified_click(cx, "files-row-1", Modifiers::shift());
            right_click(cx, "files-row-1");
            click(cx, "file-menu-tar");
        }
        click(cx, "Compress");
        assert_eq!(
            results(cx, &panel),
            vec![(format!("/fixture/{name}"), Succeeded)]
        );
        assert!(cx.read_entity(&panel, |p, _| {
            p.files.entries.iter().any(|e| e.name == name)
        }));
        let path = tmp.path().join(name);
        fs::write(&path, read(&queue, name)).unwrap();
        let tar = |flags: &'static str, member: Option<&'static str>| {
            let out = Tool::new("/usr/bin/tar")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("TMPDIR", tmp.path())
                .current_dir(tmp.path())
                .arg(flags)
                .arg(&path)
                .args(member)
                .output()
                .unwrap();
            assert!(out.status.success());
            out.stdout
        };
        let list = String::from_utf8(tar("-tf", None)).unwrap();
        eprintln!("{name} members: {list:?}");
        let mut files: Vec<_> = list.lines().filter(|s| !s.ends_with('/')).collect();
        files.sort();
        let mut expected = members;
        expected.sort();
        assert_eq!(files, expected);
        for member in members {
            assert_eq!(
                tar("-xOf", Some(member)),
                member.trim_start_matches("./").as_bytes()
            );
        }
        click(cx, "Dismiss");
    }
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 2);
    assert_eq!(f.sftp_counts().0, 1);
}

#[gpui::test]
fn archive_batch_continues_after_exit_but_not_missing_status(cx: &mut TestAppContext) {
    let f = SshFixture::with_archive_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    cx.update(|_, cx| cx.update_global::<Preferences, _>(|p, _| p.language = Language::Zh));
    let queue = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    click(cx, "files-row-0");
    cx.simulate_keystrokes("cmd-a");
    right_click(cx, "files-row-2");
    click(cx, "file-menu-extract");
    assert!(cx.read_entity(
        &panel,
        |p, _| matches!(&p.files.prompt, Some(Prompt::Extract(entries)) if entries.len()==5)
    ));
    click(cx, "Cancel");
    check_ssh(&f);
    click(cx, "Extract archives");
    click(cx, "Extract");
    let items = results(cx, &panel);
    assert_eq!(
        items.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(),
        [
            "/fixture/a.tar.gz",
            "/fixture/b.zip",
            "/fixture/c.zip",
            "/fixture/d.zip",
            "/fixture/e.zip"
        ]
    );
    assert!(matches!(
        items.iter().map(|(_, o)| *o).collect::<Vec<_>>()[..],
        [Succeeded, Failed(1..), Succeeded, Unconfirmed, Skipped]
    ));
    cx.read_entity(&panel, |p, cx| {
        let receipt = p.files.archived.as_ref().unwrap();
        assert_eq!(
            receipt.summary(cx),
            "已解压 2 · 失败 1 · 未确认 1 · 未处理 1"
        );
        assert!(!p.files.entries.iter().any(|e| e.name == "tail.txt"));
        for name in ["first.txt", "last.txt", "lost.txt"] {
            assert!(p.files.entries.iter().any(|e| e.name == name));
        }
    });
    for name in ["first.txt", "last.txt", "lost.txt", "note.txt"] {
        assert_eq!(read(&queue, name), name.as_bytes());
    }
    assert_eq!(read(&queue, "b.zip"), b"not a ZIP archive");
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 4);
    assert_eq!(f.sftp_counts().0, 1);
}

#[gpui::test]
fn archive_stale_inputs_and_aba_do_not_submit(cx: &mut TestAppContext) {
    let f = SshFixture::with_archive_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let queue = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    click(cx, "files-row-2");
    click(cx, "Extract");
    request(&queue, Command::List("/fixture/D".into()));
    request(&queue, Command::List("/fixture".into()));
    click(cx, "Extract");
    check_ssh(&f);
    assert!(cx.read_entity(&panel, |p, _| p.files.prompt.is_none()));
    click(cx, "Refresh");
    at(cx, &panel, "/fixture");
    click(cx, "files-row-0");
    modified_click(cx, "files-row-1", Modifiers::shift());
    click(cx, "Compress .tar.gz");
    request(&queue, Command::Mkdir("/fixture/archive.tar.gz".into()));
    click(cx, "Compress");
    assert_eq!(
        results(cx, &panel),
        vec![("/fixture/archive.tar.gz".into(), Changed)]
    );
    click(cx, "Dismiss");
    click(cx, "files-row-3");
    click(cx, "Extract");
    request(
        &queue,
        Command::Rename {
            from: "/fixture/a.tar.gz".into(),
            to: "/fixture/saved".into(),
        },
    );
    request(&queue, Command::Mkdir("/fixture/a.tar.gz".into()));
    click(cx, "Extract");
    assert_eq!(
        results(cx, &panel),
        vec![("/fixture/a.tar.gz".into(), Changed)]
    );
    click(cx, "Dismiss");
    click(cx, "files-row-0");
    click(cx, "Compress .zip");
    let session = cx.read_entity(&ws, |ws, _| ws.current().unwrap().clone());
    cx.read_entity(&session, |s, _| s.disconnect_for_test());
    wait(cx, |cx| cx.read_entity(&session, |s, _| s.ended));
    assert!(cx.read_entity(&panel, |p, _| p.files.prompt.is_none()));
    check_ssh(&f);
}

#[gpui::test]
fn archive_missing_item_does_not_skip_later_valid_package(cx: &mut TestAppContext) {
    let f = SshFixture::with_archive_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    cx.update(|_, cx| cx.update_global::<Preferences, _>(|p, _| p.language = Language::En));
    let queue = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    click(cx, "files-row-2");
    modified_click(cx, "files-row-4", Modifiers::command());
    right_click(cx, "files-row-2");
    click(cx, "file-menu-extract");
    request(
        &queue,
        Command::Rename {
            from: "/fixture/a.tar.gz".into(),
            to: "/fixture/saved".into(),
        },
    );
    click(cx, "Extract");
    assert_eq!(
        results(cx, &panel),
        vec![
            ("/fixture/a.tar.gz".into(), Changed),
            ("/fixture/c.zip".into(), Succeeded),
        ]
    );
    cx.read_entity(&panel, |p, cx| {
        let receipt = p.files.archived.as_ref().unwrap();
        assert_eq!(receipt.summary(cx), "Extracted 1 · Failed 1");
        assert!(!p.files.entries.iter().any(|e| e.name == "first.txt"));
    });
    assert_eq!(read(&queue, "last.txt"), b"last.txt");
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 1);
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn archive_reviews_end_on_session_switch(cx: &mut TestAppContext) {
    let f = SshFixture::with_archive_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    cx.update(|window, cx| {
        ws.update(cx, |w, cx| {
            w.launch(
                "Second".into(),
                Target::Saved(f.profile.id.clone()),
                window,
                cx,
            )
        })
    });
    let second = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    wait(cx, |cx| {
        cx.read_entity(&second, |s, _| s.connected.is_some())
    });
    click(cx, "session-tab-1");
    for action in ["Extract", "Compress .tar.gz"] {
        click(cx, "files-row-2");
        click(cx, action);
        assert!(cx.debug_bounds("Cancel").is_some());
        click(cx, "session-tab-2");
        assert!(cx.read_entity(&ws, |w, _| w.current() == Some(&second)));
        assert!(cx.read_entity(&panel, |p, _| p.files.ready()));
        click(cx, "session-tab-1");
        assert!(cx.read_entity(&ws, |w, cx| w.current().unwrap().read(cx).panels == panel));
        assert!(cx.debug_bounds("Cancel").is_none());
    }
    assert_eq!(f.auth.load(Ordering::SeqCst), 2);
    assert_eq!(f.sftp_counts().0, 1);
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
}

#[gpui::test]
fn archive_editor_switch_revokes_held_press_but_keeps_submitted_batch(cx: &mut TestAppContext) {
    let f = SshFixture::with_archive_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    double_click(cx, "files-row-7");
    wait(cx, |cx| {
        cx.read_entity(&ws, |w, _| w.active_editor().is_some())
    });
    let editor = cx.read_entity(&ws, |w, _| w.active.unwrap());
    click(cx, "session-tab-1");
    click(cx, "files-row-2");
    modified_click(cx, "files-row-4", Modifiers::command());
    click(cx, "Extract archives");
    let position = cx.debug_bounds("Extract").unwrap().center();
    cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::none());
    cx.update(|window, cx| ws.update(cx, |w, cx| w.activate(editor, window, cx)));
    cx.run_until_parked();
    assert!(cx.read_entity(&ws, |w, _| w.active_editor().is_some()));
    assert!(cx.read_entity(&panel, |p, _| p.files.ready()));
    cx.update(|window, cx| ws.update(cx, |w, cx| w.activate(w.tabs[0].id, window, cx)));
    cx.run_until_parked();
    cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.read_entity(&panel, |p, _| p.files.ready() && p.files.archived.is_none()));
    check_ssh(&f);

    // Leave again in the same turn as confirmation, before the first reply.
    click(cx, "Extract archives");
    cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.confirm(window, cx));
        assert!(panel.read(cx).files.busy());
        ws.update(cx, |w, cx| w.activate(editor, window, cx));
    });
    wait(cx, |cx| cx.read_entity(&panel, |p, _| p.files.ready()));
    assert!(cx.read_entity(&ws, |w, _| w.active_editor().is_some()));
    click(cx, "session-tab-1");
    assert_eq!(
        results(cx, &panel),
        vec![
            ("/fixture/a.tar.gz".into(), Succeeded),
            ("/fixture/c.zip".into(), Succeeded),
        ]
    );
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 2);
}

fn deactivate_review(cx: &mut VisualTestContext, panel: &Entity<Panels>) {
    assert!(cx.update(|window, _| window.is_window_active()));
    assert!(cx.read_entity(panel, |p, _| p.files.prompt.is_some()));
    cx.deactivate_window();
    cx.run_until_parked();
    assert!(!cx.update(|window, _| window.is_window_active()));
    assert!(cx.read_entity(panel, |p, _| p.files.ready()));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert!(cx.debug_bounds("Cancel").is_none());
}

#[gpui::test]
fn archive_modified_first_click_binds_each_review_to_its_window(cx: &mut TestAppContext) {
    let f = SshFixture::with_archive_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    cx.update(|window, _| window.activate_window());
    modified_click(cx, "files-row-2", Modifiers::command());
    click(cx, "Extract");
    deactivate_review(cx, &panel);
    click(cx, "Extract");
    assert!(cx.debug_bounds("Cancel").is_some());
    let main = cx.update(|window, _| window.window_handle());
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Open in a separate window");
    let receiver = cx.windows().into_iter().find(|w| *w != main).unwrap();
    let mut child = VisualTestContext::from_window(receiver, cx);
    child.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
        window.activate_window();
    });
    child.run_until_parked();
    assert!(child.read_entity(&panel, |p, _| p.files.ready() && p.files.notice.is_none()));
    modified_click(&mut child, "files-row-2", Modifiers::command());
    modified_click(&mut child, "files-row-0", Modifiers::command());
    modified_click(&mut child, "files-row-1", Modifiers::command());
    click(&mut child, "Compress .tar.gz");
    deactivate_review(&mut child, &panel);
    click(&mut child, "Compress .tar.gz");
    assert!(child.debug_bounds("Cancel").is_some());
    click(&mut child, "toolbar-Return to main window");
    cx.run_until_parked();
    assert!(cx.read_entity(&panel, |p, _| p.files.ready() && p.files.notice.is_none()));
    check_ssh(&f);
    click(cx, "Compress .tar.gz");
    click(cx, "Compress");
    assert_eq!(
        results(cx, &panel),
        vec![("/fixture/archive.tar.gz".into(), Succeeded)]
    );
    assert_eq!(f.sftp_counts().0, 1);
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 1);
}
