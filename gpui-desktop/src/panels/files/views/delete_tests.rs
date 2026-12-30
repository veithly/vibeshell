//! All mutations are confined to fresh fixture entries. No saved host or home.
use super::*;
use crate::i18n::Language;
use vibeshell_native_core::DeleteIssue;
#[cfg(target_os = "macos")]
use vibeshell_native_core::DeleteOutcome;

fn language(cx: &mut VisualTestContext, language: Language) {
    cx.update(|_, cx| cx.update_global::<Preferences, _>(|p, _| p.language = language));
    cx.run_until_parked();
}

#[track_caller]
fn reviewed(cx: &mut VisualTestContext, panel: &Entity<Panels>) -> Vec<String> {
    wait(cx, |cx| {
        cx.read_entity(
            panel,
            |p, _| matches!(&p.files.prompt, Some(Prompt::Delete(review)) if review.plan.is_some()),
        )
    });
    let rows = cx.read_entity(panel, |p, cx| {
        let Some(Prompt::Delete(review)) = &p.files.prompt else {
            panic!("no review")
        };
        review.plan.as_ref().unwrap().as_ref().unwrap();
        let rows = review.rows(cx);
        let warning = review.warning(cx);
        let title = review.heading(cx);
        assert!(title.contains(&rows.len().to_string()));
        assert!(warning.contains("无法撤销") || warning.contains("cannot be undone"));
        eprintln!("{title} {warning} {rows:?}");
        rows
    });
    assert!(cx.debug_bounds("Confirm delete").is_some());
    assert!(cx.debug_bounds("Cancel").is_some());
    rows
}

#[track_caller]
fn submit(cx: &mut VisualTestContext, panel: &Entity<Panels>) -> (String, Vec<String>) {
    click(cx, "Confirm delete");
    wait(cx, |cx| cx.debug_bounds("delete-summary").is_some());
    cx.read_entity(panel, |p, cx| {
        assert!(p.files.ready() && p.files.selected.is_empty());
        let receipt = p.files.deleted.as_ref().unwrap();
        let rows: Vec<_> = receipt
            .rows(crate::theme::palette(&p.theme), cx)
            .into_iter()
            .map(|(_, text)| text)
            .collect();
        let summary = receipt.summary(cx);
        eprintln!(
            "{summary}: {rows:?}\nrefreshed: {:?}",
            p.files.entries.iter().map(|e| &e.name).collect::<Vec<_>>()
        );
        (summary, rows)
    })
}

fn request(queue: &Sftp, command: Command) -> Response {
    queue
        .request(command)
        .unwrap()
        .recv_timeout(Duration::from_secs(12))
        .unwrap()
        .unwrap()
}

fn reveal_last(
    cx: &mut VisualTestContext,
    container: &'static str,
    first: &'static str,
    last: &'static str,
) {
    let viewport = cx.debug_bounds(container).unwrap();
    assert!(viewport.contains(&cx.debug_bounds(first).unwrap().center()));
    let before = cx.debug_bounds(last).unwrap();
    cx.simulate_event(gpui::ScrollEvent {
        position: viewport.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-500.))),
        ..Default::default()
    });
    cx.run_until_parked();
    let after = cx.debug_bounds(last).unwrap();
    eprintln!("{container} viewport={viewport:?}, last={before:?} → {after:?}");
    assert!(after.bottom() <= viewport.bottom() + px(1.) && after.top() >= viewport.top() - px(1.));
}

