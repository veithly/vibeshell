//! Real GPUI controls + isolated local profiles + fixed protocol peers only.
use super::*;
use crate::panels::plugins::tests::{click, fill, setup, wait};
use gpui::{TestAppContext, VisualTestContext, px, size};
use vibeshell_native_core::{Backend, DatabaseCredential, DatabaseProfileInput};
mod wire;
use wire::{DUMMY, Peer};

fn profile(port: u16) -> DatabaseProfileInput {
    DatabaseProfileInput {
        name: "Reporting".into(),
        engine: DbEngine::Postgres,
        host: "127.0.0.1".into(),
        port: port.to_string(),
        database: "sample".into(),
        username: "fixture".into(),
        credential: DatabaseCredential::replace(DUMMY.into()),
    }
}

fn open(cx: &mut VisualTestContext) {
    fill(cx, "plugin-search", "database-inspector");
    click(cx, "plugin-card-database-inspector");
    assert!(cx.debug_bounds("Install").is_some());
    click(cx, "Database profiles");
}

fn success(panel: &Entity<Panels>, cx: &mut VisualTestContext, version: &str) {
    wait(cx, "database-notice");
    cx.read_entity(panel, |p, _| {
        let notice = p.plugins.db_profiles.notice.as_ref().unwrap();
        assert!(
            notice
                .as_ref()
                .is_ok_and(|m| m.contains(version) && (m.contains("ms") || m.contains("毫秒"))),
            "expected version and latency; failure category: {:?}",
            notice.as_ref().err()
        );
    });
}

fn result(panel: &Entity<Panels>, cx: &mut VisualTestContext, check: impl FnOnce(&Grid)) {
    wait(cx, "db-result-grid");
    cx.read_entity(panel, |p, _| {
        let c = p.plugins.db_profiles.console.as_ref().unwrap();
        check(c.result.as_ref().unwrap());
    });
}

fn workflow(cx: &mut TestAppContext, engine: DbEngine) {
    // A real OS socket and the production Tokio worker wake this scheduler.
    cx.executor().allow_parking();
    let peer = Peer::start(engine);
    let root = tempfile::tempdir().unwrap();
    let b = Backend::open_at(root.path()).unwrap();
    let (panel, cx) = setup(cx, &b);
    cx.simulate_resize(size(px(1200.), px(1050.)));
    open(cx);
    click(cx, "New database profile");
    if engine == DbEngine::Mysql {
        click(cx, "plugin-db-engine-1");
    }
    fill(cx, "db-field-0", "Reporting");
    fill(cx, "db-field-1", "127.0.0.1");
    fill(cx, "db-field-2", &peer.port.to_string());
    fill(cx, "db-field-3", "fixture");
    fill(cx, "db-field-4", "sample");
    click(cx, "plugin-db-secret-1");
    fill(cx, "db-field-5", DUMMY);
    assert_eq!(peer.count(), 0);
    let version = if engine == DbEngine::Mysql {
        "8.0.36"
    } else {
        "16.2"
    };
    click(cx, "Test connection");
    success(&panel, cx, version);
    assert!(b.database_profiles().unwrap().is_empty());
    click(cx, "Save database profile");
    wait(cx, "plugin-db-console-0");
    let row = b.database_profiles().unwrap().pop().unwrap();
    assert!(row.has_password && row.engine == engine);
    click(cx, "plugin-db-console-0");
    assert_eq!(peer.count(), 1);
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    click(cx, "Test connection");
    success(&panel, cx, version);
    click(cx, "Databases");
    wait(cx, "db-name-0");
    click(cx, "db-name-0");
    wait(cx, "db-table-0");
    click(cx, "db-table-0");
    assert_eq!(peer.count(), 4, "selecting a table must not run a query");
    click(cx, "Data");
    result(&panel, cx, |g| {
        assert!(g.rows.len() == 100 && g.more);
        assert_eq!(g.cell(99, 0), Some("100"));
        assert_eq!(g.cell(0, 2), None);
    });
    assert!(cx.debug_bounds("db-cell-0-2").is_some());
    assert!(cx.debug_bounds("Previous page").is_none());
    click(cx, "Next page");
    result(&panel, cx, |g| {
        assert!(g.rows.len() == 2 && !g.more && g.cell(0, 0) == Some("101"))
    });
    assert!(cx.debug_bounds("Next page").is_none());
    click(cx, "Previous page");
    result(&panel, cx, |g| assert_eq!(g.rows.len(), 100));
    click(cx, "Structure");
    result(&panel, cx, |g| assert_eq!(g.cell(2, 2), Some("YES")));
    click(cx, "SQL");
    fill(cx, "db-sql-editor", "SELECT 42; SELECT 43");
    click(cx, "Review SQL");
    assert!(cx.debug_bounds("Run SQL once").is_none());
    fill(cx, "db-sql-editor", "SELECT 42");
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("db-reviewed-sql").is_some());
    click(cx, "Edit SQL");
    assert_eq!(peer.count(), 8);
    click(cx, "Review SQL");
    click(cx, "Run SQL once");
    result(&panel, cx, |g| assert!(g.more && g.rows.len() == 500));
    assert!(cx.debug_bounds("db-truncated").is_some());
    assert!(cx.debug_bounds("Run SQL once").is_none());
    fill(cx, "db-sql-editor", "SELECT 43");
    click(cx, "Review SQL");
    click(cx, "Run SQL once");
    wait(cx, "db-result-summary");
    cx.read_entity(&panel, |p, _| {
        assert_eq!(
            p.plugins
                .db_profiles
                .console
                .as_ref()
                .unwrap()
                .result
                .as_ref()
                .unwrap()
                .affected,
            Some(3)
        )
    });
    fill(cx, "db-sql-editor", "SELECT 45");
    click(cx, "Review SQL");
    click(cx, "Run SQL once");
    wait(cx, "database-notice");
    cx.read_entity(&panel, |p, cx| {
        let msg = p
            .plugins
            .db_profiles
            .notice
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap_err();
        assert_eq!(*msg, error(Failure::Query, cx));
    });
    // Collapsing the database drops the old endpoint's editor and history.
    click(cx, "db-name-0");
    click(cx, "SQL");
    cx.read_entity(&panel, |p, cx| {
        let c = p.plugins.db_profiles.console.as_ref().unwrap();
        assert!(c.database.is_none() && c.result.is_none() && c.editor.read(cx).value().is_empty());
    });
    assert_eq!(peer.count(), 11);
    assert!(
        b.plugins()
            .unwrap()
            .iter()
            .all(|r| r.manifest.id != "database-inspector" || !r.installed)
    );
}

