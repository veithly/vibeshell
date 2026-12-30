//! Real GPUI hitboxes and clipboard. No shell is needed for the SSH fixture.
use super::*;

#[path = "delete_tests.rs"]
mod delete_tests;
#[path = "folder_tests.rs"]
mod folder_tests;
#[path = "menu_tests.rs"]
mod menu_tests;

fn split_top(cx: &mut VisualTestContext, ws: &Entity<Workspace>, f: &SshFixture) {
    use crate::layout::{Axis, Layout, Node};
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
    let second = cx.read_entity(ws, |w, _| w.current().unwrap().clone());
    wait(cx, |cx| {
        cx.read_entity(&second, |s, _| s.connected.is_some())
    });
    cx.update(|window, cx| {
        ws.update(cx, |w, cx| {
            let first = w.tabs[0].id;
            w.groups = vec![
                Layout::new(Node::Split {
                    axis: Axis::Vertical,
                    first_share: 4000,
                    first: Box::new(Node::Pane(first)),
                    second: Box::new(Node::Pane(w.tabs[1].id)),
                })
                .unwrap(),
            ];
            w.activate(first, window, cx);
            cx.notify();
        })
    });
    cx.run_until_parked();
}

fn mkdir(cx: &mut VisualTestContext, panel: &Entity<Panels>, name: &str) {
    click(cx, "New folder");
    cx.simulate_input(name);
    click(cx, "Create");
    wait(cx, |cx| {
        cx.read_entity(panel, |p, _| {
            p.files.ready()
                && p.files
                    .entries
                    .iter()
                    .any(|entry| entry.name == name && entry.is_dir)
        })
    });
}

#[track_caller]
fn at(cx: &mut VisualTestContext, panel: &Entity<Panels>, path: &str) {
    wait(cx, |cx| {
        cx.read_entity(panel, |p, _| p.files.ready() && p.files.location == path)
    });
    cx.read_entity(panel, |p, _| {
        assert_eq!(
            p.files.session.as_ref().unwrap().cwd().as_deref(),
            Some(path)
        );
    });
}

fn right_click(cx: &mut VisualTestContext, selector: &'static str) {
    let point = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_mouse_down(point, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(point, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
}

fn check_ssh(f: &SshFixture) {
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
}

#[track_caller]
fn check_tab_and_actions(
    cx: &mut VisualTestContext,
    workspace: &Entity<Workspace>,
    panel: &Entity<Panels>,
    path: &str,
    content: &str,
) {
    cx.read_entity(panel, |p, _| {
        assert!(p.files.ready());
        assert_eq!(p.files.paths_to_copy(), path);
    });
    wait(cx, |cx| {
        cx.read_entity(workspace, |w, _| w.active_editor().is_some())
    });
    cx.read_entity(workspace, |w, cx| {
        assert_eq!(w.page_ids().count(), 2);
        assert_eq!(
            w.active_editor().unwrap().read(cx).value().as_ref(),
            content
        );
    });
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    copy(cx, path);
    click(cx, "Rename");
    cx.read_entity(panel, |p, _| {
        assert!(matches!(&p.files.prompt, Some(Prompt::Rename(e, _)) if e.path == path));
    });
    click(cx, "Cancel");
}

#[gpui::test]
fn details_icons_and_columns_share_one_selection_and_download_review(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = fixture_files(&f, &tmp, cx);
    hidden(cx, false);
    click(cx, "files-toggle-1");
    click(cx, "files-toggle-3");
    copy(cx, "/fixture/a.txt\n/fixture/c.txt");
    click(cx, "files-select-visible");
    copy(cx, "/fixture");
    click(cx, "files-select-visible");
    copy(cx, "/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt");
    click(cx, "files-row-3");
    click(cx, "toolbar-Icon view");
    let a = cx.debug_bounds("files-row-1").unwrap();
    let c = cx.debug_bounds("files-row-3").unwrap();
    assert!(a.right() < c.left() && a.top() == c.top() && a.size.height > px(72.));
    modified_click(cx, "files-row-1", Modifiers::shift());
    right_click(cx, "files-row-2");
    cx.simulate_keystrokes("ctrl-c");
    clipboard(cx, "/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt");
    click(cx, "toolbar-Column view");
    assert!(cx.debug_bounds("files-column-0").is_some());
    modified_click(cx, "files-row-2", Modifiers::shift());
    copy(cx, "/fixture/b 中.txt\n/fixture/c.txt");
    click(cx, "Download files");
    cx.simulate_path_prompt_response(|_| Some(vec![tmp.path().to_owned()]));
    cx.run_until_parked();
    assert!(cx.debug_bounds("toolbar-Icon view").is_none());
    cx.read_entity(&panel, |p, cx| {
        let Some(Prompt::Transfer(plan)) = &p.files.prompt else {
            panic!("missing review")
        };
        assert!(
            plan.review(cx)
                .ends_with("/fixture/b 中.txt\n/fixture/c.txt")
        );
    });
    click(cx, "Cancel");
    click(cx, "toolbar-Details view");
    copy(cx, "/fixture/b 中.txt\n/fixture/c.txt");
    click(cx, "toolbar-Icon view");
    let persisted = tmp.path().join("gpui-file-view-v1");
    assert_eq!(fs::read_to_string(&persisted).unwrap(), "icons");
    assert!(cx.debug_bounds("Rename").is_none());
    let first = cx.debug_bounds("files-row-1").unwrap().center();
    cx.simulate_mouse_down(first, MouseButton::Left, Modifiers::none());
    hidden(cx, true);
    cx.simulate_mouse_up(first, MouseButton::Left, Modifiers::none());
    copy(cx, "/fixture");
    click(cx, "files-row-1");
    click(cx, "Close");
    click(cx, "toolbar-Files");
    assert_eq!(
        cx.debug_bounds("files-row-0").unwrap().top(),
        cx.debug_bounds("files-row-1").unwrap().top()
    );
    copy(cx, "/fixture/a.txt");
    check_ssh(&f);
}

#[gpui::test]
fn columns_branch_and_revalidate_ancestor_before_open(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (workspace, panel, cx) = fixture_files(&f, &tmp, cx);
    mkdir(cx, &panel, "Docs");
    mkdir(cx, &panel, "Images");
    hidden(cx, false);
    click(cx, "toolbar-Column view");
    right_click(cx, "files-row-0");
    menu_copy(cx, "/fixture/Docs");
    assert!(cx.debug_bounds("Download folder").is_some());
    click(cx, "files-row-0");
    at(cx, &panel, "/fixture/Docs");
    assert!(cx.debug_bounds("files-ancestor-0-row-2").is_none());
    let a = cx.debug_bounds("files-column-0").unwrap();
    let b = cx.debug_bounds("files-column-1").unwrap();
    assert!(a.right() <= b.left() && a.top() == b.top());
    click(cx, "files-ancestor-0-row-1");
    at(cx, &panel, "/fixture/Images");
    copy(cx, "/fixture/Images");
    click(cx, "files-ancestor-0-row-0");
    at(cx, &panel, "/fixture/Docs");
    mkdir(cx, &panel, "Nested");
    click(cx, "files-row-0");
    at(cx, &panel, "/fixture/Docs/Nested");
    let child = cx.debug_bounds("files-column-2").unwrap();
    assert!(child.right() <= px(1200.) && child.left() >= px(640.));
    cx.simulate_event(gpui::ScrollEvent {
        position: child.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(800.), px(0.))),
        ..Default::default()
    });
    cx.run_until_parked();
    let root = cx.debug_bounds("files-column-0").unwrap();
    assert_eq!(a.left(), root.left());
    click(cx, "files-column-1");
    at(cx, &panel, "/fixture/Docs");
    assert!(cx.debug_bounds("files-column-2").is_none());
    click(cx, "files-ancestor-0-row-4");
    at(cx, &panel, "/fixture");
    copy(cx, "/fixture/b 中.txt");
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.active_editor().is_some())
    });
    cx.read_entity(&workspace, |w, cx| {
        assert_eq!(
            w.active_editor().unwrap().read(cx).value().as_ref(),
            "b 中.txt"
        );
        assert_eq!(w.page_ids().count(), 2);
    });
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    click(cx, "files-row-0");
    at(cx, &panel, "/fixture/Docs");
    right_click(cx, "files-ancestor-0-row-1");
    at(cx, &panel, "/fixture");
    menu_copy(cx, "/fixture/Images");
    click(cx, "Rename");
    assert!(cx.debug_bounds("toolbar-Details view").is_none());
    cx.simulate_keystrokes("home end left right");
    click(cx, "Cancel");
    copy(cx, "/fixture/Images");
    check_ssh(&f);
}

