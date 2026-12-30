use super::*;
use crate::{Theme, Workspace, i18n::Language, panels, terminal::Preferences};
use gpui::{
    InputEvent as _, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext,
    px, size,
};
use std::{fs, path::Path, time::Duration};
use vibeshell_native_core::{
    BackendEvent, SshFixture, Target, WebDavFixture,
    mcp::server::{AgentActivityEvent, AgentActivityStatus},
    storage::{CommandSnippet, PluginInstallation, Recording, SyncStatus},
};

fn mount<'a>(
    cx: &'a mut TestAppContext,
    backend: &Backend,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences {
            language: Language::En,
            ..Default::default()
        });
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(Ok(backend.clone()), None, Ok(None), window, cx)
    });
    cx.simulate_resize(size(px(1080.), px(980.)));
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    (workspace, cx)
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    backend: &Backend,
) -> (Entity<Panels>, &'a mut VisualTestContext) {
    let (workspace, cx) = mount(cx, backend);
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click(cx, "Cloud sync");
    (cx.read_entity(&workspace, |w, _| w.panels.clone()), cx)
}

use crate::panels::settings::click_setting as click;

// Unlike simulate_click, do not run the async dispatcher between input events.
// This lets us deliver navigation between real backend I/O and its continuation.
fn dispatch_click(cx: &mut VisualTestContext, label: &'static str) {
    let position = cx.debug_bounds(label).unwrap().center();
    cx.update(|w, cx| {
        w.dispatch_event(
            MouseDownEvent {
                position,
                button: MouseButton::Left,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        w.dispatch_event(
            MouseUpEvent {
                position,
                button: MouseButton::Left,
                modifiers: Default::default(),
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
    });
}

fn set(
    panel: &Entity<Panels>,
    cx: &mut VisualTestContext,
    input: fn(&Form) -> &Entity<InputState>,
    value: &str,
) {
    cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            let field = input(p.settings.cloud.form.as_ref().unwrap());
            field.update(cx, |f, cx| f.set_value(value.to_owned(), window, cx));
            cx.notify();
        })
    });
    cx.run_until_parked();
}

fn tree(cx: &mut VisualTestContext) -> String {
    cx.update(|w, _| w.debug_a11y_tree_json().unwrap())
}

fn group(backend: &Backend, name: &str) {
    backend
        .database()
        .save_group_reviewed(None, name, None, "")
        .unwrap();
}

fn import(cx: &mut VisualTestContext, path: &Path) {
    click(cx, "Import workspace file");
    cx.simulate_path_prompt_response(|_| Some(vec![path.to_path_buf()]));
    cx.run_until_parked();
}

fn export(cx: &mut VisualTestContext, path: &Path) {
    click(cx, "Export workspace file");
    cx.simulate_new_path_selection(|_| Some(path.to_path_buf()));
    cx.run_until_parked();
}

#[gpui::test]
fn abandoned_pickers_and_queued_workers_have_no_file_authority(cx: &mut TestAppContext) {
    let d = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(&d.path().join("target")).unwrap();
    let source = Backend::open_at(&d.path().join("source")).unwrap();
    group(&source, "remote");
    let input = d.path().join("source.json");
    source.cloud_sync_export_file(&input).unwrap();
    let output = d.path().join("abandoned.json");
    let (panel, cx) = open(cx, &backend);

    click(cx, "Export workspace file");
    click(cx, "Terminal");
    cx.simulate_new_path_selection(|_| Some(output.clone()));
    cx.run_until_parked();
    assert!(!output.exists());
    click(cx, "Cloud sync");
    assert!(cx.read_entity(&panel, |p, _| p.settings.cloud.busy.is_none()));

    click(cx, "Import workspace file");
    cx.simulate_keystrokes("escape");
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click(cx, "Cloud sync");
    click(cx, "Export workspace file");
    cx.simulate_path_prompt_response(|_| Some(vec![input.clone()]));
    cx.run_until_parked();
    assert!(backend.database().group_list().unwrap().is_empty());
    assert!(cx.read_entity(&panel, |p, _| p.settings.cloud.busy.is_some()));

    click(cx, "Close");
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click(cx, "Cloud sync");
    click(cx, "Import workspace file");
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    assert!(cx.read_entity(&panel, |p, _| p.settings.cloud.busy.is_some()));
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    assert!(cx.read_entity(&panel, |p, _| p.settings.cloud.busy.is_none()));

    // Even after the choice has been accepted, leaving before the queued
    // worker starts must revoke it, without touching the destination.
    click(cx, "Export workspace file");
    cx.simulate_new_path_selection(|_| Some(output.clone()));
    while cx.read_entity(&panel, |p, _| {
        p.settings.cloud.busy.as_ref().unwrap().operation == Operation::Pick
    }) {
        assert!(cx.dispatcher.tick(false));
    }
    dispatch_click(cx, "settings-done");
    cx.run_until_parked();
    assert!(!output.exists());
    click(cx, "Cloud sync");
    import(cx, &input);
    assert_eq!(backend.database().group_list().unwrap().len(), 1);
}