#[gpui::test]
fn postgres_console_from_uninstalled_inspector(cx: &mut TestAppContext) {
    workflow(cx, DbEngine::Postgres);
}

#[gpui::test]
fn mysql_console_from_uninstalled_inspector(cx: &mut TestAppContext) {
    workflow(cx, DbEngine::Mysql);
}

#[gpui::test]
fn stale_review_and_late_reply_are_discarded(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let peer = Peer::start(DbEngine::Postgres);
    let root = tempfile::tempdir().unwrap();
    let b = Backend::open_at(root.path()).unwrap();
    let saved = b.save_database_profile(None, profile(peer.port)).unwrap();
    let (panel, cx) = setup(cx, &b);
    open(cx);
    click(cx, "plugin-db-console-0");
    click(cx, "SQL");
    fill(cx, "db-sql-editor", "SELECT 42");
    click(cx, "Review SQL");
    b.save_database_profile(Some((&saved.id, saved.revision)), profile(peer.port))
        .unwrap();
    click(cx, "Run SQL once");
    wait(cx, "plugin-db-console-0");
    assert_eq!(peer.count(), 0);
    click(cx, "plugin-db-console-0");
    click(cx, "SQL");
    fill(cx, "db-sql-editor", "SELECT 44");
    click(cx, "Review SQL");
    click(cx, "Run SQL once");
    peer.await_hold();
    click(cx, "Stop waiting");
    peer.release();
    click(cx, "Review SQL");
    click(cx, "Run SQL once");
    peer.await_hold();
    click(cx, "‹ Profiles");
    peer.release();
    click(cx, "plugin-db-console-0");
    click(cx, "Test connection");
    success(&panel, cx, "16.2");
    click(cx, "SQL");
    fill(cx, "db-sql-editor", "SELECT 42");
    click(cx, "Review SQL");
    let updated = b.database_profiles().unwrap().pop().unwrap();
    b.save_database_profile(Some((&updated.id, updated.revision)), profile(peer.port))
        .unwrap();
    cx.update(|_, cx| cx.set_global(ProfilesChanged));
    cx.run_until_parked();
    assert!(cx.debug_bounds("Run SQL once").is_none());
    click(cx, "plugin-db-console-0");
    click(cx, "SQL");
    fill(cx, "db-sql-editor", "SELECT 42");
    click(cx, "Review SQL");
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    cx.update(|w, _| assert!(w.is_window_active()));
    assert!(cx.debug_bounds("Run SQL once").is_some());
    cx.deactivate_window();
    cx.run_until_parked();
    cx.read_entity(&panel, |p, _| assert!(!p.plugins.db_profiles.open));
    assert_eq!(peer.count(), 3);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires Metal/Vulkan and an empty private VS_FILE_FRAMES directory"]
fn capture_database_console() {
    use crate::{Theme, i18n::Language, panels, terminal::Preferences, visual_tests};
    use std::{
        path::PathBuf,
        time::{Duration, Instant},
    };
    let out = PathBuf::from(std::env::var_os("VS_FILE_FRAMES").unwrap());
    assert!(std::fs::read_dir(&out).unwrap().next().is_none());
    let peer = Peer::start(DbEngine::Postgres);
    let root = tempfile::tempdir().unwrap();
    let b = Backend::open_at(root.path()).unwrap();
    let saved = b.save_database_profile(None, profile(peer.port)).unwrap();
    let mut cx = visual_tests::context();
    cx.allow_parking();
    for (w, h) in [(800u32, 600u32), (1200, 800)] {
        for (language, locale) in [(Language::En, "en"), (Language::Zh, "zh")] {
            for theme in ["ink-black", "paper-white"] {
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
                    .open_window(size(px(w as f32), px(h as f32)), |window, cx| {
                        cx.new(|cx| {
                            let mut p = Panels::new(cx);
                            p.show(panels::Page::Plugins, theme, cx);
                            p.set_plugins(&Ok(b.clone()), None);
                            p.plugins.standalone = true;
                            p.open_database_profiles();
                            p.plugins.db_profiles.console =
                                Some(Console::new(saved.clone(), window, cx));
                            p
                        })
                    })
                    .unwrap();
                cx.simulate_window_scale_factor_change(view.into(), 1.);
                let table = Table {
                    schema: Some("public".into()),
                    name: "orders".into(),
                };
                for step in 0..6 {
                    view.update(&mut cx, |p, w, cx| {
                        match step {
                            0 => p.database_read(Operation::Test, cx),
                            1 => p.browse_databases(w, cx),
                            2 => p.select_database("sample".into(), w, cx),
                            3 => {
                                p.select_table(table.clone(), cx);
                                p.database_read(Operation::Page(table.clone(), 0), cx);
                            }
                            4 => p.database_read(Operation::Columns(table.clone()), cx),
                            _ => {
                                p.show_sql(w, cx);
                                let c = p.plugins.db_profiles.console.as_ref().unwrap();
                                c.editor.update(cx, |s, cx| s.set_value("SELECT 42", w, cx));
                            }
                        }
                        cx.notify();
                    })
                    .unwrap();
                    let start = Instant::now();
                    loop {
                        cx.run_until_parked();
                        let ready = view
                            .update(&mut cx, |p, _, _| {
                                let d = &p.plugins.db_profiles;
                                assert!(!matches!(d.notice, Some(Err(_))));
                                d.pending.is_none()
                            })
                            .unwrap();
                        if ready {
                            break;
                        }
                        assert!(start.elapsed() < Duration::from_secs(10));
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    if step >= 3 {
                        let name = ["data", "structure", "sql"][step - 3];
                        visual_tests::capture(
                            &mut cx,
                            view.into(),
                            &out,
                            &format!("{w}-{locale}-{theme}-{name}"),
                            (w, h),
                        );
                    }
                }
            }
        }
    }
    assert_eq!(peer.count(), 40);
}

fn sql_gesture(cx: &mut VisualTestContext, panel: &Entity<Panels>, peer: &Peer) {
    use gpui::{KeyDownEvent, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent};
    let before = peer.count();
    click(cx, "SQL");
    fill(cx, "db-sql-editor", "SELECT 42");
    let first = cx.debug_bounds("Review SQL").unwrap();
    click(cx, "Review SQL");
    let confirm = cx.debug_bounds("Run SQL once").unwrap();
    let shared = first.intersect(&confirm);
    assert!(
        shared.size.width <= px(0.) || shared.size.height <= px(0.),
        "buttons overlap: {first:?} {confirm:?}"
    );
    eprintln!("review {first:?} confirm {confirm:?}");
    for (position, down, up) in [
        (first.center(), 2, 2),
        (confirm.center(), 2, 2),
        (confirm.center(), 3, 3),
        (confirm.center(), 2, 1),
        (confirm.center(), 1, 2),
    ] {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count: down,
            ..Default::default()
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count: up,
            ..Default::default()
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("Run SQL once").is_some());
    }
    // Replacing a review while a mouse button is down must invalidate the
    // unfinished gesture even if the text and release position are unchanged.
    cx.simulate_mouse_down(confirm.center(), MouseButton::Left, Default::default());
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.plugins.db_profiles.console.as_mut().unwrap().review = None;
            p.review_sql(cx);
        })
    });
    cx.run_until_parked();
    cx.simulate_mouse_up(confirm.center(), MouseButton::Left, Default::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("Run SQL once").is_some());
    let focus_confirm = |cx: &mut VisualTestContext| {
        cx.update(|w, cx| {
            let button = panel
                .read(cx)
                .plugins
                .db_profiles
                .console
                .as_ref()
                .unwrap()
                .review
                .as_ref()
                .unwrap()
                .confirm
                .clone();
            button.focus(w, cx);
        });
        cx.run_until_parked();
    };
    focus_confirm(cx);
    for (key, starts_here) in [
        ("enter", false),
        ("space", false),
        ("enter", true),
        ("space", true),
    ] {
        let keystroke = Keystroke::parse(key).unwrap();
        if starts_here {
            cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
        }
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: true,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.run_until_parked();
        assert!(cx.debug_bounds("Run SQL once").is_some());
    }
    assert_eq!(peer.count(), before);
    click(cx, "Edit SQL");
    click(cx, "Review SQL");
    if before % 2 == 0 {
        click(cx, "Run SQL once");
    } else {
        focus_confirm(cx);
        let keystroke = Keystroke::parse("enter").unwrap();
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.run_until_parked();
    }
    result(panel, cx, |g| assert_eq!(g.rows.len(), 500));
    assert_eq!(peer.count(), before + 1);
}

