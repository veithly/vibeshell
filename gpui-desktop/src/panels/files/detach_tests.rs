//! GPUI test-platform pointer and text input over a real SSH/SFTP loopback.
//! This checks session ownership, not the native compositor or system IME.
use super::*;
use gpui::point;
use std::sync::atomic::Ordering;

#[gpui::test]
fn dirty_inline_editor_follows_live_ssh_on_cancel_tearout_and_return(cx: &mut TestAppContext) {
    const ORIGINAL: &str = "original 文本";
    const MARKER: &str = "unsaved 草稿";
    let fixture = SshFixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("test.txt");
    fs::write(&source, ORIGINAL).unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(crate::terminal::PreferenceStore(Ok(tmp.path().to_owned())));
        cx.set_global(Theme("paper-white".into()));
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        let mut ws = Workspace::new(Ok(fixture.backend.clone()), None, Ok(None), window, cx);
        // Suppress layout persistence in a workspace that can still detach tabs.
        ws.restore = Some(Snapshot {
            theme: "paper-white".into(),
            tabs: vec![],
            groups: vec![],
            detached: vec![],
            active: None,
        });
        ws
    });
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.update(|window, cx| {
        workspace.update(cx, |w, cx| {
            w.launch(
                fixture.profile.name.clone(),
                Target::Saved(fixture.profile.id.clone()),
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();
    click(cx, "trust-and-connect");
    let session = cx.read_entity(&workspace, |w, _| w.current().unwrap().clone());
    wait(cx, |cx| {
        cx.read_entity(&session, |s, _| s.connected.is_some())
    });
    let (connected, terminal, panel) = cx.read_entity(&session, |s, _| {
        (s.connected.clone(), s.terminal.clone(), s.panels.clone())
    });
    click(cx, "toolbar-Files");
    click(cx, "Upload");
    cx.simulate_path_prompt_response(|_| Some(vec![source]));
    cx.run_until_parked();
    click(cx, "Confirm upload");
    wait(cx, |cx| {
        cx.read_entity(&panel, |p, _| p.files.ready() && p.files.entries.len() == 1)
    });
    click(cx, "files-row-0");
    click(cx, "Edit");
    wait(cx, |cx| cx.debug_bounds("Back to files").is_some());
    cx.simulate_input(MARKER);
    cx.run_until_parked();
    let draft = cx.read_entity(&panel, |p, cx| {
        let d = p.files.document.as_ref().unwrap();
        let text = d.editor.as_ref().unwrap().read(cx).value().to_string();
        assert!(text.contains(MARKER) && text.contains(ORIGINAL));
        text
    });
    let check_live = |cx: &mut VisualTestContext, ws: &Entity<Workspace>, probe: &str| {
        cx.read_entity(ws, |w, cx| {
            assert_eq!(w.current().unwrap(), &session);
            let s = session.read(cx);
            assert!(!s.ended);
            assert_eq!(s.connected, connected);
            assert_eq!(s.terminal, terminal);
            assert_eq!(s.panels, panel);
            let files = &panel.read(cx).files;
            assert!(files.dirty());
            let doc = files.document.as_ref().unwrap();
            assert_eq!(doc.original, ORIGINAL);
            assert_eq!(
                doc.editor.as_ref().unwrap().read(cx).value().as_ref(),
                draft
            );
        });
        assert!(cx.debug_bounds("Save").is_some());
        cx.simulate_click(point(px(100.), px(220.)), Default::default());
        cx.simulate_input(probe);
        wait(cx, |cx| {
            cx.read_entity(&terminal, |term, _| {
                let text = term.visible_text_for_test();
                assert!(!text.contains(MARKER));
                text.contains(probe)
            })
        });
        assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    };
    check_live(cx, &workspace, "pre0");

    let main = cx.update(|window, _| window.window_handle());
    let tab = point(
        px(if cfg!(target_os = "macos") { 120. } else { 48. }),
        px(24.),
    );
    let outside = point(px(60.), px(-22.));
    let drag = |cx: &mut VisualTestContext, cancel: bool| {
        cx.simulate_mouse_down(tab, MouseButton::Left, Default::default());
        cx.simulate_mouse_move(outside, MouseButton::Left, Default::default());
        cx.read_entity(&workspace, |w, _| assert!(w.dock.active()));
        if cancel {
            cx.simulate_keystrokes("escape");
        }
        cx.simulate_mouse_up(outside, MouseButton::Left, Default::default());
        cx.run_until_parked();
    };
    drag(cx, true);
    assert_eq!(cx.windows().len(), 1);
    check_live(cx, &workspace, "esc1");
    drag(cx, false);
    let receiver = cx.windows().into_iter().find(|w| *w != main).unwrap();
    let mut child = VisualTestContext::from_window(receiver, cx);
    child.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    child.run_until_parked();
    let detached = child.update(|window, _| window.root::<Workspace>().unwrap().unwrap());
    cx.read_entity(&workspace, |w, _| assert!(w.tabs.is_empty()));
    check_live(&mut child, &detached, "out2");
    click(&mut child, "toolbar-Return to main window");
    cx.run_until_parked();
    assert!(!cx.windows().contains(&receiver));
    check_live(cx, &workspace, "back3");

    // Re-read through SFTP, not the original local file or the editor baseline.
    click(cx, "Back to files");
    click(cx, "Discard");
    click(cx, "files-row-0");
    click(cx, "Edit");
    wait(cx, |cx| cx.debug_bounds("Back to files").is_some());
    cx.read_entity(&panel, |p, cx| {
        assert!(!p.files.dirty());
        let d = p.files.document.as_ref().unwrap();
        assert_eq!(
            d.editor.as_ref().unwrap().read(cx).value().as_ref(),
            ORIGINAL
        );
    });
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
}
