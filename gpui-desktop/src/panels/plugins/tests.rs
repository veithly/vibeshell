//! GPUI toolbar and card dispatch. Transport tests use a disposable in-memory
//! loopback, never real user configuration or an external host.
use super::*;
use crate::{Theme, Workspace, panels, terminal::Preferences};
use gpui::{TestAppContext, VisualTestContext, size};
use serde_json::{Value, json};
use std::fs;

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("Missing: {selector}"));
    assert!(
        bounds.size.width > px(0.) && bounds.size.height > px(0.),
        "{selector}: {bounds:?}"
    );
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
}

fn setup<'a>(
    cx: &'a mut TestAppContext,
    backend: &Backend,
) -> (Entity<Panels>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences::default());
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(Ok(backend.clone()), None, Ok(None), window, cx)
    });
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    click(cx, "plugin-toolbar");
    let panels = cx.read_entity(&workspace, |view, _| view.panels.clone());
    cx.read_entity(&panels, |view, _| {
        assert!(view.page == panels::Page::Plugins)
    });
    (panels, cx)
}

#[gpui::test]
fn plugin_marketplace_from_toolbar(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    let get = || {
        b.plugins()
            .unwrap()
            .into_iter()
            .find(|r| r.manifest.id == "server-performance")
            .unwrap()
    };
    let (_, cx) = setup(cx, &b);
    click(cx, "plugin-card-server-performance");
    click(cx, "Install");
    assert!(!get().installed);
    click(cx, "Grant and enable");
    assert!(get().enabled);
    click(cx, "Preferences");
    click(cx, "plugin-preferences");
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    cx.simulate_input(r#"{"refreshInterval":"manual"}"#);
    click(cx, "Save preferences");
    assert_eq!(get().settings, json!({"refreshInterval":"manual"}));
    click(cx, "Disable");
    assert!(get().granted_permissions.is_empty());
    click(cx, "Uninstall");
    click(cx, "Cancel");
    assert!(get().installed);
    click(cx, "Uninstall");
    click(cx, "Confirm removal");
    assert!(!get().installed);
}

#[gpui::test]
fn plugin_import_export_and_review_only(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    let (panel, cx) = setup(cx, &b);
    let file = tmp.path().join("inert.json");
    let out = tmp.path().join("export.json");
    let manifest = json!({
        "schemaVersion":1, "id":"qa.inert", "name":"Inert", "description":"Fixture",
        "version":"1.0.0","author":"QA","category":"test","icon":"terminal",
        "permissions":["remote_exec"],"sessionTypes":["ssh"],
        "entry":{"type":"commands","actions":[{"id":"check","name":"Check",
            "description":"Do not execute","program":"inert-fixture","requiresConfirmation":true}]}
    });
    fs::write(&file, manifest.to_string()).unwrap();
    click(cx, "Import JSON");
    cx.simulate_path_prompt_response(|_| Some(vec![file]));
    cx.run_until_parked();
    click(cx, "Import disabled");
    cx.read_entity(&panel, |view, _| {
        assert!(!view.plugins.record().unwrap().enabled)
    });
    click(cx, "Export JSON");
    cx.simulate_new_path_selection(|_| Some(out.clone()));
    cx.run_until_parked();
    let exported: Value = serde_json::from_slice(&fs::read(out).unwrap()).unwrap();
    assert_eq!(exported["id"], "qa.inert");
    assert!(exported.get("settings").is_none());
    assert!(exported.get("grantedPermissions").is_none());
    click(cx, "Enable");
    click(cx, "Grant and enable");
    // An inert SSH identity is sufficient for preview. Cancellation must
    // leave the worker idle; no Run click is sent.
    cx.update(|_, cx| {
        panel.update(cx, |this, cx| {
            this.plugins.target = Some(Target {
                id: "fixture".into(),
                local: false,
                title: "No transport".into(),
            });
            cx.notify();
        })
    });
    cx.run_until_parked();
    click(cx, "plugin-action-0");
    click(cx, "Review action");
    cx.read_entity(&panel, |view, _| {
        let Some(Prompt::Review(review)) = &view.plugins.prompt else {
            panic!("Missing review");
        };
        assert_eq!(review.command(), "inert-fixture");
        assert!(review.guarded());
    });
    click(cx, "Cancel");
    cx.read_entity(&panel, |view, _| {
        assert!(
            view.plugins.prompt.is_none()
                && view.plugins.busy.is_none()
                && view.plugins.result.is_none()
        );
    });
}

#[gpui::test]
fn plugin_metrics_monitor_is_opt_in_and_stoppable(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    let (panel, cx) = setup(cx, &b);
    click(cx, "plugin-card-server-performance");
    click(cx, "Install");
    click(cx, "Grant and enable");
    click(cx, "Preferences");
    click(cx, "plugin-interval-2");
    click(cx, "Save preferences");
    cx.update(|_, cx| {
        panel.update(cx, |this, cx| {
            assert_eq!(
                this.plugins.record().unwrap().settings["refreshInterval"],
                "10s"
            );
            // No registered transport: the worker must reject this synthetic
            // target before agent::execute can collect even a single metric.
            this.plugins.target = Some(Target {
                id: "no-such-session".into(),
                local: true,
                title: "Fixture".into(),
            });
            cx.notify();
        })
    });
    cx.run_until_parked();
    click(cx, "plugin-action-0");
    click(cx, "Review action");
    cx.read_entity(&panel, |view, _| {
        assert!(view.plugins.monitor.is_none() && view.plugins.busy.is_none());
        assert_eq!(
            view.plugins.monitor_delay(),
            Some(std::time::Duration::from_secs(10))
        );
    });
    assert!(cx.debug_bounds("Start monitoring").is_some());
    // Keep start and cancellation in one turn so the disconnected worker
    // cannot race the stop assertion on a fast machine.
    cx.update(|_, cx| {
        panel.update(cx, |view, cx| {
            view.start_monitor(cx);
            assert!(view.plugins.monitor.is_some() && view.plugins.busy.is_some());
            view.plugins.cancel_review();
            assert!(view.plugins.monitor.is_none());
        })
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(11));
    cx.read_entity(&panel, |view, _| {
        assert!(view.plugins.monitor.is_none() && view.plugins.result.is_none())
    });
}

use vibeshell_native_core::{SshFixture, Target as TerminalTarget};
#[track_caller]
fn wait(cx: &mut VisualTestContext, selector: &'static str) {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(10);
    while cx.debug_bounds(selector).is_none() {
        assert!(Instant::now() < deadline, "Missing {selector}");
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(40));
        cx.run_until_parked();
    }
}

fn ssh_plugins<'a>(
    cx: &'a mut TestAppContext,
    fixture: &SshFixture,
) -> (Entity<Workspace>, Entity<Panels>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (workspace, cx) = cx.add_window_view(|w, cx| {
        // A detached owner sentinel keeps autosave out of the user's profile.
        Workspace::new(
            Ok(fixture.backend.clone()),
            Some(cx.weak_entity()),
            Ok(None),
            w,
            cx,
        )
    });
    cx.simulate_resize(size(px(1200.), px(1000.)));
    cx.update(|window, cx| {
        workspace.update(cx, |view, cx| {
            view.launch(
                fixture.profile.name.clone(),
                TerminalTarget::Saved(fixture.profile.id.clone()),
                window,
                cx,
            );
        })
    });
    cx.run_until_parked();
    wait(cx, "trust-and-connect");
    click(cx, "trust-and-connect");
    wait(cx, "toolbar-SSH Tunnels");
    let panel = cx.read_entity(&workspace, |w, cx| {
        w.current().unwrap().read(cx).panels.clone()
    });
    click(cx, "plugin-toolbar");
    (workspace, panel, cx)
}

