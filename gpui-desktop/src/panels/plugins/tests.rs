//! GPUI toolbar and card dispatch. Transport tests use a disposable in-memory
//! loopback, never real user configuration or an external host.
use super::*;
use crate::{Theme, Workspace, panels, terminal::Preferences};
use gpui::{TestAppContext, VisualTestContext, size};
use serde_json::{Value, json};
use std::fs;

pub(super) fn click(cx: &mut VisualTestContext, selector: &'static str) {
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

pub(super) fn setup<'a>(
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
    crate::ui_tests::open_more(cx);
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
pub(super) fn wait(cx: &mut VisualTestContext, selector: &'static str) {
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
    wait(cx, "active-ssh-connected");
    let panel = cx.read_entity(&workspace, |w, cx| {
        w.current().unwrap().read(cx).panels.clone()
    });
    crate::ui_tests::open_more(cx);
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

    crate::ui_tests::open_more(cx);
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
    wait(cx, "active-ssh-connected");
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

pub(super) fn fill(cx: &mut VisualTestContext, selector: &'static str, value: &str) {
    click(cx, selector);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    cx.simulate_input(value);
    cx.run_until_parked();
}

fn import_file(cx: &mut VisualTestContext, path: &std::path::Path) {
    click(cx, "Import JSON");
    cx.simulate_path_prompt_response(|_| Some(vec![path.to_path_buf()]));
    cx.run_until_parked();
}

/// Exercise the same manifest and field values as docs/gpui-qa/desktop-ab.md U2.
/// The fixture counts *every* exec request and serves only exact test vectors.
#[gpui::test]
fn echo_over_ssh_binds_typed_inputs_grants_and_single_use_review(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let fixture = SshFixture::new();
    let execs = || fixture.exec_requests.load(Ordering::SeqCst);
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("qa.json");
    let manifest = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../docs/gpui-qa/qa-echo.plugin.json"
    ));
    fs::write(&path, manifest).unwrap();
    let (_, panel, cx) = ssh_plugins(cx, &fixture);
    let record = || {
        fixture
            .backend
            .plugins()
            .unwrap()
            .into_iter()
            .find(|r| r.manifest.id == "qa.echo")
    };
    import_file(cx, &path);
    click(cx, "Cancel");
    assert!(record().is_none());
    import_file(cx, &path);
    click(cx, "Import disabled");
    let disabled = record().unwrap();
    assert!(!disabled.enabled && disabled.granted_permissions.is_empty());
    click(cx, "Enable");
    click(cx, "Cancel");
    assert!(!record().unwrap().enabled);
    click(cx, "Enable");
    click(cx, "Grant and enable");
    let enabled = record().unwrap();
    assert_eq!(enabled.granted_permissions, [PluginPermission::RemoteExec]);
    assert!(cx.debug_bounds("Open dashboard").is_none());
    click(cx, "plugin-action-0");
    fill(cx, "plugin-input-0", "A B's 茶");
    fill(cx, "plugin-input-1", "not-an-integer");
    click(cx, "plugin-option-69"); // false
    click(cx, "plugin-option-103"); // beta
    click(cx, "Review action");
    assert!(cx.debug_bounds("Run once").is_none());
    cx.read_entity(&panel, |v, _| {
        assert!(matches!(&v.plugins.notice,Some(Err(e)) if e.contains("integer")))
    });
    fill(cx, "plugin-input-1", "007");
    click(cx, "Review action");
    cx.read_entity(&panel, |v, _| {
        let Some(Prompt::Review(review)) = &v.plugins.prompt else {
            panic!("no review")
        };
        assert!(review.guarded());
        assert_eq!(
            review.command(),
            r#"printf '%s\t%s\t%s\t%s\n' 'A B'"'"'s 茶' 7 false beta"#
        );
    });
    click(cx, "Cancel");
    assert_eq!(execs(), 0);
    click(cx, "Review action");
    click(cx, "Run once");
    wait(cx, "Copy output");
    assert_eq!(execs(), 1);
    for cell in [
        "plugin-cell-1-0",
        "plugin-cell-1-1",
        "plugin-cell-1-2",
        "plugin-cell-1-3",
    ] {
        assert!(cx.debug_bounds(cell).is_some(), "{cell}");
    }
    cx.read_entity(&panel, |v, _| {
        let result = v.plugins.result.as_ref().unwrap();
        assert_eq!(result.output.trim_end(), "A B's 茶\t7\tfalse\tbeta");
    });
    fill(cx, "plugin-input-0", "Second");
    click(cx, "Review action");
    // A hidden form modified while a review is mounted must invalidate it.
    cx.update(|w, cx| {
        panel.update(cx, |p, cx| {
            p.plugins.fields[0].update(cx, |field, cx| field.set_value("changed", w, cx));
        });
    });
    click(cx, "Run once");
    assert_eq!(execs(), 1);
    assert!(cx.debug_bounds("Run once").is_none());
    fill(cx, "plugin-input-0", "Second");
    click(cx, "Review action");
    click(cx, "Run once");
    wait(cx, "Copy output");
    cx.read_entity(&panel, |v, _| {
        assert_eq!(
            v.plugins.result.as_ref().unwrap().output.trim_end(),
            "Second\t7\tfalse\tbeta"
        );
    });
    assert_eq!(execs(), 2);
    click(cx, "Review action");
    fixture
        .backend
        .change_plugin(&enabled, PluginChange::Enable(false))
        .unwrap();
    click(cx, "Run once");
    assert_eq!(execs(), 2);
    assert!(record().unwrap().granted_permissions.is_empty());
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn plugin_errors_over_ssh_show_nonzero_and_mark_bounded_utf8_output(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    use vibeshell_native_core::plugins::MAX_PLUGIN_OUTPUT_BYTES;
    let fixture = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sample.json");
    let mut manifest: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../docs/gpui-qa/qa-echo.plugin.json"
    )))
    .unwrap();
    manifest["entry"]["actions"] = json!([
        {"id":"missing","name":"Missing tool","description":"Inert unavailable utility","program":"qa-missing-tool","requiresConfirmation":true},
        {"id":"large","name":"Long result","description":"Synthetic bounded output","program":"qa-large-output","requiresConfirmation":true},
        {"id":"denied","name":"Denied","description":"Fixture access error","program":"qa-access-denied"},
        {"id":"blocked","name":"Blocked","description":"Must not reach the wire","program":"qa-inert","requiresConfirmation":true,"elevate":true}
    ]);
    fs::write(&path, manifest.to_string()).unwrap();
    let (_, panel, cx) = ssh_plugins(cx, &fixture);
    import_file(cx, &path);
    click(cx, "Import disabled");
    click(cx, "Enable");
    click(cx, "Grant and enable");
    click(cx, "plugin-action-0");
    click(cx, "Review action");
    click(cx, "Run once");
    wait(cx, "plugin-notice");
    cx.read_entity(&panel, |v, _| {
        let Some(Err(error)) = &v.plugins.notice else {
            panic!("Expected an error")
        };
        assert!(
            error.contains("127") && error.contains("not found"),
            "{error}"
        );
        assert!(v.plugins.result.is_none());
    });
    click(cx, "‹ Actions");
    click(cx, "plugin-action-1");
    click(cx, "Review action");
    click(cx, "Run once");
    wait(cx, "Copy output");
    cx.read_entity(&panel, |v, _| {
        let result = v.plugins.result.as_ref().unwrap();
        assert!(result.truncated);
        assert_eq!(result.output.len(), MAX_PLUGIN_OUTPUT_BYTES - 1);
    });
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 2);
    let warning = cx.debug_bounds("plugin-truncation").is_some();
    click(cx, "‹ Actions");
    click(cx, "plugin-action-2");
    click(cx, "Review action");
    click(cx, "Run once");
    wait(cx, "plugin-notice");
    cx.read_entity(&panel, |v, _| {
        assert!(matches!(&v.plugins.notice, Some(Err(e)) if e.contains("permission denied") && e.contains('1')));
        assert!(v.plugins.result.is_none());
    });
    click(cx, "‹ Actions");
    click(cx, "plugin-action-3");
    click(cx, "Review action");
    cx.read_entity(&panel, |v, _| {
        assert!(matches!(&v.plugins.notice, Some(Err(e)) if e.contains("Elevated actions")));
        assert!(v.plugins.prompt.is_none() && v.plugins.busy.is_none());
    });
    assert!(cx.debug_bounds("Run once").is_none());
    assert_eq!(fixture.exec_requests.load(Ordering::SeqCst), 3);
    assert!(
        warning,
        "Truncated output needs a warning that Copy cannot recover omitted data"
    );
}

