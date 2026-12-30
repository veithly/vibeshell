//! Real GPUI hit testing. Loopback SSH is inert; the local PTY test is opt-in.
use super::*;
use crate::ui_tests::{open_more, open_workspace_tools, wait_for_ssh};
use gpui::MouseButton;
use std::sync::atomic::Ordering::SeqCst;

fn context(cx: &mut VisualTestContext, selector: &'static str) {
    let center = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_mouse_down(center, MouseButton::Right, Default::default());
    cx.simulate_mouse_up(center, MouseButton::Right, Default::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("chrome-menu").is_some());
}

#[gpui::test]
fn outside_click_selects_once_but_never_invokes_nested_buttons(cx: &mut TestAppContext) {
    let d = tempfile::tempdir().unwrap();
    let (ws, cx) = mount(cx, Backend::open_at(d.path()).unwrap(), None);
    cx.simulate_resize(size(px(800.), px(600.)));
    let paths = ["one.txt", "two.txt"].map(|name| {
        let path = d.path().join(name);
        fs::write(&path, "").unwrap();
        path
    });
    cx.update(|w, cx| ws.update(cx, |s, cx| s.queue_local_paths(paths, w, cx)));
    cx.run_until_parked();
    open_more(cx);
    click(cx, "document-tab-1");
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.active, Some(1));
        assert!(s.chrome_menu.is_none());
    });
    cx.simulate_input("A");
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.active_editor().unwrap().read(cx).value().as_ref(), "A")
    });
    open_more(cx);
    let close = cx.debug_bounds("close-document-2").unwrap().center();
    cx.simulate_mouse_down(close, MouseButton::Left, Default::default());
    cx.run_until_parked();
    cx.simulate_mouse_up(close, MouseButton::Left, Default::default());
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.page_order, [1, 2]);
        assert!(
            s.dialog.is_none()
                && s.opening.is_none()
                && s.chrome_menu.is_none()
                && !s.dock.active()
        );
    });
    assert_eq!(cx.windows().len(), 1);
    open_more(cx);
    click(cx, "toolbar-New session");
    cx.read_entity(&ws, |s, _| {
        assert!(s.dialog == Some(Dialog::Launcher));
        assert!(s.chrome_menu.is_none());
    });
}

#[gpui::test]
fn disconnected_session_shows_localized_metadata_without_command_access(cx: &mut TestAppContext) {
    use vibeshell_native_core::storage::PluginInstallation;
    let f = SshFixture::new();
    f.backend
        .database()
        .plugin_installation_upsert(&PluginInstallation {
            plugin_id: "disk-usage".into(),
            version: "1.1.0".into(),
            manifest_json: "{}".into(),
            source: "builtin".into(),
            enabled: true,
            granted_permissions_json: "[]".into(),
            settings_json: "{}".into(),
            installed_at: 1,
            updated_at: 1,
        })
        .unwrap();
    let (ws, cx) = mount(cx, f.backend.clone(), None);
    cx.update(|_, cx| {
        assert_eq!(
            crate::i18n::plugin_name(cx, "disk-usage", "fallback"),
            "Disk Usage"
        );
        cx.global_mut::<Preferences>().language = crate::i18n::Language::Zh;
        assert_eq!(
            crate::i18n::plugin_name(cx, "disk-usage", "fallback"),
            "磁盘用量"
        );
        assert_eq!(
            crate::i18n::plugin_name(cx, "fixture", "Settings"),
            "Settings"
        );
        assert_eq!(
            crate::icon::plugin("disk-usage", "plug"),
            crate::icon::plugin("fixture", "hard-drive")
        );
        assert_ne!(
            crate::icon::plugin("disk-usage", "plug"),
            crate::icon::plugin("fixture", "constructor")
        );
    });
    let sess = launch_main_review(cx, &ws, &f);
    click(cx, "trust-and-connect");
    wait_for_ssh(cx);
    open_more(cx);
    cx.read_entity(&sess, |s, _| s.disconnect_for_test());
    wait(cx, |cx| cx.debug_bounds("reconnect-session").is_some());
    assert!(cx.debug_bounds("chrome-menu").is_none());
    assert!(cx.debug_bounds("session-disconnected").is_some());
    assert!(cx.debug_bounds("session-error").is_none());
    open_more(cx);
    click(cx, "reconnect-session");
    assert_eq!(f.auth.load(SeqCst), 1);
    assert!(cx.read_entity(&sess, |s, _| s.ended));
    open_more(cx);
    click(cx, "session-plugins");
    assert!(cx.debug_bounds("dock-disconnected").is_some());
    assert!(cx.debug_bounds("dock-review").is_none());
    click(cx, "dock-close");
    open_more(cx);
    assert_eq!(
        cx.debug_bounds("chrome-menu").unwrap().size,
        size(px(240.), px(250.))
    );
    for key in [
        "toolbar-SSH Tunnels",
        "session-plugins",
        "chrome-plugin-disk-usage",
    ] {
        assert!(cx.debug_bounds(key).is_some(), "{key}");
    }
    for key in [
        "menu-reconnect",
        "alternate-login",
        "toolbar-Container terminals",
    ] {
        assert!(cx.debug_bounds(key).is_none(), "{key}");
    }
    click(cx, "chrome-plugin-disk-usage");
    assert!(cx.debug_bounds("plugin-reopen").is_some());
    assert!(cx.debug_bounds("plugin-action-0").is_none());
    open_more(cx);
    click(cx, "toolbar-SSH Tunnels");
    assert!(cx.debug_bounds("tunnels-unbound").is_some());
    assert!(cx.debug_bounds("Add tunnel").is_none());
    context(cx, "session-tab-1");
    assert_eq!(
        cx.debug_bounds("chrome-menu").unwrap().size,
        size(px(180.), px(115.))
    );
    assert!(cx.debug_bounds("menu-reconnect").is_some());
    assert!(
        cx.debug_bounds("toolbar-Open in a separate window")
            .is_some()
    );
    assert!(cx.debug_bounds("toolbar-Recordings").is_none());
    assert!(cx.debug_bounds("alternate-login").is_none());
    cx.simulate_keystrokes("escape");
    open_workspace_tools(cx);
    assert!(cx.debug_bounds("alternate-login").is_some());
    assert_eq!(f.exec_requests.load(SeqCst), 0);
    assert_eq!(f.status_reads.load(SeqCst), 0);
}

