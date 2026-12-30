//! Real loopback reads and GPUI window lifetimes. Keep the source handles
//! alive deliberately: removing a view and destroying an entity can differ.
use super::*;
use gpui::WindowVisibility::{Hidden, Visible};

fn split(cx: &mut VisualTestContext) -> (Entity<Workspace>, VisualTestContext) {
    let main = cx.update(|w, _| w.window_handle());
    crate::ui_tests::open_workspace_tools(cx);
    click(cx, "toolbar-Open in a separate window");
    let handle = cx.windows().into_iter().find(|h| *h != main).unwrap();
    let mut child = VisualTestContext::from_window(handle, cx);
    let ws = child.update(|w, cx| {
        w.simulate_next_frame(cx);
        w.draw(cx).clear(cx);
        w.root::<Workspace>().unwrap().unwrap()
    });
    child.run_until_parked();
    (ws, child)
}

fn close_session(cx: &mut VisualTestContext, detach: bool) {
    cx.simulate_keystrokes("ctrl-shift-w");
    cx.run_until_parked();
    click(
        cx,
        if detach {
            "detach-session"
        } else {
            "dialog-confirm-Close session"
        },
    );
}

pub(super) enum Exit {
    Close,
    Detach,
    Disconnect,
}

pub(super) fn pending_exit(source: &Path, replacement: &Path, exit: Exit) {
    let fixture = SshFixture::new();
    let home = tempfile::tempdir().unwrap();
    let mut app = TestAppContext::single();
    let (ws, cx) = workspace(&mut app, &fixture, home.path());
    connect(cx, &ws, &fixture);
    let ssh = cx.read_entity(&ws, |s, _| s.current().unwrap().clone());
    let id = cx.read_entity(&ssh, |s, _| s.connected.clone().unwrap());
    upload(cx, vec![source.to_owned()]);
    click(cx, "files-row-0");
    // With three slots held, the fourth is unavailable only while the
    // paused remote read owns a real staging file.
    let size = source.metadata().unwrap().len();
    let slot = || MovieFile::local(source, size);
    let _held = [slot().unwrap(), slot().unwrap(), slot().unwrap()];
    click(cx, "Open in tab");
    wait(cx, |_| slot().is_err());
    let detach = match exit {
        Exit::Close => false,
        Exit::Detach => true,
        Exit::Disconnect => {
            cx.read_entity(&ssh, |s, _| s.disconnect_for_test());
            wait(cx, |cx| cx.read_entity(&ssh, |s, _| s.ended));
            cx.read_entity(&ws, |s, app| {
                assert_eq!(s.current(), Some(&ssh));
                assert!(!s.documents.opening && s.documents.movie_read.is_none());
                assert_eq!(s.notice.as_deref(), Some(tr(app, DISCONNECTED)));
            });
            wait(cx, |_| slot().is_ok());
            fixture.release_observation();
            eprintln!("  blocked SFTP: transport loss kept the disconnect warning");
            return;
        }
    };
    if !detach {
        let (_, mut child) = split(cx);
        click(&mut child, "toolbar-Return to main window");
        cx.run_until_parked();
        connect(cx, &ws, &fixture);
        cx.read_entity(&ws, |s, _| assert_ne!(s.current(), Some(&ssh)));
        close_session(cx, false);
    }
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.current(), Some(&ssh));
        assert!(s.documents.opening && s.documents.movie_read.is_some());
    });
    assert!(slot().is_err() && cx.debug_bounds("movie-cancel").is_some());
    close_session(cx, detach);
    let clear = |cx: &mut VisualTestContext| {
        cx.read_entity(&ws, |s, _| {
            assert!(s.tabs.is_empty() && s.documents.tabs.is_empty());
            assert!(!s.documents.opening && s.documents.movie_read.is_none());
            assert!(s.documents.player.is_none());
        });
        assert!(cx.debug_bounds("movie-cancel").is_none());
    };
    clear(cx);
    drop(ssh);
    wait(cx, |_| slot().is_ok() && !fixture.backend.is_displayed(&id));
    cx.simulate_keystrokes("cmd-o");
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![replacement.to_owned()]));
    wait(cx, |cx| cx.debug_bounds("movie-play").is_some());
    assert!(cx.read_entity(&ws, |s, _| s.notice.is_none()));
    click(cx, "movie-play");
    assert!(inspect(cx, &ws, |m| m.playing));
    wait(cx, |cx| inspect(cx, &ws, |m| m.status.position > 0.18));
    fixture.release_observation();
    for _ in 0..20 {
        advance(cx);
    }
    assert!(inspect(cx, &ws, |m| m.playing && m.status.position > 0.18));
    cx.read_entity(&ws, |s, _| {
        assert_eq!(s.documents.tabs.len(), 1);
        assert_eq!(s.documents.tabs[0].path, replacement);
        assert!(s.documents.tabs[0].remote.is_none() && s.notice.is_none());
    });
    cx.simulate_keystrokes("cmd-w");
    cx.run_until_parked();
    clear(cx);
    let live = fixture.backend.live_sessions().unwrap();
    assert_eq!(live.iter().any(|s| s.id == id), detach);
    eprintln!(
        "  blocked SFTP: detach={detach}, slot restored, Cmd+O played on first click and survived late reply; live shell={detach}"
    );
}

pub(super) fn owner_exit(source: &Path, hidden: bool) {
    let fixture = SshFixture::new();
    let home = tempfile::tempdir().unwrap();
    let mut app = TestAppContext::single();
    let (ws, cx) = workspace(&mut app, &fixture, home.path());
    connect(cx, &ws, &fixture);
    upload(cx, vec![source.to_owned()]);
    click(cx, "files-row-0");
    click(cx, "Open in tab");
    wait(cx, |cx| cx.debug_bounds("movie-play").is_some());
    let (view, mut child) = split(cx);
    wait(&mut child, |cx| inspect(cx, &view, |m| m.ready));
    if hidden {
        child.simulate_visibility_change(Hidden);
        child.run_until_parked();
    } else {
        drop(ws);
    }
    assert!(inspect(&child, &view, |m| !m.playing
        && m.image.is_some()
        && m.snapshot.is_some()));
    assert!(!cx.simulate_close());
    click(cx, "dialog-confirm-Quit");
    child.run_until_parked();
    assert_eq!(child.windows().len(), 1);
    // No frame, focus, visibility or resize event before this assertion.
    child.read_entity(&view, |s, _| {
        assert!(s.documents.player.is_none());
        let Preview::Movie(m) = &s.documents.tabs[0].preview else {
            panic!("lost page")
        };
        assert_eq!(m.error, Some(DISCONNECTED));
        assert!(m.snapshot.is_none() && m.image.is_none() && !m.ready && !m.playing);
    });
    if hidden {
        child.simulate_visibility_change(Visible);
    }
    child.update(|w, cx| {
        w.simulate_next_frame(cx);
        w.draw(cx).clear(cx);
    });
    assert!(child.debug_bounds("movie-play").is_none());
    eprintln!("  main window closed: revoked paused child before redraw, hidden={hidden}");
}