#[gpui::test]
fn failed_workspace_save_replaces_settings_and_revokes_the_picker(cx: &mut TestAppContext) {
    let d = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(d.path()).unwrap();
    let doc = d.path().join("opened.txt");
    let output = d.path().join("late.json");
    fs::write(&doc, "unchanged").unwrap();
    fs::create_dir(d.path().join("gpui-workspace-v1.json")).unwrap();
    let (workspace, cx) = mount(cx, &backend);
    cx.update(|w, cx| {
        workspace.update(cx, |s, cx| {
            s.queue_documents(d.path(), [doc.into_os_string()], w, cx)
        })
    });
    cx.run_until_parked();
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click(cx, "Cloud sync");
    click(cx, "Export workspace file");
    assert!(!cx.simulate_close());
    cx.read_entity(&workspace, |s, _| {
        assert_eq!(s.dialog, Some(crate::Dialog::SaveFailed))
    });
    cx.simulate_new_path_selection(|_| Some(output.clone()));
    cx.run_until_parked();
    assert!(
        !output.exists(),
        "a hidden settings picker wrote after SaveFailed"
    );
    cx.simulate_keystrokes("escape");
    cx.read_entity(&workspace, |s, _| assert_eq!(s.dialog, None));
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click(cx, "Cloud sync");
    cx.read_entity(&workspace, |s, _| {
        assert_eq!(s.dialog, Some(crate::Dialog::Settings))
    });
    export(cx, &output);
    assert!(output.is_file());
}