#[gpui::test]
fn right_click_ssh_requires_consent_and_stops_only_the_reviewed_session(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let (ws, cx) = mount(cx, f.backend.clone(), None);
    let first = launch_main_review(cx, &ws, &f);
    click(cx, "trust-and-connect");
    wait_for_ssh(cx);
    cx.simulate_keystrokes("ctrl-shift-o");
    click(cx, "fresh-server-0");
    let second = cx.read_entity(&ws, |s, _| s.current().unwrap().clone());
    wait(cx, |cx| {
        cx.read_entity(&second, |s, _| s.connected.is_some())
    });
    assert_ne!(first, second);
    let logs = || f.backend.database().recording_list(None).unwrap();
    context(cx, "session-tab-1");
    click(cx, "toolbar-Recordings");
    click(cx, "Cancel");
    assert!(logs().is_empty());
    assert_eq!(
        cx.read_entity(&ws, |s, _| s.current().unwrap().clone()),
        first
    );
    context(cx, "session-tab-1");
    click(cx, "toolbar-Recordings");
    click(cx, "Start recording");
    wait(cx, |cx| cx.debug_bounds("recording-indicator").is_some());
    click(cx, "Close");
    cx.simulate_input("ssh_marker");
    wait(cx, |cx| {
        cx.read_entity(&first, |s, cx| {
            s.terminal
                .read(cx)
                .visible_text_for_test()
                .contains("ssh_marker")
        })
    });
    context(cx, "session-tab-1");
    let stop = cx.debug_bounds("toolbar-Recordings").unwrap().center();
    cx.simulate_mouse_down(stop, MouseButton::Left, Default::default());
    cx.update(|w, cx| ws.update(cx, |s, cx| s.activate(2, w, cx)));
    cx.run_until_parked();
    cx.simulate_mouse_up(stop, MouseButton::Left, Default::default());
    cx.run_until_parked();
    assert!(logs()[0].ended_at.is_none());
    context(cx, "session-tab-1");
    click(cx, "toolbar-Recordings");
    wait(cx, |cx| cx.debug_bounds("recording-view-0").is_some());
    let rows = logs();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].session_id,
        cx.read_entity(&first, |s, _| s.connected.clone().unwrap())
    );
    assert!(rows[0].ended_at.is_some());
    assert!(
        fs::read_to_string(&rows[0].file_path)
            .unwrap()
            .contains("ssh_marker")
    );
    assert!(!cx.read_entity(&second, |s, cx| s.panels.read(cx).recording_pending()));
    assert_eq!(f.exec_requests.load(SeqCst), 0);
}

