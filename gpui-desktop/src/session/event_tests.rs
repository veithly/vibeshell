use super::*;
use gpui::{TestAppContext, VisualTestContext};
use std::{sync::atomic::Ordering, time::Instant};
use vibeshell_native_core::SshFixture;

fn setup(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(crate::terminal::Preferences::default());
    });
}

fn mount(transport: Transport, cx: &mut VisualTestContext) -> Entity<Session> {
    cx.update(|window, cx| {
        let terminal = cx.new(Terminal::new);
        Session::mount(
            "Session fixture".into(),
            Target::Local,
            PostLogin::Skip,
            terminal,
            transport,
            window,
            cx,
        )
    })
}

fn screen(session: &Entity<Session>, cx: &VisualTestContext) -> String {
    cx.read_entity(session, |s, cx| s.terminal.read(cx).visible_text_for_test())
}

#[gpui::test]
fn idle_session_and_one_coalesced_burst(cx: &mut TestAppContext) {
    setup(cx);
    let cx = cx.add_empty_window();
    let (transport, send) = Transport::event_fixture();
    send(BackendEvent::Connected { id: "a".into() }).unwrap();
    let session = mount(transport, cx);
    cx.run_until_parked();
    cx.read_entity(&session, |s, _| {
        assert_eq!(s.connected.as_deref(), Some("a"));
        assert_eq!(s.drain_turns, 1);
    });
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    let idle = cx.read_entity(&session, |s, _| s.drain_turns - 1);
    assert_eq!(idle, 0);

    let burst: String = (0..3 * EVENTS_PER_TURN + 7)
        .map(|n| (b'a' + (n % 26) as u8) as char)
        .collect();
    for byte in burst.bytes() {
        send(BackendEvent::Output(vec![byte])).unwrap();
    }
    // No more sends. The view must yield, then finish without another wake.
    cx.run_until_parked();
    assert_eq!(screen(&session, cx), &burst[..EVENTS_PER_TURN]);
    cx.executor().advance_clock(Duration::from_millis(10));
    cx.run_until_parked();
    assert_eq!(screen(&session, cx).replace('\n', ""), burst);
    let turns = cx.read_entity(&session, |s, _| s.drain_turns - 1);
    assert_eq!(turns, 4);
    eprintln!(
        "GPUI virtual 10s idle: {idle} drains; {} queued outputs: {turns} turns",
        burst.len()
    );

    // A parked listener must not own its session or keep the channel alive.
    let weak = session.downgrade();
    drop(session);
    cx.update(|_, _| {});
    cx.run_until_parked();
    assert!(weak.upgrade().is_none());
    assert!(matches!(
        send(BackendEvent::Closed),
        Err(std::sync::mpsc::TrySendError::Disconnected(_))
    ));
}

#[gpui::test]
fn split_utf8_and_disconnect_keep_the_tail_in_order(cx: &mut TestAppContext) {
    setup(cx);
    let cx = cx.add_empty_window();
    let (transport, send) = Transport::event_fixture();
    let session = mount(transport, cx);
    cx.run_until_parked();
    let mut bytes = vec![b'\r'; BYTES_PER_TURN - 1];
    bytes.extend_from_slice("茶-tail".as_bytes());
    send(BackendEvent::Output(bytes)).unwrap();
    send(BackendEvent::OutputLagged(3)).unwrap();
    drop(send); // The data channel may close without a final event.
    cx.run_until_parked();
    cx.read_entity(&session, |s, _| {
        assert_eq!(s.pending_output.as_ref().unwrap().1, BYTES_PER_TURN);
        assert_eq!(s.skipped_chunks, 0);
        assert!(!s.ended);
    });
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert_eq!(screen(&session, cx), "茶-tail");
    cx.read_entity(&session, |s, _| {
        assert!(s.pending_output.is_none());
        assert_eq!(s.skipped_chunks, 3);
        assert!(s.ended);
    });
}

#[track_caller]
fn wait(cx: &mut VisualTestContext, mut done: impl FnMut(&VisualTestContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if done(cx) {
            break;
        }
        assert!(Instant::now() < deadline, "no terminal event");
        std::thread::sleep(Duration::from_millis(5));
        // Allow only the short continuation between bounded drain batches.
        cx.executor().advance_clock(Duration::from_millis(1));
    }
}

