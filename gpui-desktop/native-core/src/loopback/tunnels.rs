//! Test the same typed entry point used by the GPUI panel, including real
//! direct-tcpip, forwarded-tcpip and SOCKS5 traffic. No shell is involved.
use super::*;
use crate::{
    storage::{TunnelConfig, TunnelStatus, TunnelType},
    TunnelAction::{self, *},
};
use std::{
    io::{Read, Write},
    net::TcpStream,
};

#[test]
fn tunnel_panel_owns_all_three_modes_and_rejects_stale_or_foreign_operations() {
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (destination, target_auth, _) = serve(&rt, None, None);
    let (port, auth, _) = serve(&rt, None, Some(destination));
    let profile = backend
        .add_profile(AddServerSpec {
            name: "forward".into(),
            host: "127.0.0.1".into(),
            port,
            username: "fixture".into(),
            auth_type: "password".into(),
            credential: Some(" test fixture ".into()),
            ..Default::default()
        })
        .unwrap();
    let launch = |first| {
        let terminal = backend
            .launch(Target::Saved(profile.id.clone()), 80, 24)
            .unwrap();
        if first {
            assert!(matches!(next(&terminal), BackendEvent::HostKey { .. }));
            terminal.trust(true).unwrap();
        }
        let BackendEvent::Connected { id } = next(&terminal) else {
            panic!("not connected")
        };
        expect_output(&terminal, b"pty:80x24");
        (terminal, id)
    };
    let (terminal, id) = launch(true);
    let (_second, other) = launch(false);
    let request = |session: &str, server: &str, action: TunnelAction| {
        backend
            .tunnel_request(session, server, action)
            .unwrap()
            .recv_timeout(WAIT)
            .unwrap()
    };
    let own = |action| request(&id, &profile.id, action);
    assert!(request(&id, "not-this-profile", Refresh).is_err());
    assert!(request("not-this-tab", &profile.id, Refresh).is_err());
    for kind in [TunnelType::Local, TunnelType::Remote, TunnelType::Dynamic] {
        let config = TunnelConfig {
            id: String::new(),
            server_id: profile.id.clone(),
            tunnel_type: kind.clone(),
            local_host: "127.0.0.1".into(),
            local_port: if kind == TunnelType::Remote {
                destination
            } else {
                0
            },
            remote_host: (kind != TunnelType::Dynamic).then(|| "127.0.0.1".into()),
            remote_port: match kind {
                TunnelType::Local => Some(destination),
                TunnelType::Remote => Some(0),
                TunnelType::Dynamic => None,
            },
            auto_start: false,
            enabled: true,
        };
        let mut saved = own(Save {
            previous: None,
            config,
        })
        .unwrap();
        assert!(saved.active.is_empty());
        assert_eq!(saved.configs.len(), 1);
        let selected = saved.configs.remove(0);
        let mut stale = selected.clone();
        stale.local_host = "::1".into();
        assert!(own(Start(stale.clone())).is_err());
        assert!(own(Delete(stale)).is_err());
        let mut active = own(Start(selected.clone())).unwrap();
        let info = active.active.remove(0);
        assert_eq!(info.status, TunnelStatus::Active);
        assert_eq!(info.config.id, selected.id);
        assert!(own(Delete(selected.clone())).is_err());
        assert!(request(&other, &profile.id, Stop(info.id.clone())).is_err());
        assert!(request(&other, &profile.id, Start(selected.clone())).is_err());
        assert!(request(&other, &profile.id, Refresh)
            .unwrap()
            .active
            .is_empty());
        let assigned = if kind == TunnelType::Remote {
            info.config.remote_port.unwrap()
        } else {
            info.config.local_port
        };
        assert_ne!(assigned, 0);
        let mut stream = TcpStream::connect(("127.0.0.1", assigned)).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        if kind == TunnelType::Dynamic {
            stream.write_all(&[5, 1, 0]).unwrap();
            let mut chosen = [0; 2];
            stream.read_exact(&mut chosen).unwrap();
            assert_eq!(chosen, [5, 0]);
            let [hi, lo] = destination.to_be_bytes();
            stream
                .write_all(&[5, 1, 0, 1, 127, 0, 0, 1, hi, lo])
                .unwrap();
            let mut reply = [0; 10];
            stream.read_exact(&mut reply).unwrap();
            assert_eq!(&reply[..2], &[5, 0]);
        }
        let mut hello = [0; 8];
        stream.read_exact(&mut hello).unwrap();
        assert_eq!(&hello, b"SSH-2.0-");
        // Receiving the prefix does not synchronize with the forwarding
        // task's stats increment, which occurs after the socket write.
        // Keep the connection open and wait for the same live counter.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let stats = own(Refresh).unwrap().active.remove(0);
            assert_eq!(stats.id, info.id);
            assert_eq!(stats.active_connections, 1);
            if stats.bytes_out >= 8 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{kind:?} tunnel relayed the SSH prefix but only counted {} bytes",
                stats.bytes_out
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(stream);
        assert!(own(Stop(info.id)).unwrap().active.is_empty());
        for _ in 0..100 {
            if TcpStream::connect(("127.0.0.1", assigned)).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(TcpStream::connect(("127.0.0.1", assigned)).is_err());
        assert!(own(Delete(selected)).unwrap().configs.is_empty());
    }
    assert_eq!(auth.load(Ordering::SeqCst), 2);
    assert_eq!(target_auth.load(Ordering::SeqCst), 0);
    terminal.close().unwrap();
    assert!(matches!(next(&terminal), BackendEvent::Closed));
    assert!(own(Refresh).is_err());
}
