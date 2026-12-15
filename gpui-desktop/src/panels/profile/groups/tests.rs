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
