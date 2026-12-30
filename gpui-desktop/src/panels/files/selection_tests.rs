//! Pointer, keyboard and test-platform clipboard against the original SSH queue.
use super::*;
use crate::terminal::Preferences;
use gpui::Modifiers;
use std::sync::atomic::Ordering;

fn fixture_files<'a>(
    fixture: &SshFixture,
    tmp: &tempfile::TempDir,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, Entity<Panels>, &'a mut VisualTestContext) {
    let (workspace, panel, cx) = connected_files(fixture, tmp, cx);
    let paths = ["c.txt", ".hidden", "b 中.txt", "a.txt"].map(|name| {
        let path = tmp.path().join(name);
        fs::write(&path, name).unwrap();
        path
    });
    click(cx, "Upload");
    cx.simulate_path_prompt_response(|_| Some(paths.into()));
    cx.run_until_parked();
    click(cx, "Confirm upload");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| p.files.ready() && p.files.entries.len() == 4)
    });
    (workspace, panel, cx)
}

fn modified_click(cx: &mut VisualTestContext, row: &'static str, modifiers: Modifiers) {
    let bounds = cx.debug_bounds(row).unwrap();
    cx.simulate_click(bounds.center(), modifiers);
    cx.run_until_parked();
}

#[track_caller]
fn clipboard(cx: &VisualTestContext, expected: &str) {
    let text = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(text.as_deref(), Some(expected));
}

#[track_caller]
fn copy(cx: &mut VisualTestContext, expected: &str) {
    click(cx, "Copy path");
    clipboard(cx, expected);
}

#[track_caller]
fn menu_copy(cx: &mut VisualTestContext, expected: &str) {
    assert!(cx.debug_bounds("file-menu").is_some());
    click(cx, "file-menu-copy");
    clipboard(cx, expected);
    assert!(cx.debug_bounds("file-menu").is_none());
}

fn hidden(cx: &mut VisualTestContext, show: bool) {
    cx.update(|_, cx| {
        cx.update_global::<Preferences, _>(|prefs, _| prefs.show_hidden = show);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn ranges_follow_visible_rows_and_reset_on_listing_changes(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (workspace, panel, cx) = fixture_files(&fixture, &tmp, cx);
    cx.update(|_, cx| {
        cx.update_global::<Preferences, _>(|p, _| p.language = crate::i18n::Language::En);
    });
    let session = cx.read_entity(&workspace, |w, _| w.current().unwrap().clone());
    let original = cx.read_entity(&session, |s, _| s.connected.clone().unwrap());
    copy(cx, "/fixture");
    click(cx, "files-row-3");
    modified_click(cx, "files-row-3", Modifiers::control());
    copy(cx, "/fixture");
    modified_click(cx, "files-row-3", Modifiers::command());
    modified_click(cx, "files-row-1", Modifiers::control());
    copy(cx, "/fixture/a.txt\n/fixture/c.txt");
    assert!(cx.debug_bounds("Download files").is_some());
    assert!(cx.debug_bounds("Delete").is_some());
    modified_click(cx, "files-row-3", Modifiers::command());
    copy(cx, "/fixture/a.txt");
    // Toggling off a row moves the anchor to that row too. Shrink and
    // extend the range without moving the anchor a second time.
    modified_click(cx, "files-row-1", Modifiers::shift());
    copy(cx, "/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt");
    modified_click(cx, "files-row-2", Modifiers::shift());
    copy(cx, "/fixture/b 中.txt\n/fixture/c.txt");
    click(cx, "Clear selection");
    modified_click(cx, "files-row-1", Modifiers::shift());
    copy(cx, "/fixture/a.txt");
    modified_click(cx, "files-row-3", Modifiers::shift());
    copy(cx, "/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt");
    click(cx, "Select all");
    copy(
        cx,
        "/fixture/.hidden\n/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt",
    );

    // Inserting a directory before the old indices must invalidate even a
    // single-row anchor. A hidden file lies inside the next range.
    click(cx, "New folder");
    cx.simulate_input("sub");
    click(cx, "Create");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| p.files.ready() && p.files.entries.len() == 5)
    });
    copy(cx, "/fixture");
    modified_click(cx, "files-row-1", Modifiers::shift());
    copy(cx, "/fixture/.hidden");
    hidden(cx, false);
    assert!(cx.debug_bounds("files-row-1").is_none());
    copy(cx, "/fixture");
    modified_click(cx, "files-row-4", Modifiers::shift());
    copy(cx, "/fixture/c.txt");
    modified_click(cx, "files-row-0", Modifiers::shift());
    let visible = "/fixture/sub\n/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt";
    copy(cx, visible);
    click(cx, "Clear selection");
    click(cx, "Select all");
    copy(cx, visible);

    // A visibility change clears the list but cannot redirect or cancel a
    // pending folder picker. Its review still names only the selected files.
    click(cx, "Download files");
    hidden(cx, true);
    cx.simulate_path_prompt_response(|_| Some(vec![tmp.path().to_owned()]));
    cx.run_until_parked();
    cx.read_entity(&panel, |p, cx| {
        let Some(Prompt::Transfer(plan)) = &p.files.prompt else {
            panic!("no review")
        };
        let review = plan.review(cx);
        assert!(review.contains("Copy 3 files"));
        assert!(review.ends_with("/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt"));
        assert!(!review.contains(".hidden") && !review.contains("/fixture/sub"));
    });
    click(cx, "Cancel");
    copy(cx, "/fixture");
    click(cx, "files-row-2");
    // A fresh selection at the very same index and path is not the click
    // that scheduled the deferred open.
    cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.open_file_tab(window, cx);
            p.files.invalidate_rows();
            p.files.select_row(2, Modifiers::none(), p.show_hidden);
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert_eq!(cx.read_entity(&workspace, |w, _| w.page_ids().count()), 1);
    let revision = cx.read_entity(&panel, |p, _| p.files.rows_revision);
    cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.open_file_tab(window, cx);
            p.refresh(cx);
            assert!(p.files.anchor.is_none() && p.files.selected.is_empty());
        })
    });
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| {
            p.files.ready() && p.files.rows_revision != revision
        })
    });
    assert_eq!(cx.read_entity(&workspace, |w, _| w.page_ids().count()), 1);
    modified_click(cx, "files-row-0", Modifiers::shift());
    copy(cx, "/fixture/sub");
    click(cx, "Open");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| p.files.ready() && p.files.entries.is_empty())
    });
    copy(cx, "/fixture/sub");
    click(cx, "Up");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| p.files.ready() && p.files.entries.len() == 5)
    });
    copy(cx, "/fixture");
    assert_eq!(
        cx.read_entity(&session, |s, _| s.connected.clone()),
        Some(original)
    );
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 0);
}

