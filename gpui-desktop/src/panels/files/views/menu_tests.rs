//! Drive the real popover, file picker replies and session-owned reviews.
use super::*;

#[track_caller]
fn no_menu(cx: &mut VisualTestContext) {
    assert!(cx.debug_bounds("file-menu").is_none());
}

#[gpui::test]
fn context_targets_selection_and_blank_in_every_view(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = fixture_files(&f, &tmp, cx);
    click(cx, "Dismiss");
    hidden(cx, false);
    for mode in [
        "toolbar-Details view",
        "toolbar-Icon view",
        "toolbar-Column view",
    ] {
        click(cx, mode);
        click(cx, "files-row-1");
        modified_click(cx, "files-row-3", Modifiers::command());
        right_click(cx, "files-row-1");
        assert!(cx.debug_bounds("file-menu-rename").is_none());
        assert!(cx.debug_bounds("file-menu-delete").is_some());
        menu_copy(cx, "/fixture/a.txt\n/fixture/c.txt");
        modified_click(cx, "files-row-2", Modifiers::shift());
        right_click(cx, "files-blank-None");
        menu_copy(cx, "/fixture/b 中.txt\n/fixture/c.txt");

        if mode == "toolbar-Icon view" {
            let tile = cx.debug_bounds("files-row-1").unwrap();
            let gap = gpui::point(tile.center().x, tile.bottom() + px(1.));
            for (down, up) in [(tile.center(), gap), (gap, tile.center())] {
                for button in [MouseButton::Left, MouseButton::Right] {
                    cx.simulate_mouse_down(down, button, Modifiers::none());
                    cx.simulate_mouse_up(up, button, Modifiers::none());
                    cx.run_until_parked();
                    no_menu(cx);
                }
            }
            cx.simulate_mouse_down(gap, MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(gap, MouseButton::Right, Modifiers::none());
            cx.run_until_parked();
            menu_copy(cx, "/fixture/b 中.txt\n/fixture/c.txt");
        }

        right_click(cx, "files-row-1");
        click(cx, "file-menu-rename");
        cx.read_entity(&panel, |p, cx| {
            let Some(Prompt::Rename(entry, input)) = &p.files.prompt else {
                panic!("no rename")
            };
            assert_eq!(entry.path, "/fixture/a.txt");
            assert_eq!(input.read(cx).value().as_ref(), "a.txt");
        });
        click(cx, "Cancel");
        right_click(cx, "files-row-2");
        click(cx, "file-menu-delete");
        assert!(cx.read_entity(&panel, |p, _| matches!(&p.files.prompt,
            Some(Prompt::Delete(review)) if review.target.entries.len() == 1 && review.target.entries[0].path == "/fixture/b 中.txt")));
        click(cx, "Cancel");
        right_click(cx, "files-row-2");
        click(cx, "file-menu-clear");
        right_click(cx, "files-blank-None");
        assert!(cx.debug_bounds("file-menu-delete").is_none());
        menu_copy(cx, "/fixture");
        right_click(cx, "files-blank-None");
        click(cx, "file-menu-select-all");
        right_click(cx, "files-row-1");
        cx.simulate_keystrokes("enter");
        clipboard(cx, "/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt");
        no_menu(cx);
        cx.simulate_keystrokes("escape");
        assert!(cx.read_entity(&panel, |p, _| p.files.selected.is_empty()));
    }
    right_click(cx, "files-row-2");
    click(cx, "file-menu-open-tab");
    check_tab_and_actions(cx, &ws, &panel, "/fixture/b 中.txt", "b 中.txt");
    right_click(cx, "files-row-3");
    click(cx, "file-menu-edit");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| p.files.document.is_some())
    });
    cx.read_entity(&panel, |p, _| {
        let document = p.files.document.as_ref().unwrap();
        assert_eq!(document.path, "/fixture/c.txt");
        assert_eq!(document.original, "c.txt");
    });
    click(cx, "Back to files");
    check_ssh(&f);
}