#[gpui::test]
fn pairing_is_masked_one_shot_and_cleared_on_lock_close_and_navigation(cx: &mut TestAppContext) {
    let d = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(d.path()).unwrap();
    let provider = WebDavFixture::start();
    let (panel, cx) = open(cx, &backend);

    click(cx, "GitHub token");
    cx.simulate_input("synthetic-input");
    click(cx, "Pairing code");
    cx.simulate_input("synthetic-invalid");
    cx.read_entity(&panel, |p, cx| {
        let form = p.settings.cloud.form.as_ref().unwrap();
        assert!(!form.token.read(cx).value().is_empty());
        assert!(!form.pairing_code.read(cx).value().is_empty());
    });
    assert!(!tree(cx).contains("synthetic-"));
    click(cx, "Join vault");
    cx.read_entity(&panel, |p, cx| {
        let state = &p.settings.cloud;
        assert!(state.error.is_some());
        let f = state.form.as_ref().unwrap();
        for field in [&f.token, &f.pairing_code, &f.password] {
            assert!(field.read(cx).presentation().is_masked());
            assert!(field.read(cx).value().is_empty());
        }
    });

    click(cx, "WebDAV");
    set(&panel, cx, |f| &f.endpoint, &provider.endpoint);
    set(&panel, cx, |f| &f.password, "synthetic-input");
    click(cx, "Create vault");
    assert!(backend.cloud_sync_status().unlocked);
    let code = cx.read_entity(&panel, |p, _| {
        p.settings
            .cloud
            .pairing
            .as_ref()
            .unwrap()
            .pairing_code
            .clone()
    });
    assert!(!tree(cx).contains(&code));
    click(cx, "Copy pairing code");
    // TestPlatform holds an in-memory ClipboardItem; no system clipboard.
    assert!(cx.read_from_clipboard().and_then(|v| v.text()).as_ref() == Some(&code));
    click(cx, "Lock");
    assert!(!backend.cloud_sync_status().unlocked);
    cx.read_entity(&panel, |p, cx| {
        let state = &p.settings.cloud;
        assert!(state.pairing.is_none() && !state.copied);
        let form = state.form.as_ref().unwrap();
        assert!(form.password.read(cx).value().is_empty());
        assert!(form.endpoint.read(cx).value().is_empty());
    });

    set(&panel, cx, |f| &f.pairing_code, &code);
    assert!(!tree(cx).contains(&code));
    click(cx, "Join vault");
    assert!(backend.cloud_sync_status().unlocked);
    click(cx, "Close");
    cx.read_entity(&panel, |p, _| {
        let state = &p.settings.cloud;
        assert!(state.form.is_none() && state.pairing.is_none() && !state.copied);
    });
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click(cx, "Cloud sync");
    assert!(cx.debug_bounds("Copy pairing code").is_none());
    click(cx, "Lock");
    set(&panel, cx, |f| &f.pairing_code, &code);
    set(&panel, cx, |f| &f.password, "synthetic-input");
    cx.simulate_keystrokes("escape");
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click(cx, "Cloud sync");
    cx.read_entity(&panel, |p, cx| {
        let f = p.settings.cloud.form.as_ref().unwrap();
        assert!(
            f.pairing_code.read(cx).value().is_empty() && f.password.read(cx).value().is_empty()
        );
    });

    // Real join completed, but the user leaves before the callback runs.
    set(&panel, cx, |f| &f.pairing_code, &code);
    dispatch_click(cx, "Join vault");
    while !backend.cloud_sync_status().unlocked {
        assert!(cx.dispatcher.tick(false));
    }
    assert!(cx.read_entity(&panel, |p, _| p.settings.cloud.busy.is_some()));
    dispatch_click(cx, "settings-done");
    cx.run_until_parked();
    cx.read_entity(&panel, |p, _| {
        assert!(p.settings.section == Section::Overview);
        assert!(p.settings.cloud.busy.is_none() && p.settings.cloud.pairing.is_none());
    });
    click(cx, "Cloud sync");
    assert!(cx.debug_bounds("Copy pairing code").is_none());
    dispatch_click(cx, "Lock");
    dispatch_click(cx, "Close");
    cx.run_until_parked();
    assert!(!backend.cloud_sync_status().unlocked);
}