/// This exercises one reviewed, read-only request per dashboard. It verifies
/// the transport and user workflow, not the availability of any server tool.
#[gpui::test]
fn remaining_dashboards_over_ssh_execute_only_reviewed_reads(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let fixture = SshFixture::new();
    let (_, panel, cx) = ssh_plugins(cx, &fixture);
    cx.simulate_resize(size(px(1300.), px(1250.)));
    let execs = || fixture.exec_requests.load(Ordering::SeqCst);
    let vectors = [
        ("disk-usage", "plugin-card-disk-usage", "filesystems"),
        ("git-workspace", "plugin-card-git-workspace", "status"),
        ("system-logs", "plugin-card-system-logs", "recent"),
        (
            "network-inspector",
            "plugin-card-network-inspector",
            "sockets",
        ),
        ("systemd-services", "plugin-card-systemd-services", "list"),
        (
            "cron-scheduler",
            "plugin-card-cron-scheduler",
            "crontab-list",
        ),
        ("kubernetes-pods", "plugin-card-kubernetes-pods", "pods"),
        (
            "docker-containers",
            "plugin-card-docker-containers",
            "running-containers",
        ),
        ("redis-inspector", "plugin-card-redis-inspector", "info"),
        (
            "database-inspector",
            "plugin-card-database-inspector",
            "postgres-databases",
        ),
    ];
    for (index, (plugin, selector, action)) in vectors.into_iter().enumerate() {
        fill(cx, "plugin-search", plugin);
        click(cx, selector);
        click(cx, "Install");
        click(cx, "Grant and enable");
        click(cx, "Open dashboard");
        match plugin {
            "kubernetes-pods" => click(cx, "plugin-view-1"),
            "redis-inspector" => click(cx, "plugin-option-0"),
            _ => (),
        }
        click(cx, "Review action");
        assert_eq!(execs(), index, "{plugin} ran before review");
        assert!(cx.debug_bounds("Start monitoring").is_none());
        click(cx, "Run once");
        wait(cx, "dashboard-row-0");
        cx.read_entity(&panel, |p, _| {
            let result = p.plugins.result.as_ref().unwrap();
            assert_eq!(result.plugin_id, plugin);
            assert_eq!(result.action_id, action);
            assert!(result.output.contains("fixture"));
        });
        assert_eq!(execs(), index + 1);
        click(cx, "‹ Actions");
        click(cx, "‹ Catalog");
    }
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn database_profiles_from_plugin_store_are_local_and_password_never_prefills(
    cx: &mut TestAppContext,
) {
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    let (panel, cx) = setup(cx, &b);
    cx.simulate_resize(size(px(1200.), px(1050.)));
    fill(cx, "plugin-search", "database-inspector");
    click(cx, "plugin-card-database-inspector");
    click(cx, "Install");
    click(cx, "Grant and enable");
    click(cx, "Database profiles");
    click(cx, "New database profile");
    fill(cx, "db-field-0", "Fixture profile");
    fill(cx, "db-field-1", "127.0.0.1");
    fill(cx, "db-field-3", "tester");
    fill(cx, "db-field-4", "example");
    click(cx, "plugin-db-engine-1");
    click(cx, "plugin-db-secret-1");
    fill(cx, "db-field-5", " fixture-only 茶 ");
    click(cx, "Save database profile");
    wait(cx, "database-notice");
    cx.read_entity(&panel, |p, _| {
        assert!(
            matches!(p.plugins.db_profiles.notice, Some(Ok(_))),
            "Database fixture failed: {:?}",
            p.plugins.db_profiles.notice
        )
    });
    assert!(cx.debug_bounds("plugin-db-edit-0").is_some());
    let saved = &b.database_profiles().unwrap()[0];
    assert_eq!(saved.port, 3306);
    assert_eq!(saved.database.as_deref(), Some("example"));
    assert!(saved.has_password);
    click(cx, "plugin-db-edit-0");
    assert!(cx.debug_bounds("db-field-5").is_none());
    click(cx, "plugin-db-secret-1");
    fill(cx, "db-field-0", "Should not save");
    // Merely selecting Replace does not reveal the stored password or
    // permit an empty replacement to overwrite the ciphertext.
    click(cx, "Save database profile");
    wait(cx, "database-notice");
    assert_eq!(b.database_profiles().unwrap()[0].revision, saved.revision);
    click(cx, "Cancel edit");
    click(cx, "plugin-db-edit-0");
    fill(cx, "db-field-0", "Edited fixture");
    click(cx, "Save database profile");
    wait(cx, "plugin-db-edit-0");
    let current = &b.database_profiles().unwrap()[0];
    assert_eq!(current.name, "Edited fixture");
    assert!(current.has_password);
    click(cx, "plugin-db-remove-0");
    click(cx, "Cancel removal");
    assert_eq!(b.database_profiles().unwrap().len(), 1);
    click(cx, "plugin-db-remove-0");
    click(cx, "Remove profile");
    wait(cx, "database-notice");
    assert!(b.database_profiles().unwrap().is_empty());
}

#[gpui::test]
fn database_profile_password_and_removal_reviews_do_not_cross_windows(cx: &mut TestAppContext) {
    use crate::snapshot::Snapshot;
    use gpui::{MouseButton, point};
    use std::sync::atomic::Ordering;
    use vibeshell_native_core::{DatabaseCredential, DatabaseProfileInput, dbconn::DbEngine};

    let fixture = SshFixture::new();
    let profile = fixture
        .backend
        .save_database_profile(
            None,
            DatabaseProfileInput {
                name: "Fixture only".into(),
                engine: DbEngine::Postgres,
                host: "127.0.0.1".into(),
                port: String::new(),
                username: "fixture".into(),
                database: String::new(),
                credential: DatabaseCredential::Keep,
            },
        )
        .unwrap();
    let (workspace, panel, cx) = ssh_plugins(cx, &fixture);
    let (main, session) = cx.update(|w, cx| {
        workspace.update(cx, |view, cx| {
            // Enable tear-out without writing the user's saved layout.
            view.restore = Some(Snapshot {
                theme: "paper-white".into(),
                tabs: vec![],
                groups: vec![],
                detached: vec![],
                active: None,
            });
            view.owner = None;
            cx.notify();
            (w.window_handle(), view.current().unwrap().entity_id())
        })
    });
    cx.run_until_parked();
    fill(cx, "plugin-search", "database-inspector");
    click(cx, "plugin-card-database-inspector");
    click(cx, "Install");
    click(cx, "Grant and enable");
    click(cx, "Database profiles");
    click(cx, "plugin-db-edit-0");
    click(cx, "plugin-db-secret-1");
    fill(cx, "db-field-5", "not saved, dummy password");
    assert!(cx.debug_bounds("db-field-5").is_some());

    let tab = point(
        px(if cfg!(target_os = "macos") { 120. } else { 48. }),
        px(24.),
    );
    let outside = point(px(80.), px(-24.));
    let left = MouseButton::Left;
    cx.simulate_mouse_down(tab, left, Default::default());
    cx.simulate_mouse_up(outside, left, Default::default());
    cx.run_until_parked();
    let receiver = cx
        .windows()
        .into_iter()
        .find(|w| *w != main)
        .expect("tear-out opens a distinct window");
    let mut child = VisualTestContext::from_window(receiver, cx);
    child.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
        let root = window.root::<Workspace>().unwrap().unwrap();
        assert_eq!(root.read(cx).current().unwrap().entity_id(), session);
    });
    child.run_until_parked();
    assert!(child.debug_bounds("db-field-5").is_none());
    child.read_entity(&panel, |p, _| assert!(!p.plugins.db_profiles.open));

    click(&mut child, "Database profiles");
    click(&mut child, "plugin-db-remove-0");
    assert!(child.debug_bounds("Remove profile").is_some());
    assert!(
        child.simulate_close(),
        "native close returns the same session"
    );
    cx.run_until_parked();
    assert!(cx.debug_bounds("Remove profile").is_none());
    cx.read_entity(&workspace, |view, _| {
        assert!(view.detached.is_empty());
        assert_eq!(view.current().unwrap().entity_id(), session);
    });
    cx.read_entity(&panel, |p, _| assert!(!p.plugins.db_profiles.open));
    let rows = fixture.backend.database_profiles().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, profile.id);
    assert_eq!(rows[0].revision, profile.revision);
    assert!(!rows[0].has_password);
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