#[gpui::test]
fn context_download_and_archive_reviews_use_different_subsets(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = fixture_files(&f, &tmp, cx);
    hidden(cx, false);
    click(cx, "Dismiss");
    right_click(cx, "files-blank-None");
    click(cx, "file-menu-new-folder");
    cx.simulate_input("D");
    click(cx, "Create");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| p.files.ready() && p.files.entries.len() == 5)
    });
    mkdir(cx, &panel, "E");
    let zip = tmp.path().join("a.zip");
    fs::write(&zip, "name-only archive fixture").unwrap();
    right_click(cx, "files-blank-None");
    click(cx, "file-menu-upload");
    cx.simulate_path_prompt_response(|_| Some(vec![zip.clone()]));
    cx.run_until_parked();
    click(cx, "Confirm upload");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| p.files.ready() && p.files.entries.len() == 7)
    });
    click(cx, "Dismiss");

    let folder = tmp.path().join("folder");
    fs::create_dir(&folder).unwrap();
    cx.update(|_, cx| {
        cx.update_global::<Preferences, _>(|p, _| p.language = crate::i18n::Language::Zh);
    });
    for (action, target, detail) in [
        ("file-menu-download-folder", "/fixture/D", "隐藏文件"),
        ("file-menu-upload-folder", "/fixture/folder", "隐藏文件"),
        ("file-menu-sync", "/fixture/D", "同步到"),
    ] {
        right_click(cx, "files-row-0");
        click(cx, action);
        cx.simulate_path_prompt_response(|options| {
            assert!(options.directories && !options.files && !options.multiple);
            Some(vec![folder.clone()])
        });
        cx.run_until_parked();
        cx.read_entity(&panel, |p, cx| {
            let Some(Prompt::Transfer(plan)) = &p.files.prompt else {
                panic!("no folder review")
            };
            let text = plan.review(cx);
            assert!(text.contains(target) && text.contains(folder.to_str().unwrap()));
            assert!(text.contains(detail), "{text}");
        });
        click(cx, "Cancel");
    }
    assert!(!folder.join("D").exists());
    let review = |cx: &VisualTestContext, expected: &[&str], kind: &str| {
        cx.read_entity(&panel, |p, _| {
            let Some(Prompt::Compress {
                entries, format, ..
            }) = &p.files.prompt
            else {
                panic!("no compression review")
            };
            assert_eq!(*format, kind);
            assert_eq!(
                entries.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
                expected
            );
        });
    };
    click(cx, "files-row-0");
    modified_click(cx, "files-row-1", Modifiers::shift());
    right_click(cx, "files-row-0");
    assert!(cx.debug_bounds("file-menu-download").is_none());
    assert!(cx.debug_bounds("file-menu-download-folder").is_none());
    click(cx, "file-menu-tar");
    review(cx, &["/fixture/D", "/fixture/E"], "tar.gz");
    click(cx, "Cancel");
    click(cx, "Compress .zip");
    review(cx, &["/fixture/D", "/fixture/E"], "zip");
    click(cx, "Cancel");
    modified_click(cx, "files-row-4", Modifiers::shift());
    right_click(cx, "files-row-1");
    click(cx, "file-menu-zip");
    review(
        cx,
        &[
            "/fixture/D",
            "/fixture/E",
            "/fixture/a.txt",
            "/fixture/a.zip",
        ],
        "zip",
    );
    click(cx, "Cancel");
    right_click(cx, "files-row-1");
    click(cx, "file-menu-extract");
    cx.read_entity(&panel, |p, _| {
        assert!(matches!(&p.files.prompt, Some(Prompt::Extract(items))
            if items.len() == 1 && items[0].path == "/fixture/a.zip"));
    });
    click(cx, "Cancel");
    for (language, prompt) in [
        (crate::i18n::Language::Zh, "选择目标文件夹"),
        (crate::i18n::Language::En, "Choose destination folder"),
    ] {
        cx.update(|_, cx| {
            cx.update_global::<Preferences, _>(|p, _| p.language = language);
        });
        right_click(cx, "files-row-1");
        click(cx, "file-menu-download");
        cx.simulate_path_prompt_response(|options| {
            assert_eq!(options.prompt.as_deref(), Some(prompt));
            Some(vec![tmp.path().to_owned()])
        });
        cx.run_until_parked();
        cx.read_entity(&panel, |p, cx| {
            let Some(Prompt::Transfer(plan)) = &p.files.prompt else {
                panic!("no download review")
            };
            assert!(plan.review(cx).ends_with("/fixture/a.txt\n/fixture/a.zip"));
        });
        click(cx, "Cancel");
    }
    right_click(cx, "files-row-5");
    click(cx, "file-menu-download");
    let destination = tmp.path().join("received.txt");
    cx.simulate_new_path_selection(|_| Some(destination.clone()));
    wait(cx, |cx| cx.read_entity(&panel, |p, _| p.files.ready()));
    assert_eq!(fs::read_to_string(destination).unwrap(), "b 中.txt");
    check_ssh(&f);
}