#[cfg(unix)]
#[gpui::test]
#[ignore = "requires an isolated HOME, shell and GPUI profile; records synthetic PTY output"]
fn local_recording_excludes_replay_and_finishes_on_pty_exit(cx: &mut TestAppContext) {
    isolated_profile();
    assert_eq!(std::env::var("SHELL").unwrap(), "/bin/sh");
    let d = tempfile::tempdir().unwrap();
    let b = Backend::open_at(d.path()).unwrap();
    let (ws, cx) = mount(cx, b.clone(), None);
    cx.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.launch("Local Shell".into(), Target::Local, w, cx)
        })
    });
    let shell = cx.read_entity(&ws, |s, _| s.current().unwrap().clone());
    wait(cx, |cx| {
        cx.read_entity(&shell, |s, _| s.connected.is_some())
    });
    let contains = |cx: &mut VisualTestContext, marker: &str| {
        cx.read_entity(&shell, |s, cx| {
            s.terminal.read(cx).visible_text_for_test().contains(marker)
        })
    };
    let logs = || b.database().recording_list(None).unwrap();
    cx.simulate_input("printf 'pre%s\\n' capture");
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| contains(cx, "precapture"));
    open_more(cx);
    click(cx, "toolbar-SSH Tunnels");
    assert!(cx.debug_bounds("tunnels-unbound").is_some());
    assert!(cx.debug_bounds("Add tunnel").is_none());
    click(cx, "Close");
    context(cx, "session-tab-1");
    click(cx, "toolbar-Recordings");
    click(cx, "Cancel");
    assert!(logs().is_empty());
    context(cx, "session-tab-1");
    click(cx, "toolbar-Recordings");
    click(cx, "Start recording");
    wait(cx, |cx| cx.debug_bounds("recording-indicator").is_some());
    click(cx, "Close");
    cx.simulate_input("printf 'local%s\\n' marker");
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| contains(cx, "localmarker"));
    context(cx, "session-tab-1");
    click(cx, "toolbar-Recordings");
    wait(cx, |cx| cx.debug_bounds("recording-view-0").is_some());
    assert!(cx.debug_bounds("recording-indicator").is_none());
    let first = logs().remove(0);
    assert!(first.ended_at.is_some());
    let text = fs::read_to_string(&first.file_path).unwrap();
    assert!(text.contains("localmarker") && !text.contains("precapture"));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        fs::metadata(&first.file_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    context(cx, "session-tab-1");
    click(cx, "toolbar-Recordings");
    click(cx, "Start recording");
    wait(cx, |cx| cx.debug_bounds("recording-indicator").is_some());
    click(cx, "Close");
    cx.simulate_input("exit");
    cx.simulate_keystrokes("enter");
    wait(cx, |cx| cx.read_entity(&shell, |s, _| s.ended));
    let rows = logs();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|r| r.ended_at.is_some() && r.session_id == first.session_id)
    );
    assert_ne!(rows[0].file_path, rows[1].file_path);
}

#[gpui::test]
fn first_sftp_read_owns_the_panel_until_it_settles(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let (ws, cx) = mount(cx, f.backend.clone(), None);
    let session = launch_main_review(cx, &ws, &f);
    click(cx, "trust-and-connect");
    wait_for_ssh(cx);
    // Both actions in one foreground turn: the real initial directory read
    // cannot deliver its completion between opening and requesting close.
    cx.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.toggle_session_tool(panels::Page::Files, w, cx);
            assert!(session.read(cx).panels.read(cx).listing_directory());
            s.toggle_session_tool(panels::Page::Files, w, cx);
        })
    });
    cx.run_until_parked();
    assert!(cx.read_entity(&session, |s, _| s.panel == Some(panels::Page::Files)));
    wait(cx, |cx| {
        cx.read_entity(&session, |s, cx| !s.panels.read(cx).is_dirty())
    });
    assert!(cx.read_entity(&session, |s, _| s.panel == Some(panels::Page::Files)));
    click(cx, "toolbar-Files");
    assert!(cx.read_entity(&session, |s, _| s.panel.is_none()));
}

