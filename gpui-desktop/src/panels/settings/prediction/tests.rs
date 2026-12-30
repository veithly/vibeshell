use super::*;
use crate::{Theme, Workspace, panels};
use gpui::{ClipboardItem, TestAppContext, VisualTestContext, size};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    time::{Duration, Instant},
};
use vibeshell_native_core::{SshFixture, Target};

#[track_caller]
fn wait(cx: &mut VisualTestContext, mut ready: impl FnMut(&mut VisualTestContext) -> bool) {
    let start = Instant::now();
    while !ready(cx) {
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "prediction timed out"
        );
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(32));
        cx.run_until_parked();
    }
}

use crate::panels::settings::click_setting as click;

fn configure(
    panel: &Entity<Panels>,
    cx: &mut VisualTestContext,
    listener: &TcpListener,
    provider: Provider,
) {
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click(cx, "AI prediction");
    click(cx, "Allow until quit");
    cx.read_entity(panel, |s, cx| {
        assert!(s.settings.error.is_some());
        assert!(PredictionSession::active(cx).is_none());
    });
    click(cx, "prediction-API key");
    cx.simulate_input("discard");
    click(cx, "Claude");
    if provider == Provider::OpenAi {
        click(cx, "OpenAI");
    }
    let (base, model) = cx.read_entity(panel, |s, cx| {
        let form = s.settings.prediction.as_ref().unwrap();
        assert!(form.key.read(cx).value().is_empty());
        assert!(form.base.read(cx).value().as_ref() == provider.defaults().0);
        (form.base.clone(), form.model.clone())
    });
    cx.update(|w, cx| {
        base.update(cx, |i, cx| {
            i.set_value(
                format!("http://{}/v1", listener.local_addr().unwrap()),
                w,
                cx,
            )
        });
        model.update(cx, |i, cx| i.set_value("fixture", w, cx));
    });
    click(cx, "prediction-API key");
    cx.simulate_input("synthetic");
    click(cx, "Allow until quit");
    cx.read_entity(panel, |s, cx| {
        assert!(s.settings.prediction.is_none());
        assert!(PredictionSession::active(cx).is_some());
        assert!(
            !serde_json::to_string(cx.global::<Preferences>())
                .unwrap()
                .contains("synthetic")
        );
    });
    click(cx, "Close");
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click(cx, "AI prediction");
    assert!(cx.debug_bounds("Disable and forget").is_some());
    click(cx, "Close");
}

#[track_caller]
fn request(
    listener: &TcpListener,
    cx: &mut VisualTestContext,
    provider: Provider,
    prefix: &str,
) -> TcpStream {
    let mut socket = None;
    wait(cx, |_| {
        socket = listener.accept().ok();
        socket.is_some()
    });
    let stream = socket.unwrap().0;
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut reader = BufReader::new(&stream);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert!(reader.read_line(&mut headers).unwrap() > 0);
    }
    let headers = headers.to_ascii_lowercase();
    match provider {
        Provider::OpenAi => {
            assert!(headers.starts_with("post /v1/chat/completions "));
            assert!(headers.contains("authorization: bearer synthetic\r\n"));
        }
        Provider::Claude => {
            assert!(headers.starts_with("post /v1/messages "));
            assert!(headers.contains("x-api-key: synthetic\r\n"));
            assert!(headers.contains("anthropic-version: 2023-06-01\r\n"));
        }
    }
    let len: usize = headers
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .unwrap()
        .parse()
        .unwrap();
    let mut body = vec![0; len];
    reader.read_exact(&mut body).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let messages = body["messages"].as_array().unwrap();
    assert!(body["model"] == "fixture" && body["max_tokens"] == 32);
    assert!(messages.last().unwrap()["content"] == prefix);
    assert!(!body.to_string().contains("synthetic") && !body.to_string().contains("private"));
    stream
}

