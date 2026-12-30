//! Only the opt-in, exact-response SSH peer may receive an action. Local
//! coverage ends at Cancel, including the performance read.
use super::*;
use std::sync::atomic::Ordering::SeqCst;
use vibeshell_native_core::plugins::{PluginAction, PluginInputKind, PluginOutputKind};

// GPUI debug selectors have a static lifetime.
const CARDS: [&str; 12] = [
    "plugin-card-cron-scheduler",
    "plugin-card-database-inspector",
    "plugin-card-disk-usage",
    "plugin-card-docker-containers",
    "plugin-card-git-workspace",
    "plugin-card-kubernetes-pods",
    "plugin-card-network-inspector",
    "plugin-card-process-explorer",
    "plugin-card-redis-inspector",
    "plugin-card-server-performance",
    "plugin-card-system-logs",
    "plugin-card-systemd-services",
];
const ACTIONS: [&str; 15] = [
    "plugin-action-0",
    "plugin-action-1",
    "plugin-action-2",
    "plugin-action-3",
    "plugin-action-4",
    "plugin-action-5",
    "plugin-action-6",
    "plugin-action-7",
    "plugin-action-8",
    "plugin-action-9",
    "plugin-action-10",
    "plugin-action-11",
    "plugin-action-12",
    "plugin-action-13",
    "plugin-action-14",
];

fn review(
    cx: &mut VisualTestContext,
    panel: &Entity<Panels>,
    index: usize,
    action: Option<&PluginAction>,
    local: bool,
) {
    click(cx, ACTIONS[index]);
    if let Some(a) = action {
        if a.inputs.iter().any(|i| i.required) {
            click(cx, "Review action");
            assert!(cx.debug_bounds("plugin-notice").is_some());
            assert!(cx.debug_bounds("Run once").is_none());
        }
        for (i, input) in a.inputs.iter().enumerate() {
            if matches!(input.kind, PluginInputKind::Select) {
                assert_eq!(i, 0);
                click(cx, "plugin-option-0");
            } else {
                let value = if input.id == "pid" {
                    "4242".into()
                } else {
                    format!("fixture-{}", input.id)
                };
                fill(
                    cx,
                    [
                        "plugin-input-0",
                        "plugin-input-1",
                        "plugin-input-2",
                        "plugin-input-3",
                    ][i],
                    &value,
                );
            }
        }
    }
    click(cx, "Review action");
    cx.read_entity(panel, |p, _| {
        let s = &p.plugins;
        assert_eq!(s.action, Some(index));
        assert_eq!(s.target.as_ref().unwrap().local, local);
        let Some(Prompt::Review(r)) = &s.prompt else {
            panic!("Review failed: {:?}", s.notice)
        };
        assert!(!r.command().is_empty() && !r.command().starts_with("sudo "));
        if let Some(a) = action {
            assert!(r.command().starts_with(&a.program));
            assert!(!a.requires_confirmation || r.guarded());
        }
    });
    assert!(cx.debug_bounds("Run once").is_some());
    if action.is_some() {
        assert!(cx.debug_bounds("Start monitoring").is_none());
    }
    click(cx, "Cancel");
    assert!(cx.debug_bounds("Run once").is_none());
}

fn actions(record: &PluginRecord) -> Vec<Option<&PluginAction>> {
    match &record.manifest.entry {
        PluginEntry::Native { .. } => vec![None],
        PluginEntry::Commands { actions } => actions.iter().map(Some).collect(),
    }
}

