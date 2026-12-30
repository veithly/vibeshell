//! GPUI hit testing over an actual disposable SSH connection. The parent
//! sentinel marks this as a detached workspace so GPUI never persists a
//! snapshot to a developer's HOME. No command or external host is involved.
use crate::{Theme, Workspace, panels};
use gpui::{TestAppContext, VisualTestContext, prelude::*, px, size};
use std::{
    io::Read,
    net::TcpStream,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use vibeshell_native_core::{SshFixture, Target};

fn wait(cx: &mut VisualTestContext, selector: &'static str) {
    let started = Instant::now();
    while cx.debug_bounds(selector).is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "missing {selector}"
        );
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(32));
        cx.run_until_parked();
    }
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    wait(cx, selector);
    let bounds = cx.debug_bounds(selector).unwrap();
    assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
}

#[gpui::test]
fn ssh_tunnels_from_toolbar(cx: &mut TestAppContext) {
    let f = SshFixture::new();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (workspace, cx) = cx.add_window_view(|w, cx| {
        Workspace::new(
            Ok(f.backend.clone()),
            Some(cx.weak_entity()),
            Ok(None),
            w,
            cx,
        )
    });
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.update(|window, cx| {
        workspace.update(cx, |w, cx| {
            w.launch(
                f.profile.name.clone(),
                Target::Saved(f.profile.id.clone()),
                window,
                cx,
            )
        });
    });
    cx.run_until_parked();
    crate::ui_tests::open_more(cx);
    assert!(cx.debug_bounds("toolbar-SSH Tunnels").is_none());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    click(cx, "trust-and-connect");
    wait(cx, "active-ssh-connected");
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-SSH Tunnels");
    click(cx, "Add tunnel");
    click(cx, "tunnel-target-port");
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    cx.simulate_input(&f.destination.to_string());
    click(cx, "Save config");
    click(cx, "tunnel-start-0");
    click(cx, "Cancel");
    let panel = cx.read_entity(&workspace, |w, cx| {
        w.current().unwrap().read(cx).panels.clone()
    });
    cx.read_entity(&panel, |p, _| {
        assert!(p.tunnels.snapshot.active.is_empty());
        assert_eq!(
            p.tunnels.snapshot.configs[0].remote_port,
            Some(f.destination)
        );
    });
    click(cx, "tunnel-start-0");
    click(cx, "Start tunnel");
    wait(cx, "tunnel-stop-0");
    let port = cx.read_entity(&panel, |p, _| {
        p.tunnels.snapshot.active[0].config.local_port
    });
    assert!(port > 0);
    click(cx, "Close");
    let mut probe = TcpStream::connect(("127.0.0.1", port)).unwrap();
    probe
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let mut banner = [0; 8];
    probe.read_exact(&mut banner).unwrap();
    assert_eq!(&banner, b"SSH-2.0-");
    drop(probe);
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-SSH Tunnels");
    click(cx, "tunnel-stop-0");
    click(cx, "tunnel-edit-0");
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    click(cx, "SOCKS5");
    click(cx, "Save config");
    click(cx, "tunnel-delete-0");
    click(cx, "Cancel");
    assert_eq!(
        f.backend
            .database()
            .tunnel_config_list(&f.profile.id)
            .unwrap()
            .len(),
        1
    );
    click(cx, "tunnel-delete-0");
    click(cx, "Delete config");
    wait(cx, "Add tunnel");
    assert!(
        f.backend
            .database()
            .tunnel_config_list(&f.profile.id)
            .unwrap()
            .is_empty()
    );
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
}

fn fill_port(cx: &mut VisualTestContext, field: &'static str, port: u16) {
    click(cx, field);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    cx.simulate_input(&port.to_string());
    cx.run_until_parked();
}

fn forward(port: u16, socks: bool, destination: u16) -> TcpStream {
    use std::io::Write;
    assert!(port > 1024 && destination > 1024);
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    if socks {
        stream.write_all(&[5, 1, 0]).unwrap();
        let mut method = [0; 2];
        stream.read_exact(&mut method).unwrap();
        assert_eq!(method, [5, 0]);
        let [hi, lo] = destination.to_be_bytes();
        stream
            .write_all(&[5, 1, 0, 1, 127, 0, 0, 1, hi, lo])
            .unwrap();
        let mut reply = [0; 10];
        stream.read_exact(&mut reply).unwrap();
        assert_eq!(&reply[..4], &[5, 0, 0, 1]);
    }
    let sent: Vec<u8> = (0..=255).cycle().take(65_537).collect();
    stream.write_all(&sent).unwrap();
    let mut received = vec![0; sent.len()];
    stream.read_exact(&mut received).unwrap();
    assert!(received == sent);
    stream
}

