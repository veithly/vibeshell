//! Recovery must restore the split, never the previous runner.
use super::*;
use crate::snapshot::SavedPlugin;
use std::sync::atomic::Ordering::SeqCst;
use vibeshell_native_core::{PluginChange, plugins::PluginRecord};

const STATUS: &str = "server-performance";
const ECHO: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../docs/gpui-qa/qa-echo.plugin.json"
));

fn record(b: &Backend, id: &str) -> PluginRecord {
    b.plugins()
        .unwrap()
        .into_iter()
        .find(|r| r.manifest.id == id)
        .unwrap()
}

fn install(b: &Backend) {
    b.change_plugin(&record(b, STATUS), PluginChange::Install)
        .unwrap();
    let echo = b.import_plugin(ECHO).unwrap();
    b.change_plugin(&echo, PluginChange::Enable(true)).unwrap();
}

fn plugin(b: &Backend, id: u64, manifest: &str, origin: Option<u64>) -> SavedTab {
    SavedTab {
        plugin: Some(SavedPlugin {
            id: manifest.into(),
            revision: Backend::plugin_revision(&record(b, manifest)),
            origin,
        }),
        ..local(id)
    }
}

fn split_layout(b: &Backend) -> Snapshot {
    Snapshot {
        theme: "paper-white".into(),
        tabs: vec![plugin(b, 2, STATUS, Some(1)), local(1)],
        active: Some(2),
        groups: vec![Node::Split {
            axis: Axis::Horizontal,
            first_share: 5900,
            first: Box::new(Node::Pane(1)),
            second: Box::new(Node::Pane(2)),
        }],
        detached: vec![],
    }
}

fn ssh_split(f: &SshFixture) -> Snapshot {
    install(&f.backend);
    let mut saved = split_layout(&f.backend);
    saved.tabs[1].profile_id = Some(f.profile.id.clone());
    saved.tabs[1].route_revision = Some(f.profile.revision);
    saved
}

fn reopen<'a>(
    cx: &'a mut TestAppContext,
    b: &Backend,
    saved: &Snapshot,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    snapshot::save(&Ok(b.clone()), saved).unwrap();
    let loaded = snapshot::load_from(b.profile_path(), Some(b)).unwrap();
    assert_eq!(loaded.as_ref(), Some(saved));
    mount(cx, b.clone(), loaded)
}

fn quiet(f: &SshFixture, auth: usize) {
    assert_eq!(f.auth.load(SeqCst), auth);
    assert_eq!(f.status_reads.load(SeqCst), 0);
    assert_eq!(f.exec_requests.load(SeqCst), 0);
}

fn restored_child_plugin<'a>(
    app: &'a mut TestAppContext,
    f: &SshFixture,
    id: &str,
) -> (
    Entity<Workspace>,
    &'a mut VisualTestContext,
    VisualTestContext,
) {
    let mut saved = ssh_split(f);
    let mut detached = child(2);
    detached.tabs[0] = plugin(&f.backend, 2, id, Some(1));
    saved.tabs.remove(0);
    saved.groups = vec![Node::Pane(1)];
    saved.active = Some(1);
    saved.detached.push(detached);
    let (ws, main) = reopen(app, &f.backend, &saved);
    click(main, "dialog-confirm-Restore");
    let (_, mut child) = acknowledge(main);
    main.simulate_resize(size(px(1200.), px(1000.)));
    child.simulate_resize(size(px(1200.), px(1000.)));
    click(main, "trust-and-connect");
    wait(&mut child, |cx| {
        cx.debug_bounds("plugin-choose-2").is_some()
    });
    click(&mut child, "plugin-choose-2");
    click(&mut child, "plugin-action-0");
    quiet(f, 1);
    (ws, main, child)
}