#[gpui::test]
fn catalog_ssh_checks_every_form_review_and_result(cx: &mut TestAppContext) {
    let f = SshFixture::with_plugin_samples();
    let (_, panel, cx) = ssh_plugins(cx, &f);
    cx.simulate_resize(size(px(1350.), px(1720.)));
    cx.run_until_parked();
    let execs = || f.exec_requests.load(SeqCst);
    let mut reviewed = 0;
    let mut guarded = 0;
    assert_eq!(f.backend.plugins().unwrap().len(), CARDS.len());
    click(cx, "Installed");
    for card in CARDS {
        assert!(cx.debug_bounds(card).is_none());
    }
    click(cx, "All");
    click(cx, "plugin-category-1");
    cx.read_entity(&panel, |p, _| assert!(p.plugins.category.is_some()));
    let category = cx.read_entity(&panel, |p, _| p.plugins.category.clone().unwrap());
    let records = f.backend.plugins().unwrap();
    for card in CARDS {
        let id = &card["plugin-card-".len()..];
        let record = records.iter().find(|r| r.manifest.id == id).unwrap();
        assert_eq!(
            cx.debug_bounds(card).is_some(),
            record.manifest.category == category
        );
    }
    click(cx, "plugin-category-0");
    for card in CARDS {
        let plugin = &card["plugin-card-".len()..];
        fill(cx, "plugin-search", plugin);
        click(cx, card);
        assert!(cx.debug_bounds(ACTIONS[0]).is_none());
        click(cx, "Install");
        click(cx, "Cancel");
        assert!(cx.debug_bounds(ACTIONS[0]).is_none());
        click(cx, "Install");
        click(cx, "Grant and enable");
        let r = cx.read_entity(&panel, |p, _| p.plugins.record().unwrap().clone());
        assert!(r.installed && r.enabled);
        assert_eq!(r.manifest.id, plugin);
        assert_eq!(r.granted_permissions, r.manifest.permissions);
        assert_eq!(
            r.manifest.session_types,
            [PluginSessionType::Ssh, PluginSessionType::Local]
        );
        if plugin == "server-performance" {
            assert_eq!(r.granted_permissions, [PluginPermission::LocalSystemRead]);
        } else {
            assert_eq!(
                r.granted_permissions,
                [PluginPermission::RemoteExec, PluginPermission::LocalExec]
            );
        }
        for (index, action) in actions(&r).into_iter().enumerate() {
            let id = action.map_or("status", |a| a.id.as_str());
            review(cx, &panel, index, action, false);
            click(cx, "Review action");
            assert_eq!(
                execs(),
                reviewed,
                "{plugin}/{id} dispatched before confirmation"
            );
            // Never send a Run click unless bound to the disposable SSH session.
            cx.read_entity(&panel, |p, _| {
                assert!(!p.plugins.target.as_ref().unwrap().local);
                assert!(matches!(p.plugins.prompt, Some(Prompt::Review(_))));
            });
            click(cx, "Run once");
            wait(cx, "Copy output");
            reviewed += 1;
            assert_eq!(execs(), reviewed);
            cx.read_entity(&panel, |p, _| {
                let result = p.plugins.result.as_ref().unwrap();
                assert_eq!(result.plugin_id, plugin);
                assert_eq!(result.action_id, id);
                assert!(!result.truncated);
                if action.is_some() {
                    assert!(result.output.contains(&format!("fixture-{id}")));
                }
            });
            let selector = match id {
                "mysql-query-batch" | "postgres-query-csv" | "sqlite-query-csv" => "query-cell-1-1",
                _ if action.is_none() => "performance-network-Total",
                _ => "dashboard-row-0",
            };
            assert!(
                cx.debug_bounds(selector).is_some(),
                "{plugin}/{id} missing {selector}"
            );
            if let Some(a) = action {
                guarded += usize::from(a.requires_confirmation);
                click(cx, "Raw mode");
                if a.output.kind == PluginOutputKind::Table {
                    let cells = [
                        "plugin-cell-1-0",
                        "plugin-cell-1-1",
                        "plugin-cell-1-2",
                        "plugin-cell-1-3",
                        "plugin-cell-1-4",
                        "plugin-cell-1-5",
                    ];
                    for cell in &cells[..a.output.columns.len()] {
                        assert!(
                            cx.debug_bounds(cell).is_some(),
                            "{plugin}/{id} missing {cell}"
                        );
                    }
                }
            }
            eprintln!("SSH {reviewed}: {plugin}/{id} → {selector}");
            click(cx, "‹ Actions");
        }
        click(cx, "‹ Catalog");
        click(cx, "Installed");
        assert!(cx.debug_bounds(card).is_some());
        click(cx, "All");
    }
    assert_eq!(reviewed, 73);
    assert_eq!(guarded, 18);
    assert_eq!(f.auth.load(SeqCst), 1);
    assert_eq!(f.status_reads.load(SeqCst), 1);
}