/// GPUI test-platform toolbar and approval clicks, real disposable SSH
/// channel and native status parser; no shell command runs at the fixture.
#[gpui::test]
fn performance_over_ssh_only_reads_when_visible_and_approved(cx: &mut TestAppContext) {
    use gpui::WindowVisibility;
    use std::{sync::atomic::Ordering, time::Duration};

    let fixture = SshFixture::new();
    let count = || fixture.status_reads.load(Ordering::SeqCst);
    let (_, panel, cx) = ssh_plugins(cx, &fixture);
    click(cx, "plugin-card-server-performance");
    click(cx, "Install");
    click(cx, "Grant and enable");
    click(cx, "Preferences");
    click(cx, "plugin-interval-1");
    click(cx, "Save preferences");
    click(cx, "plugin-action-0");
    click(cx, "Review action");
    let advance = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
    };
    advance(cx);
    assert_eq!(count(), 0);
    click(cx, "Start monitoring");
    wait(cx, "performance-network-Total");
    assert!(cx.debug_bounds("performance-load").is_some());
    assert!(cx.debug_bounds("performance-swap").is_some());
    assert_eq!(count(), 1);
    let status = |cx: &mut VisualTestContext| {
        cx.read_entity(&panel, |p, _| {
            serde_json::from_str::<vibeshell_native_core::services::session::ServerStatus>(
                &p.plugins.result.as_ref().unwrap().output,
            )
            .unwrap()
        })
    };
    let first = status(cx);
    assert_eq!(first.hostname, "fixture-status");
    assert_eq!(first.cpu.load_average, [0.42, 0.33, 0.17]);
    assert_eq!(first.memory.swap_used, 256 * 1024);
    assert_eq!(first.network[0].rx_bytes, 1_000_000);
    assert_eq!(first.network[0].tx_bytes, 2_000_000);

    advance(cx);
    wait(cx, "performance-network-Rate");
    let second = status(cx);
    assert_eq!(second.network[0].rx_bytes, 1_040_000);
    assert_eq!(second.network[0].tx_bytes, 2_010_000);
    assert_eq!(count(), 2);
    click(cx, "Stop monitoring");
    advance(cx);
    assert_eq!(count(), 2);

    click(cx, "Review action");
    click(cx, "Start monitoring");
    wait(cx, "performance-network-Total");
    assert_eq!(count(), 3);
    cx.simulate_visibility_change(WindowVisibility::Hidden);
    advance(cx);
    cx.simulate_visibility_change(WindowVisibility::Visible);
    advance(cx);
    assert_eq!(count(), 3);
    assert!(cx.debug_bounds("Stop monitoring").is_none());

    click(cx, "Review action");
    click(cx, "Start monitoring");
    wait(cx, "Copy output");
    assert_eq!(count(), 4);
    click(cx, "Close");
    advance(cx);
    assert_eq!(count(), 4);

    click(cx, "plugin-toolbar");
    click(cx, "plugin-card-server-performance");
    click(cx, "plugin-action-0");
    click(cx, "Review action");
    click(cx, "Start monitoring");
    wait(cx, "Copy output");
    assert_eq!(count(), 5);
    // Deliver the real UI's disconnect notification while the fixture is
    // still listening: any erroneous follow-up would increment its counter.
    cx.update(|_, cx| panel.update(cx, |p, cx| p.plugin_disconnected(cx)));
    advance(cx);
    cx.read_entity(&panel, |p, _| {
        assert!(
            p.plugins.monitor.is_none()
                && p.plugins.snapshot.is_none()
                && p.plugins.result.is_none()
        );
    });
    assert_eq!(count(), 5);
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn process_explorer_over_ssh_filters_and_previews_details(cx: &mut TestAppContext) {
    let fixture = SshFixture::new();
    let (_, panel, cx) = ssh_plugins(cx, &fixture);
    click(cx, "plugin-search");
    cx.simulate_input("Process Explorer");
    cx.run_until_parked();
    click(cx, "plugin-card-process-explorer");
    click(cx, "Install");
    click(cx, "Grant and enable");
    click(cx, "Open dashboard");
    click(cx, "plugin-view-1");
    click(cx, "Review action");
    cx.read_entity(&panel, |view, _| {
        let Some(Prompt::Review(review)) = &view.plugins.prompt else {
            panic!("No sort review")
        };
        assert!(review.command().ends_with("--sort=-%mem"));
    });
    click(cx, "Cancel");
    click(cx, "plugin-view-0");
    click(cx, "Review action");
    assert!(cx.debug_bounds("Start monitoring").is_none());
    click(cx, "Run once");
    wait(cx, "dashboard-row-0");
    assert!(cx.debug_bounds("dashboard-row-1").is_some());
    click(cx, "Raw mode");
    assert!(cx.debug_bounds("dashboard-row-0").is_none());
    click(cx, "Show dashboard");
    click(cx, "dashboard-filter");
    cx.simulate_input("alice");
    cx.run_until_parked();
    assert!(cx.debug_bounds("dashboard-row-1").is_none());
    click(cx, "plugin-row-action-0");
    cx.read_entity(&panel, |view, cx| {
        let s = &view.plugins;
        assert!(s.prompt.is_none() && s.busy.is_none() && s.result.is_none());
        assert_eq!(s.fields[0].read(cx).value().as_ref(), "4242");
    });
    click(cx, "Review action");
    cx.read_entity(&panel, |view, _| {
        let Some(Prompt::Review(review)) = &view.plugins.prompt else {
            panic!("No process review")
        };
        // sh -c uses the first operand as $0, not $1.
        assert!(review.command().ends_with(" vibeshell 4242"));
    });
    click(cx, "Run once");
    wait(cx, "Copy output");
    cx.read_entity(&panel, |view, _| {
        let result = view.plugins.result.as_ref().unwrap();
        assert_eq!(result.action_id, "process-detail");
        assert!(result.output.contains("cwd: /fixture"));
    });
}