fn mixed_remote(cx: &mut TestAppContext, mode: &'static str, lang: Language) {
    let f = SshFixture::with_delete_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    hidden(cx, false);
    language(cx, lang);
    click(cx, mode);
    click(cx, "files-row-3");
    for row in ["files-row-0", "files-row-4", "files-row-5", "files-row-6"] {
        modified_click(cx, row, Modifiers::command());
    }
    right_click(cx, "files-row-3");
    click(cx, "file-menu-delete");
    let rows = reviewed(cx, &panel);
    assert_eq!(rows.len(), 5);
    for (row, path) in rows
        .iter()
        .zip(["D 中", "a.txt", "link", "locked.txt", "z.txt"])
    {
        assert!(row.ends_with(&format!("/fixture/{path}")), "{row}");
    }
    assert!(rows[0].contains('4'));
    assert!(rows[2].contains(if lang == Language::Zh {
        "链接"
    } else {
        "Link"
    }));
    if mode == "toolbar-Details view" {
        cx.simulate_resize(size(px(670.), px(355.)));
        cx.run_until_parked();
        reveal_last(cx, "delete-details", "delete-path-0", "delete-path-4");
        cx.simulate_keystrokes("enter space");
        cx.run_until_parked();
        assert!(cx.debug_bounds("Confirm delete").is_some());
        cx.simulate_resize(size(px(1200.), px(800.)));
        cx.run_until_parked();
    }
    click(cx, "Cancel");
    assert!(f.removal_requests().is_empty());
    click(cx, "Delete");
    assert_eq!(reviewed(cx, &panel), rows);
    let (summary, results) = submit(cx, &panel);
    assert_eq!(
        summary,
        if lang == Language::Zh {
            "已删除 4 · 失败 1 · 未处理 0"
        } else {
            "Deleted 4 · Failed 1 · Not processed 0"
        }
    );
    assert!(
        results[3].contains("locked.txt")
            && results[3].contains(if lang == Language::Zh {
                "权限不足"
            } else {
                "Permission denied"
            })
    );
    assert!(results[4].contains("z.txt"));
    reveal_last(cx, "delete-results", "delete-result-0", "delete-result-4");
    let requests = f.removal_requests();
    eprintln!("SFTP removals: {requests:?}");
    assert_eq!(
        requests,
        [
            "/fixture/D 中/.hidden",
            "/fixture/D 中/Nested/child.txt",
            "/fixture/D 中/Nested/external",
            "/fixture/D 中/Nested",
            "/fixture/D 中",
            "/fixture/a.txt",
            "/fixture/link",
            "/fixture/locked.txt",
            "/fixture/z.txt"
        ]
    );
    let queue = cx.read_entity(&panel, |p, _| {
        assert_eq!(
            p.files.entries.iter().map(|e| &*e.name).collect::<Vec<_>>(),
            ["Kept", ".hidden", "locked.txt"]
        );
        p.files.session.clone().unwrap()
    });
    for path in ["Kept/safe.txt", "locked.txt", ".hidden"] {
        assert!(
            matches!(request(&queue, Command::Read(format!("/fixture/{path}"))),
            Response::Data(bytes) if bytes == path.as_bytes())
        );
    }
    click(cx, "Dismiss");
    assert!(cx.debug_bounds("delete-summary").is_none());
    copy(cx, "/fixture");
    check_ssh(&f);
}

#[gpui::test]
fn details_delete_loopback(cx: &mut TestAppContext) {
    mixed_remote(cx, "toolbar-Details view", Language::En);
}

#[gpui::test]
fn columns_delete_loopback(cx: &mut TestAppContext) {
    mixed_remote(cx, "toolbar-Column view", Language::Zh);
}

#[gpui::test]
fn icons_delete_loopback(cx: &mut TestAppContext) {
    mixed_remote(cx, "toolbar-Icon view", Language::En);
}