#[gpui::test]
fn portable_receipts_show_real_counts_and_recover_from_rejections(cx: &mut TestAppContext) {
    let d = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(&d.path().join("target")).unwrap();
    group(&backend, "local");
    let (panel, cx) = open(cx, &backend);
    let one = d.path().join("one.json");
    export(cx, &one);
    assert!(one.is_file());
    assert!(tree(cx).contains("Records exported: 1"));

    let bad = d.path().join("bad.json");
    fs::write(&bad, b"{").unwrap();
    import(cx, &bad);
    assert_eq!(fs::read(&bad).unwrap(), b"{");
    assert!(tree(cx).contains("Import failed."));
    assert!(!tree(cx).contains("Records exported:"));
    fs::File::create(&bad)
        .unwrap()
        .set_len(16 * 1024 * 1024 + 1)
        .unwrap();
    import(cx, &bad);
    assert!(tree(cx).contains("exceeds 16 MiB"));
    let mut file: serde_json::Value = serde_json::from_slice(&fs::read(&one).unwrap()).unwrap();
    for (key, invalid) in [
        ("version", serde_json::json!(99)),
        ("deleted", serde_json::json!(true)),
    ] {
        let mut rejected = file.clone();
        if key == "version" {
            rejected[key] = invalid;
        } else {
            rejected["batch"]["changes"][0][key] = invalid;
        }
        fs::write(&bad, serde_json::to_vec(&rejected).unwrap()).unwrap();
        import(cx, &bad);
        let reason = if key == "version" {
            "VibeShell v1 workspace file"
        } else {
            "deletion records"
        };
        assert!(tree(cx).contains(reason));
    }
    assert_eq!(backend.database().group_list().unwrap().len(), 1);
    let source = Backend::open_at(&d.path().join("source")).unwrap();
    source.cloud_sync_import_file(&one).unwrap();
    group(&source, "second");
    source.cloud_sync_export_file(&bad).unwrap();
    import(cx, &bad);
    assert!(tree(cx).contains("1 applied · 1 ignored · 0 conflicts"));
    let local = backend
        .database()
        .group_list()
        .unwrap()
        .into_iter()
        .find(|g| g.name == "local")
        .unwrap();
    backend
        .database()
        .save_group_reviewed(Some(&local), "local edit", None, "")
        .unwrap();
    for name in ["third", "fourth", "fifth"] {
        group(&source, name);
    }
    source.cloud_sync_export_file(&bad).unwrap();

    cx.update(|_, cx| cx.set_global(crate::terminal::PreferenceStore(Ok(d.path().to_owned()))));
    click(cx, "Appearance");
    click(cx, "settings-language");
    click(cx, "简体中文");
    click(cx, "Cloud sync");
    assert!(tree(cx).contains("导出工作区文件"));
    import(cx, &bad);
    assert!(tree(cx).contains("应用 3 条 · 忽略 2 条 · 冲突 1 条"));
    assert_eq!(backend.database().group_list().unwrap().len(), 5);
    export(cx, &d.path().join("missing/out.json"));
    assert!(tree(cx).contains("导出失败"));
    let recovered = d.path().join("recovered.json");
    export(cx, &recovered);
    assert!(tree(cx).contains("已导出 5 条记录"));
    file = serde_json::from_slice(&fs::read(recovered).unwrap()).unwrap();
    assert!(file.to_string().contains("local edit"));
    assert!(cx.read_entity(&panel, |p, _| p.settings.cloud.error.is_none()));
}

fn assert_workspace_only(target: &Backend, id: &str) {
    let db = target.database();
    let groups = db.group_list().unwrap();
    assert_eq!(groups.len(), 1);
    let profile = db.server_get(id).unwrap().unwrap();
    assert_eq!(profile.group_id.as_ref(), Some(&groups[0].id));
    assert!(profile.credential_id.is_none());
    assert!(db.credential_get(&profile.name).unwrap().is_none());
    let snippets = db.snippet_list(None).unwrap();
    assert_eq!(snippets.len(), 1);
    assert_eq!(snippets[0].command, "echo workspace-example");
    let plugins = db.plugin_installation_list().unwrap();
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0].plugin_id, "docker-containers");
    assert!(target.trusted_hosts().unwrap().is_empty());
    assert!(target.live_sessions().unwrap().is_empty());
    assert!(db.history_list(id, None, false, 10).unwrap().is_empty());
    assert!(db.recording_list(None).unwrap().is_empty());
    assert!(db.agent_activity_list(None, None, 10).unwrap().is_empty());
    assert!(db.get_setting("private-ui").unwrap().is_none());
}