#[gpui::test]
#[ignore = "starts a local PTY; requires an isolated test account and shell"]
fn catalog_local_reviews_never_run(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    let records = b.plugins().unwrap();
    for r in &records {
        b.change_plugin(r, PluginChange::Install).unwrap();
    }
    let echo = b
        .import_plugin(include_str!(
            "../../../../../docs/gpui-qa/qa-echo.plugin.json"
        ))
        .unwrap();
    b.change_plugin(&echo, PluginChange::Enable(true)).unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (ws, cx) = cx.add_window_view(|w, cx| {
        Workspace::new(Ok(b.clone()), Some(cx.weak_entity()), Ok(None), w, cx)
    });
    cx.simulate_resize(size(px(1350.), px(1720.)));
    cx.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.launch("fixture".into(), TerminalTarget::Local, w, cx);
            // Force the early-open path before GPUI can deliver Connected.
            assert!(s.current().unwrap().read(cx).connected.is_none());
            s.panel(panels::Page::Plugins, w, cx);
        })
    });
    cx.run_until_parked();
    let panel = cx.read_entity(&ws, |ws, cx| ws.current().unwrap().read(cx).panels.clone());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let connected = loop {
        if let Some(id) = cx.read_entity(&ws, |ws, cx| {
            let session = ws.current().unwrap().read(cx);
            assert_eq!(session.panels.entity_id(), panel.entity_id());
            session.connected.clone()
        }) {
            break id;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Local PTY never connected"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(40));
        cx.run_until_parked();
    };
    // Connection completion cannot silently bind an existing panel.
    fill(cx, "plugin-search", "server-performance");
    click(cx, "plugin-card-server-performance");
    assert!(cx.debug_bounds("plugin-reopen").is_some());
    assert!(cx.debug_bounds(ACTIONS[0]).is_none());
    cx.read_entity(&panel, |p, _| {
        assert!(p.plugins.target.is_none() && p.plugins.prompt.is_none())
    });
    click(cx, "Close");
    crate::ui_tests::open_more(cx);
    click(cx, "plugin-toolbar");
    cx.read_entity(&panel, |p, _| {
        assert_eq!(p.plugins.target.as_ref().unwrap().id, connected)
    });
    eprintln!("Early open: no bound action. Reopened after Connected: current PTY bound.");
    fill(cx, "plugin-search", "qa.echo");
    click(cx, "plugin-card-qa.echo");
    assert!(cx.debug_bounds(ACTIONS[0]).is_none());
    click(cx, "‹ Catalog");
    let mut count = 0;
    for card in CARDS {
        let plugin = &card["plugin-card-".len()..];
        let r = records.iter().find(|r| r.manifest.id == plugin).unwrap();
        fill(cx, "plugin-search", plugin);
        click(cx, card);
        for (index, action) in actions(r).into_iter().enumerate() {
            review(cx, &panel, index, action, true);
            count += 1;
            eprintln!(
                "Local {count}: {plugin}/{} → Cancel",
                action.map_or("status", |a| a.id.as_str())
            );
            click(cx, "‹ Actions");
        }
        click(cx, "‹ Catalog");
    }
    assert_eq!(count, 73);
}

#[gpui::test]
fn malformed_and_reserved_imports_never_offer_replacement(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let b = Backend::open_at(root.path()).unwrap();
    let (panel, cx) = setup(cx, &b);
    let invalid = root.path().join("invalid.json");
    fs::write(&invalid, "{").unwrap();
    let conflict = root.path().join("conflict.json");
    let mut external: Value = serde_json::from_str(include_str!(
        "../../../../../docs/gpui-qa/qa-echo.plugin.json"
    ))
    .unwrap();
    external["id"] = json!("database-inspector");
    fs::write(&conflict, external.to_string()).unwrap();
    for file in [&invalid, &conflict] {
        import_file(cx, file);
        assert!(cx.debug_bounds("plugin-notice").is_some());
        assert!(cx.debug_bounds("Replace disabled").is_none());
        cx.read_entity(&panel, |p, _| assert!(p.plugins.prompt.is_none()));
    }
    let catalog = b.plugins().unwrap();
    assert_eq!(catalog.len(), CARDS.len());
    assert!(
        catalog
            .iter()
            .all(|r| !r.installed && r.source == PluginSource::Builtin)
    );
}

#[gpui::test]
fn profiles_do_not_require_local_or_ssh_command_grants(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    let (_, cx) = setup(cx, &b);
    fill(cx, "plugin-search", "database-inspector");
    click(cx, "plugin-card-database-inspector");
    click(cx, "Database profiles");
    click(cx, "New database profile");
    fill(cx, "db-field-0", "Synthetic IPv6");
    fill(cx, "db-field-1", "[::1]");
    fill(cx, "db-field-3", "fixture");
    fill(cx, "db-field-4", "sample");
    click(cx, "Save database profile");
    wait(cx, "plugin-db-edit-0");
    let saved = Backend::open_at(tmp.path())
        .unwrap()
        .database_profiles()
        .unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].port, 5432);
    assert_eq!(saved[0].host, "::1");
    assert!(!saved[0].has_password);
    assert!(
        b.plugins()
            .unwrap()
            .iter()
            .all(|r| !r.installed && r.granted_permissions.is_empty())
    );
}