#[gpui::test]
fn review_resizes_with_the_pane_and_requires_a_fresh_press(cx: &mut TestAppContext) {
    let f = SshFixture::with_delete_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    language(cx, Language::En);
    cx.simulate_resize(size(px(1200.), px(1280.)));
    split_top(cx, &ws, &f);
    click(cx, "files-row-3");
    for id in ["files-row-0", "files-row-4", "files-row-6"] {
        modified_click(cx, id, Modifiers::command());
    }
    click(cx, "Delete");
    let original = reviewed(cx, &panel);
    assert_eq!(original.len(), 4);
    let old = cx.debug_bounds("Confirm delete").unwrap().center();
    cx.simulate_mouse_down(old, MouseButton::Left, Modifiers::none());
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    cx.simulate_mouse_up(old, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let drag_divider = |cx: &mut VisualTestContext, to| {
        let pane = cx.debug_bounds("workspace-page-1").unwrap();
        let divider = gpui::point(px(200.), pane.bottom() + px(1.));
        let end = gpui::point(px(200.), px(to));
        cx.simulate_mouse_down(divider, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!((cx.debug_bounds("workspace-page-1").unwrap().bottom() - px(to)).abs() <= px(2.));
    };
    for (lang, x) in [(Language::En, 542.), (Language::Zh, 508.)] {
        language(cx, lang);
        assert!(cx.debug_bounds("Confirm delete").is_none());
        assert!(cx.debug_bounds("delete-enlarge").is_some());
        let paths = cx.debug_bounds("delete-details").unwrap();
        assert!(paths.size.height >= px(46.), "{paths:?}");
        reveal_last(cx, "delete-details", "delete-path-0", "delete-path-3");
        cx.simulate_click(gpui::point(px(x), px(251.)), Default::default());
        cx.run_until_parked();
        // A queued action must also fail the submit guard, not just miss the button.
        cx.update(|w, cx| {
            panel.update(cx, |p, cx| {
                let Some(Prompt::Delete(review)) = &p.files.prompt else {
                    panic!("lost review")
                };
                let target = review.target.clone();
                p.confirm_delete(&target, w, cx);
                assert!(!p.files.busy() && p.files.prompt.is_some());
            })
        });
        assert!(f.removal_requests().is_empty());
        drag_divider(cx, 450.);
        let confirm = cx.debug_bounds("Confirm delete").unwrap().center();
        // Hold across a resize and return to the exact same hitbox.
        cx.simulate_mouse_down(confirm, MouseButton::Left, Modifiers::none());
        cx.simulate_resize(size(px(800.), px(295.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("Confirm delete").is_none());
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("Confirm delete").unwrap().center(), confirm);
        cx.simulate_mouse_up(confirm, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.read_entity(&panel, |p, _| !p.files.busy() && p.files.prompt.is_some()));
        assert!(f.removal_requests().is_empty());
        if lang == Language::En {
            drag_divider(cx, 269.);
        }
    }
    language(cx, Language::En);
    assert_eq!(reviewed(cx, &panel), original);
    assert_eq!(
        submit(cx, &panel).0,
        "Deleted 4 · Failed 0 · Not processed 0"
    );
    assert_eq!(
        f.removal_requests(),
        [
            "/fixture/D 中/.hidden",
            "/fixture/D 中/Nested/child.txt",
            "/fixture/D 中/Nested/external",
            "/fixture/D 中/Nested",
            "/fixture/D 中",
            "/fixture/a.txt",
            "/fixture/link",
            "/fixture/z.txt",
        ]
    );
    drag_divider(cx, 324.);
    for lang in [Language::En, Language::Zh] {
        language(cx, lang);
        assert!(cx.debug_bounds("delete-summary").is_some());
        assert!(cx.debug_bounds("files-select-visible").is_none());
        assert!(cx.debug_bounds("files-compact-menu").is_none());
        assert!(cx.debug_bounds("Select all").is_none());
        cx.simulate_click(gpui::point(px(440.), px(310.)), Default::default());
        cx.simulate_keystrokes("cmd-a");
        cx.run_until_parked();
        assert!(cx.read_entity(&panel, |p, _| p.files.selected.is_empty()));
    }
    click(cx, "Dismiss");
    let first = cx.debug_bounds("files-row-0").unwrap();
    assert!(first.top() >= cx.debug_bounds("files-select-visible").unwrap().bottom());
    assert!(first.bottom() < px(324.));
    click(cx, "files-select-visible");
    assert_eq!(cx.read_entity(&panel, |p, _| p.files.selected.len()), 3);
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
}

#[gpui::test]
fn stale_tree_and_replaced_file_stop_before_the_first_removal(cx: &mut TestAppContext) {
    let f = SshFixture::with_delete_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    language(cx, Language::En);
    let queue = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    for nested in [true, false] {
        click(cx, "files-row-3");
        modified_click(cx, "files-row-0", Modifiers::command());
        click(cx, "Delete");
        reviewed(cx, &panel);
        if nested {
            request(&queue, Command::Mkdir("/fixture/D 中/Nested/added".into()));
        } else {
            request(
                &queue,
                Command::Rename {
                    from: "/fixture/a.txt".into(),
                    to: "/fixture/moved".into(),
                },
            );
            request(&queue, Command::Mkdir("/fixture/a.txt".into()));
        }
        let (summary, rows) = submit(cx, &panel);
        assert_eq!(summary, "Deleted 0 · Failed 1 · Not processed 1");
        assert!(rows[usize::from(!nested)].contains("changed"));
        assert!(rows[usize::from(nested)].starts_with("Not processed"));
        assert!(f.removal_requests().is_empty());
        click(cx, "Dismiss");
    }
    check_ssh(&f);
}

#[gpui::test]
fn cancel_relist_selection_queue_and_disconnect_revoke_consent(cx: &mut TestAppContext) {
    let f = SshFixture::with_delete_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let queue = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    let session = cx.read_entity(&ws, |ws, _| ws.current().unwrap().clone());
    hidden(cx, false);
    click(cx, "files-row-3");
    click(cx, "Delete");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.read_entity(&panel, |p, _| p.files.ready()));
    for cause in ["filter", "selection", "refresh", "queue", "disconnect"] {
        click(cx, "files-row-3");
        click(cx, "Delete");
        let rows = reviewed(cx, &panel);
        assert_eq!(rows.len(), 1);
        let confirm = cx.debug_bounds("Confirm delete").unwrap().center();
        cx.simulate_mouse_down(confirm, MouseButton::Left, Modifiers::none());
        match cause {
            "filter" => hidden(cx, true),
            "selection" => cx.update(|_, cx| {
                panel.update(cx, |p, cx| {
                    p.files.select_row(6, Modifiers::none(), true);
                    cx.notify();
                })
            }),
            "refresh" => {
                cx.update(|_, cx| panel.update(cx, |p, cx| p.refresh(cx)));
                at(cx, &panel, "/fixture");
            }
            "queue" => {
                request(&queue, Command::List("/fixture/Kept".into()));
                request(&queue, Command::List("/fixture".into()));
            }
            _ => {
                cx.read_entity(&session, |s, _| s.disconnect_for_test());
                wait(cx, |cx| cx.read_entity(&session, |s, _| s.ended));
            }
        }
        cx.simulate_mouse_up(confirm, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(
            cx.read_entity(&panel, |p, _| p.files.prompt.is_none() && !p.files.busy()),
            "{cause}"
        );
        assert!(f.removal_requests().is_empty(), "{cause}");
        if cause == "queue" {
            click(cx, "Delete");
            assert!(cx.read_entity(&panel, |p, _| p.files.prompt.is_none()));
            click(cx, "Refresh");
            at(cx, &panel, "/fixture");
        }
    }
    check_ssh(&f);
}

#[gpui::test]
fn switching_to_the_editor_revokes_a_held_confirmation(cx: &mut TestAppContext) {
    let f = SshFixture::with_delete_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    double_click(cx, "files-row-3");
    wait(cx, |cx| {
        cx.read_entity(&ws, |ws, _| ws.active_editor().is_some())
    });
    cx.simulate_keystrokes("ctrl-tab");
    click(cx, "files-row-6");
    click(cx, "Delete");
    reviewed(cx, &panel);
    let position = cx.debug_bounds("Confirm delete").unwrap().center();
    cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::none());
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    assert!(cx.read_entity(
        &ws,
        |ws, cx| ws.active_editor().unwrap().read(cx).value().as_ref() == "a.txt"
    ));
    cx.simulate_keystrokes("ctrl-tab");
    cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.read_entity(&panel, |p, _| p.files.ready()));
    assert!(f.removal_requests().is_empty());
    check_ssh(&f);
}

#[gpui::test]
fn cross_queue_path_depth_and_count_guards(cx: &mut TestAppContext) {
    let f = SshFixture::with_delete_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    let (queue, second, original) = cx.read_entity(&panel, |p, _| {
        (
            p.files.session.clone().unwrap(),
            f.backend.sftp(&p.files.id).unwrap(),
            p.files.entries[3].clone(),
        )
    });
    request(&second, Command::List("/fixture".into()));
    let review = |entries| queue.review_delete("/fixture", entries);
    for (name, path) in [
        ("", "/"),
        ("..", "/fixture/.."),
        (".", "/fixture/."),
        ("a.txt", "/other/a.txt"),
        ("b/c", "/fixture/b/c"),
        ("b\\c", "/fixture/b\\c"),
        ("a\nb", "/fixture/a\nb"),
    ] {
        let mut entry = original.clone();
        entry.name = name.into();
        entry.path = path.into();
        assert!(matches!(review(vec![entry]), Err(DeleteIssue::Unsafe)));
    }
    assert!(matches!(
        review(vec![original.clone(); 257]),
        Err(DeleteIssue::Limit)
    ));
    assert!(matches!(
        review(vec![original.clone(); 2]),
        Err(DeleteIssue::Unsafe)
    ));
    let (rx, _) = review(vec![original]).unwrap();
    let Ok(Ok(Response::DeleteReview(Ok(plan)))) = rx.recv_timeout(Duration::from_secs(10)) else {
        panic!("review")
    };
    assert!(second.request(Command::confirm_delete(plan)).is_err());
    let mut parent = "/fixture/D 中".to_owned();
    for _ in 0..32 {
        parent.push_str("/x");
        request(&queue, Command::Mkdir(parent.clone()));
    }
    right_click(cx, "files-row-0");
    click(cx, "file-menu-delete");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| {
        matches!(&p.files.prompt, Some(Prompt::Delete(r)) if matches!(&r.plan, Some(Err(f)) if f.issue == DeleteIssue::Limit))
    })
    });
    assert!(cx.debug_bounds("Confirm delete").is_none());
    click(cx, "Cancel");
    assert!(f.removal_requests().is_empty());
    check_ssh(&f);
}