fn upload_many(cx: &mut VisualTestContext, panel: &Entity<Panels>, tmp: &tempfile::TempDir) {
    let items = (0..42)
        .map(|i| {
            let name = format!("z{i:02}.txt");
            let file = tmp.path().join(&name);
            fs::write(&file, name).unwrap();
            file
        })
        .collect();
    click(cx, "Upload");
    cx.simulate_path_prompt_response(|_| Some(items));
    cx.run_until_parked();
    click(cx, "Confirm upload");
    wait(cx, |cx| {
        cx.read_entity(panel, |p, _| p.files.ready() && p.files.entries.len() == 46)
    });
    hidden(cx, false);
}

#[gpui::test]
fn compact_split_keeps_the_last_filename_and_its_actions(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = fixture_files(&f, &tmp, cx);
    upload_many(cx, &panel, &tmp);
    click(cx, "Dismiss");
    cx.simulate_resize(size(px(800.), px(600.)));
    split_top(cx, &ws, &f);
    for mode in [
        "toolbar-Details view",
        "toolbar-Column view",
        "toolbar-Icon view",
    ] {
        click(cx, mode);
        let bar = cx.debug_bounds("files-compact-menu").unwrap();
        let pane = cx.debug_bounds("workspace-page-1").unwrap();
        let first = cx.debug_bounds("files-row-1").unwrap();
        assert!(bar.bottom() <= first.top() && first.bottom() < pane.bottom());
        cx.simulate_event(gpui::ScrollEvent {
            position: first.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-3100.))),
            ..Default::default()
        });
        cx.run_until_parked();
        let last = cx.debug_bounds("files-row-45").unwrap();
        eprintln!("{mode}: first {first:?}, last {last:?}, pane {pane:?}");
        assert!(bar.bottom() <= last.top() && last.bottom() < pane.bottom());
        let filename = if mode == "toolbar-Icon view" {
            gpui::point(last.center().x, last.bottom() - px(20.))
        } else {
            gpui::point(last.left() + px(65.), last.center().y)
        };
        cx.simulate_click(filename, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("files-row-45"), Some(last));
        finish_double_click(cx, filename);
        wait(cx, |cx| {
            cx.read_entity(&ws, |w, _| w.active_editor().is_some())
        });
        cx.read_entity(&ws, |w, cx| {
            assert_eq!(
                w.active_editor().unwrap().read(cx).value().as_ref(),
                "z41.txt"
            );
        });
        cx.simulate_keystrokes("ctrl-w");
        click(cx, "files-compact-menu");
        menu_copy(cx, "/fixture/z41.txt");
        click(cx, "files-compact-menu");
        click(cx, "file-menu-rename");
        assert!(cx.read_entity(&panel, |p, _| matches!(&p.files.prompt,
            Some(Prompt::Rename(e, _)) if e.path == "/fixture/z41.txt")));
        click(cx, "Cancel");
        click(cx, "files-compact-menu");
        click(cx, "file-menu-clear");
        assert!(cx.read_entity(&panel, |p, _| p.files.selected.is_empty()));
    }
    click(cx, "files-location");
    assert!(cx.read_entity(&panel, |p, _| matches!(
        &p.files.prompt,
        Some(Prompt::Path(_))
    )));
    click(cx, "Cancel");
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
}

