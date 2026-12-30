//! The GPUI test platform exercises focus routing, layout and paint without a
//! remote host. These tests do not replace the native OS / IME matrix.
use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Entity, EntityInputHandler, TestAppContext, VisualTestContext, size};

use super::*;

#[derive(Default)]
struct Captured {
    bytes: Vec<u8>,
    sizes: Vec<(u16, u16)>,
}

fn setup(
    cx: &mut TestAppContext,
) -> (
    Entity<Terminal>,
    Rc<RefCell<Captured>>,
    &mut VisualTestContext,
) {
    let (term, cx) = cx.add_window_view(|window, cx| {
        let view = Terminal::new(cx);
        window.focus(&view.focus, cx);
        view
    });
    let events = Rc::new(RefCell::new(Captured::default()));
    let listener = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&term, move |_, event: &TerminalEvent, _| match event {
            TerminalEvent::Input(bytes) => listener.borrow_mut().bytes.extend_from_slice(bytes),
            TerminalEvent::Complete(..) => panic!("no bound shell"),
            TerminalEvent::Resize(cols, rows) => listener.borrow_mut().sizes.push((*cols, *rows)),
        })
        .detach();
    });
    (term, events, cx)
}

#[gpui::test]
fn typing_unicode_paste_and_control_keys_reach_one_pty(cx: &mut TestAppContext) {
    let (term, events, cx) = setup(cx);
    cx.simulate_input("hello中文");
    cx.simulate_keystrokes("enter ctrl-c up");
    assert_eq!(events.borrow().bytes, "hello中文\r\x03\x1b[A".as_bytes());
    events.borrow_mut().bytes.clear();

    term.update(cx, |term, cx| term.feed(b"\x1b[?1h\x1b[?2004h", cx));
    cx.write_to_clipboard(ClipboardItem::new_string("one\ntwo".into()));
    cx.simulate_keystrokes("ctrl-v up");
    assert_eq!(events.borrow().bytes, b"\x1b[200~one\rtwo\x1b[201~\x1bOA");
}

#[gpui::test]
fn mouse_selection_copies_without_interrupting_the_process(cx: &mut TestAppContext) {
    let (term, events, cx) = setup(cx);
    term.update(cx, |term, cx| term.feed(b"\x1b[1;32mcopy\x1b[0m me", cx));
    cx.run_until_parked();
    let (start, end) = cx.read_entity(&term, |term, _| {
        (
            term.cell_bounds((0, 0), 1).center(),
            term.cell_bounds((0, 3), 1).center(),
        )
    });
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("copy")
    );
    assert!(events.borrow().bytes.is_empty());
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(events.borrow().bytes, b"\x03");
}

#[gpui::test]
fn composition_is_local_until_committed_once(cx: &mut TestAppContext) {
    let (term, events, cx) = setup(cx);
    cx.update(|window, cx| {
        term.update(cx, |term, cx| {
            term.replace_and_mark_text_in_range(None, "ni", None, window, cx);
            assert!(events.borrow().bytes.is_empty());
            assert_eq!(term.marked_text_range(window, cx), Some(0..2));
        });
    });
    cx.run_until_parked();
    assert!(events.borrow().bytes.is_empty());
    cx.update(|window, cx| {
        term.update(cx, |term, cx| {
            term.replace_text_in_range(None, "你", window, cx);
            assert_eq!(term.marked_text_range(window, cx), None);
        });
    });
    assert_eq!(events.borrow().bytes, "你".as_bytes());
}

#[gpui::test]
fn pane_relayout_emits_columns_then_rows_only_on_change(cx: &mut TestAppContext) {
    let (term, events, cx) = setup(cx);
    let bounds = size(px(640.), px(400.));
    cx.simulate_resize(bounds);
    cx.run_until_parked();
    let (cols, rows) = cx.read_entity(&term, |term, _| term.dimensions());
    assert!(cols > 20);
    assert_eq!(rows, 20);
    assert_eq!(events.borrow().sizes.last(), Some(&(cols, rows)));
    events.borrow_mut().sizes.clear();
    cx.simulate_resize(bounds);
    term.update(cx, |term, cx| {
        term.set_theme("ink-black", cx);
        term.feed("你好 \x1b[3;4;38;2;13;60;180mcolored\x1b[0m".as_bytes(), cx);
    });
    cx.run_until_parked();
    assert!(events.borrow().sizes.is_empty());
}

#[gpui::test]
fn settings_reflow_the_pane_without_losing_shell_state(cx: &mut TestAppContext) {
    let (term, _, cx) = setup(cx);
    cx.simulate_resize(size(px(640.), px(400.)));
    cx.run_until_parked();
    term.update(cx, |term, cx| {
        term.set_settings("JetBrains Mono", 14., "block", 1_000, cx);
        term.feed(b"\x1b[?2004hprompt", cx);
        term.set_settings("Consolas", 20., "bar", 20_000, cx);
    });
    cx.run_until_parked();
    cx.read_entity(&term, |term, _| {
        assert_eq!(term.dimensions().1, 14);
        assert!(term.engine.screen().bracketed_paste());
        assert_eq!(term.engine.screen().contents(), "prompt");
        assert_eq!(term.cursor_style, "bar");
    });
}