#[gpui::test]
fn lost_reply_stops_without_retry_and_keeps_remaining_names(cx: &mut TestAppContext) {
    let f = SshFixture::with_delete_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    language(cx, Language::En);
    let queue = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    request(
        &queue,
        Command::Rename {
            from: "/fixture/a.txt".into(),
            to: "/fixture/drop.txt".into(),
        },
    );
    click(cx, "Refresh");
    at(cx, &panel, "/fixture");
    click(cx, "files-row-3");
    modified_click(cx, "files-row-6", Modifiers::command());
    click(cx, "Delete");
    assert!(reviewed(cx, &panel)[0].ends_with("/drop.txt"));
    let (summary, rows) = submit(cx, &panel);
    assert!(summary.ends_with("Not processed 1 · Unconfirmed 1"));
    assert!(rows[0].starts_with("Unconfirmed") && rows[1].ends_with("/z.txt"));
    assert_eq!(f.removal_requests(), ["/fixture/drop.txt"]);
    click(cx, "Dismiss");
    click(cx, "Refresh");
    at(cx, &panel, "/fixture");
    cx.read_entity(&panel, |p, _| {
        assert!(p.files.entries.iter().all(|e| e.name != "drop.txt"));
        assert!(p.files.entries.iter().any(|e| e.name == "z.txt"));
    });
    assert_eq!(f.removal_requests(), ["/fixture/drop.txt"]);
    check_ssh(&f);
}