#[gpui::test]
fn menu_transitions_use_visible_controls_and_cancel_stale_presses(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let (ws, cx) = mount(cx, f.backend.clone(), None);
    cx.simulate_resize(size(px(800.), px(600.)));
    let first = launch_main_review(cx, &ws, &f);
    click(cx, "trust-and-connect");
    wait_for_ssh(cx);
    cx.simulate_keystrokes("ctrl-shift-o");
    click(cx, "fresh-server-0");
    let second = cx.read_entity(&ws, |s, _| s.current().unwrap().clone());
    wait(cx, |cx| {
        cx.read_entity(&second, |s, _| s.connected.is_some())
    });

    context(cx, "session-tab-1");
    let second_tab = cx.debug_bounds("session-tab-2").unwrap();
    let outside = gpui::point(second_tab.center().x, second_tab.top() + px(8.));
    assert!(!cx.debug_bounds("chrome-menu").unwrap().contains(&outside));
    cx.simulate_mouse_down(outside, MouseButton::Right, Default::default());
    cx.simulate_mouse_up(outside, MouseButton::Right, Default::default());
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("chrome-menu").unwrap().origin, outside);
    cx.read_entity(&ws, |s, _| {
        assert!(s.chrome_menu.as_ref().unwrap().for_tab(2))
    });
    click(cx, "toolbar-Command history");
    assert!(cx.debug_bounds("history-sidebar").is_some());
    open_more(cx);
    click(cx, "toolbar-Command history");
    assert!(cx.debug_bounds("history-sidebar").is_none());
    open_more(cx);
    click(cx, "toolbar-Files");
    assert!(cx.read_entity(&second, |s, _| s.panel == Some(panels::Page::Files)));
    wait(cx, |cx| {
        cx.read_entity(&second, |s, cx| !s.panels.read(cx).is_dirty())
    });
    click(cx, "toolbar-Files");
    assert!(cx.read_entity(&second, |s, _| s.panel.is_none()));
    open_more(cx);
    let tool = cx
        .debug_bounds("toolbar-Performance monitor")
        .unwrap()
        .center();
    cx.simulate_mouse_down(tool, MouseButton::Left, Default::default());
    cx.update(|w, cx| ws.update(cx, |s, cx| s.activate(1, w, cx)));
    cx.run_until_parked();
    cx.simulate_mouse_up(tool, MouseButton::Left, Default::default());
    cx.run_until_parked();
    for tab in [&first, &second] {
        assert!(cx.read_entity(tab, |s, _| s.panel.is_none()));
    }
    open_more(cx);
    click(cx, "toolbar-Performance monitor");
    assert!(cx.read_entity(&first, |s, _| s.panel == Some(panels::Page::Plugins)));
    click(cx, "Close");
    open_more(cx);
    click(cx, "session-plugins");
    assert!(cx.debug_bounds("dock-empty").is_some());
    click(cx, "dock-marketplace");
    assert!(cx.debug_bounds("session-plugin-dock").is_none());
    assert!(cx.debug_bounds("plugin-search").is_some());
    open_more(cx);
    assert!(cx.debug_bounds("session-plugins-check").is_none());
    assert_eq!(f.exec_requests.load(SeqCst), 0);
    assert_eq!(f.status_reads.load(SeqCst), 0);
}

#[gpui::test]
fn session_dock_switches_transport_without_inheriting_review(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    seed_plugin(&f, "disk-usage", "1.1.0", true);
    let (ws, cx) = mount(cx, f.backend.clone(), None);
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.simulate_accessibility_activation();
    cx.update(|_, cx| cx.global_mut::<Preferences>().language = crate::i18n::Language::Zh);
    let first = launch_main_review(cx, &ws, &f);
    click(cx, "trust-and-connect");
    wait_for_ssh(cx);
    cx.simulate_keystrokes("ctrl-shift-o");
    click(cx, "fresh-server-0");
    let second = cx.read_entity(&ws, |s, _| s.current().unwrap().clone());
    wait(cx, |cx| {
        cx.read_entity(&second, |s, _| s.connected.is_some())
    });
    open_more(cx);
    click(cx, "session-plugins");
    let dock = cx.debug_bounds("session-plugin-dock").unwrap();
    assert_eq!(dock.size, size(px(800.), px(139.)));
    assert_eq!(dock.bottom(), px(600.));
    assert!(cx.debug_bounds("plugin-search").is_none());
    cx.update(|w, _| {
        let tree = w.debug_a11y_tree_json().unwrap();
        assert!(
            tree.contains("磁盘用量") && tree.contains("文件系统") && tree.contains("目录用量")
        );
    });
    open_more(cx);
    assert!(cx.debug_bounds("session-plugins-check").is_some());
    click(cx, "session-plugins");
    assert!(cx.debug_bounds("session-plugin-dock").is_none());
    open_more(cx);
    assert!(cx.debug_bounds("session-plugins-check").is_none());
    click(cx, "session-plugins");
    click(cx, "dock-dashboard-1");
    click(cx, "dock-review");
    assert!(cx.debug_bounds("Run once").is_some());
    click(cx, "session-tab-1");
    assert!(cx.debug_bounds("Run once").is_none());
    assert!(cx.debug_bounds("dock-plugin-disk-usage").is_some());
    click(cx, "dock-review");
    assert!(cx.debug_bounds("Run once").is_some());
    cx.deactivate_window();
    cx.run_until_parked();
    assert!(cx.debug_bounds("Run once").is_none());
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    click(cx, "dock-mode");
    assert!(cx.debug_bounds("plugin-action-0").is_some());
    click(cx, "plugin-action-0");
    click(cx, "‹ Actions");
    click(cx, "plugin-action-0");
    click(cx, "Review action");
    assert!(cx.debug_bounds("Run once").is_some());
    click(cx, "Cancel");
    click(cx, "dock-pin-0");
    cx.read_entity(&ws, |s, _| {
        let page = &s.plugin_pages[&s.active.unwrap()];
        assert_eq!(page.origin(), Some(first.entity_id()));
        assert_ne!(page.origin(), Some(second.entity_id()));
    });
    assert!(cx.debug_bounds("session-plugin-dock").is_none());
    click(cx, "session-tab-2");
    assert!(cx.debug_bounds("dock-review").is_some());
    click(cx, "dock-close");
    assert!(cx.debug_bounds("session-plugin-dock").is_none());
    assert_eq!(f.exec_requests.load(SeqCst), 0);
    assert_eq!(f.status_reads.load(SeqCst), 0);
}