#[gpui::test]
fn compact_split_cancels_held_actions_when_rows_no_longer_fit(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = fixture_files(&f, &tmp, cx);
    click(cx, "Dismiss");
    hidden(cx, false);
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
    click(cx, "files-row-1");
    cx.simulate_keystrokes("cmd-a cmd-c");
    clipboard(cx, "/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt");
    click(cx, "files-row-1");
    for control in [
        "files-select-visible",
        "files-row-2",
        "file-menu-select-all",
    ] {
        if control == "file-menu-select-all" {
            right_click(cx, "files-row-1");
        }
        let position = cx.debug_bounds(control).unwrap().center();
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::none());
        resize(cx, 2400);
        assert!(cx.debug_bounds("files-enlarge").is_some());
        for hidden in [
            "files-select-visible",
            "files-compact-menu",
            "files-row-1",
            "file-menu",
        ] {
            assert!(cx.debug_bounds(hidden).is_none(), "{hidden}");
        }
        cx.simulate_keystrokes("cmd-c cmd-a ctrl-a end enter");
        clipboard(cx, "/fixture/a.txt\n/fixture/b 中.txt\n/fixture/c.txt");
        resize(cx, 4000);
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.read_entity(&panel, |p, _| p.files.paths_to_copy()),
            "/fixture/a.txt"
        );
        assert!(cx.read_entity(&ws, |w, _| w.page_ids().count() == 2));
    }
    resize(cx, 1000);
    assert!(cx.debug_bounds("files-enlarge-header").is_some());
    resize(cx, 5000);
    let header = cx.debug_bounds("files-select-visible").unwrap().center();
    cx.simulate_mouse_down(header, MouseButton::Left, Modifiers::none());
    resize(cx, 4000);
    resize(cx, 5000);
    cx.simulate_mouse_up(header, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&panel, |p, _| p.files.paths_to_copy()),
        "/fixture/a.txt"
    );
    click(cx, "files-select-visible");
    click(cx, "files-select-visible");
    assert_eq!(cx.read_entity(&panel, |p, _| p.files.selected.len()), 3);
    click(cx, "files-compact-menu");
    click(cx, "file-menu-delete");
    assert!(cx.read_entity(&panel, |p, _| matches!(&p.files.prompt,
        Some(Prompt::Delete(review)) if review.target.entries.len() == 3)));
    click(cx, "Cancel");
    assert!(f.removal_requests().is_empty());
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
}

#[gpui::test]
fn scrolling_over_a_tile_or_its_gutter_cancels_the_first_hit(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (workspace, panel, cx) = fixture_files(&f, &tmp, cx);
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    upload_many(cx, &panel, &tmp);
    click(cx, "Dismiss");
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    click(cx, "toolbar-Icon view");
    for (from, to, gutter, expected) in [
        ("files-row-2", "files-row-5", true, "/fixture/z01.txt"),
        ("files-row-5", "files-row-8", false, "/fixture/z04.txt"),
    ] {
        let tile = cx.debug_bounds(from).unwrap();
        let next = cx.debug_bounds(to).unwrap();
        let (hit, wheel) = if gutter {
            let hit = gpui::point(tile.center().x, tile.bottom() - px(1.));
            let wheel = gpui::point(hit.x, hit.y + px(2.));
            assert!(tile.bottom() < wheel.y && wheel.y < next.top());
            (hit, wheel)
        } else {
            (tile.center(), tile.center())
        };
        cx.simulate_click(hit, Modifiers::none());
        cx.run_until_parked();
        let selected = cx.read_entity(&panel, |p, _| p.files.paths_to_copy());
        cx.simulate_mouse_move(wheel, None, Modifiers::none());
        cx.simulate_event(gpui::ScrollEvent {
            position: wheel,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), tile.top() - next.top())),
            ..Default::default()
        });
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds(to), Some(tile));
        assert_eq!(
            cx.read_entity(&panel, |p, _| p.files.paths_to_copy()),
            selected
        );
        cx.simulate_mouse_move(hit, None, Modifiers::none());
        cx.executor().advance_clock(Duration::from_millis(90));
        cx.run_until_parked();
        finish_double_click(cx, hit);
        copy(cx, expected);
        assert_eq!(cx.read_entity(&workspace, |w, _| w.page_ids().count()), 1);
    }
    double_click(cx, "files-row-8");
    check_tab_and_actions(cx, &workspace, &panel, "/fixture/z04.txt", "z04.txt");
    check_ssh(&f);
}