fn log_result(rows: usize, truncated: bool) -> PluginExecutionResult {
    PluginExecutionResult {
        action_id: "logs".into(),
        plugin_id: "docker-containers".into(),
        output: "fixture row\n".repeat(rows),
        duration_ms: 62,
        truncated,
    }
}

#[gpui::test]
fn dashboard_copy_hint_requires_a_complete_response(cx: &mut TestAppContext) {
    use crate::i18n::Language;
    let root = tempfile::tempdir().unwrap();
    let b = Backend::open_at(root.path()).unwrap();
    let (panel, cx) = setup(cx, &b);
    fill(cx, "plugin-search", "docker-containers");
    click(cx, "plugin-card-docker-containers");
    click(cx, "Install");
    click(cx, "Grant and enable");
    cx.update(|w, cx| {
        panel.update(cx, |p, cx| {
            p.plugins.target = Some(Target {
                id: "inert".into(),
                local: false,
                title: "Test".into(),
            });
            p.pick_action(6, w, cx);
            cx.notify();
        })
    });
    for (language, limited, partial) in [
        (
            Language::En,
            "Filtering the first 2,000 entries. Copy output for the rest.",
            "Filtering the first 2,000 entries received.",
        ),
        (
            Language::Zh,
            "仅筛选前 2,000 条。复制输出可查看其余内容。",
            "仅筛选已收到的前 2,000 条。",
        ),
    ] {
        cx.update(|_, cx| {
            cx.set_global(Preferences {
                language,
                ..Default::default()
            })
        });
        for (rows, truncated) in [(2001, true), (2001, false), (2000, true), (2000, false)] {
            cx.update(|_, cx| {
                panel.update(cx, |p, cx| {
                    p.plugins
                        .accept_result(log_result(rows, truncated), cx.background_executor().now())
                        .unwrap();
                    cx.notify();
                })
            });
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("plugin-truncation").is_some(), truncated);
            assert_eq!(
                cx.debug_bounds(limited).is_some(),
                rows > 2000 && !truncated
            );
            assert_eq!(cx.debug_bounds(partial).is_some(), rows > 2000 && truncated);
        }
    }
}