#[gpui::test]
fn main_window_revocation_stops_child_monitor_before_next_tick(app: &mut TestAppContext) {
    let f = SshFixture::new();
    let (_ws, main, mut child) = restored_child_plugin(app, &f, STATUS);
    click(&mut child, "Review action");
    click(&mut child, "Start monitoring");
    wait(&mut child, |cx| {
        cx.debug_bounds("performance-network-Total").is_some()
    });
    assert_eq!(f.status_reads.load(SeqCst), 1);
    crate::ui_tests::open_more(main);
    click(main, "plugin-toolbar");
    click(main, "plugin-card-server-performance");
    click(main, "Disable");
    child.run_until_parked();
    assert!(child.debug_bounds("Stop monitoring").is_none());
    assert!(record(&f.backend, STATUS).granted_permissions.is_empty());
    click(main, "Enable");
    click(main, "Grant and enable");
    child.executor().advance_clock(Duration::from_secs(65));
    child.run_until_parked();
    assert_eq!(f.exec_requests.load(SeqCst), 1);
    assert_eq!(f.status_reads.load(SeqCst), 1);
    // The same installation can be explicitly reviewed again.
    click(&mut child, "Review action");
    click(&mut child, "Run once");
    wait(&mut child, |cx| {
        cx.debug_bounds("performance-network-Total").is_some()
    });
    assert_eq!(f.status_reads.load(SeqCst), 2);
    assert_eq!(f.auth.load(SeqCst), 1);
}

#[gpui::test]
fn identical_import_revokes_other_window_review_and_bookmark(app: &mut TestAppContext) {
    let f = SshFixture::new();
    let (ws, main, mut child) = restored_child_plugin(app, &f, "qa.echo");
    let saved = main.read_entity(&ws, |w, cx| w.snapshot(cx));
    click(&mut child, "plugin-input-0");
    child.simulate_input("A B's 茶");
    click(&mut child, "plugin-input-1");
    child.simulate_input("007");
    click(&mut child, "plugin-option-69");
    click(&mut child, "plugin-option-103");
    click(&mut child, "Review action");
    assert!(child.debug_bounds("Run once").is_some());
    let path = f.backend.profile_path().join("qa.json");
    fs::write(&path, ECHO).unwrap();
    crate::ui_tests::open_more(main);
    click(main, "plugin-toolbar");
    click(main, "Import JSON");
    main.simulate_path_prompt_response(|_| Some(vec![path]));
    main.run_until_parked();
    click(main, "Replace disabled");
    child.run_until_parked();
    assert!(record(&f.backend, "qa.echo").granted_permissions.is_empty());
    assert!(child.debug_bounds("Run once").is_none());
    click(main, "Enable");
    click(main, "Grant and enable");
    click(&mut child, "Review action");
    assert!(child.debug_bounds("Run once").is_none());
    assert!(child.debug_bounds("plugin-notice").is_some());
    let now = main.read_entity(&ws, |w, cx| w.snapshot(cx));
    assert_eq!(now, saved);
    quiet(&f, 1);
}

#[gpui::test]
fn reinstall_with_identical_timestamps_does_not_rebind_saved_page(app: &mut TestAppContext) {
    let f = SshFixture::new();
    let b = &f.backend;
    let mut saved = ssh_split(&f);
    saved.tabs[0] = plugin(b, 2, "qa.echo", Some(1));
    snapshot::save(&Ok(b.clone()), &saved).unwrap();
    let previous = record(b, "qa.echo");
    let row = b
        .database()
        .plugin_installation_get("qa.echo")
        .unwrap()
        .unwrap();
    b.change_plugin(&previous, PluginChange::Uninstall).unwrap();
    // Restore the exact row to avoid relying on wall clock timing.
    b.database().plugin_installation_upsert(&row).unwrap();
    let next = Backend::open_at(b.profile_path()).unwrap();
    let new_record = record(&next, "qa.echo");
    assert_eq!(new_record.installed_at, previous.installed_at);
    assert!(new_record.enabled);
    let loaded = snapshot::load_from(next.profile_path(), Some(&next)).unwrap();
    let (_ws, cx) = mount(app, next, loaded);
    click(cx, "dialog-confirm-Restore");
    click(cx, "trust-and-connect");
    click(cx, "plugin-tab-2");
    wait(cx, |cx| cx.debug_bounds("plugin-dismiss-2").is_some());
    assert!(cx.debug_bounds("plugin-choose-2").is_none());
    click(cx, "plugin-dismiss-2");
    wait(cx, |_| f.auth.load(SeqCst) == 1);
    quiet(&f, 1);
}