fn respond(mut stream: TcpStream, status: &str, body: &str) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[track_caller]
fn expect_no_prediction(cx: &mut VisualTestContext, listener: &TcpListener) {
    for _ in 0..20 {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(matches!(listener.accept(), Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
}

fn prediction_ssh_window(
    cx: &mut TestAppContext,
) -> (
    SshFixture,
    TcpListener,
    Entity<Workspace>,
    &mut VisualTestContext,
) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let f = SshFixture::with_prompt(true);
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        assert!(PredictionSession::active(cx).is_none());
    });
    let (ws, cx) = cx.add_window_view(|w, cx| {
        w.activate_window();
        Workspace::new(Ok(f.backend.clone()), None, Ok(None), w, cx)
    });
    cx.simulate_resize(size(px(1200.), px(950.)));
    cx.run_until_parked();
    let panel = cx.read_entity(&ws, |s, _| s.panels.clone());
    configure(&panel, cx, &listener, Provider::OpenAi);
    (f, listener, ws, cx)
}

#[gpui::test]
fn prediction_reuse_or_start_only_learns_a_new_shell(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    use vibeshell_native_core::{Login, session::manager::PostLogin};

    let (f, listener, ws, cx) = prediction_ssh_window(cx);
    let screen = |cx: &mut VisualTestContext| {
        cx.read_entity(&ws, |s, cx| {
            s.current()
                .unwrap()
                .read(cx)
                .terminal
                .read(cx)
                .visible_text_for_test()
        })
    };
    cx.simulate_keystrokes("ctrl-shift-o");
    cx.run_until_parked();
    click(cx, "open-profile-0");
    wait(cx, |cx| cx.debug_bounds("trust-and-connect").is_some());
    let tab = cx.read_entity(&ws, |s, cx| {
        let session = s.current().unwrap().read(cx);
        assert!(
            session
                .challenge
                .as_ref()
                .unwrap()
                .ends_with(&f.fingerprint)
        );
        s.active.unwrap()
    });
    click(cx, "trust-and-connect");
    wait(cx, |cx| screen(cx).trim_end() == "fixture $");
    let id = cx.read_entity(&ws, |s, cx| {
        let session = s.current().unwrap().read(cx);
        assert!(!session.attachment);
        session.connected.clone().unwrap()
    });
    cx.simulate_input("git log");
    let stream = request(&listener, cx, Provider::OpenAi, "git log");
    respond(
        stream,
        "200 OK",
        r#"{"choices":[{"message":{"content":" --oneline"}}]}"#,
    )
    .unwrap();
    let suffix = |cx: &mut VisualTestContext| {
        cx.read_entity(&ws, |s, cx| {
            s.current()
                .unwrap()
                .read(cx)
                .terminal
                .read(cx)
                .suggestion_for_test()
                .map(str::to_owned)
        })
    };
    wait(cx, |cx| suffix(cx).as_deref() == Some(" --oneline"));
    cx.simulate_keystrokes("escape enter");
    wait(cx, |cx| screen(cx).matches("fixture $").count() == 2);
    cx.update(|w, cx| ws.update(cx, |s, cx| s.ask_close(tab, w, cx)));
    cx.run_until_parked();
    click(cx, "detach-session");
    wait(cx, |_| !f.backend.is_displayed(&id));

    // As if the existing connection appeared after the launcher's preflight.
    cx.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let session = crate::Session::open(
                f.profile.name.clone(),
                Target::Saved(f.profile.id.clone()),
                &Ok(f.backend.clone()),
                PostLogin::RunConfigured,
                Some(&f.profile),
                Login::ReuseOrStart,
                w,
                cx,
            )
            .unwrap();
            s.open_tab(session, w, cx);
        })
    });
    wait(cx, |cx| screen(cx).matches("fixture $").count() == 2);
    cx.read_entity(&ws, |s, cx| {
        let session = s.current().unwrap().read(cx);
        assert_eq!(session.connected.as_ref(), Some(&id));
        assert!(session.attachment);
        assert!(s.snapshot(cx).tabs[0].route_revision.is_none());
    });
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
    cx.simulate_input("git ch");
    wait(cx, |cx| suffix(cx).as_deref() == Some("eckout"));
    expect_no_prediction(cx, &listener);
    cx.simulate_keystrokes("escape ctrl-space");
    expect_no_prediction(cx, &listener);
    cx.simulate_keystrokes("tab");
    wait(cx, |cx| screen(cx).ends_with("git checkout"));
    assert_eq!(screen(cx).matches("fixture $").count(), 2);
}