#[gpui::test]
fn remote_clipboard_queries_and_writes_are_ignored(cx: &mut TestAppContext) {
    let (term, events, cx) = setup(cx);
    cx.write_to_clipboard(ClipboardItem::new_string("local only".into()));
    term.update(cx, |term, cx| {
        term.feed(b"\x1b]52;c;?\x07\x1b]52;c;cmVtb3Rl\x1b\\", cx);
    });
    cx.run_until_parked();
    assert!(events.borrow().bytes.is_empty());
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("local only")
    );
}
// Deliberately opt-in: a real shell can source the current account's startup
// scripts. Run only in an isolated test account/environment without secrets.
#[gpui::test]
#[ignore = "launches the default local shell on a real PTY"]
fn local_pty_roundtrip(cx: &mut TestAppContext) {
    use std::time::{Duration, Instant};
    use vibeshell_native_core::{BackendEvent, Terminal as Transport};

    let (term, _, cx) = setup(cx);
    let pty = Rc::new(Transport::local(80, 24).expect("launch local shell"));
    let listener = pty.clone();
    cx.update(|_, cx| {
        cx.subscribe(&term, move |_, event: &TerminalEvent, _| match event {
            TerminalEvent::Input(bytes) => listener.send(bytes.clone()).unwrap(),
            TerminalEvent::Complete(line, suffix) => {
                listener.complete(line.clone(), suffix.clone()).unwrap()
            }
            TerminalEvent::Resize(cols, rows) => listener.resize(*cols, *rows).unwrap(),
        })
        .detach();
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let event = pty
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("no terminal output before timeout");
        match event {
            BackendEvent::Connected { .. } => {
                cx.simulate_resize(size(px(720.), px(400.)));
                cx.run_until_parked();
                // Submit one command line. Sending a second command while
                // stty owns the PTY can interleave its echoed keys with the
                // size response and make a correct resize look like a failure.
                #[cfg(unix)]
                cx.simulate_input("stty size; echo GPUI_PTY_OK");
                #[cfg(not(unix))]
                cx.simulate_input("echo GPUI_PTY_OK");
                cx.simulate_keystrokes("enter");
            }
            BackendEvent::Output(bytes) => {
                term.update(cx, |term, cx| term.feed(&bytes, cx));
                cx.run_until_parked();
                let complete = cx.read_entity(&term, |term, _| {
                    let text = term.engine.screen().contents();
                    let echoed = text.lines().any(|line| line.trim() == "GPUI_PTY_OK");
                    // An echoed command is not proof the shell ran it. Check
                    // for standalone output, and on Unix verify window-change.
                    let (cols, rows) = term.dimensions();
                    let size = format!("{rows} {cols}");
                    echoed && (!cfg!(unix) || text.lines().any(|line| line.trim() == size))
                });
                if complete {
                    break;
                }
            }
            BackendEvent::OutputLagged(n) => panic!("unexpected local PTY output loss: {n}"),
            BackendEvent::Closed => panic!("local PTY closed before echo"),
            BackendEvent::Error(error) => panic!("local PTY error: {error}"),
            BackendEvent::HostKey { .. } => panic!("unexpected remote connection"),
        }
    }
    pty.close().unwrap();
}

#[gpui::test]
fn settings_blink_timer_pauses_on_input_and_stops_in_steady_mode(cx: &mut TestAppContext) {
    use std::time::Duration;
    cx.update(|cx| cx.set_global(Preferences::default()));
    let (term, _, cx) = setup(cx);
    cx.update(|window, cx| {
        window.activate_window();
        term.update(cx, |_, cx| cx.notify());
    });
    cx.run_until_parked();
    cx.read_entity(&term, |term, _| {
        assert!(term.blink.is_some() && term.cursor_visible)
    });
    cx.executor().advance_clock(Duration::from_millis(560));
    cx.run_until_parked();
    cx.read_entity(&term, |term, _| assert!(!term.cursor_visible));
    cx.simulate_input("x");
    cx.run_until_parked();
    cx.read_entity(&term, |term, _| assert!(term.cursor_visible));
    cx.update(|_, cx| {
        cx.set_global(Preferences {
            cursor_blink: false,
            ..Default::default()
        });
        term.update(cx, |_, cx| cx.notify());
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(560));
    cx.run_until_parked();
    cx.read_entity(&term, |term, _| {
        assert!(term.blink.is_none() && term.cursor_visible)
    });
}