#[gpui::test]
fn split_plugin_and_child_file_round_trip_without_inputs_or_execution(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let mut saved = ssh_split(&f);
    let path = f.backend.profile_path().join("fixture.txt");
    fs::write(&path, "Local fixture").unwrap();
    let mut child = multi().detached.pop().unwrap();
    child.tabs[0].local_file = Some(path);
    child.tabs[1] = plugin(&f.backend, 7, "qa.echo", Some(1));
    saved.detached.push(child);
    let (ws, cx) = reopen(cx, &f.backend, &saved);
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    cx.update(|w, _| {
        let tree = w.debug_a11y_tree_json().unwrap();
        for field in [
            "Local shells: 0",
            "Saved SSH sessions: 1",
            "Plugin tabs: 2",
            "Separate windows: 1",
            "Local files: 1",
        ] {
            assert!(tree.contains(field), "{field}");
        }
    });
    quiet(&f, 0);
    click(cx, "dialog-confirm-Restore");
    wait(cx, |cx| cx.windows().len() == 2);
    let (target, mut other) = acknowledge(cx);
    other.simulate_resize(size(px(1100.), px(1000.)));
    other.run_until_parked();
    wait(cx, |cx| cx.debug_bounds("trust-and-connect").is_some());
    quiet(&f, 0);
    click(&mut other, "plugin-terminal-7");
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| assert_eq!(s.active, Some(1)));
    click(cx, "trust-and-connect");
    click(cx, "plugin-tab-2");
    wait(cx, |cx| cx.debug_bounds("plugin-choose-2").is_some());
    wait(&mut other, |cx| {
        cx.debug_bounds("plugin-choose-7").is_some()
    });
    other.read_entity(&target, |s, _| {
        assert_eq!(s.page_order, [5, 7]);
        assert_eq!(s.active, Some(7));
        assert!(s.tabs.is_empty() && s.plugin_pages[&7].panel().is_none());
    });
    let before = cx.read_entity(&ws, |s, cx| s.snapshot(cx));
    saved.detached[0].geometry = before.detached[0].geometry.clone();
    assert_eq!(before, saved);
    cx.executor().advance_clock(Duration::from_secs(65));
    cx.run_until_parked();
    assert!(cx.debug_bounds("Review action").is_none());
    quiet(&f, 1);
    click(&mut other, "plugin-choose-7");
    click(&mut other, "plugin-action-0");
    click(&mut other, "plugin-input-0");
    other.simulate_input("not-persisted-123");
    click(&mut other, "plugin-input-1");
    other.simulate_input("42");
    click(&mut other, "plugin-option-69");
    click(&mut other, "plugin-option-103");
    click(&mut other, "Review action");
    assert!(other.debug_bounds("Run once").is_some());
    let during_review = cx.read_entity(&ws, |s, cx| s.snapshot(cx));
    assert_eq!(during_review, before);
    let plain = serde_json::to_string(&during_review).unwrap();
    for forbidden in [
        "not-persisted",
        "printf",
        "remote_exec",
        "refreshInterval",
        "confirmed",
        "session_id",
        "command",
        "output",
        "inputs",
    ] {
        assert!(!plain.contains(forbidden));
    }
    assert!(other.simulate_close());
    cx.run_until_parked();
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.page_order, [2, 1, 5, 7]);
        assert_eq!(s.active, Some(7));
        assert_eq!(s.snapshot(cx).groups[1], saved.detached[0].groups[0]);
        assert!(s.detached.is_empty());
    });
    assert!(cx.debug_bounds("Run once").is_none());
    // Four tabs plus the toolbar can scroll the first tab out of view.
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| assert_eq!(s.active, Some(2)));
    click(cx, "plugin-choose-2");
    assert!(cx.debug_bounds("Review action").is_none());
    click(cx, "plugin-action-0");
    click(cx, "Review action");
    quiet(&f, 1);
    click(cx, "Run once");
    wait(cx, |cx| cx.debug_bounds("Copy output").is_some());
    assert_eq!(f.status_reads.load(SeqCst), 1);
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(
            s.snapshot(cx).tabs,
            during_review.all_tabs().cloned().collect::<Vec<_>>()
        )
    });
}