#[gpui::test]
fn sql_confirmation_needs_its_own_gesture(cx: &mut TestAppContext) {
    use crate::{Theme, i18n::Language, panels, terminal::Preferences};
    cx.executor().allow_parking();
    let peer = Peer::start(DbEngine::Postgres);
    let root = tempfile::tempdir().unwrap();
    let b = Backend::open_at(root.path()).unwrap();
    let saved = b.save_database_profile(None, profile(peer.port)).unwrap();
    let mut app = cx.clone();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences::default());
    });
    let (panel, cx) = cx.add_window_view(|w, cx| {
        let mut p = Panels::new(cx);
        p.show(panels::Page::Plugins, "paper-white", cx);
        p.set_plugins(&Ok(b.clone()), None);
        p.open_database_profiles();
        p.plugins.db_profiles.console = Some(Console::new(saved.clone(), w, cx));
        p
    });
    for (language, theme) in [(Language::En, "paper-white"), (Language::Zh, "ink-black")] {
        cx.update(|_, cx| {
            cx.set_global(Theme(theme.into()));
            cx.set_global(Preferences {
                language,
                ..Default::default()
            });
        });
        for (w, h) in [(383., 490.), (500., 600.)] {
            cx.simulate_resize(size(px(w), px(h)));
            cx.run_until_parked();
            sql_gesture(cx, &panel, &peer);
        }
    }
    let (workspace_panel, window) = setup(&mut app, &b);
    open(window);
    click(window, "plugin-db-console-0");
    window.simulate_resize(size(px(800.), px(600.)));
    window.run_until_parked();
    click(window, "Database profiles");
    for (language, theme) in [(Language::En, "ink-black"), (Language::Zh, "paper-white")] {
        window.update(|_, cx| {
            cx.set_global(Theme(theme.into()));
            cx.set_global(Preferences {
                language,
                ..Default::default()
            });
        });
        window.run_until_parked();
        assert!(window.debug_bounds("db-profile-0").is_none());
        sql_gesture(window, &workspace_panel, &peer);
    }
    assert_eq!(peer.count(), 6);
}