#[gpui::test]
fn last_filename_stays_above_the_actions_between_clicks(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (workspace, panel, cx) = fixture_files(&f, &tmp, cx);
    upload_many(cx, &panel, &tmp);
    click(cx, "Dismiss");
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    for mode in [
        "toolbar-Details view",
        "toolbar-Column view",
        "toolbar-Icon view",
    ] {
        click(cx, mode);
        let position = cx.debug_bounds("files-row-1").unwrap().center();
        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-3100.))),
            ..Default::default()
        });
        cx.run_until_parked();
        let last = cx.debug_bounds("files-row-45").unwrap();
        let footer = cx.debug_bounds("Select all").unwrap();
        assert!(last.bottom() <= footer.top());
        // The center of the row could hit Open in tab by accident. Use the name.
        let point = if mode == "toolbar-Icon view" {
            gpui::point(last.center().x, last.bottom() - px(20.))
        } else {
            gpui::point(last.left() + px(65.), last.center().y)
        };
        cx.simulate_click(point, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("Select all"), Some(footer));
        assert_eq!(cx.debug_bounds("files-row-45"), Some(last));
        finish_double_click(cx, point);
        check_tab_and_actions(cx, &workspace, &panel, "/fixture/z41.txt", "z41.txt");
        click(cx, "Clear selection");
    }
    check_ssh(&f);
}

#[gpui::test]
fn grid_reflows_scrolls_and_drives_the_editor_by_pointer_or_keyboard(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (workspace, panel, cx) = fixture_files(&f, &tmp, cx);
    upload_many(cx, &panel, &tmp);
    click(cx, "toolbar-Icon view");
    assert!(cx.debug_bounds("files-row-45").is_none());
    assert_eq!(
        cx.debug_bounds("files-row-1").unwrap().top(),
        cx.debug_bounds("files-row-5").unwrap().top()
    );
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    let a = cx.debug_bounds("files-row-1").unwrap();
    let d = cx.debug_bounds("files-row-4").unwrap();
    assert!(d.top() > a.bottom() && d.left() == a.left());
    click(cx, "files-row-1");
    cx.simulate_keystrokes("right shift-down cmd-c");
    clipboard(
        cx,
        "/fixture/b 中.txt\n/fixture/c.txt\n/fixture/z00.txt\n/fixture/z01.txt",
    );
    cx.simulate_keystrokes("end cmd-c");
    clipboard(cx, "/fixture/z41.txt");
    assert!(cx.debug_bounds("files-row-1").is_none());
    let last = cx.debug_bounds("files-row-45").unwrap();
    assert!(last.bottom() <= cx.debug_bounds("Select all").unwrap().top());
    click(cx, "toolbar-Details view");
    assert!(cx.debug_bounds("files-row-45").is_some());
    cx.simulate_keystrokes("home");
    click(cx, "toolbar-Icon view");
    double_click(cx, "files-row-1");
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.active_editor().is_some())
    });
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a cmd-c"
    } else {
        "ctrl-a ctrl-c"
    });
    clipboard(cx, "a.txt");
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    right_click(cx, "files-row-2");
    menu_copy(cx, "/fixture/b 中.txt");
    check_ssh(&f);
}

#[cfg(target_os = "macos")]
fn local_browser(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    Entity<Panels>,
    tempfile::TempDir,
    tempfile::TempDir,
    &mut VisualTestContext,
) {
    use vibeshell_native_core::{Backend, local_shell::get_default_shell};
    let home = directories::BaseDirs::new().unwrap().home_dir().to_owned();
    let profile = PathBuf::from(std::env::var_os("VIBESHELL_GPUI_DATA_DIR").unwrap());
    let dir = profile.parent().unwrap();
    assert!(dir.starts_with("/private/tmp") && home == dir.join("home"));
    assert_eq!(std::env::var("SHELL").unwrap(), "/bin/sh");
    assert_eq!(get_default_shell().unwrap().path, "/bin/sh");
    let temp = tempfile::tempdir().unwrap();
    assert!(temp.path().starts_with(dir.join("tmp")));
    let root = tempfile::Builder::new()
        .prefix("local 中 ")
        .tempdir_in(&home)
        .unwrap();
    let backend = Backend::open_at(temp.path()).unwrap();
    fs::write(temp.path().join("gpui-file-view-v1"), "icons").unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(crate::terminal::PreferenceStore(Ok(temp.path().to_owned())));
        cx.set_global(Theme("ink-black".into()));
        cx.set_global(Preferences {
            show_hidden: false,
            language: crate::i18n::Language::Zh,
            ..Default::default()
        });
    });
    let (ws, cx) = cx.add_window_view(|window, cx| {
        let mut ws = Workspace::new(Ok(backend), None, Ok(None), window, cx);
        ws.restore = Some(Snapshot {
            theme: "ink-black".into(),
            tabs: vec![],
            groups: vec![],
            detached: vec![],
            active: None,
        });
        ws
    });
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.update(|w, cx| {
        ws.update(cx, |ws, cx| {
            ws.launch("Fixture".into(), Target::Local, w, cx)
        })
    });
    cx.run_until_parked();
    let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    wait(cx, |cx| {
        cx.read_entity(&session, |s, _| s.connected.is_some())
    });
    let panel = cx.read_entity(&session, |s, _| s.panels.clone());
    click(cx, "toolbar-Files");
    at(cx, &panel, home.to_str().unwrap());
    (ws, panel, temp, root, cx)
}