#[gpui::test]
fn detached_plugin_does_not_inherit_same_page_reconnect_and_can_close_alone(
    cx: &mut TestAppContext,
) {
    let f = SshFixture::new();
    let mut saved = ssh_split(&f);
    let mut child = child(2);
    child.tabs[0] = saved.tabs.remove(0);
    saved.active = Some(1);
    saved.groups = vec![Node::Pane(1)];
    saved.detached.push(child);
    let (ws, cx) = reopen(cx, &f.backend, &saved);
    click(cx, "dialog-confirm-Restore");
    let (target, mut other) = acknowledge(cx);
    click(cx, "trust-and-connect");
    wait(&mut other, |cx| {
        cx.debug_bounds("plugin-choose-2").is_some()
    });
    let original = cx.read_entity(&ws, |s, _| s.current().unwrap().clone());
    cx.read_entity(&original, |s, _| s.disconnect_for_test());
    wait(cx, |cx| cx.read_entity(&original, |s, _| s.ended));
    cx.update(|w, cx| ws.update(cx, |s, cx| s.reconnect(1, w, cx)));
    wait(cx, |cx| {
        cx.read_entity(&ws, |s, cx| {
            let next = s.current().unwrap();
            *next != original && next.read(cx).connected.is_some()
        })
    });
    other.run_until_parked();
    assert!(other.debug_bounds("plugin-choose-2").is_none());
    other.read_entity(&target, |s, _| {
        assert!(s.plugin_pages[&2].panel().is_none())
    });
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(
            s.snapshot(cx).detached[0].tabs[0]
                .plugin
                .as_ref()
                .unwrap()
                .origin,
            None
        )
    });
    click(&mut other, "plugin-dismiss-2");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    cx.read_entity(&ws, |s, cx| {
        assert!(s.detached.is_empty() && s.detached_windows.is_empty());
        assert_eq!(s.page_order, [1]);
        assert!(s.current().unwrap().read(cx).connected.is_some());
    });
    quiet(&f, 2);
}

#[gpui::test]
fn closing_a_plugin_in_a_split_child_keeps_its_original_ssh_for_the_main_window(
    cx: &mut TestAppContext,
) {
    let f = SshFixture::new();
    let mut saved = ssh_split(&f);
    let mut child = multi().detached.pop().unwrap();
    let mut ssh = saved.tabs.pop().unwrap();
    ssh.id = 5;
    saved.tabs[0].plugin.as_mut().unwrap().origin = Some(5);
    saved.groups = vec![Node::Pane(2)];
    child.tabs = vec![ssh, plugin(&f.backend, 7, "qa.echo", Some(5))];
    saved.detached.push(child);
    let (ws, cx) = reopen(cx, &f.backend, &saved);
    click(cx, "dialog-confirm-Restore");
    let (target, mut other) = acknowledge(cx);
    click(cx, "plugin-terminal-2");
    other.run_until_parked();
    other.read_entity(&target, |s, _| assert_eq!(s.active, Some(5)));
    click(&mut other, "trust-and-connect");
    wait(cx, |cx| cx.debug_bounds("plugin-choose-2").is_some());
    click(&mut other, "plugin-tab-7");
    other.simulate_keystrokes("ctrl-w");
    other.run_until_parked();
    let session = other.read_entity(&target, |s, _| {
        assert_eq!(s.page_order, [5]);
        s.current().unwrap().clone()
    });
    cx.read_entity(&ws, |s, cx| {
        assert_eq!(s.detached.len(), 1);
        let now = s.snapshot(cx);
        assert_eq!(now.tabs, saved.tabs);
        assert_eq!(now.detached[0].groups, [Node::Pane(5)]);
        assert_eq!(now.detached[0].active, Some(5));
        snapshot::save(&s.backend, &now).unwrap();
    });
    click(cx, "plugin-choose-2");
    click(cx, "plugin-action-0");
    click(cx, "Review action");
    assert!(other.simulate_close());
    cx.run_until_parked();
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.page_order, [2, 5]);
        assert_eq!(s.current(), Some(&session));
    });
    click(cx, "plugin-tab-2");
    assert!(cx.debug_bounds("Run once").is_none());
    quiet(&f, 1);
}