#[gpui::test]
fn prediction_requires_consent_and_a_live_edit(cx: &mut TestAppContext) {
    let (f, listener, ws, cx) = prediction_ssh_window(cx);
    let panel = cx.read_entity(&ws, |s, _| s.panels.clone());
    let launch = |cx: &mut VisualTestContext| {
        cx.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.launch(
                    f.profile.name.clone(),
                    Target::Saved(f.profile.id.clone()),
                    w,
                    cx,
                )
            })
        });
    };
    launch(cx);
    cx.run_until_parked();
    wait(cx, |cx| cx.debug_bounds("trust-and-connect").is_some());
    click(cx, "trust-and-connect");
    let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    let term = cx.read_entity(&session, |s, _| s.terminal.clone());
    let visible =
        |cx: &mut VisualTestContext| cx.read_entity(&term, |t, _| t.visible_text_for_test());
    let suggestion = |cx: &mut VisualTestContext| {
        cx.read_entity(&term, |t, _| t.suggestion_for_test().map(str::to_owned))
    };
    let settle = |cx: &mut VisualTestContext| {
        for _ in 0..3 {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
    };
    let enter = |cx: &mut VisualTestContext| {
        let n = visible(cx).matches("fixture $").count();
        cx.simulate_keystrokes("enter");
        wait(cx, |cx| visible(cx).matches("fixture $").count() > n);
    };
    wait(cx, |cx| visible(cx).contains("fixture $"));
    cx.simulate_input("echo private");
    wait(cx, |cx| visible(cx).ends_with("private"));
    settle(cx);
    enter(cx);
    cx.write_to_clipboard(ClipboardItem::new_string("git lo".into()));
    cx.simulate_keystrokes("ctrl-v");
    cx.simulate_input("g");
    wait(cx, |cx| visible(cx).ends_with("git log"));
    settle(cx);
    assert!(listener.accept().is_err());
    enter(cx);
    cx.simulate_input("git log");
    let stream = request(&listener, cx, Provider::OpenAi, "git log");
    assert!(suggestion(cx).is_none());
    let reply = r#"{"choices":[{"message":{"content":" --oneline"}}]}"#;
    respond(stream, "200 OK", reply).unwrap();
    wait(cx, |cx| suggestion(cx).as_deref() == Some(" --oneline"));
    assert!(!visible(cx).contains("--oneline"));
    cx.simulate_keystrokes("right");
    wait(cx, |cx| visible(cx).ends_with(" --oneline"));
    cx.simulate_input(" -5");
    wait(cx, |cx| visible(cx).ends_with("git log --oneline -5"));
    assert_eq!(visible(cx).matches("fixture $").count(), 3);
    enter(cx);
    cx.simulate_input("git status");
    let late = request(&listener, cx, Provider::OpenAi, "git status");
    cx.simulate_input(" x");
    let _ = respond(late, "200 OK", reply);
    wait(cx, |cx| visible(cx).ends_with("git status x"));
    settle(cx);
    assert!(suggestion(cx).is_none());
    enter(cx);
    cx.simulate_input("git ch");
    let rejected = request(&listener, cx, Provider::OpenAi, "git ch");
    respond(rejected, "403 Forbidden", reply).unwrap();
    settle(cx);
    assert_eq!(suggestion(cx).as_deref(), Some("eckout"));
    cx.simulate_keystrokes("escape");
    enter(cx);
    cx.simulate_input("git fetch");
    let unsafe_reply = request(&listener, cx, Provider::OpenAi, "git fetch");
    respond(
        unsafe_reply,
        "200 OK",
        r#"{"choices":[{"message":{"content":" --all\r\npwd"}}]}"#,
    )
    .unwrap();
    settle(cx);
    assert!(suggestion(cx).is_none());
    assert!(visible(cx).ends_with("git fetch"));
    enter(cx);
    cx.simulate_input("git pull");
    let late = request(&listener, cx, Provider::OpenAi, "git pull");
    cx.update(|w, cx| ws.update(cx, |s, cx| s.show_launcher(true, w, cx)));
    cx.run_until_parked();
    let _ = respond(late, "200 OK", reply);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(suggestion(cx).is_none());
    // A new explicit trigger can review this unchanged line again.
    cx.simulate_keystrokes("ctrl-space");
    let retry = request(&listener, cx, Provider::OpenAi, "git pull");
    respond(
        retry,
        "200 OK",
        r#"{"choices":[{"message":{"content":" --rebase"}}]}"#,
    )
    .unwrap();
    wait(cx, |cx| suggestion(cx).as_deref() == Some(" --rebase"));
    cx.simulate_keystrokes("escape");
    assert!(suggestion(cx).is_none());
    assert!(visible(cx).ends_with("git pull"));
    enter(cx);
    cx.simulate_input("git diff");
    let late = request(&listener, cx, Provider::OpenAi, "git diff");
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click(cx, "AI prediction");
    click(cx, "Disable and forget");
    let _ = respond(late, "200 OK", reply);
    assert!(cx.debug_bounds("Allow until quit").is_some());
    cx.read_entity(&panel, |p, cx| {
        assert!(PredictionSession::active(cx).is_none());
        assert!(
            p.settings
                .prediction
                .as_ref()
                .unwrap()
                .key
                .read(cx)
                .value()
                .is_empty()
        );
    });
    click(cx, "Close");
    settle(cx);
    assert!(suggestion(cx).is_none());
    enter(cx);
    cx.simulate_input("docker ps");
    wait(cx, |cx| visible(cx).ends_with("docker ps"));
    settle(cx);
    assert!(listener.accept().is_err());
    enter(cx);
    configure(&panel, cx, &listener, Provider::Claude);
    // Switch to a fresh SSH tab with an outstanding request. A result
    // belongs to one view, even when both tabs target the same profile.
    cx.simulate_input("ls");
    let late = request(&listener, cx, Provider::Claude, "ls");
    let previous = term.clone();
    launch(cx);
    cx.run_until_parked();
    let _ = respond(
        late,
        "200 OK",
        r#"{"content":[{"type":"text","text":" -a"}]}"#,
    );
    let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    let term = cx.read_entity(&session, |s, _| s.terminal.clone());
    let visible =
        |cx: &mut VisualTestContext| cx.read_entity(&term, |t, _| t.visible_text_for_test());
    let suggestion = |cx: &mut VisualTestContext| {
        cx.read_entity(&term, |t, _| t.suggestion_for_test().map(str::to_owned))
    };
    let enter = |cx: &mut VisualTestContext| {
        let n = visible(cx).matches("fixture $").count();
        cx.simulate_keystrokes("enter");
        wait(cx, |cx| visible(cx).matches("fixture $").count() > n);
    };
    wait(cx, |cx| visible(cx).contains("fixture $"));
    assert!(term != previous);
    assert!(cx.read_entity(&previous, |t, _| t.suggestion_for_test().is_none()));
    assert!(suggestion(cx).is_none());
    cx.simulate_input("git show");
    let timeout = request(&listener, cx, Provider::Claude, "git show");
    let before = Instant::now();
    let mut byte = [0];
    timeout
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    assert_eq!((&timeout).read(&mut byte).unwrap(), 0);
    assert!(before.elapsed() >= Duration::from_secs(2));
    settle(cx);
    assert!(suggestion(cx).is_none());
    enter(cx);
    cx.simulate_input("git stash");
    let stream = request(&listener, cx, Provider::Claude, "git stash");
    respond(
        stream,
        "200 OK",
        r#"{"content":[{"type":"text","text":"git stash list"}]}"#,
    )
    .unwrap();
    wait(cx, |cx| suggestion(cx).as_deref() == Some(" list"));
    cx.simulate_keystrokes("tab");
    wait(cx, |cx| visible(cx).ends_with("git stash list"));
    assert!(!visible(cx).ends_with("fixture $"));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires Metal or Vulkan and an empty VS_FILE_FRAMES directory"]
fn capture_prediction() {
    use crate::{i18n::Language, terminal::Terminal, visual_tests};
    use gpui::{EntityInputHandler, Focusable};
    use std::{env, fs, path::PathBuf};
    use vibeshell_native_core::BackendEvent;
    let dest = PathBuf::from(env::var_os("VS_FILE_FRAMES").unwrap());
    assert!(fs::read_dir(&dest).unwrap().next().is_none());
    let f = SshFixture::with_prompt(true);
    let mut cx = visual_tests::context();
    cx.allow_parking();
    for (locale, language, theme) in [
        ("en", Language::En, "paper-white"),
        ("zh", Language::Zh, "ink-black"),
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
            .open_window(size(px(740.), px(680.)), |_, cx| {
                cx.new(|cx| {
                    let mut panel = Panels::with_settings_backend(Some(&f.backend), cx);
                    panel.show(Page::Settings, theme, cx);
                    panel.settings.section = Section::Prediction;
                    panel
                        .settings
                        .scroll
                        .scroll_to_top_of_item(Section::Prediction.index());
                    panel
                })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        visual_tests::capture(
            &mut cx,
            view.into(),
            &dest,
            &format!("prediction-{locale}"),
            (740, 680),
        );
    }
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = Prediction::new(
        Provider::OpenAi,
        &format!("http://{}/v1", listener.local_addr().unwrap()),
        "fixture".into(),
        "synthetic".into(),
        2,
        450,
    )
    .unwrap();
    cx.update(|cx| cx.set_global(PredictionSession(Some((config.into(), f.backend.clone())))));
    let transport = f
        .backend
        .launch(Target::Saved(f.profile.id.clone()), 80, 24)
        .unwrap();
    let next = || {
        transport
            .events
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
    };
    assert!(matches!(next(), BackendEvent::HostKey { .. }));
    transport.trust(true).unwrap();
    assert!(matches!(next(), BackendEvent::Connected { .. }));
    let view = cx
        .open_window(size(px(640.), px(180.)), |w, cx| {
            w.activate_window();
            let entity = cx.new(|cx| {
                let mut t = Terminal::new(cx);
                t.set_theme("ink-black", cx);
                t.bind_suggestions(transport.completion_source(), cx);
                t.set_suggestions(true, cx);
                t
            });
            entity.read(cx).focus_handle(cx).focus(w, cx);
            entity
        })
        .unwrap();
    cx.simulate_window_scale_factor_change(view.into(), 1.);
    cx.run_until_parked();
    cx.update_window(view.into(), |_, w, cx| w.draw(cx).clear(cx))
        .unwrap();
    let output = || {
        let BackendEvent::Output(bytes) = next() else {
            panic!("expected echo")
        };
        bytes
    };
    cx.update(|cx| {
        view.update(cx, |t, w, cx| {
            t.feed(&output(), cx);
            for ch in "git log".chars() {
                t.replace_text_in_range(None, &ch.to_string(), w, cx);
            }
        })
        .unwrap()
    });
    transport.send(b"git log".to_vec()).unwrap();
    cx.update(|cx| view.update(cx, |t, _, cx| t.feed(&output(), cx)).unwrap());
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        cx.advance_clock(Duration::from_millis(50));
        if let Ok((mut socket, _)) = listener.accept() {
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut buffer = [0; 4096];
            assert!(socket.read(&mut buffer).unwrap() > 0);
            respond(
                socket,
                "200 OK",
                r#"{"choices":[{"message":{"content":" --oneline"}}]}"#,
            )
            .unwrap();
        }
        if cx.update(|cx| {
            view.update(cx, |t, _, _| t.suggestion_for_test() == Some(" --oneline"))
                .unwrap()
        }) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
    }
    visual_tests::capture(
        &mut cx,
        view.into(),
        &dest,
        "prediction-terminal",
        (640, 180),
    );
    assert!(cx.update(|cx| {
        view.update(cx, |t, _, _| t.suggestion_for_test() == Some(" --oneline"))
            .unwrap()
    }));
}

#[gpui::test]
#[ignore = "requires an isolated local shell with PS1 set to fixture $ "]
fn prediction_local_pty_edit_without_enter(cx: &mut TestAppContext) {
    assert_eq!(std::env::var("SHELL").as_deref(), Ok("/bin/sh"));
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let backend = vibeshell_native_core::Backend::open_at(dir.path()).unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (ws, cx) = cx.add_window_view(|w, cx| {
        w.activate_window();
        Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx)
    });
    cx.simulate_resize(size(px(1200.), px(950.)));
    cx.run_until_parked();
    let panel = cx.read_entity(&ws, |s, _| s.panels.clone());
    configure(&panel, cx, &listener, Provider::OpenAi);
    cx.update(|w, cx| ws.update(cx, |s, cx| s.launch("fixture".into(), Target::Local, w, cx)));
    let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
    let term = cx.read_entity(&session, |s, _| s.terminal.clone());
    let visible =
        |cx: &mut VisualTestContext| cx.read_entity(&term, |t, _| t.visible_text_for_test());
    wait(cx, |cx| visible(cx).contains("fixture $"));
    cx.simulate_input("git log");
    let stream = request(&listener, cx, Provider::OpenAi, "git log");
    respond(
        stream,
        "200 OK",
        r#"{"choices":[{"message":{"content":" --oneline"}}]}"#,
    )
    .unwrap();
    wait(cx, |cx| {
        cx.read_entity(&term, |t, _| t.suggestion_for_test() == Some(" --oneline"))
    });
    assert!(visible(cx).ends_with("git log"));
    cx.simulate_keystrokes("tab");
    wait(cx, |cx| visible(cx).ends_with("git log --oneline"));
    cx.simulate_input(" -5");
    wait(cx, |cx| visible(cx).ends_with("git log --oneline -5"));
    assert_eq!(visible(cx).matches("fixture $").count(), 1);
}

#[gpui::test]
#[ignore = "requires isolated /bin/sh with the fixture primary prompt"]
fn prediction_local_pty_reads_and_continuations_stay_local(cx: &mut TestAppContext) {
    assert_eq!(std::env::var("SHELL").as_deref(), Ok("/bin/sh"));
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let backend = vibeshell_native_core::Backend::open_at(dir.path()).unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (ws, cx) = cx.add_window_view(|w, cx| {
        w.activate_window();
        Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx)
    });
    cx.simulate_resize(size(px(1200.), px(950.)));
    cx.run_until_parked();
    let panel = cx.read_entity(&ws, |s, _| s.panels.clone());
    configure(&panel, cx, &listener, Provider::OpenAi);
    for (setup, prompt) in [
        ("printf 'Name: '; read input", "Name: "),
        ("printf 'Username> '; read input", "Username> "),
        ("printf 'Account # '; read input", "Account # "),
        ("printf 'other $ '; read input", "other $ "),
        ("PS2='> '; : <<'S4END'", "> "),
    ] {
        cx.update(|w, cx| ws.update(cx, |s, cx| s.launch("fixture".into(), Target::Local, w, cx)));
        let session = cx.read_entity(&ws, |w, _| w.current().unwrap().clone());
        let term = cx.read_entity(&session, |s, _| s.terminal.clone());
        let visible =
            |cx: &mut VisualTestContext| cx.read_entity(&term, |t, _| t.visible_text_for_test());
        wait(cx, |cx| visible(cx).contains("fixture $"));
        cx.simulate_input(setup);
        wait(cx, |cx| visible(cx).ends_with(setup));
        cx.simulate_keystrokes("enter");
        wait(cx, |cx| {
            visible(cx)
                .trim_end()
                .ends_with(&format!("\n{}", prompt.trim_end()))
        });
        cx.simulate_input("git");
        wait(cx, |cx| visible(cx).ends_with(&format!("\n{prompt}git")));
        for manual in [false, true] {
            if manual {
                cx.simulate_keystrokes("ctrl-space");
            }
            expect_no_prediction(cx, &listener);
        }
    }
}