#[gpui::test]
fn encrypted_webdav_and_plain_file_roundtrip_only_workspace_entities(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let source = &fixture.backend;
    let id = &fixture.profile.id;
    let terminal = source.launch(Target::Saved(id.clone()), 80, 24).unwrap();
    let next = || {
        terminal
            .events
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
    };
    let BackendEvent::HostKey {
        host,
        port,
        fingerprint,
        ..
    } = next()
    else {
        panic!("trust challenge missing")
    };
    assert!(
        host == "127.0.0.1" && port == fixture.profile.port && fingerprint == fixture.fingerprint
    );
    terminal.trust(true).unwrap();
    let BackendEvent::Connected { id: session } = next() else {
        panic!("not connected")
    };
    let db = source.database();
    let group = db
        .save_group_reviewed(None, "sync-example", None, "")
        .unwrap();
    let mut server = db.server_get(id).unwrap().unwrap();
    server.group_id = Some(group.id);
    db.server_update(&server).unwrap();
    db.snippet_add(&mut CommandSnippet {
        id: String::new(),
        name: "example".into(),
        command: "echo workspace-example".into(),
        category: "local".into(),
        description: String::new(),
        tags: vec![],
        created_at: 0,
        updated_at: 0,
    })
    .unwrap();
    db.plugin_installation_upsert(&PluginInstallation {
        plugin_id: "docker-containers".into(),
        version: "1.0.0".into(),
        manifest_json: "{}".into(),
        source: "builtin".into(),
        enabled: false,
        granted_permissions_json: "[]".into(),
        settings_json: "{}".into(),
        installed_at: 1,
        updated_at: 1,
    })
    .unwrap();
    db.history_record(id, "private-history").unwrap();
    db.recording_add(&mut Recording {
        id: String::new(),
        session_id: session.clone(),
        server_id: id.clone(),
        started_at: 1,
        ended_at: None,
        file_path: "private-recording".into(),
        sync_status: SyncStatus::Local,
    })
    .unwrap();
    db.agent_activity_record(&AgentActivityEvent {
        id: "example".into(),
        tool: "example".into(),
        summary: "private-activity".into(),
        status: AgentActivityStatus::Started,
        session_id: Some(session.clone()),
        timestamp: 1,
    })
    .unwrap();
    db.set_setting("private-ui", "private-preferences").unwrap();
    let credential = db.credential_get(&server.name).unwrap().unwrap();
    assert_eq!(source.trusted_hosts().unwrap().len(), 1);
    assert_eq!(source.live_sessions().unwrap().len(), 1);

    let provider = WebDavFixture::start();
    let (panel, cx) = open(cx, source);
    click(cx, "WebDAV");
    set(&panel, cx, |f| &f.endpoint, &provider.endpoint);
    click(cx, "Create vault");
    let code = cx.read_entity(&panel, |p, _| {
        p.settings
            .cloud
            .pairing
            .as_ref()
            .unwrap()
            .pairing_code
            .clone()
    });
    provider.reject_next_read();
    click(cx, "Sync now");
    assert!(tree(cx).contains("Sync failed."));
    assert!(!tree(cx).contains("private-provider-body"));
    assert_eq!(source.cloud_sync_status().pending_changes, 4);
    click(cx, "Sync now");
    cx.read_entity(&panel, |p, _| {
        assert!(p.settings.cloud.error.is_none());
        assert_eq!(p.settings.cloud.report.as_ref().unwrap().uploaded, 4);
    });
    assert_eq!(source.cloud_sync_status().pending_changes, 0);
    let remote = provider.document();
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("workspace.json");
    export(cx, &path);
    assert!(tree(cx).contains("Records exported: 4"));
    let plain = fs::read_to_string(&path).unwrap();
    for text in [
        "sync-example",
        &server.name,
        "workspace-example",
        "docker-containers",
    ] {
        assert!(plain.contains(text));
        assert!(!remote.contains(text));
    }
    for excluded in [
        &credential.credential,
        &fixture.fingerprint,
        &session,
        &code,
        "private-history",
        "private-recording",
        "private-activity",
        "private-preferences",
    ] {
        assert!(!plain.contains(excluded) && !remote.contains(excluded));
    }

    let cloud = Backend::open_at(&d.path().join("cloud")).unwrap();
    let portable = Backend::open_at(&d.path().join("portable")).unwrap();
    cloud.cloud_sync_join(code).unwrap();
    assert_eq!(cloud.cloud_sync_now().unwrap().applied, 4);
    assert_eq!(cloud.cloud_sync_now().unwrap().applied, 0);
    assert_eq!(portable.cloud_sync_import_file(&path).unwrap().applied, 4);
    assert_workspace_only(&cloud, id);
    assert_workspace_only(&portable, id);

    // Sync a change back through a conditional PUT. Deliver the response only
    // after navigating away and back; the old page must not restore its receipt.
    let mut snippet = cloud.database().snippet_list(None).unwrap().pop().unwrap();
    snippet.description = "returned edit".into();
    cloud.database().snippet_update(&snippet).unwrap();
    assert_eq!(cloud.cloud_sync_now().unwrap().uploaded, 1);
    dispatch_click(cx, "Sync now");
    while db.snippet_list(None).unwrap()[0].description != "returned edit" {
        assert!(cx.dispatcher.tick(false));
    }
    dispatch_click(cx, "settings-done");
    // Repaint the collapsed section without polling the queued worker.
    cx.update(|w, cx| w.draw(cx).clear(cx));
    dispatch_click(cx, "Cloud sync");
    cx.read_entity(&panel, |p, _| {
        assert!(p.settings.section == Section::CloudSync);
        assert!(
            p.settings
                .cloud
                .busy
                .as_ref()
                .is_some_and(|job| job.withdrawn)
        );
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |p, _| {
        assert!(p.settings.cloud.busy.is_none() && p.settings.cloud.report.is_none());
    });
    click(cx, "Sync now");
    assert_eq!(
        cx.read_entity(&panel, |p, _| p
            .settings
            .cloud
            .report
            .as_ref()
            .unwrap()
            .applied),
        0
    );
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 0);
    terminal.close().unwrap();
}