#[gpui::test]
fn stale_route_preserves_a_closable_orphan_not_a_local_terminal(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let mut saved = ssh_split(&f);
    saved.tabs[1].route_revision = Some([0; 32]);
    let (ws, cx) = reopen(cx, &f.backend, &saved);
    click(cx, "dialog-confirm-Restore");
    cx.read_entity(&ws, |s, cx| {
        assert!(s.tabs.is_empty());
        assert_eq!(s.page_order, [2]);
        assert_eq!(s.active, Some(2));
        let now = s.snapshot(cx);
        assert_eq!(now.groups, [Node::Pane(2)]);
        assert_eq!(now.tabs[0].plugin.as_ref().unwrap().origin, None);
    });
    quiet(&f, 0);
    // Reuse both the profile and the old numeric page ID.
    cx.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.profiles = vec![f.profile.clone()];
            s.launch(
                f.profile.name.clone(),
                Target::Saved(f.profile.id.clone()),
                w,
                cx,
            );
        })
    });
    click(cx, "trust-and-connect");
    wait(cx, |cx| {
        cx.read_entity(&ws, |s, cx| {
            s.current().unwrap().read(cx).connected.is_some()
        })
    });
    click(cx, "plugin-tab-2");
    assert!(cx.debug_bounds("plugin-choose-2").is_none());
    click(cx, "plugin-dismiss-2");
    cx.read_entity(&ws, |s, _| assert_eq!(s.page_order, [1]));
    quiet(&f, 1);
}

#[gpui::test]
fn revoked_or_replaced_plugin_never_opens_the_new_manifest(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let mut saved = ssh_split(&f);
    let b = &f.backend;
    saved.tabs.push(plugin(b, 3, "qa.echo", Some(1)));
    saved.groups.push(Node::Pane(3));
    saved.tabs.push(plugin(b, 4, "qa.echo", None));
    saved.tabs[3].plugin.as_mut().unwrap().id = "missing.plugin".into();
    saved.tabs[3].plugin.as_mut().unwrap().origin = Some(1);
    saved.groups.push(Node::Pane(4));
    b.change_plugin(&record(b, STATUS), PluginChange::Enable(false))
        .unwrap();
    let (ws, cx) = reopen(cx, b, &saved);
    click(cx, "dialog-confirm-Restore");
    click(cx, "trust-and-connect");
    click(cx, "plugin-tab-2");
    assert!(cx.debug_bounds("plugin-choose-2").is_none());
    click(cx, "plugin-dismiss-2");
    click(cx, "plugin-tab-4");
    click(cx, "plugin-dismiss-4");
    click(cx, "plugin-tab-3");
    wait(cx, |cx| cx.debug_bounds("plugin-choose-3").is_some());
    let replacement = b.import_plugin(&ECHO.replace("printf", "echo")).unwrap();
    b.change_plugin(&replacement, PluginChange::Enable(true))
        .unwrap();
    click(cx, "plugin-choose-3");
    assert!(cx.debug_bounds("plugin-dismiss-3").is_some());
    assert!(cx.debug_bounds("plugin-action-0").is_none());
    cx.read_entity(&ws, |s, _| assert!(s.plugin_pages[&3].panel().is_none()));
    quiet(&f, 1);
}

#[gpui::test]
fn editing_route_invalidates_review_on_restored_plugin(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let saved = ssh_split(&f);
    let (_ws, cx) = reopen(cx, &f.backend, &saved);
    for name in [
        "dialog-confirm-Restore",
        "trust-and-connect",
        "plugin-tab-2",
        "plugin-choose-2",
        "plugin-action-0",
        "Review action",
    ] {
        click(cx, name);
    }
    let b = &f.backend;
    b.update_profile(
        b.edit_profile(&f.profile.id).unwrap(),
        vibeshell_native_core::AddServerSpec {
            name: f.profile.name.clone(),
            host: f.profile.host.clone(),
            port: f.profile.port,
            username: "changed-route".into(),
            auth_type: "password".into(),
            credential: Some("replacement-fixture".into()),
            ..Default::default()
        },
    )
    .unwrap();
    click(cx, "Run once");
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    assert!(cx.debug_bounds("plugin-notice").is_some());
    assert!(cx.debug_bounds("Run once").is_none());
    quiet(&f, 1);
}