#[gpui::test]
fn dock_over_ssh_resizes_and_revokes_reads_on_collapse_and_switch(cx: &mut TestAppContext) {
    use gpui::{MouseButton, WindowVisibility, point};
    use std::{sync::atomic::Ordering, time::Duration};

    let fixture = SshFixture::new();
    let count = || fixture.status_reads.load(Ordering::SeqCst);
    let (workspace, panel, cx) = ssh_plugins(cx, &fixture);
    click(cx, "plugin-card-server-performance");
    click(cx, "Install");
    click(cx, "Grant and enable");
    click(cx, "Preferences");
    click(cx, "plugin-interval-1");
    click(cx, "Save preferences");
    click(cx, "plugin-action-0");
    click(cx, "Dock below terminal");
    let height =
        |cx: &mut VisualTestContext| cx.debug_bounds("performance-dock").unwrap().size.height;
    let advance = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_secs(6));
        cx.run_until_parked();
    };
    assert_eq!(height(cx), px(230.));
    assert!(cx.debug_bounds("performance-dock").unwrap().size.width > px(1000.));
    let drag = |cx: &mut VisualTestContext, dy: f32, cancel: bool| {
        let from = cx.debug_bounds("performance-resize").unwrap().center();
        let to = from + point(px(0.), px(dy));
        cx.simulate_mouse_down(from, MouseButton::Left, Default::default());
        cx.run_until_parked();
        cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
        cx.run_until_parked();
        if cancel {
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
        }
        cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
        cx.run_until_parked();
    };
    drag(cx, -90., false);
    assert_eq!(height(cx), px(320.));
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(height(cx), px(340.));
    drag(cx, -130., true);
    assert_eq!(height(cx), px(340.));
    drag(cx, -130., false);
    assert_eq!(height(cx), px(420.));
    drag(cx, 300., false);
    assert_eq!(height(cx), px(150.));
    drag(cx, -80., false);
    advance(cx);
    assert_eq!(count(), 0);
    click(cx, "Review action");
    assert!(cx.debug_bounds("performance-dock").is_none());
    click(cx, "Start monitoring");
    wait(cx, "performance-network-Total");
    assert_eq!(count(), 1);
    advance(cx);
    wait(cx, "performance-network-Rate");
    assert_eq!(count(), 2);
    click(cx, "Collapse");
    assert_eq!(height(cx), px(40.));
    advance(cx);
    click(cx, "Expand");
    assert_eq!(height(cx), px(230.));
    advance(cx);
    assert_eq!(count(), 2);
    assert!(cx.debug_bounds("performance-network-Rate").is_none());
    click(cx, "Review action");
    click(cx, "Start monitoring");
    wait(cx, "performance-network-Total");
    assert_eq!(count(), 3);
    cx.update(|window, cx| {
        workspace.update(cx, |view, cx| {
            view.launch(
                "Second fixture".into(),
                TerminalTarget::Saved(fixture.profile.id.clone()),
                window,
                cx,
            )
        });
    });
    cx.run_until_parked();
    wait(cx, "toolbar-SSH Tunnels");
    cx.read_entity(&workspace, |w, _| assert_eq!(w.active, Some(2)));
    cx.read_entity(&panel, |p, _| {
        assert!(p.plugins.monitor.is_none() && p.plugins.snapshot.is_none())
    });
    advance(cx);
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| assert_eq!(w.active, Some(1)));
    assert_eq!(height(cx), px(230.));
    advance(cx);
    assert_eq!(count(), 3);
    click(cx, "Review action");
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| assert_eq!(w.active, Some(2)));
    cx.read_entity(&panel, |p, _| assert!(p.plugins.prompt.is_none()));
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    click(cx, "Review action");
    cx.simulate_visibility_change(WindowVisibility::Hidden);
    cx.simulate_visibility_change(WindowVisibility::Visible);
    cx.run_until_parked();
    cx.read_entity(&panel, |p, _| assert!(p.plugins.prompt.is_none()));
    click(cx, "Sidebar");
    assert!(cx.debug_bounds("performance-dock").is_none());
    assert!(cx.debug_bounds("Dock below terminal").is_some());
    assert_eq!(count(), 3);
}