#[gpui::test]
fn ssh_wakes_after_window_handoff_and_on_peer_exit(cx: &mut TestAppContext) {
    struct Host(Entity<Session>);
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.clone()
        }
    }

    setup(cx);
    let fixture = SshFixture::new();
    let (session, origin) = {
        let (host, cx) = cx.add_window_view(|window, cx| {
            Host(
                Session::open(
                    fixture.profile.name.clone(),
                    Target::Saved(fixture.profile.id.clone()),
                    &Ok(fixture.backend.clone()),
                    PostLogin::Skip,
                    Some(&fixture.profile),
                    vibeshell_native_core::Login::New,
                    window,
                    cx,
                )
                .unwrap(),
            )
        });
        let session = cx.read_entity(&host, |host, _| host.0.clone());
        wait(cx, |cx| {
            cx.read_entity(&session, |s, _| s.challenge.is_some())
        });
        assert_eq!(fixture.auth.load(Ordering::SeqCst), 0);
        assert!(cx.read_entity(&session, |s, _| {
            s.challenge
                .as_ref()
                .unwrap()
                .ends_with(&fixture.fingerprint)
        }));
        let terminal = cx.read_entity(&session, |s, _| s.terminal.clone());
        terminal.update(cx, |_, cx| {
            cx.emit(TerminalEvent::Input(b"blocked".to_vec()))
        });
        cx.run_until_parked();
        cx.update(|window, cx| session.update(cx, |s, cx| s.trust(true, window, cx)));
        wait(cx, |cx| screen(&session, cx).contains("pty:80x24"));
        (session, cx.update(|w, _| w.window_handle()))
    };
    let (_, cx) = cx.add_window_view(|window, cx| {
        session.update(cx, |s, cx| s.focus_terminal(window, cx));
        Host(session.clone())
    });
    origin
        .update(&mut cx.cx, |_, w, _| w.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(!cx.windows().contains(&origin));
    cx.simulate_input("handoff");
    wait(cx, |cx| screen(&session, cx).contains("handoff"));
    assert_eq!(screen(&session, cx), "pty:80x24handoff");
    // More than one russh channel queue of individual keystrokes. Check
    // the entire sequence, not just the last wake or the last row.
    let numbered: String = (0..48).map(|n| format!("{n:02}|")).collect();
    cx.simulate_input(&numbered);
    wait(cx, |cx| screen(&session, cx).ends_with("47|"));
    assert_eq!(
        screen(&session, cx).replace('\n', ""),
        format!("pty:80x24handoff{numbered}")
    );
    assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    let backend = fixture.backend.clone();
    let id = cx.read_entity(&session, |s, _| s.connected.clone().unwrap());
    assert!(backend.is_displayed(&id));
    drop(fixture); // Shuts down the real loopback peer, not the tab.
    wait(cx, |cx| cx.read_entity(&session, |s, _| s.ended));
    assert!(!backend.is_displayed(&id));
    cx.read_entity(&session, |s, _| {
        assert!(s.connected.is_none());
        assert!(s.challenge.is_none());
    });
}

#[cfg(unix)]
#[gpui::test]
#[ignore = "starts a real PTY; run with isolated HOME, SHELL and GPUI data"]
fn local_pty_output_and_exit_wake_the_session(cx: &mut TestAppContext) {
    setup(cx);
    let cx = cx.add_empty_window();
    let session = mount(Transport::local(80, 24).unwrap(), cx);
    wait(cx, |cx| {
        cx.read_entity(&session, |s, _| s.connected.is_some())
    });
    cx.read_entity(&session, |s, _| {
        s.transport
            .send(b"printf 'EVENT_%s\\n' RAN; exit\r".to_vec())
            .unwrap();
    });
    wait(cx, |cx| cx.read_entity(&session, |s, _| s.ended));
    assert!(
        screen(&session, cx)
            .lines()
            .any(|s| s.trim() == "EVENT_RAN")
    );
    cx.read_entity(&session, |s, _| {
        assert!(s.connected.is_none());
        assert_eq!(s.skipped_chunks, 0);
    });
}