#[cfg(target_os = "macos")]
fn visit_local(cx: &mut VisualTestContext, panel: &Entity<Panels>, path: &std::path::Path) {
    click(cx, "Go to…");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input(path.to_str().unwrap());
    click(cx, "Go");
    at(cx, panel, path.to_str().unwrap());
}

#[cfg(target_os = "macos")]
#[gpui::test]
#[ignore = "starts /bin/sh; requires a fresh isolated profile, HOME and TMPDIR"]
fn local_queue_rebinds_ancestor_files_by_path_not_index(cx: &mut TestAppContext) {
    let (ws, panel, _temp, root, cx) = local_browser(cx);
    let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    let path = root.path();
    let sub = path.join("Folder");
    fs::create_dir(&sub).unwrap();
    for name in [".hidden", "a 1.txt", "b 中.txt", "z.zip"] {
        fs::write(path.join(name), name).unwrap();
    }
    fs::write(sub.join("child.txt"), "child").unwrap();
    visit_local(cx, &panel, path);
    assert!(cx.debug_bounds("files-row-1").is_none());
    assert!(
        cx.debug_bounds("files-row-0").unwrap().right()
            < cx.debug_bounds("files-row-2").unwrap().left()
    );
    right_click(cx, "files-row-4");
    assert!(cx.debug_bounds("file-menu-tar").is_none());
    assert!(cx.debug_bounds("file-menu-extract").is_none());
    assert!(cx.debug_bounds("file-menu-upload-folder").is_none());
    menu_copy(cx, path.join("z.zip").to_str().unwrap());
    double_click(cx, "files-row-0");
    at(cx, &panel, sub.to_str().unwrap());
    click(cx, "Up");
    at(cx, &panel, path.to_str().unwrap());
    click(cx, "toolbar-Column view");
    cx.simulate_keystrokes("home right");
    at(cx, &panel, sub.to_str().unwrap());
    fs::write(path.join("00.txt"), "new").unwrap();
    let point = cx.debug_bounds("files-ancestor-0-row-2").unwrap().center();
    click(cx, "files-ancestor-0-row-2");
    at(cx, &panel, path.to_str().unwrap());
    finish_double_click(cx, point);
    check_tab_and_actions(
        cx,
        &ws,
        &panel,
        path.join("a 1.txt").to_str().unwrap(),
        "a 1.txt",
    );
    click(cx, "toolbar-Details view");
    right_click(cx, "files-row-3");
    assert!(cx.debug_bounds("file-menu-tar").is_none());
    assert!(cx.debug_bounds("file-menu-zip").is_none());
    assert!(cx.debug_bounds("file-menu-extract").is_none());
    menu_copy(cx, path.join("a 1.txt").to_str().unwrap());
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| {
        cx.read_entity(&ws, |w, _| w.active_editor().is_some())
    });
    assert!(cx.read_entity(&panel, |p, _| p.files.is_local()));
    cx.read_entity(&ws, |w, cx| {
        assert_eq!(
            w.active_editor().unwrap().read(cx).value().as_ref(),
            "a 1.txt"
        );
    });
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    click(cx, "toolbar-Column view");
    click(cx, "files-row-0");
    at(cx, &panel, sub.to_str().unwrap());
    right_click(cx, "files-ancestor-0-row-3");
    at(cx, &panel, path.to_str().unwrap());
    click(cx, "file-menu-rename");
    cx.read_entity(&panel, |p, _| {
        assert!(matches!(&p.files.prompt, Some(Prompt::Rename(entry, _)) if entry.path == path.join("a 1.txt").to_str().unwrap()));
    });
    click(cx, "Cancel");
    click(cx, "files-row-0");
    at(cx, &panel, sub.to_str().unwrap());
    fs::rename(path.join("a 1.txt"), path.join("renamed.txt")).unwrap();
    right_click(cx, "files-ancestor-0-row-3");
    at(cx, &panel, path.to_str().unwrap());
    assert!(cx.debug_bounds("file-menu").is_none());
    cx.read_entity(&panel, |p, _| {
        assert!(p.files.selected.is_empty() && p.files.anchor.is_none());
        assert!(matches!(&p.files.notice, Some(Err(msg)) if msg.contains("目录项已变化")));
    });
    copy(cx, path.to_str().unwrap());
    cx.read_entity(&session, |s, _| s.disconnect_for_test());
    wait(cx, |cx| cx.read_entity(&session, |s, _| s.ended));
}