#[gpui::test]
fn shared_backend_revokes_queued_sync_copy_lock_and_late_receipts(cx: &mut TestAppContext) {
    let d = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(d.path()).unwrap();
    let sibling = backend.clone();
    let first = WebDavFixture::start();
    let second = WebDavFixture::start();
    group(&backend, "local group");
    let (panel, cx) = open(cx, &backend);
    click(cx, "WebDAV");
    set(&panel, cx, |form| &form.endpoint, &first.endpoint);
    click(cx, "Create vault");
    let code = cx.read_entity(&panel, |p, _| {
        p.settings
            .cloud
            .pairing
            .as_ref()
            .unwrap()
            .pairing_code
            .clone()
    });

    // Same vault and credentials, but a new authorization.
    dispatch_click(cx, "Sync now");
    sibling.cloud_sync_lock().unwrap();
    sibling.cloud_sync_join(code).unwrap();
    cx.run_until_parked();
    assert_eq!(backend.cloud_sync_status().pending_changes, 1);
    assert!(cx.debug_bounds("Copy pairing code").is_none());
    click(cx, "Sync now");
    assert_eq!(
        cx.read_entity(&panel, |p, _| p
            .settings
            .cloud
            .report
            .as_ref()
            .unwrap()
            .uploaded),
        1
    );

    // A queued lock must not act on the replacement vault.
    dispatch_click(cx, "Lock");
    sibling.cloud_sync_lock().unwrap();
    sibling
        .cloud_sync_create_webdav(second.endpoint.clone(), String::new(), String::new())
        .unwrap();
    cx.run_until_parked();
    assert!(backend.cloud_sync_status().unlocked);
    assert!(cx.read_entity(&panel, |p, _| p.settings.cloud.report.is_none()));
    assert_eq!(backend.cloud_sync_status().pending_changes, 1);

    // The upload did finish on B; only its callback is stale.
    dispatch_click(cx, "Sync now");
    while backend.cloud_sync_status().last_success_at.is_none() {
        assert!(cx.dispatcher.tick(false));
    }
    sibling.cloud_sync_lock().unwrap();
    sibling
        .cloud_sync_create_webdav(first.endpoint.clone(), String::new(), String::new())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(backend.cloud_sync_status().pending_changes, 1);
    cx.read_entity(&panel, |p, _| {
        let state = &p.settings.cloud;
        assert!(state.busy.is_none() && state.report.is_none() && state.error.is_none());
    });
}

fn redraw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.simulate_next_frame(cx);
    });
    cx.run_until_parked();
}