#[gpui::test]
fn selection_shortcuts_only_belong_to_the_focused_list(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (workspace, panel, cx) = fixture_files(&fixture, &tmp, cx);
    hidden(cx, false);
    for keys in ["ctrl-a ctrl-c", "cmd-a cmd-c"] {
        click(cx, "files-row-1");
        cx.simulate_keystrokes(keys);
        clipboard(cx, "/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt");
        cx.simulate_keystrokes("escape ctrl-c");
        clipboard(cx, "/fixture");
    }
    click(cx, "files-row-1");
    click(cx, "Clear selection");
    copy(cx, "/fixture");
    click(cx, "files-row-1");
    click(cx, "Rename");
    let select = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    };
    cx.simulate_keystrokes(select);
    cx.simulate_input("name.txt");
    cx.read_entity(&panel, |p, cx| {
        let Some(Prompt::Rename(_, input)) = &p.files.prompt else {
            panic!("lost rename")
        };
        assert_eq!(input.read(cx).value().as_ref(), "name.txt");
    });
    click(cx, "Cancel");
    click(cx, "Edit");
    wait(cx, |cx| cx.debug_bounds("Back to files").is_some());
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a cmd-c"
    } else {
        "ctrl-a ctrl-c"
    });
    clipboard(cx, "a.txt");
    click(cx, "Back to files");
    click(cx, "files-row-1");
    cx.simulate_keystrokes("ctrl-shift-w");
    assert!(cx.debug_bounds("dialog-confirm-Close session").is_some());
    cx.simulate_keystrokes("ctrl-a ctrl-c escape");
    clipboard(cx, "a.txt");
    // Dismissing the dialog hands control back to the terminal.
    cx.update(|window, cx| {
        let session = workspace.read(cx).current().unwrap().read(cx);
        assert!(session.terminal.focus_handle(cx).is_focused(window));
    });
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    clipboard(cx, "a.txt");
    copy(cx, "/fixture/a.txt");
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 0);
}