#[gpui::test]
fn stopping_during_a_read_keeps_the_last_completed_snapshot(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let (_, panel, cx) = ssh_plugins(cx, &f);
    for control in [
        "plugin-card-server-performance",
        "Install",
        "Grant and enable",
        "plugin-action-0",
        "Review action",
        "Start monitoring",
    ] {
        click(cx, control);
    }
    wait(cx, "performance-network-Total");
    click(cx, "Stop monitoring");
    click(cx, "Review action");
    let before = cx.read_entity(&panel, |p, _| {
        p.plugins.result.as_ref().unwrap().output.clone()
    });
    // Stop in the dispatch turn, before the channel result can reach the UI.
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.start_monitor(cx);
            assert!(p.plugins.busy.is_some());
            p.plugins.cancel_review();
            cx.notify();
        })
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(61));
    cx.run_until_parked();
    assert!(cx.debug_bounds("performance-network-Total").is_some());
    assert!(cx.debug_bounds("Copy output").is_some());
    assert!(cx.debug_bounds("Stop monitoring").is_none());
    cx.read_entity(&panel, |p, _| {
        assert_eq!(p.plugins.result.as_ref().unwrap().output, before)
    });
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
#[ignore = "requires Metal or Vulkan and an empty VS_FILE_FRAMES directory"]
fn capture_plugin_panels() {
    use crate::{i18n::Language, visual_tests};
    use vibeshell_native_core::{DatabaseCredential, DatabaseProfileInput, dbconn::DbEngine};
    let out = std::path::PathBuf::from(std::env::var_os("VS_FILE_FRAMES").unwrap());
    assert!(fs::read_dir(&out).unwrap().next().is_none());
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    b.save_database_profile(
        None,
        DatabaseProfileInput {
            engine: DbEngine::Postgres,
            name: "QA • reporting".into(),
            host: "::1".into(),
            port: String::new(),
            username: "fixture".into(),
            database: "sample".into(),
            credential: DatabaseCredential::Keep,
        },
    )
    .unwrap();
    let records = b.plugins().unwrap();
    let index = |id: &str| records.iter().position(|r| r.manifest.id == id).unwrap();
    b.change_plugin(&records[index("server-performance")], PluginChange::Install)
        .unwrap();
    b.change_plugin(&records[index("docker-containers")], PluginChange::Install)
        .unwrap();
    let mut cx = visual_tests::context();
    for (language, theme, locale, width) in [
        (Language::En, "paper-white", "en", 400),
        (Language::Zh, "ink-black", "zh", 320),
    ] {
        cx.update(|cx| {
            cx.set_global(Theme(theme.into()));
            cx.set_global(Preferences {
                language,
                glass_enabled: false,
                ..Default::default()
            });
            panels::input_colors(theme, cx);
        });
        let view = cx
            .open_window(size(px(width as f32), px(730.)), |_, cx| {
                cx.new(|cx| {
                    let mut p = Panels::new(cx);
                    p.show(panels::Page::Plugins, theme, cx);
                    p.set_plugins(
                        &Ok(b.clone()),
                        Some(("inert".into(), false, "QA loopback".into())),
                    );
                    p.plugins.select(Some(index("database-inspector")));
                    p.open_database_profiles();
                    p
                })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        let capture = |cx: &mut gpui::HeadlessAppContext, name: &str| {
            visual_tests::capture(
                cx,
                view.into(),
                &out,
                &format!("{locale}-{name}"),
                (width, 730),
            );
        };
        capture(&mut cx, "profiles");
        view.update(&mut cx, |p, w, cx| {
            p.plugins.select(Some(index("docker-containers")));
            p.pick_action(11, w, cx);
            p.plugins.fields[0].update(cx, |e, cx| e.set_value("fixture-container", w, cx));
            p.plugins.review_action(cx);
            assert!(matches!(p.plugins.prompt, Some(Prompt::Review(_))));
            cx.notify();
        })
        .unwrap();
        capture(&mut cx, "review");
        view.update(&mut cx, |p, w, cx| {
            p.plugins.select(Some(index("docker-containers")));
            p.pick_action(6, w, cx);
            p.plugins.fields[0].update(cx, |e, cx| e.set_value("fixture-container", w, cx));
            p.plugins
                .accept_result(
                    PluginExecutionResult {
                        action_id: "logs".into(),
                        plugin_id: "docker-containers".into(),
                        output: "fixture: received first segment".into(),
                        duration_ms: 62,
                        truncated: true,
                    },
                    cx.background_executor().now(),
                )
                .unwrap();
            cx.notify();
        })
        .unwrap();
        capture(&mut cx, "truncated");
        for (case, truncated) in [("cutlong", true), ("preview", false)] {
            view.update(&mut cx, |p, _, cx| {
                p.plugins
                    .accept_result(log_result(2001, truncated), cx.background_executor().now())
                    .unwrap();
                cx.notify();
            })
            .unwrap();
            capture(&mut cx, case);
        }
        view.update(&mut cx,|p,w,cx|{
            p.plugins.select(Some(index("server-performance")));
            p.pick_action(0,w,cx);
            let start=cx.background_executor().now();
            for n in [0,1] {
                let output = json!({
                    "hostname": "fixture-status", "uptimeSeconds": 12345, "collectedAt": 12400+n*5,
                    "cpu": {"usagePercent": 35.2, "coreCount": 4, "loadAverage": [0.42, 0.33, 0.17]},
                    "memory": {
                        "total": 8388608, "used": 6291456, "free": 2097152, "available": 2097152,
                        "usagePercent": 75.0, "swapTotal": 0, "swapUsed": 0
                    },
                    "disks": [{
                        "mountPoint": "/", "filesystem": "fixture", "total": 8388608,
                        "used": 4194304, "available": 4194304, "usagePercent": 50.0
                    }],
                    "network": [{
                        "interface": "eth0", "rxBytes": 1000000+n*40000,
                        "txBytes": 2000000+n*10000, "rxPackets": 10, "txPackets": 20
                    }]
                });
                let sample = PluginExecutionResult {
                    action_id: "status".into(),
                    plugin_id: "server-performance".into(),
                    output: output.to_string(),
                    duration_ms: 40,
                    truncated: false,
                };
                let at = start + std::time::Duration::from_secs(5*n);
                p.plugins.accept_result(sample, at).unwrap();
            }
            cx.notify();
        }).unwrap();
        capture(&mut cx, "performance");
    }
}