#[gpui::test]
fn cancelled_child_restores_plugin_group_and_failed_save_is_cancellable(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let b = &f.backend;
    install(b);
    let mut saved = multi();
    saved.tabs.clear();
    saved.groups.clear();
    saved.active = None;
    saved.detached[0].tabs = vec![plugin(b, 5, STATUS, None), plugin(b, 7, "qa.echo", None)];
    fs::create_dir(b.profile_path().join("gpui-workspace-v1.json")).unwrap();
    let (ws, cx) = mount(cx, b.clone(), Some(saved.clone()));
    click(cx, "dialog-confirm-Restore");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    acknowledge(cx);
    cx.read_entity(&ws, |s, cx| {
        assert!(s.opening_windows.is_empty() && s.detached.is_empty());
        assert_eq!(s.page_order, [5, 7]);
        assert_eq!(s.active, Some(7));
        assert_eq!(s.snapshot(cx).groups, saved.detached[0].groups);
    });
    assert!(!cx.simulate_close());
    cx.read_entity(&ws, |s, _| assert_eq!(s.dialog, Some(Dialog::SaveFailed)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    click(cx, "plugin-dismiss-7");
    cx.read_entity(&ws, |s, _| assert_eq!(s.page_order, [5]));
    quiet(&f, 0);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "isolated local PTY and offscreen Metal or Vulkan renderer"]
fn capture_local_plugin_restore() {
    use crate::{
        i18n::Language,
        visual_tests::{capture, context},
    };
    isolated_profile();
    let out = std::path::PathBuf::from(std::env::var_os("VS_PLUGIN_FRAMES").unwrap());
    assert!(out.is_absolute() && out.is_dir());
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(dir.path()).unwrap();
    install(&backend);
    for (name, theme, language, w, h) in [
        ("en", "paper-white", Language::En, 1200, 800),
        ("zh", "ink-black", Language::Zh, 800, 600),
    ] {
        let mut saved = split_layout(&backend);
        saved.theme = theme.into();
        saved.tabs.push(plugin(&backend, 3, "qa.echo", None));
        saved.groups.push(Node::Pane(3));
        let mut cx = context();
        cx.update(|cx| {
            cx.set_global(Theme(theme.into()));
            cx.set_global(Preferences {
                language,
                theme: Some(theme.into()),
                follow_system: false,
                glass_enabled: false,
                ..Default::default()
            });
        });
        let view = cx
            .open_window(size(px(w as f32), px(h as f32)), |window, cx| {
                cx.new(|cx| Workspace::new(Ok(backend.clone()), None, Ok(Some(saved)), window, cx))
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        capture(
            &mut cx,
            view.into(),
            &out,
            &format!("{name}-prompt"),
            (w, h),
        );
        view.update(&mut cx, |s, w, cx| s.restore_tabs(w, cx).unwrap())
            .unwrap();
        let start = Instant::now();
        while !view
            .read_with(&cx, |s, cx| s.tabs[0].session.read(cx).connected.is_some())
            .unwrap()
        {
            assert!(start.elapsed() < Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
        view.read_with(&cx, |s, cx| {
            assert_eq!(s.tabs.len(), 1);
            assert_eq!(s.active, Some(2));
            assert!(s.plugin_pages[&2].panel().is_none());
            assert_eq!(
                s.snapshot(cx).tabs[0].plugin.as_ref().unwrap().origin,
                Some(1)
            );
        })
        .unwrap();
        capture(
            &mut cx,
            view.into(),
            &out,
            &format!("{name}-paused"),
            (w, h),
        );
        view.update(&mut cx, |s, w, cx| s.activate(3, w, cx))
            .unwrap();
        capture(
            &mut cx,
            view.into(),
            &out,
            &format!("{name}-unavailable"),
            (w, h),
        );
    }
}