#[cfg(target_os = "macos")]
#[gpui::test]
#[ignore = "starts /bin/sh; requires a fresh isolated profile, HOME and TMPDIR"]
fn local_batch_handles_reviewed_hard_links_and_rejects_new_edits(cx: &mut TestAppContext) {
    use std::os::unix::fs::MetadataExt;
    let (ws, panel, _temp, root, cx) = local_browser(cx);
    let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    let sample = tempfile::tempdir_in(root.path()).unwrap();
    let path = sample.path();
    let keep = path.join("Keep");
    fs::create_dir(path.join("Pair")).unwrap();
    fs::write(&keep, b"kept").unwrap();
    fs::write(path.join("z"), b"later").unwrap();
    for name in ["Pair/a", "Pair/b"] {
        fs::hard_link(&keep, path.join(name)).unwrap();
    }
    visit_local(cx, &panel, path);
    language(cx, Language::En);
    click(cx, "toolbar-Details view");
    for edit in [true, false] {
        click(cx, "files-row-2");
        modified_click(cx, "files-row-0", Modifiers::command());
        right_click(cx, "files-row-0");
        click(cx, "file-menu-delete");
        let rows = reviewed(cx, &panel);
        assert!(rows[0].contains("Folder (2 inside)") && rows[0].ends_with("/Pair"));
        assert!(rows[1].ends_with("/z"));
        let before = fs::metadata(&keep).unwrap();
        assert_eq!(before.nlink(), 3);
        if edit {
            fs::write(&keep, b"edit").unwrap();
            fs::File::open(&keep)
                .unwrap()
                .set_modified(before.modified().unwrap())
                .unwrap();
            assert_eq!(
                submit(cx, &panel).0,
                "Deleted 0 · Failed 1 · Not processed 1"
            );
            assert_eq!(fs::metadata(&keep).unwrap().nlink(), 3);
            assert_eq!(fs::read(path.join("z")).unwrap(), b"later");
            click(cx, "Dismiss");
        } else {
            assert_eq!(
                submit(cx, &panel).0,
                "Deleted 2 · Failed 0 · Not processed 0"
            );
            let after = fs::metadata(&keep).unwrap();
            assert_eq!(before.ino(), after.ino());
            assert_eq!(after.nlink(), 1);
            assert!(!path.join("Pair").exists() && !path.join("z").exists());
            assert_eq!(fs::read(&keep).unwrap(), b"edit");
        }
    }
    cx.read_entity(&session, |s, _| s.disconnect_for_test());
    wait(cx, |cx| cx.read_entity(&session, |s, _| s.ended));
}