/// The real inspector UI consumes synthetic, already-received results.
/// There is no SSH connection and Run once is never invoked.
#[gpui::test]
fn database_result_grid_filters_pages_and_discloses_invalid_output(cx: &mut TestAppContext) {
    use std::time::Instant;
    let tmp = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(tmp.path()).unwrap();
    let (panel, cx) = setup(cx, &backend);
    cx.simulate_resize(size(px(1200.), px(1050.)));
    fill(cx, "plugin-search", "database-inspector");
    click(cx, "plugin-card-database-inspector");
    click(cx, "Install");
    click(cx, "Grant and enable");
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.plugins.target = Some(Target {
                id: "no-connection".into(),
                local: false,
                title: "Inert result fixture".into(),
            });
            cx.notify();
        });
    });
    cx.run_until_parked();
    click(cx, "Open dashboard");
    let index = cx.read_entity(&panel, |p, _| {
        let PluginEntry::Commands { actions } = &p.plugins.record().unwrap().manifest.entry else {
            panic!("not a command plugin")
        };
        actions
            .iter()
            .position(|a| a.id == "sqlite-query-csv")
            .unwrap()
    });
    cx.update(|w, cx| {
        panel.update(cx, move |p, cx| {
            p.pick_action(index, w, cx);
            cx.notify();
        })
    });
    cx.run_until_parked();
    let result = |cx: &mut VisualTestContext, text: String, truncated: bool| {
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                p.plugins
                    .accept_result(
                        PluginExecutionResult {
                            plugin_id: "database-inspector".into(),
                            action_id: "sqlite-query-csv".into(),
                            output: text,
                            truncated,
                            duration_ms: 0,
                        },
                        Instant::now(),
                    )
                    .unwrap();
                assert!(p.plugins.prompt.is_none() && p.plugins.busy.is_none());
                cx.notify();
            });
        });
        cx.run_until_parked();
    };
    let rows = (1..=22)
        .map(|i| format!("{i},fixture-{i:02}\n"))
        .collect::<String>();
    result(cx, format!("id,note\n{rows}"), false);
    assert!(cx.debug_bounds("query-cell-0-1").is_some());
    assert!(cx.debug_bounds("query-cell-1-0").is_some());
    assert!(cx.debug_bounds("query-cell-21-0").is_none());
    click(cx, "Next");
    assert!(cx.debug_bounds("query-cell-21-0").is_some());
    fill(cx, "dashboard-filter", "fixture-05");
    assert!(cx.debug_bounds("query-cell-5-1").is_some());
    assert!(cx.debug_bounds("query-cell-21-0").is_none());
    click(cx, "Raw mode");
    assert!(cx.debug_bounds("query-grid").is_none());
    click(cx, "Show dashboard");
    assert!(cx.debug_bounds("query-cell-5-1").is_some());
    result(cx, "id,note\n1,\"unfinished".into(), false);
    assert!(cx.debug_bounds("query-invalid").is_some());
    assert!(cx.debug_bounds("query-grid").is_none());
    result(cx, "id,note\n1,possibly partial".into(), true);
    assert!(cx.debug_bounds("query-truncated").is_some());
    assert!(cx.debug_bounds("query-cell-1-1").is_none());
    assert!(cx.debug_bounds("Copy output").is_some());
}