#[gpui::test]
fn columns_scroll_independently_and_return_to_the_same_selection(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (_, panel, cx) = fixture_files(&f, &tmp, cx);
    mkdir(cx, &panel, "sub");
    let add = |cx: &mut VisualTestContext, count: usize| {
        let items = (0..29)
            .map(|i| {
                let file = tmp.path().join(format!("z{i:02}.txt"));
                fs::write(&file, "many").unwrap();
                file
            })
            .collect();
        click(cx, "Upload");
        cx.simulate_path_prompt_response(|_| Some(items));
        cx.run_until_parked();
        click(cx, "Confirm upload");
        wait(cx, |cx| {
            cx.read_entity(&panel, |p, _| {
                p.files.ready() && p.files.entries.len() == count
            })
        });
    };
    add(cx, 34);
    click(cx, "toolbar-Column view");
    click(cx, "files-row-0");
    at(cx, &panel, "/fixture/sub");
    add(cx, 29);
    click(cx, "files-row-1");
    let pos = cx.debug_bounds("files-ancestor-0-row-0").unwrap().center();
    let current = cx.debug_bounds("files-row-1").unwrap();
    cx.simulate_event(gpui::ScrollEvent {
        position: pos,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-1400.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("files-ancestor-0-row-0").is_none());
    assert!(cx.debug_bounds("files-ancestor-0-row-33").is_some());
    assert_eq!(cx.debug_bounds("files-row-1"), Some(current));
    cx.simulate_keystrokes("end ctrl-c");
    clipboard(cx, "/fixture/sub/z28.txt");
    click(cx, "toolbar-Icon view");
    copy(cx, "/fixture/sub/z28.txt");
    click(cx, "toolbar-Column view");
    assert!(cx.debug_bounds("files-ancestor-0-row-33").is_some());
    assert!(cx.debug_bounds("files-row-28").is_some());
    cx.simulate_keystrokes("left");
    at(cx, &panel, "/fixture");
    copy(cx, "/fixture");
    check_ssh(&f);
}

#[gpui::test]
fn a_changed_hit_is_not_a_second_activation(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (workspace, panel, cx) = fixture_files(&f, &tmp, cx);
    hidden(cx, true);
    click(cx, "files-row-1");
    let other = cx.debug_bounds("files-row-2").unwrap().center();
    finish_double_click(cx, other);
    copy(cx, "/fixture/b 中.txt");

    click(cx, "files-row-2");
    hidden(cx, false);
    assert_eq!(cx.debug_bounds("files-row-3").unwrap().center(), other);
    finish_double_click(cx, other);
    assert!(cx.read_entity(&panel, |p, _| p.files.selected.is_empty()));

    click(cx, "files-row-3");
    cx.update(|window, cx| window.blur(cx));
    cx.run_until_parked();
    finish_double_click(cx, other);
    cx.update(|window, cx| {
        assert!(!panel.read(cx).file_list_focus.is_focused(window));
        assert!(!workspace.read(cx).has_active_document());
    });
    copy(cx, "/fixture/c.txt");
    assert_eq!(cx.read_entity(&workspace, |w, _| w.page_ids().count()), 1);
    check_ssh(&f);
}

#[gpui::test]
fn parent_file_still_opens_after_the_column_or_row_moves(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (workspace, panel, cx) = fixture_files(&f, &tmp, cx);
    click(cx, "Dismiss");
    hidden(cx, false);
    mkdir(cx, &panel, "A");
    let queue = cx.read_entity(&panel, |p, _| p.files.session.clone().unwrap());
    let send = |command| {
        let response = queue
            .request(command)
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        assert!(matches!(response, Ok(Response::Done)));
    };
    send(Command::Mkdir("/fixture/A/B".into()));
    send(Command::Upload {
        local: tmp.path().join("c.txt"),
        remote: "/fixture/A/middle.txt".into(),
    });
    click(cx, "toolbar-Column view");
    click(cx, "files-row-0");
    at(cx, &panel, "/fixture/A");
    click(cx, "files-row-0");
    at(cx, &panel, "/fixture/A/B");
    let first = "files-ancestor-1-row-1";
    let point = cx.debug_bounds(first).unwrap().center();
    click(cx, first);
    at(cx, &panel, "/fixture/A");
    assert!(
        cx.debug_bounds("files-ancestor-0-row-2")
            .unwrap()
            .contains(&point)
    );
    finish_double_click(cx, point);
    check_tab_and_actions(cx, &workspace, &panel, "/fixture/A/middle.txt", "c.txt");

    send(Command::Upload {
        local: tmp.path().join("b 中.txt"),
        remote: "/fixture/00.txt".into(),
    });
    let first = "files-ancestor-0-row-2";
    let point = cx.debug_bounds(first).unwrap().center();
    click(cx, first);
    at(cx, &panel, "/fixture");
    assert!(cx.debug_bounds("files-row-2").unwrap().contains(&point));
    assert_eq!(
        cx.read_entity(&panel, |p, _| p.files.paths_to_copy()),
        "/fixture/a.txt"
    );
    finish_double_click(cx, point);
    check_tab_and_actions(cx, &workspace, &panel, "/fixture/a.txt", "a.txt");

    // A reply may also land between the second press and its release.
    click(cx, "files-row-0");
    at(cx, &panel, "/fixture/A");
    let barrier = tmp.path().join("barrier");
    fs::write(&barrier, vec![1u8; 96_000]).unwrap();
    let queued = queue
        .request(Command::Upload {
            local: barrier,
            remote: "/fixture/01.txt".into(),
        })
        .unwrap();
    let first = "files-ancestor-0-row-3";
    let point = cx.debug_bounds(first).unwrap().center();
    click(cx, first);
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        click_count: 2,
        position: point,
        ..Default::default()
    });
    assert!(cx.read_entity(&panel, |p, _| p.files.busy()));
    assert!(matches!(
        queued.recv_timeout(Duration::from_secs(10)).unwrap(),
        Ok(Response::Done)
    ));
    at(cx, &panel, "/fixture");
    cx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        click_count: 2,
        position: point,
        ..Default::default()
    });
    cx.run_until_parked();
    check_tab_and_actions(cx, &workspace, &panel, "/fixture/a.txt", "a.txt");

    // If the target disappears before the relist, the file that replaces it
    // is neither selected nor opened by the release of this double-click.
    click(cx, "files-row-0");
    at(cx, &panel, "/fixture/A");
    send(Command::Rename {
        from: "/fixture/a.txt".into(),
        to: "/fixture/q.txt".into(),
    });
    let first = "files-ancestor-0-row-4";
    let point = cx.debug_bounds(first).unwrap().center();
    click(cx, first);
    at(cx, &panel, "/fixture");
    finish_double_click(cx, point);
    cx.read_entity(&panel, |p, _| {
        assert!(p.files.selected.is_empty() && p.files.anchor.is_none());
        assert!(matches!(&p.files.notice, Some(Err(_))));
    });
    assert_eq!(cx.read_entity(&workspace, |w, _| w.page_ids().count()), 1);
    check_ssh(&f);
}