#[gpui::test]
fn blank_and_secondary_clicks_target_only_the_hit_area(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = fixture_files(&fixture, &tmp, cx);
    let right = |cx: &mut VisualTestContext, row, count| {
        let position = cx.debug_bounds(row).unwrap().center();
        cx.simulate_event(MouseDownEvent {
            position,
            button: MouseButton::Right,
            click_count: count,
            ..Default::default()
        });
        cx.simulate_event(MouseUpEvent {
            position,
            button: MouseButton::Right,
            click_count: count,
            ..Default::default()
        });
        cx.run_until_parked();
    };
    let blank = |cx: &mut VisualTestContext| {
        let last = cx.debug_bounds("files-row-3").unwrap();
        let point = gpui::point(last.center().x, last.bottom() + px(2.));
        assert!(point.y < cx.debug_bounds("Select all").unwrap().top());
        point
    };
    click(cx, "files-row-1");
    modified_click(cx, "files-row-3", Modifiers::command());
    right(cx, "files-row-1", 1);
    menu_copy(cx, "/fixture/a.txt\n/fixture/c.txt");
    modified_click(cx, "files-row-2", Modifiers::shift());
    copy(cx, "/fixture/b 中.txt\n/fixture/c.txt");
    right(cx, "files-row-1", 1);
    right(cx, "files-row-1", 2);
    cx.simulate_keystrokes("ctrl-c");
    clipboard(cx, "/fixture/a.txt");
    assert_eq!(cx.read_entity(&ws, |w, _| w.page_ids().count()), 1);
    modified_click(cx, "files-row-3", Modifiers::shift());
    copy(cx, "/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt");

    // Dragging off a row is not a click on the empty space.
    let start = cx.debug_bounds("files-row-2").unwrap().center();
    let end = blank(cx);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    copy(cx, "/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt");
    cx.simulate_click(end, Modifiers::none());
    copy(cx, "/fixture");
    click(cx, "files-row-3");
    modified_click(cx, "files-row-3", Modifiers::control());
    let end = blank(cx);
    cx.simulate_click(end, Modifiers::none());
    modified_click(cx, "files-row-1", Modifiers::shift());
    copy(cx, "/fixture/a.txt");

    click(cx, "Rename");
    right(cx, "files-row-2", 1);
    let last = cx.debug_bounds("files-row-3").unwrap();
    cx.simulate_click(
        gpui::point(last.center().x, last.bottom() + px(2.)),
        Modifiers::none(),
    );
    click(cx, "Cancel");
    copy(cx, "/fixture/a.txt");
    // Changing visibility replaces the row between press and release.
    let position = cx.debug_bounds("files-row-1").unwrap().center();
    cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::none());
    hidden(cx, false);
    assert_eq!(position, cx.debug_bounds("files-row-2").unwrap().center());
    cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::none());
    copy(cx, "/fixture");
    assert!(cx.read_entity(&panel, |p, _| p.files.anchor.is_none()));
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 0);
}

#[gpui::test]
fn a_long_file_list_scrolls_without_dismissing_the_selection(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = fixture_files(&fixture, &tmp, cx);
    let files = (0..28)
        .map(|i| {
            let path = tmp.path().join(format!("z{i:02}.txt"));
            fs::write(&path, "fixture").unwrap();
            path
        })
        .collect();
    click(cx, "Upload");
    cx.simulate_path_prompt_response(|_| Some(files));
    cx.run_until_parked();
    click(cx, "Confirm upload");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| {
            p.files.ready() && p.files.entries.len() == 32
        })
    });
    click(cx, "files-row-1");
    assert!(cx.debug_bounds("files-row-31").is_none());
    let position = cx.debug_bounds("files-row-1").unwrap().center();
    cx.simulate_event(gpui::ScrollEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-1400.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("files-row-1").is_none());
    let last = cx.debug_bounds("files-row-31").unwrap();
    assert!(last.bottom() <= cx.debug_bounds("Select all").unwrap().top());
    cx.simulate_keystrokes("ctrl-c");
    clipboard(cx, "/fixture/a.txt");
    assert_eq!(cx.debug_bounds("files-row-31"), Some(last));
    click(cx, "files-row-31");
    copy(cx, "/fixture/z27.txt");
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 0);
}

#[test]
fn absolute_local_paths_are_copied_verbatim_in_listing_order() {
    for dir in ["/tmp/本地 目录", "C:/Users/Test/本地 目录"] {
        let mut files = Files {
            location: dir.to_owned(),
            entries: ["folder", "b 1.txt", "z.txt"]
                .map(|name| Entry {
                    path: format!("{dir}/{name}"),
                    name: name.to_owned(),
                    is_dir: name == "folder",
                    size: 0,
                    modified: None,
                    permissions: None,
                    identity: None,
                })
                .into(),
            ..Default::default()
        };
        files.select_row(2, Modifiers::none(), false);
        files.select_row(0, Modifiers::command(), false);
        assert_eq!(files.paths_to_copy(), format!("{dir}/folder\n{dir}/z.txt"));
        files.invalidate_rows();
        assert_eq!(files.paths_to_copy(), dir);
    }
}

#[path = "views/tests.rs"]
mod view_tests;