fn pin_status<'a>(
    cx: &'a mut TestAppContext,
    fixture: &SshFixture,
) -> (Entity<Workspace>, Entity<Panels>, &'a mut VisualTestContext) {
    let (workspace, _, cx) = ssh_plugins(cx, fixture);
    cx.update(|_, cx| {
        workspace.update(cx, |s, cx| {
            s.owner = None;
            cx.notify();
        })
    });
    cx.run_until_parked();
    click(cx, "plugin-card-server-performance");
    click(cx, "Install");
    click(cx, "Grant and enable");
    click(cx, "Preferences");
    click(cx, "plugin-interval-1");
    click(cx, "Save preferences");
    click(cx, "plugin-action-0");
    click(cx, "Open in tab");
    let panel = cx.read_entity(&workspace, |s, cx| {
        assert_eq!(s.page_order, vec![1, 2]);
        assert_eq!(s.active, Some(2));
        assert!(s.current().is_none());
        assert!(s.tabs[0].session.read(cx).panel.is_none());
        s.plugin_pages[&2].panel().unwrap().clone()
    });
    assert!(cx.debug_bounds("Dock below terminal").is_none());
    assert!(cx.debug_bounds("Review action").is_some());
    (workspace, panel, cx)
}

#[gpui::test]
fn quitting_an_active_monitor_reopens_only_its_bookmark(app: &mut TestAppContext) {
    use std::{sync::atomic::Ordering::SeqCst, time::Duration};
    let fixture = SshFixture::new();
    let b = &fixture.backend;
    let before = {
        let (workspace, panel, cx) = pin_status(app, &fixture);
        let bookmark = cx.read_entity(&workspace, |s, cx| s.snapshot(cx));
        click(cx, "Review action");
        click(cx, "Start monitoring");
        wait(cx, "performance-network-Total");
        cx.read_entity(&panel, |p, _| assert!(p.plugins.monitor.is_some()));
        assert_eq!(fixture.status_reads.load(SeqCst), 1);
        assert!(!cx.simulate_close());
        cx.run_until_parked();
        click(cx, "dialog-confirm-Quit");
        bookmark
    };
    let saved = crate::snapshot::load_from(b.profile_path(), Some(b)).unwrap();
    assert_eq!(saved.as_ref(), Some(&before));
    let (workspace, cx) =
        app.add_window_view(|w, cx| Workspace::new(Ok(b.clone()), None, Ok(saved), w, cx));
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    assert_eq!(fixture.auth.load(SeqCst), 1);
    click(cx, "dialog-confirm-Restore");
    wait(cx, "plugin-choose-2");
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    cx.read_entity(&workspace, |s, cx| {
        assert_eq!(s.snapshot(cx), before);
        assert!(s.plugin_pages[&2].panel().is_none());
    });
    assert!(cx.debug_bounds("Review action").is_none());
    assert!(cx.debug_bounds("Stop monitoring").is_none());
    assert_eq!(fixture.auth.load(SeqCst), 2);
    assert_eq!(fixture.status_reads.load(SeqCst), 1);
}