#[gpui::test]
fn double_click_a_parent_file_while_its_listing_is_loading(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (workspace, panel, cx) = fixture_files(&f, &tmp, cx);
    mkdir(cx, &panel, "slow");
    click(cx, "toolbar-Column view");
    click(cx, "files-row-0");
    at(cx, &panel, "/fixture/slow");
    let local = tmp.path().join("barrier");
    fs::write(&local, vec![1u8; 96_000]).unwrap();
    for changed_filter in [true, false] {
        let queued = cx.read_entity(&panel, |p, _| {
            p.files
                .session
                .as_ref()
                .unwrap()
                .request(Command::Upload {
                    local: local.clone(),
                    remote: format!("/fixture/slow/barrier-{changed_filter}"),
                })
                .unwrap()
        });
        let position = cx.debug_bounds("files-ancestor-0-row-2").unwrap().center();
        click(cx, "files-ancestor-0-row-2");
        finish_double_click(cx, position);
        assert_eq!(
            cx.debug_bounds("files-ancestor-0-row-2").unwrap().center(),
            position
        );
        cx.update(|window, cx| {
            let p = panel.read(cx);
            assert!(p.files.busy());
            assert!(
                p.files.browser.pending.as_ref().unwrap().open.is_some(),
                "lost second click"
            );
            assert!(p.file_list_focus.is_focused(window));
        });
        if changed_filter {
            click(cx, "New folder");
            assert!(cx.read_entity(&panel, |p, _| p.files.prompt.is_none()));
            hidden(cx, false);
        }
        assert!(matches!(
            queued
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap(),
            Response::Done
        ));
        at(cx, &panel, "/fixture");
        if changed_filter {
            copy(cx, "/fixture");
            assert_eq!(cx.read_entity(&workspace, |w, _| w.page_ids().count()), 1);
            click(cx, "files-row-0");
            at(cx, &panel, "/fixture/slow");
        }
    }
    wait(cx, |cx| {
        cx.read_entity(&workspace, |w, _| w.active_editor().is_some())
    });
    cx.read_entity(&workspace, |w, cx| {
        assert_eq!(
            w.active_editor()
                .expect("file double-click must open the tab")
                .read(cx)
                .value()
                .as_ref(),
            "a.txt"
        );
    });
    check_ssh(&f);
}

fn enter_down(cx: &mut VisualTestContext, is_held: bool) {
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
        is_held,
        prefer_character_input: false,
    });
}

fn enter_up(cx: &mut VisualTestContext) {
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
}

fn hold_enter_across_drag(cx: &mut VisualTestContext, unchanged: impl Fn(&VisualTestContext)) {
    let drag = |cx: &mut VisualTestContext, y| {
        let pane = cx.debug_bounds("workspace-page-1").unwrap();
        let start = gpui::point(px(200.), pane.bottom() + px(1.));
        let end = gpui::point(px(200.), px(y));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    };
    drag(cx, 214.);
    assert!(cx.debug_bounds("Apply").is_none());
    enter_down(cx, false);
    enter_down(cx, true);
    unchanged(cx);
    drag(cx, 269.);
    assert!(cx.debug_bounds("Apply").is_some());
    for _ in 0..3 {
        enter_down(cx, true);
        unchanged(cx);
    }
    enter_up(cx);
    unchanged(cx);
}

fn confirm_composition(cx: &mut VisualTestContext, panel: &Entity<Panels>) {
    use gpui::EntityInputHandler;
    let field = cx.read_entity(panel, |p, _| match &p.files.prompt {
        Some(Prompt::Rename(_, field)) => field.clone(),
        _ => panic!("lost rename field"),
    });
    // The first Enter belongs to the IME, even at full review height.
    cx.update(|window, cx| {
        field.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(Some(0..1), "中", None, window, cx);
            assert!(input.is_composing());
        })
    });
    enter_down(cx, false);
    enter_up(cx);
    cx.update(|window, cx| {
        field.update(cx, |input, cx| {
            assert!(input.is_composing());
            input.replace_text_in_range(None, "a", window, cx);
            assert!(!input.is_composing());
        })
    });
}

