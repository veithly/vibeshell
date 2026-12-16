//! Only disposable records; group actions must never launch any shell.
use super::*;
use crate::{Dialog, Theme, Workspace, panels};
use gpui::{TestAppContext, VisualTestContext, size};
use std::time::{Duration, Instant};
use vibeshell_native_core::Backend;

#[track_caller]
fn click(cx: &mut VisualTestContext, id: &'static str) {
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
}

#[gpui::test]
fn group_launcher_and_editor_keep_members_until_explicit_move(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(temp.path()).unwrap();
    let profile = b
        .add_profile(AddServerSpec {
            name: "Fixture".into(),
            username: "fixture".into(),
            host: "127.0.0.1".into(),
            port: 2222,
            auth_type: "password".into(),
            credential: Some(" saved ".into()),
            ..Default::default()
        })
        .unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(Ok(b.clone()), None, Ok(None), w, cx));
    cx.simulate_resize(size(px(1300.), px(1200.)));
    cx.simulate_keystrokes("ctrl-shift-o");
    cx.run_until_parked();
    click(cx, "launcher-groups");
    click(cx, "New group");
    click(cx, "profile-Group name");
    cx.simulate_input("Example");
    click(cx, "Save group");
    let group = b.database().group_cards().unwrap().remove(0).group;
    assert_eq!(group.name, "Example");
    click(cx, "group-delete-0");
    click(cx, "Cancel");
    assert_eq!(b.database().group_cards().unwrap().len(), 1);
    click(cx, "Close");
    click(cx, "edit-server-0");
    click(cx, "Manage groups");
    click(cx, "group-use-0");
    let save = |cx: &mut VisualTestContext| {
        click(cx, "Save changes");
        let deadline = Instant::now() + Duration::from_secs(8);
        while !cx.read_entity(&ws, |w, _| w.dialog == Some(Dialog::Launcher)) {
            assert!(Instant::now() < deadline, "profile save timed out");
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
    };
    assert!(b.edit_profile(&profile.id).unwrap().group.is_none());
    save(cx);
    assert_eq!(
        b.edit_profile(&profile.id)
            .unwrap()
            .server
            .group_id
            .as_ref(),
        Some(&group.id)
    );
    click(cx, "launcher-groups");
    assert!(cx.debug_bounds("group-delete-0").is_none());
    click(cx, "group-edit-0");
    click(cx, "profile-Group name");
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    cx.simulate_input("Renamed");
    click(cx, "Save group");
    let edited = b.edit_profile(&profile.id).unwrap();
    assert_eq!(edited.group.as_deref(), Some("Renamed"));
    assert_eq!(edited.server.group_id.as_ref(), Some(&group.id));
    click(cx, "Close");
    click(cx, "edit-server-0");
    click(cx, "Manage groups");
    click(cx, "No group");
    save(cx);
    click(cx, "launcher-groups");
    click(cx, "group-delete-0");
    click(cx, "Delete empty group");
    assert!(b.database().group_cards().unwrap().is_empty());
    assert!(
        b.edit_profile(&profile.id)
            .unwrap()
            .server
            .group_id
            .is_none()
    );
    assert_eq!(
        b.database()
            .credential_get("Fixture")
            .unwrap()
            .unwrap()
            .credential,
        " saved "
    );
    cx.read_entity(&ws, |w, _| assert!(w.tabs.is_empty()));
}

#[gpui::test]
fn closed_copy_review_cancel_and_import_groups_without_profile_writes(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old");
    let src = Backend::open_at(&old).unwrap();
    let parent = src
        .database()
        .save_group_reviewed(None, "Fixture parent", None, "#AABBCC")
        .unwrap();
    let child = src
        .database()
        .save_group_reviewed(None, "Fixture child", Some(&parent), "#123456")
        .unwrap();
    drop(src);
    let path = old.join("vibeshell.db");
    let original = std::fs::read(&path).unwrap();

    let b = Backend::open_at(&temp.path().join("dest")).unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(Ok(b.clone()), None, Ok(None), w, cx));
    cx.simulate_resize(size(px(1300.), px(1100.)));
    cx.simulate_keystrokes("ctrl-shift-o");
    cx.run_until_parked();
    click(cx, "launcher-groups");
    click(cx, "Import Tauri groups…");
    assert!(cx.did_prompt_for_paths());
    click(cx, "Close");
    click(cx, "launcher-groups");
    cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
    cx.run_until_parked();
    assert!(cx.debug_bounds("Import reviewed groups").is_none());

    let pick = |cx: &mut VisualTestContext| {
        click(cx, "Import Tauri groups…");
        cx.simulate_path_prompt_response(|options| {
            assert!(options.files && !options.directories && !options.multiple);
            Some(vec![path.clone()])
        });
        cx.run_until_parked();
        let deadline = Instant::now() + Duration::from_secs(8);
        while cx.debug_bounds("Import reviewed groups").is_none() {
            assert!(Instant::now() < deadline, "group review timed out");
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
    };
    pick(cx);
    assert!(b.database().group_list().unwrap().is_empty());
    click(cx, "Cancel group import");
    assert!(b.database().group_list().unwrap().is_empty());
    pick(cx);
    click(cx, "Import reviewed groups");
    let deadline = Instant::now() + Duration::from_secs(8);
    while cx.debug_bounds("Import Tauri groups…").is_none() {
        assert!(Instant::now() < deadline, "group import timed out");
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
    let new = b.database().group_cards().unwrap();
    assert_eq!(new.len(), 2);
    let p = new
        .iter()
        .find(|card| card.group.name == parent.name)
        .unwrap();
    let c = new
        .iter()
        .find(|card| card.group.name == child.name)
        .unwrap();
    assert_ne!(p.group.id, parent.id);
    assert_ne!(c.group.id, child.id);
    assert_eq!(c.group.parent_id.as_ref(), Some(&p.group.id));
    assert_eq!(p.group.color, "#AABBCC");
    assert_eq!(c.group.color, "#123456");
    assert!(new.iter().all(|card| card.members == 0));
    assert!(b.profiles().unwrap().is_empty());
    assert!(b.trusted_hosts().unwrap().is_empty());
    assert_eq!(std::fs::read(path).unwrap(), original);

    click(cx, "Close");
    cx.read_entity(&ws, |w, _| {
        assert_eq!(w.dialog, Some(Dialog::Launcher));
        assert!(w.tabs.is_empty());
    });
}
