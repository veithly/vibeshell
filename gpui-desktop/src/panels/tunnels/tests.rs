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
    assert!(cx.debug_bounds("toolbar-SSH Tunnels").is_none());
    click(cx, "trust-and-connect");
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