#[cfg(target_os = "macos")]
#[gpui::test]
#[ignore = "starts /bin/sh; requires a fresh isolated profile, HOME and TMPDIR"]
fn local_batch_only_removes_reviewed_synthetic_entries(cx: &mut TestAppContext) {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let (ws, panel, _temp, root, cx) = local_browser(cx);
    let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    cx.simulate_resize(size(px(1200.), px(800.)));
    for (index, mode) in [
        "toolbar-Details view",
        "toolbar-Icon view",
        "toolbar-Column view",
    ]
    .into_iter()
    .enumerate()
    {
        let sample = tempfile::tempdir_in(root.path()).unwrap();
        let path = sample.path();
        let locked = path.join("Blocked/private");
        fs::create_dir_all(&locked).unwrap();
        fs::create_dir_all(path.join("D 中/Nested")).unwrap();
        fs::create_dir(path.join("Kept")).unwrap();
        for item in [
            "Blocked/a",
            "Blocked/private/locked.txt",
            "Blocked/z",
            "Kept/safe.txt",
            ".hidden",
            "D 中/Nested/child.txt",
            "D 中/.hidden",
            "a.txt",
            "z.txt",
        ] {
            fs::write(path.join(item), item).unwrap();
        }
        for link in ["D 中/Nested/external", "link"] {
            symlink(path.join("Kept"), path.join(link)).unwrap();
        }
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        visit_local(cx, &panel, path);
        click(cx, mode);
        click(cx, "files-row-4");
        for row in ["files-row-0", "files-row-1", "files-row-5", "files-row-6"] {
            modified_click(cx, row, Modifiers::command());
        }
        right_click(cx, "files-row-1");
        click(cx, "file-menu-delete");
        let rows = reviewed(cx, &panel);
        assert_eq!(rows.len(), 5);
        assert!(rows[1].contains('4') && rows[3].contains("链接"));
        click(cx, "Cancel");
        assert!(path.join("D 中/.hidden").exists() && path.join("a.txt").exists());
        click(cx, "Delete");
        reviewed(cx, &panel);
        let (summary, results) = submit(cx, &panel);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(summary, "已删除 4 · 失败 1 · 未处理 0");
        assert!(results[0].contains("权限不足") && results[0].contains("private/locked.txt"));
        cx.read_entity(&panel, |p, _| {
            assert!(matches!(
                p.files.deleted.as_ref().unwrap().outcomes[0],
                DeleteOutcome::Failed {
                    removed: 1,
                    remaining: 3,
                    ..
                }
            ));
            assert_eq!(
                p.files.entries.iter().map(|e| &*e.name).collect::<Vec<_>>(),
                ["Blocked", "Kept", ".hidden"]
            );
        });
        for item in ["Blocked/a", "D 中", "a.txt", "z.txt", "link"] {
            assert!(path.join(item).symlink_metadata().is_err(), "{item}");
        }
        for item in [
            "Blocked/private/locked.txt",
            "Blocked/z",
            "Kept/safe.txt",
            ".hidden",
        ] {
            assert_eq!(fs::read(path.join(item)).unwrap(), item.as_bytes());
        }
        click(cx, "Dismiss");
        if index == 2 {
            // Replace a reviewed file by another inode of the same name and size.
            hidden(cx, true);
            click(cx, "files-row-2");
            click(cx, "Delete");
            reviewed(cx, &panel);
            fs::rename(path.join(".hidden"), path.join("saved")).unwrap();
            fs::write(path.join(".hidden"), ".hidden").unwrap();
            let (summary, _) = submit(cx, &panel);
            assert_eq!(summary, "已删除 0 · 失败 1 · 未处理 0");
            assert!(path.join(".hidden").exists() && path.join("saved").exists());
            click(cx, "Dismiss");
            click(cx, "files-row-3");
            click(cx, "Delete");
            reviewed(cx, &panel);
            assert_eq!(submit(cx, &panel).0, "已删除 1 · 失败 0 · 未处理 0");
            assert!(!path.join("saved").exists() && path.join(".hidden").exists());
        }
    }
    cx.read_entity(&session, |s, _| s.disconnect_for_test());
    wait(cx, |cx| cx.read_entity(&session, |s, _| s.ended));
}