#[gpui::test]
fn compact_rename_needs_a_visible_review_and_a_fresh_gesture(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = fixture_files(&f, &tmp, cx);
    click(cx, "Dismiss");
    hidden(cx, false);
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
    for (old, new, enter) in [("a.txt", "a1.txt", false), ("a1.txt", "a2.txt", true)] {
        resize(cx, 3000);
        click(cx, "files-row-1");
        click(cx, "files-compact-menu");
        click(cx, "file-menu-rename");
        assert!(cx.debug_bounds("file-prompt-hint").is_some());
        assert!(cx.debug_bounds("Apply").is_none());
        let original = cx.debug_bounds("file-prompt-objects").unwrap();
        let field = cx.debug_bounds("file-prompt-input").unwrap();
        assert!(original.top() >= cx.debug_bounds("file-prompt-warning").unwrap().bottom());
        assert!(original.bottom() <= field.top());
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        });
        cx.simulate_input(new);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let unchanged = |cx: &VisualTestContext| {
            cx.read_entity(&panel, |p, cx| {
                assert!(!p.files.busy() && p.files.notice.is_none());
                let Some(Prompt::Rename(entry, input)) = &p.files.prompt else {
                    panic!("lost review")
                };
                assert_eq!(entry.name, old);
                assert_eq!(input.read(cx).value().as_ref(), new);
                assert_eq!(p.files.entries[1].name, old);
            })
        };
        unchanged(cx);
        // The old Apply point and a queued submit must both be harmless.
        cx.simulate_click(gpui::point(px(455.), px(177.)), Modifiers::none());
        cx.update(|window, cx| panel.update(cx, |p, cx| p.confirm(window, cx)));
        cx.run_until_parked();
        unchanged(cx);
        resize(cx, 4000);
        let apply = cx.debug_bounds("Apply").unwrap();
        let paths = cx.debug_bounds("file-prompt-paths").unwrap();
        let warning = cx.debug_bounds("file-prompt-warning").unwrap();
        eprintln!("{old} → {new}, enter={enter}: {warning:?}, {paths:?}, {apply:?}");
        assert!(warning.bottom() <= paths.top() && paths.size.height >= px(38.));
        assert!(
            paths.bottom() <= apply.top()
                && apply.bottom() < cx.debug_bounds("workspace-page-1").unwrap().bottom()
        );
        for share in [3000, 5000, 1000] {
            cx.simulate_mouse_down(apply.center(), MouseButton::Left, Modifiers::none());
            resize(cx, share);
            if share == 1000 {
                assert!(cx.debug_bounds("file-prompt-header-hint").is_some());
                assert!(cx.debug_bounds("Cancel").is_some());
                assert!(cx.debug_bounds("Apply").is_none());
            }
            resize(cx, 4000);
            assert_eq!(cx.debug_bounds("Apply"), Some(apply));
            cx.simulate_mouse_up(apply.center(), MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            unchanged(cx);
        }
        if enter {
            hold_enter_across_drag(cx, unchanged);
            enter_down(cx, false);
            enter_up(cx);
        } else {
            confirm_composition(cx, &panel);
            unchanged(cx);
            click(cx, "Apply");
        }
        wait(cx, |cx| cx.read_entity(&panel, |p, _| p.files.ready()));
        cx.read_entity(&panel, |p, _| {
            assert_eq!(p.files.entries[1].name, new);
            assert!(!p.files.entries.iter().any(|entry| entry.name == old));
        });
    }
    click(cx, "files-row-1");
    click(cx, "files-compact-menu");
    click(cx, "file-menu-rename");
    resize(cx, 1000);
    click(cx, "Cancel");
    resize(cx, 4000);
    assert!(cx.read_entity(&panel, |p, _| p.files.ready()
        && p.files.entries[1].name == "a2.txt"));
    assert!(f.removal_requests().is_empty());
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
}

#[gpui::test]
fn compact_zip_review_keeps_the_warning_above_the_scrolling_list(cx: &mut TestAppContext) {
    let f = SshFixture::with_delete_samples();
    let tmp = tempfile::tempdir().unwrap();
    let (ws, panel, cx) = connected_files(&f, &tmp, cx);
    at(cx, &panel, "/fixture");
    hidden(cx, true);
    cx.simulate_resize(size(px(800.), px(600.)));
    split_top(cx, &ws, &f);
    click(cx, "files-row-0");
    cx.simulate_keystrokes("cmd-a");
    click(cx, "files-compact-menu");
    click(cx, "file-menu-zip");
    cx.read_entity(&panel, |p, _| {
        let Some(Prompt::Compress {
            entries, format, ..
        }) = &p.files.prompt
        else {
            panic!("lost ZIP review")
        };
        assert_eq!(*format, "zip");
        assert_eq!(entries.len(), 7);
        assert_eq!(entries.last().unwrap().name, "z.txt");
    });
    let warning = cx.debug_bounds("file-prompt-warning").unwrap();
    let paths = cx.debug_bounds("file-prompt-paths").unwrap();
    let first = cx.debug_bounds("file-prompt-objects").unwrap();
    assert!(paths.top() >= warning.bottom() && paths.size.height >= px(38.));
    assert!(first.top() == paths.top() && first.bottom() > paths.bottom());
    cx.simulate_event(gpui::ScrollEvent {
        position: paths.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-1200.))),
        ..Default::default()
    });
    cx.run_until_parked();
    let last = cx.debug_bounds("file-prompt-objects").unwrap();
    eprintln!("ZIP: {warning:?}, {paths:?}, {first:?} → {last:?}");
    assert!((last.bottom() - paths.bottom()).abs() <= px(1.));
    assert_eq!(cx.debug_bounds("file-prompt-warning"), Some(warning));
    assert!(cx.debug_bounds("Compress").is_some());
    cx.update(|_, cx| {
        ws.update(cx, |w, cx| {
            w.groups[0].resize(&[], 3000).unwrap();
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("file-prompt-hint").is_some());
    assert!(cx.debug_bounds("Compress").is_none());
    click(cx, "Cancel");
    assert!(cx.read_entity(&panel, |p, _| p.files.ready()
        && p.files.selected.len() == 7));
    assert!(f.removal_requests().is_empty());
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
}

#[cfg(target_os = "macos")]
#[path = "archive_tests.rs"]
mod archive_tests;
