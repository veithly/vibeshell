//! GPUI dispatch through actual toolbar and card bounds. No live sessions,
//! real user configuration, shell, system metrics or network are used.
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