fn released(mut stream: TcpStream, port: u16) {
    match stream.read(&mut [0; 1]) {
        Ok(0) => (),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ) =>
        {
            ()
        }
        other => panic!("active stream survived: {other:?}"),
    }
    // A real listener can briefly remain in cancel-tcpip-forward processing.
    let deadline = Instant::now() + Duration::from_secs(2);
    while TcpStream::connect(("127.0.0.1", port)).is_ok() {
        assert!(
            Instant::now() < deadline,
            "listener still accepts connections"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui::test]
fn forwarding_from_review_through_disconnect_and_reopen(cx: &mut TestAppContext) {
    use vibeshell_native_core::{Backend, storage::TunnelType};
    let f = SshFixture::with_tcp_echo();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    for (name, kind) in [
        ("Local", TunnelType::Local),
        ("Remote", TunnelType::Remote),
        ("SOCKS5", TunnelType::Dynamic),
    ] {
        let mut saved = None;
        for reopening in [false, true] {
            let backend = Backend::open_at(f.bridge_test_profile()).unwrap();
            let (workspace, cx) = cx.add_window_view(|window, cx| {
                Workspace::new(
                    Ok(backend.clone()),
                    Some(cx.weak_entity()),
                    Ok(None),
                    window,
                    cx,
                )
            });
            cx.simulate_resize(size(px(1100.), px(750.)));
            cx.update(|window, cx| {
                workspace.update(cx, |w, cx| {
                    w.launch(
                        f.profile.name.clone(),
                        Target::Saved(f.profile.id.clone()),
                        window,
                        cx,
                    )
                })
            });
            let session = cx.read_entity(&workspace, |w, _| w.current().unwrap().clone());
            if !reopening && kind == TunnelType::Local {
                wait(cx, "trust-and-connect");
                cx.read_entity(&session, |s, _| {
                    assert!(s.challenge.as_ref().unwrap().contains(&f.fingerprint))
                });
                click(cx, "trust-and-connect");
            }
            wait(cx, "active-ssh-connected");
            crate::ui_tests::open_more(cx);
            click(cx, "toolbar-SSH Tunnels");
            let panel = cx.read_entity(&session, |s, _| s.panels.clone());
            if reopening {
                wait(cx, "tunnel-start-0");
                cx.read_entity(&panel, |p, _| {
                    let snap = &p.tunnels.snapshot;
                    assert!(snap.active.is_empty());
                    assert_eq!(snap.configs.len(), 1);
                    assert_eq!(Some(&snap.configs[0].id), saved.as_ref());
                    assert_eq!(snap.configs[0].tunnel_type, kind);
                    assert!(!snap.configs[0].auto_start);
                });
                click(cx, "tunnel-delete-0");
                click(cx, "Delete config");
                wait(cx, "Add tunnel");
                assert!(
                    backend
                        .database()
                        .tunnel_config_list(&f.profile.id)
                        .unwrap()
                        .is_empty()
                );
                cx.read_entity(&session, |s, _| s.disconnect_for_test());
            } else {
                click(cx, "Add tunnel");
                click(cx, name);
                // The echo server owns this port for the whole test.
                fill_port(cx, "tunnel-listener-port", f.destination);
                if kind != TunnelType::Dynamic {
                    fill_port(cx, "tunnel-target-port", f.destination);
                }
                click(cx, "Save config");
                click(cx, "tunnel-start-0");
                click(cx, "Start tunnel");
                wait(cx, "tunnel-edit-0");
                cx.read_entity(&panel, |p, _| {
                    assert!(p.tunnels.error.is_some());
                    assert!(p.tunnels.snapshot.active.is_empty());
                    saved = Some(p.tunnels.snapshot.configs[0].id.clone());
                });
                click(cx, "tunnel-edit-0");
                fill_port(cx, "tunnel-listener-port", 0);
                click(cx, "Save config");
                for stop in [true, false] {
                    click(cx, "tunnel-start-0");
                    click(cx, "Start tunnel");
                    wait(cx, "tunnel-stop-0");
                    let port = cx.read_entity(&panel, |p, _| {
                        let rule = &p.tunnels.snapshot.active[0].config;
                        assert_eq!(rule.tunnel_type, kind);
                        super::endpoints(rule).1
                    });
                    let stream = forward(port, kind == TunnelType::Dynamic, f.destination);
                    let deadline = Instant::now() + Duration::from_secs(3);
                    loop {
                        click(cx, "Refresh");
                        wait(cx, "tunnel-stop-0");
                        let active =
                            cx.read_entity(&panel, |p, _| p.tunnels.snapshot.active[0].clone());
                        assert_eq!(active.active_connections, 1);
                        if (active.bytes_in, active.bytes_out) == (65_537, 65_537) {
                            break;
                        }
                        assert!(
                            Instant::now() < deadline,
                            "{name} stats: {} in / {} out",
                            active.bytes_in,
                            active.bytes_out
                        );
                    }
                    if stop {
                        click(cx, "tunnel-stop-0");
                        wait(cx, "tunnel-start-0");
                    } else {
                        cx.read_entity(&session, |s, _| s.disconnect_for_test());
                    }
                    released(stream, port);
                }
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            while !cx.read_entity(&session, |s, _| s.ended) {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(10));
                cx.executor().advance_clock(Duration::from_millis(30));
                cx.run_until_parked();
            }
            assert!(backend.live_sessions().unwrap().is_empty());
            cx.update(|window, _| window.remove_window());
            cx.run_until_parked();
        }
    }
    assert_eq!(f.auth.load(Ordering::SeqCst), 6);
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
#[ignore = "requires Metal or Vulkan and an empty VS_FILE_FRAMES directory"]
fn capture_operations() {
    use super::{Panels, Review, Target as TunnelTarget};
    use crate::{i18n::Language, terminal::Preferences, visual_tests};
    use vibeshell_native_core::{
        Backend,
        storage::{TunnelConfig, TunnelType},
    };
    let out = std::path::PathBuf::from(std::env::var_os("VS_FILE_FRAMES").unwrap());
    assert!(std::fs::read_dir(&out).unwrap().next().is_none());
    let root = tempfile::tempdir().unwrap();
    let b = Backend::open_at(root.path()).unwrap();
    let mut cx = visual_tests::context();
    let rule = TunnelConfig {
        id: "rule".into(),
        server_id: "fixture".into(),
        tunnel_type: TunnelType::Remote,
        local_host: "127.0.0.1".into(),
        local_port: 49162,
        remote_host: Some("127.0.0.1".into()),
        remote_port: Some(0),
        enabled: true,
        auto_start: false,
    };
    for (language, theme, locale, width) in [
        (Language::En, "paper-white", "en", 400),
        (Language::Zh, "ink-black", "zh", 320),
    ] {
        cx.update(|cx| {
            cx.set_global(Theme(theme.into()));
            cx.set_global(Preferences {
                language,
                glass_enabled: false,
                ..Default::default()
            });
        });
        let view = cx
            .open_window(size(px(width as f32), px(430.)), |_, cx| {
                cx.new(|cx| {
                    let mut panel = Panels::new(cx);
                    panel.show(panels::Page::Tunnels, theme, cx);
                    panel.tunnels.target = Some(TunnelTarget {
                        backend: b.clone(),
                        name: "Loopback".into(),
                        server: "fixture".into(),
                        session: "test".into(),
                    });
                    panel.tunnels.review = Some(Review::Start(rule.clone()));
                    panel
                })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        visual_tests::capture(
            &mut cx,
            view.into(),
            &out,
            &format!("{locale}-reverse"),
            (width, 430),
        );
        view.update(&mut cx, |p, w, cx| {
            p.tunnels.hide();
            p.tunnels.form = Some(super::Form::new(Some(rule.clone()), w, cx));
            cx.notify();
        })
        .unwrap();
        visual_tests::capture(
            &mut cx,
            view.into(),
            &out,
            &format!("{locale}-form"),
            (width, 430),
        );
        view.update(&mut cx, |p, w, cx| {
            p.show(panels::Page::Snippets, theme, cx);
            p.capture_snippet_form(b.clone(), w, cx);
        })
        .unwrap();
        visual_tests::capture(
            &mut cx,
            view.into(),
            &out,
            &format!("{locale}-snippet"),
            (width, 430),
        );
        view.update(&mut cx, |p, _, cx| {
            p.show(panels::Page::Recordings, theme, cx);
            p.capture_recording_review(b.clone());
        })
        .unwrap();
        visual_tests::capture(
            &mut cx,
            view.into(),
            &out,
            &format!("{locale}-record"),
            (width, 430),
        );
    }
}