#[track_caller]
fn hold_button(
    cx: &mut VisualTestContext,
    label: &'static str,
    while_pressed: impl FnOnce(&mut VisualTestContext),
) {
    let position = cx.debug_bounds(label).unwrap().center();
    cx.simulate_mouse_down(position, MouseButton::Left, Default::default());
    while_pressed(cx);
    // Releasing outside the button would cancel even an ordinary click.
    assert!(cx.debug_bounds(label).unwrap().contains(&position));
    cx.simulate_mouse_up(position, MouseButton::Left, Default::default());
    cx.run_until_parked();
}

#[gpui::test]
fn held_vault_actions_survive_redraw_but_not_switch_or_rejoin(cx: &mut TestAppContext) {
    let d = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(d.path()).unwrap();
    let sibling = backend.clone();
    let first = WebDavFixture::start();
    let second = WebDavFixture::start();
    group(&backend, "one pending");
    backend
        .cloud_sync_create_webdav(first.endpoint.clone(), String::new(), String::new())
        .unwrap();
    let next = Backend::open_at(&d.path().join("seed"))
        .unwrap()
        .cloud_sync_create_webdav(second.endpoint.clone(), String::new(), String::new())
        .unwrap();
    let (panel, cx) = open(cx, &backend);

    // A → B, then two fresh authorizations of B with the same vault ID.
    for label in ["Sync now", "Sync now", "Lock"] {
        let prior = backend.cloud_sync_authorized_status().0;
        hold_button(cx, label, |cx| {
            sibling.cloud_sync_lock().unwrap();
            sibling.cloud_sync_join(next.pairing_code.clone()).unwrap();
            redraw(cx);
            let current = backend.cloud_sync_authorized_status().0;
            assert!(current != prior);
            assert!(cx.read_entity(&panel, |p, _| p.settings.cloud.authorization
                == Some(current)));
        });
        let status = backend.cloud_sync_status();
        assert!(status.unlocked && status.vault_id.as_ref() == Some(&next.vault_id));
        assert_eq!(first.write_count(), 0);
        assert_eq!(second.write_count(), 0);
        assert!(status.pending_changes == 1 && status.last_success_at.is_none());
    }

    hold_button(cx, "Sync now", redraw);
    assert_eq!(backend.cloud_sync_status().pending_changes, 0);
    assert_eq!(second.write_count(), 1);
    let document: serde_json::Value = serde_json::from_str(&second.document()).unwrap();
    assert_eq!(document["envelopes"].as_array().unwrap().len(), 1);
    hold_button(cx, "Lock", redraw);
    assert!(!backend.cloud_sync_status().unlocked);
}

#[gpui::test]
fn held_setup_actions_cannot_submit_a_replacement_form(cx: &mut TestAppContext) {
    let d = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(d.path()).unwrap();
    let sibling = backend.clone();
    let provider = WebDavFixture::start();
    let seed = Backend::open_at(&d.path().join("seed"))
        .unwrap()
        .cloud_sync_create_webdav(provider.endpoint.clone(), String::new(), String::new())
        .unwrap();
    let (panel, cx) = open(cx, &backend);
    click(cx, "WebDAV");
    let fill = |cx: &mut VisualTestContext| {
        set(&panel, cx, |form| &form.endpoint, &provider.endpoint);
        set(&panel, cx, |form| &form.pairing_code, &seed.pairing_code);
    };
    fill(cx);
    for label in ["Create vault", "Join vault"] {
        hold_button(cx, label, |cx| {
            sibling.cloud_sync_join(seed.pairing_code.clone()).unwrap();
            sibling.cloud_sync_lock().unwrap();
            redraw(cx);
            // Both controls must be enabled again at release.
            fill(cx);
        });
        assert!(!backend.cloud_sync_status().unlocked);
    }
    hold_button(cx, "Join vault", redraw);
    assert!(backend.cloud_sync_status().unlocked);
    hold_button(cx, "Copy pairing code", redraw);
    assert!(cx.read_from_clipboard().and_then(|v| v.text()).as_ref() == Some(&seed.pairing_code));
}