#[gpui::test]
fn context_clamps_scrolls_and_dismisses_without_passing_through(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = fixture_files(&f, &tmp, cx);
    click(cx, "Dismiss");
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    cx.simulate_resize(size(px(800.), px(600.)));
    right_click(cx, "files-row-3");
    let popup = cx.debug_bounds("file-menu").unwrap();
    assert!(popup.right() <= px(792.) && popup.bottom() <= px(592.));
    // The shield intercepts a press on the toolbar and a secondary press
    // in another row, without starting a command or moving the anchor.
    let outside = cx.debug_bounds("Home").unwrap().center();
    assert!(!popup.contains(&outside));
    click(cx, "Home");
    no_menu(cx);
    assert!(cx.read_entity(&panel, |p, _| p.files.ready()));
    right_click(cx, "files-row-3");
    let point = cx.debug_bounds("files-row-1").unwrap().origin + gpui::point(px(1.), px(1.));
    assert!(!popup.contains(&point));
    cx.simulate_mouse_down(point, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(point, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    no_menu(cx);
    copy(cx, "/fixture/c.txt");
    right_click(cx, "files-row-3");
    cx.simulate_resize(size(px(610.), px(330.)));
    let popup = cx.debug_bounds("file-menu").unwrap();
    assert!(popup.right() <= px(602.) && popup.bottom() <= px(322.) && popup.top() >= px(8.));
    let visible =
        |cx: &mut VisualTestContext, id| popup.contains(&cx.debug_bounds(id).unwrap().center());
    assert!(!visible(cx, "file-menu-refresh"));
    cx.simulate_event(gpui::ScrollEvent {
        position: popup.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-400.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(visible(cx, "file-menu-refresh"));
    cx.simulate_keystrokes("home");
    assert!(visible(cx, "file-menu-copy"));
    cx.simulate_keystrokes("up");
    assert!(visible(cx, "file-menu-refresh"));
    cx.simulate_keystrokes("down");
    assert!(visible(cx, "file-menu-copy"));
    cx.simulate_keystrokes("end down down escape ctrl-c");
    no_menu(cx);
    clipboard(cx, "/fixture/c.txt");
    assert_eq!(cx.read_entity(&ws, |w, _| w.page_ids().count()), 1);
    cx.simulate_resize(size(px(800.), px(600.)));
    right_click(cx, "files-row-2");
    cx.simulate_keystrokes("down enter");
    check_tab_and_actions(cx, &ws, &panel, "/fixture/b 中.txt", "b 中.txt");
    right_click(cx, "files-row-2");
    cx.deactivate_window();
    cx.update(|w, cx| {
        assert!(!w.is_window_active());
        w.draw(cx).clear(cx);
    });
    no_menu(cx);
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    right_click(cx, "files-row-1");
    let revision = cx.read_entity(&panel, |p, _| p.files.rows_revision);
    cx.simulate_keystrokes("end");
    cx.simulate_resize(size(px(610.), px(330.)));
    cx.run_until_parked();
    let popup = cx.debug_bounds("file-menu").unwrap();
    let fully_visible = |cx: &mut VisualTestContext| {
        let row = cx.debug_bounds("file-menu-refresh").unwrap();
        row.top() >= popup.top() && row.bottom() <= popup.bottom()
    };
    assert!(fully_visible(cx));
    cx.simulate_event(gpui::ScrollEvent {
        position: popup.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(400.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(!fully_visible(cx));
    cx.simulate_keystrokes("enter");
    assert!(fully_visible(cx));
    assert!(cx.read_entity(&panel, |p, _| p.files.ready()
        && p.files.rows_revision == revision));
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| {
            p.files.ready() && p.files.rows_revision != revision
        })
    });
    no_menu(cx);
    copy(cx, "/fixture");
    check_ssh(&f);
}

#[gpui::test]
fn context_ancestor_reloads_by_path_and_type_and_honors_cancellation(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = fixture_files(&f, &tmp, cx);
    click(cx, "Dismiss");
    hidden(cx, false);
    mkdir(cx, &panel, "A");
    let queue = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    let send = |command| {
        let result = queue
            .request(command)
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        assert!(matches!(result, Ok(Response::Done)));
    };
    click(cx, "toolbar-Column view");
    right_click(cx, "files-row-0");
    click(cx, "file-menu-open");
    at(cx, &panel, "/fixture/A");
    right_click(cx, "files-blank-None");
    menu_copy(cx, "/fixture/A");
    send(Command::Upload {
        local: tmp.path().join("c.txt"),
        remote: "/fixture/00.txt".into(),
    });
    right_click(cx, "files-ancestor-0-row-2");
    at(cx, &panel, "/fixture");
    click(cx, "file-menu-open-tab");
    check_tab_and_actions(cx, &ws, &panel, "/fixture/a.txt", "a.txt");

    click(cx, "files-row-0");
    at(cx, &panel, "/fixture/A");
    send(Command::Rename {
        from: "/fixture/a.txt".into(),
        to: "/fixture/moved.txt".into(),
    });
    send(Command::Mkdir("/fixture/a.txt".into()));
    right_click(cx, "files-ancestor-0-row-3");
    at(cx, &panel, "/fixture");
    no_menu(cx);
    cx.read_entity(&panel, |p, _| {
        assert!(p.files.selected.is_empty() && p.files.anchor.is_none());
        assert!(matches!(&p.files.notice, Some(Err(_))));
    });
    click(cx, "files-row-0");
    at(cx, &panel, "/fixture/A");
    let barrier = tmp.path().join("barrier");
    fs::write(&barrier, vec![1u8; 96_000]).unwrap();
    let queued = queue
        .request(Command::Upload {
            local: barrier,
            remote: "/fixture/A/late".into(),
        })
        .unwrap();
    right_click(cx, "files-ancestor-0-row-4");
    assert!(cx.read_entity(&panel, |p, _| p.files.busy()));
    cx.simulate_keystrokes("escape");
    assert!(matches!(
        queued.recv_timeout(Duration::from_secs(10)).unwrap(),
        Ok(Response::Done)
    ));
    at(cx, &panel, "/fixture");
    no_menu(cx);
    assert_eq!(cx.read_entity(&ws, |w, _| w.page_ids().count()), 1);
    check_ssh(&f);
}

#[gpui::test]
fn context_refresh_tab_switch_and_disconnect_revoke_old_actions(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = fixture_files(&f, &tmp, cx);
    let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    cx.update(|w, _| w.activate_window());
    click(cx, "Dismiss");
    right_click(cx, "files-row-1");
    let rename = cx.debug_bounds("file-menu-rename").unwrap().center();
    cx.simulate_mouse_down(rename, MouseButton::Left, Modifiers::none());
    cx.update(|_, cx| panel.update(cx, |p, cx| p.refresh(cx)));
    at(cx, &panel, "/fixture");
    cx.simulate_mouse_up(rename, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    no_menu(cx);
    copy(cx, "/fixture");
    right_click(cx, "files-row-1");
    hidden(cx, false);
    no_menu(cx);
    copy(cx, "/fixture");

    double_click(cx, "files-row-1");
    wait(cx, |cx| {
        cx.read_entity(&ws, |w, _| w.active_editor().is_some())
    });
    cx.simulate_keystrokes("ctrl-tab");
    right_click(cx, "files-row-2");
    assert!(cx.debug_bounds("file-menu-rename").is_some());
    cx.simulate_keystrokes("ctrl-tab");
    assert!(cx.read_entity(&ws, |w, _| w.active_editor().is_some()));
    cx.simulate_keystrokes("ctrl-tab");
    no_menu(cx);
    copy(cx, "/fixture/b 中.txt");
    right_click(cx, "files-row-3");
    cx.read_entity(&session, |s, _| s.disconnect_for_test());
    wait(cx, |cx| cx.read_entity(&session, |s, _| s.ended));
    no_menu(cx);
    assert!(cx.read_entity(&panel, |p, _| p.files.prompt.is_none()));
    check_ssh(&f);
}

#[gpui::test]
fn context_split_uses_the_clicked_session_not_the_active_neighbor(cx: &mut TestAppContext) {
    use crate::layout::{Axis, Layout, Node};
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = fixture_files(&f, &tmp, cx);
    click(cx, "Dismiss");
    let first = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    right_click(cx, "files-row-1");
    cx.update(|window, cx| {
        ws.update(cx, |w, cx| {
            w.launch(
                "Second".into(),
                Target::Saved(f.profile.id.clone()),
                window,
                cx,
            )
        });
    });
    let second = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    assert_ne!(first, second);
    wait(cx, |cx| {
        cx.read_entity(&second, |s, _| {
            s.connected.is_some() || s.challenge.is_some()
        })
    });
    if cx.read_entity(&second, |s, _| s.challenge.is_some()) {
        click(cx, "trust-and-connect");
        wait(cx, |cx| {
            cx.read_entity(&second, |s, _| s.connected.is_some())
        });
    }
    cx.update(|_, cx| {
        ws.update(cx, |w, cx| {
            w.groups = vec![
                Layout::new(Node::Split {
                    axis: Axis::Horizontal,
                    first_share: 5000,
                    first: Box::new(Node::Pane(w.tabs[0].id)),
                    second: Box::new(Node::Pane(w.tabs[1].id)),
                })
                .unwrap(),
            ];
            cx.notify();
        })
    });
    cx.run_until_parked();
    no_menu(cx);
    assert_eq!(
        cx.read_entity(&ws, |w, _| w.current().unwrap().clone()),
        second
    );
    right_click(cx, "files-row-2");
    assert_eq!(
        cx.read_entity(&ws, |w, _| w.current().unwrap().clone()),
        first
    );
    menu_copy(cx, "/fixture/b 中.txt");
    right_click(cx, "files-row-1");
    cx.simulate_keystrokes("ctrl-tab");
    no_menu(cx);
    assert_eq!(
        cx.read_entity(&ws, |w, _| w.current().unwrap().clone()),
        second
    );
    assert!(cx.read_entity(&panel, |p, _| p.files.prompt.is_none()));
    assert_eq!(f.auth.load(Ordering::SeqCst), 2);
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
}

#[gpui::test]
fn context_does_not_travel_back_with_a_detached_session(cx: &mut TestAppContext) {
    use gpui::point;
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = fixture_files(&f, &tmp, cx);
    click(cx, "Dismiss");
    let main = cx.update(|w, _| w.window_handle());
    let tab = point(
        px(if cfg!(target_os = "macos") { 120. } else { 48. }),
        px(24.),
    );
    let outside = point(px(60.), px(-22.));
    cx.simulate_mouse_down(tab, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(outside, MouseButton::Left, Default::default());
    cx.simulate_mouse_up(outside, MouseButton::Left, Default::default());
    cx.run_until_parked();
    let receiver = cx.windows().into_iter().find(|w| *w != main).unwrap();
    let mut child = VisualTestContext::from_window(receiver, cx);
    let detached = child.update(|window, app| {
        window.simulate_next_frame(app);
        window.draw(app).clear(app);
        window.root::<Workspace>().unwrap().unwrap()
    });
    child.run_until_parked();
    right_click(&mut child, "files-row-1");
    assert!(child.debug_bounds("file-menu-open-tab").is_none());
    assert!(child.debug_bounds("file-menu-edit").is_some());
    let rename = child.debug_bounds("file-menu-rename").unwrap().center();
    child.simulate_mouse_down(rename, MouseButton::Left, Modifiers::none());
    child.update(|_, app| detached.update(app, |w, app| assert!(w.return_to_owner(app))));
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&ws, |w, app| w.current().unwrap().read(app).panels.clone()),
        panel
    );
    no_menu(cx);
    cx.simulate_mouse_up(rename, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.read_entity(&panel, |p, _| p.files.prompt.is_none()));
    right_click(cx, "files-row-2");
    assert!(cx.debug_bounds("file-menu-open-tab").is_some());
    menu_copy(cx, "/fixture/b 中.txt");
    check_ssh(&f);
}