#[gpui::test]
fn pinned_plugin_split_move_and_close_revoke_background_reads(cx: &mut TestAppContext) {
    use gpui::{MouseButton, point};
    use std::{sync::atomic::Ordering, time::Duration};

    let fixture = SshFixture::new();
    let reads = || fixture.status_reads.load(Ordering::SeqCst);
    let (workspace, panel, cx) = pin_status(cx, &fixture);
    let drag = |cx: &mut VisualTestContext, to| {
        let tab = cx.debug_bounds("plugin-tab-2").unwrap().center();
        cx.simulate_mouse_down(tab, MouseButton::Left, Default::default());
        cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
        cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
        cx.run_until_parked();
    };
    let first = cx.debug_bounds("session-tab-1").unwrap();
    drag(cx, point(first.left() + px(8.), first.center().y));
    cx.read_entity(&workspace, |s, _| assert_eq!(s.page_order, vec![2, 1]));
    click(cx, "session-tab-1");
    let terminal = cx.debug_bounds("workspace-page-1").unwrap();
    drag(cx, point(terminal.right() - px(10.), terminal.center().y));
    cx.read_entity(&workspace, |s, cx| {
        assert_eq!(s.groups.len(), 1);
        assert_eq!(s.active, Some(2));
        let saved = s.snapshot(cx);
        assert_eq!(saved.groups, vec![s.groups[0].root().clone()]);
        assert_eq!(saved.active, Some(2));
        assert_eq!(saved.tabs.iter().map(|t| t.id).collect::<Vec<_>>(), [2, 1]);
        let plugin = saved.tabs[0].plugin.as_ref().unwrap();
        assert_eq!(plugin.id, "server-performance");
        assert_eq!(plugin.origin, Some(1));
    });
    assert_eq!(reads(), 0);
    click(cx, "Review action");
    click(cx, "Start monitoring");
    wait(cx, "performance-network-Total");
    click(cx, "session-tab-1");
    cx.executor().advance_clock(Duration::from_secs(7));
    cx.run_until_parked();
    assert_eq!(reads(), 1);
    cx.read_entity(&panel, |p, _| assert!(p.plugins.monitor.is_none()));
    click(cx, "plugin-tab-2");
    click(cx, "Review action");
    let main = cx.update(|w, _| w.window_handle());
    drag(cx, point(px(190.), px(-25.)));
    let receiver = cx.windows().into_iter().find(|w| *w != main).unwrap();
    let mut child = VisualTestContext::from_window(receiver, cx);
    child.update(|w, cx| {
        w.simulate_next_frame(cx);
        w.draw(cx).clear(cx);
        let root = w.root::<Workspace>().unwrap().unwrap();
        assert_eq!(root.read(cx).plugin_pages[&2].panel(), Some(&panel));
    });
    child.run_until_parked();
    assert!(child.debug_bounds("Run once").is_none());
    click(&mut child, "Review action");
    click(&mut child, "Start monitoring");
    wait(&mut child, "performance-network-Total");
    assert!(child.simulate_close());
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(7));
    cx.run_until_parked();
    assert_eq!(reads(), 2);
    cx.read_entity(&workspace, |s, _| {
        assert!(s.detached.is_empty());
        assert_eq!(s.plugin_pages[&2].panel(), Some(&panel));
        assert_eq!(s.active, Some(2));
    });
    click(cx, "toolbar-Close plugin");
    cx.read_entity(&workspace, |s, _| {
        assert!(s.plugin_pages.is_empty());
        assert_eq!(s.active, Some(1));
    });
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn pinned_plugin_deduplicates_and_never_follows_a_second_login(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let fixture = SshFixture::new();
    let (workspace, panel, cx) = pin_status(cx, &fixture);
    click(cx, "session-tab-1");
    crate::ui_tests::open_more(cx);
    click(cx, "plugin-toolbar");
    click(cx, "plugin-card-server-performance");
    click(cx, "Open in tab");
    cx.read_entity(&workspace, |s, _| {
        assert_eq!(s.active, Some(2));
        assert_eq!(s.plugin_pages.len(), 1);
    });
    cx.update(|w, cx| {
        workspace.update(cx, |s, cx| {
            s.launch(
                "Another login".into(),
                TerminalTarget::Saved(fixture.profile.id.clone()),
                w,
                cx,
            )
        })
    });
    cx.run_until_parked();
    wait(cx, "active-ssh-connected");
    cx.read_entity(&workspace, |s, cx| {
        let original = &s.tabs[0].session.read(cx).connected;
        let next = &s.tabs[1].session.read(cx).connected;
        assert!(next.is_some() && original != next);
        assert_eq!(
            panel.read(cx).plugins.target.as_ref().map(|t| &t.id),
            original.as_ref()
        );
    });
    click(cx, "plugin-tab-2");
    click(cx, "toolbar-Files");
    cx.read_entity(&workspace, |s, cx| {
        assert_eq!(s.active, Some(1));
        assert!(s.tabs[0].session.read(cx).panel == Some(panels::Page::Files));
        assert!(s.tabs[1].session.read(cx).panel.is_none());
    });
    click(cx, "plugin-tab-2");
    click(cx, "Review action");
    cx.update(|w, cx| {
        workspace.update(cx, |s, cx| {
            s.ask_close(1, w, cx);
            s.confirm_close(1, w, cx);
        })
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |p, _| {
        assert!(p.plugins.target.is_none() && p.plugins.prompt.is_none());
    });
    assert!(cx.debug_bounds("Run once").is_none());
    assert!(cx.debug_bounds("Review action").is_none());
    assert!(cx.debug_bounds("toolbar-Files").is_none());
    click(cx, "toolbar-Performance monitor");
    cx.read_entity(&workspace, |s, cx| {
        assert_eq!(s.active, Some(2));
        assert!(s.tabs[0].session.read(cx).panel.is_none());
    });
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.status_reads.load(Ordering::SeqCst), 0);
}

mod catalog;

#[gpui::test]
fn chrome_performance_shortcut_never_starts_a_monitor(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let f = SshFixture::new();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (ws, cx) =
        cx.add_window_view(|w, cx| Workspace::new(Ok(f.backend.clone()), None, Ok(None), w, cx));
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.launch(
                f.profile.name.clone(),
                TerminalTarget::Saved(f.profile.id.clone()),
                w,
                cx,
            )
        })
    });
    wait(cx, "trust-and-connect");
    click(cx, "trust-and-connect");
    crate::ui_tests::wait_for_ssh(cx);
    click(cx, "toolbar-Performance monitor");
    assert!(cx.debug_bounds("Install").is_some());
    click(cx, "Install");
    click(cx, "Grant and enable");
    click(cx, "Close");
    click(cx, "toolbar-Performance monitor");
    assert!(cx.debug_bounds("performance-dock").is_some());
    assert!(cx.debug_bounds("Review action").is_some());
    click(cx, "toolbar-Performance monitor");
    assert!(cx.debug_bounds("performance-dock").is_none());
    assert_eq!(f.status_reads.load(Ordering::SeqCst), 0);
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
}
