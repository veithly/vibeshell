//! Only the temporary profile database, GPUI clipboard and echo-only loopback.
use super::*;
use crate::{Theme, panels};
use gpui::{TestAppContext, VisualTestContext, size};
use std::time::{Duration, Instant};
use vibeshell_native_core::{SshFixture, Target};

#[track_caller]
fn wait(cx: &mut VisualTestContext, mut ready: impl FnMut(&mut VisualTestContext) -> bool) {
    let start = Instant::now();
    while !ready(cx) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timeout waiting for snippets"
        );
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(32));
        cx.run_until_parked();
    }
}
#[track_caller]
fn click(cx: &mut VisualTestContext, id: &'static str) {
    wait(cx, |cx| cx.debug_bounds(id).is_some());
    let rect = cx.debug_bounds(id).unwrap();
    assert!(rect.size.width > px(0.) && rect.size.height > px(0.));
    cx.simulate_click(rect.center(), Default::default());
    cx.run_until_parked();
}
fn setup<'a>(
    cx: &'a mut TestAppContext,
    b: &Backend,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (ws, cx) = cx.add_window_view(|w, cx| {
        Workspace::new(Ok(b.clone()), Some(cx.weak_entity()), Ok(None), w, cx)
    });
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    (ws, cx)
}

#[gpui::test]
fn snippets_from_toolbar_without_a_terminal(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::open_at(tmp.path()).unwrap();
    let db = b.database();
    let (_, cx) = setup(cx, &b);
    click(cx, "toolbar-Snippets");
    click(cx, "Add snippet");
    for (id, text) in [
        ("snippet-Name", "Example"),
        ("snippet-command", "fixture text"),
        ("snippet-Category", "Demo"),
        ("snippet-Tags (comma)", "one, two"),
    ] {
        click(cx, id);
        cx.simulate_input(text);
        cx.run_until_parked();
    }
    click(cx, "Save snippet");
    let mut saved = db.snippet_list(None).unwrap().remove(0);
    assert_eq!(saved.name, "Example");
    assert_eq!(saved.command, "fixture text");
    assert_eq!(saved.tags, ["one", "two"]);
    assert!(cx.debug_bounds("snippet-review-0").is_none());
    click(cx, "snippet-category-0");
    click(cx, "snippet-copy-0");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("fixture text")
    );
    click(cx, "snippet-edit-0");
    click(cx, "snippet-Description");
    cx.simulate_input("new description");
    click(cx, "Save snippet");
    let fresh = db.snippet_list(None).unwrap().remove(0);
    assert_eq!(fresh.description, "new description");
    assert_eq!(fresh.id, saved.id);
    assert!(db.snippet_update_reviewed(&saved, Some(&saved)).is_err());
    assert!(db.snippet_delete_reviewed(&saved.id, Some(&saved)).is_err());
    click(cx, "snippet-Search");
    cx.simulate_input("missing");
    cx.run_until_parked();
    assert!(cx.debug_bounds("snippet-copy-0").is_none());
    click(cx, "Close");
    click(cx, "toolbar-Snippets");
    click(cx, "snippet-delete-0");
    click(cx, "Cancel");
    assert_eq!(db.snippet_list(None).unwrap().len(), 1);
    click(cx, "snippet-delete-0");
    saved.command = "updated elsewhere".into();
    db.snippet_update(&saved).unwrap();
    click(cx, "Delete snippet");
    assert_eq!(
        db.snippet_list(None).unwrap()[0].command,
        "updated elsewhere"
    );
    click(cx, "Refresh");
    click(cx, "snippet-delete-0");
    click(cx, "Delete snippet");
    assert!(db.snippet_list(None).unwrap().is_empty());
}

#[gpui::test]
fn reviewed_insert_requires_the_same_live_tab_and_current_record(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    let db = f.backend.database();
    let mut snippet = CommandSnippet {
        id: String::new(),
        name: "Test".into(),
        command: "marker-A".into(),
        category: String::new(),
        description: String::new(),
        tags: vec![],
        created_at: 0,
        updated_at: 0,
    };
    db.snippet_add(&mut snippet).unwrap();
    let (ws, cx) = setup(cx, &f.backend);
    let launch = |cx: &mut VisualTestContext| {
        cx.update(|w, cx| {
            ws.update(cx, |view, cx| {
                view.launch(
                    f.profile.name.clone(),
                    Target::Saved(f.profile.id.clone()),
                    w,
                    cx,
                )
            })
        });
        cx.run_until_parked();
    };
    launch(cx);
    click(cx, "trust-and-connect");
    wait(cx, |cx| cx.debug_bounds("toolbar-SSH Tunnels").is_some());
    let first = cx.read_entity(&ws, |w, _| w.active.unwrap());
    let panel = cx.read_entity(&ws, |w, cx| w.current().unwrap().read(cx).panels.clone());
    click(cx, "toolbar-Snippets");
    click(cx, "snippet-review-0");
    assert!(cx.debug_bounds("Insert text").is_some());
    launch(cx);
    wait(cx, |cx| cx.debug_bounds("toolbar-SSH Tunnels").is_some());
    cx.read_entity(&panel, |p, _| assert!(p.snippets.review.is_none()));
    cx.update(|win, cx| ws.update(cx, |w, cx| w.activate(first, win, cx)));
    cx.run_until_parked();
    click(cx, "snippet-review-0");
    snippet.command = "changed externally".into();
    db.snippet_update(&snippet).unwrap();
    click(cx, "Insert text");
    cx.read_entity(&panel, |p, _| {
        assert!(p.snippets.notice.as_ref().unwrap().contains("changed"))
    });
    snippet.command = "multi\nline".into();
    db.snippet_update(&snippet).unwrap();
    click(cx, "Refresh");
    click(cx, "snippet-review-0");
    click(cx, "Insert text");
    cx.read_entity(&panel, |p, _| {
        assert!(
            p.snippets
                .notice
                .as_ref()
                .unwrap()
                .contains("single printable line")
        )
    });
    snippet.command = "marker-B".into();
    db.snippet_update(&snippet).unwrap();
    click(cx, "Refresh");
    click(cx, "snippet-review-0");
    click(cx, "Insert text");
    let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    wait(cx, |cx| {
        cx.read_entity(&session, |s, cx| {
            s.terminal
                .read(cx)
                .visible_text_for_test()
                .contains("marker-B")
        })
    });
    cx.read_entity(&session, |s, cx| {
        assert!(s.panel.is_none());
        let text = s.terminal.read(cx).visible_text_for_test();
        assert!(
            !text.contains("marker-A")
                && !text.contains("changed externally")
                && !text.contains("multi")
        );
        assert_eq!(text.matches("marker-B").count(), 1);
    });
    click(cx, "toolbar-Snippets");
    click(cx, "snippet-review-0");
    session.update(cx, |s, cx| s.stop_agent_for_handoff(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("Insert text").is_none());
    cx.read_entity(&panel, |p, _| {
        assert!(p.snippets.review.is_none() && p.snippets.target.is_none())
    });
    click(cx, "toolbar-Snippets");
    click(cx, "snippet-review-0");
    cx.read_entity(&session, |s, _| s.disconnect_for_test());
    wait(cx, |cx| cx.read_entity(&session, |s, _| s.ended));
    cx.read_entity(&panel, |p, _| {
        assert!(p.snippets.review.is_none() && p.snippets.target.is_none())
    });
    assert!(cx.debug_bounds("Insert text").is_none());
}