#[gpui::test]
fn declined_ssh_connection_has_error_indicator(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let (ws, cx) = mount(cx, f.backend.clone(), None);
    launch_main_review(cx, &ws, &f);
    click(cx, "cancel-host-review");
    wait(cx, |cx| cx.debug_bounds("session-error").is_some());
    assert!(cx.debug_bounds("session-disconnected").is_none());
    assert_eq!(f.auth.load(SeqCst), 0);
}

fn seed_plugin(f: &SshFixture, id: &str, version: &str, enabled: bool) {
    f.backend
        .database()
        .plugin_installation_upsert(&vibeshell_native_core::storage::PluginInstallation {
            plugin_id: id.into(),
            version: version.into(),
            manifest_json: "{}".into(),
            source: "builtin".into(),
            enabled,
            granted_permissions_json: r#"["remote_exec","local_exec"]"#.into(),
            settings_json: "{}".into(),
            installed_at: 1,
            updated_at: 1,
        })
        .unwrap();
}

#[gpui::test]
fn first_pin_returns_to_the_selected_dashboard_without_a_review(cx: &mut TestAppContext) {
    check_first_pin_return(cx, true);
}

#[gpui::test]
fn first_pin_return_skips_a_plugin_disabled_while_away(cx: &mut TestAppContext) {
    check_first_pin_return(cx, false);
}

fn check_first_pin_return(cx: &mut TestAppContext, still_enabled: bool) {
    let f = SshFixture::new();
    seed_plugin(&f, "process-explorer", "1.2.0", true);
    seed_plugin(&f, "disk-usage", "1.1.0", true);
    let (ws, cx) = mount(cx, f.backend.clone(), None);
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.simulate_accessibility_activation();
    let origin = launch_main_review(cx, &ws, &f);
    click(cx, "trust-and-connect");
    wait_for_ssh(cx);
    open_more(cx);
    click(cx, "session-plugins");
    cx.update(|w, _| assert!(w.debug_a11y_tree_json().unwrap().contains("By CPU")));
    click(cx, "dock-plugin-disk-usage");
    click(cx, "dock-review");
    assert!(cx.debug_bounds("Run once").is_some());
    click(cx, "Cancel");
    click(cx, "dock-pin-1");
    cx.read_entity(&ws, |s, _| {
        let page = &s.plugin_pages[&s.active.unwrap()];
        assert_eq!(page.origin(), Some(origin.entity_id()));
    });
    if !still_enabled {
        seed_plugin(&f, "disk-usage", "1.1.0", false);
    }
    click(cx, "session-tab-1");
    cx.update(|w, _| {
        let tree = w.debug_a11y_tree_json().unwrap();
        assert_eq!(tree.contains("Filesystems"), still_enabled);
        assert_eq!(tree.contains("By CPU"), !still_enabled);
    });
    assert_eq!(
        cx.debug_bounds("dock-plugin-disk-usage").is_some(),
        still_enabled
    );
    assert!(cx.debug_bounds("Run once").is_none());
    click(cx, "dock-review");
    assert!(cx.debug_bounds("Run once").is_some());
    click(cx, "Cancel");
    assert_eq!(f.exec_requests.load(SeqCst), 0);
    assert_eq!(f.status_reads.load(SeqCst), 0);
}
