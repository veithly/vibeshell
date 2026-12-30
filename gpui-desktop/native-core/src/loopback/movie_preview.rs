//! Fail closed on the actual encrypted loopback transport, including a
//! receiver cancelled after the first full 32 KiB staging write.
use super::*;

#[test]
fn movie_preview_rejects_incomplete_retargeted_cancelled_and_stale_reads() {
    let peer = SshFixture::new();
    let terminal = peer
        .backend
        .launch(Target::Saved(peer.profile.id.clone()), 80, 24)
        .unwrap();
    assert!(matches!(next(&terminal), BackendEvent::HostKey { .. }));
    terminal.trust(true).unwrap();
    let BackendEvent::Connected { id } = next(&terminal) else {
        panic!("not connected")
    };
    let files = peer.backend.sftp(&id).unwrap();
    let request = |cmd| files.request(cmd).unwrap().recv_timeout(WAIT).unwrap();
    let seed = peer._root.path().join("source.mp4");
    let mut bytes = vec![0; 65536];
    bytes[..16].copy_from_slice(b"\0\0\0\x10ftypisom\0\0\0\0");
    std::fs::write(&seed, &bytes).unwrap();
    let len = bytes.len() as u64;
    for name in ["valid", "short", "extra", "swapped", "paused", "replaced"] {
        request(SftpCommand::Upload {
            local: seed.clone(),
            remote: format!("/fixture/{name}.mp4"),
        })
        .unwrap();
    }
    let endpoint = files.document_endpoint().unwrap().clone();
    let read = |name: &str, size, origin: &str, route| {
        let (cmd, ticket) = SftpCommand::stage_movie(
            origin.to_owned(),
            route,
            peer.profile.clone(),
            format!("/fixture/{name}.mp4"),
            Some(size),
        );
        let response = request(cmd);
        drop(ticket);
        response
    };
    for name in [
        "short",
        "extra",
        "swapped",
        "replaced",
        "../fixture/valid",
        "./valid",
    ] {
        assert!(
            read(name, len, &id, Some(endpoint.clone())).is_err(),
            "{name}"
        );
    }
    for size in [len - 1, len + 1, crate::MovieFile::LIMIT + 1] {
        assert!(read("valid", size, &id, Some(endpoint.clone())).is_err());
    }
    let mut wrong = endpoint.clone();
    wrong.host.push('x');
    let before = peer.sftp_counts();
    assert!(read("valid", len, &id, None).is_err());
    assert!(read("valid", len, &id, Some(wrong)).is_err());
    assert!(read("valid", len, "other", Some(endpoint.clone())).is_err());
    assert_eq!(peer.sftp_counts(), before);
    let pause = || {
        let (cmd, ticket) = SftpCommand::stage_movie(
            id.clone(),
            Some(endpoint.clone()),
            peer.profile.clone(),
            "/fixture/paused.mp4".into(),
            Some(len),
        );
        let rx = files.request(cmd).unwrap();
        peer._runtime.block_on(async {
            tokio::time::timeout(WAIT, peer.traffic.movie_paused.notified())
                .await
                .unwrap()
        });
        (rx, ticket)
    };
    let (cancelled, ticket) = pause();
    drop(ticket);
    assert!(cancelled
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap_err()
        .contains("cancelled"));
    peer.release_observation();
    assert!(
        matches!(read("valid", len, &id, Some(endpoint.clone())), Ok(SftpResponse::Movie(m)) if m.size() == len)
    );
    let (changed, _ticket) = pause();
    let mut edited = peer
        .backend
        .database()
        .server_get(&peer.profile.id)
        .unwrap()
        .unwrap();
    edited.port = peer.destination;
    peer.backend.database().server_update(&edited).unwrap();
    peer.release_observation();
    assert!(changed.recv_timeout(WAIT).unwrap().is_err());
    let count = peer.sftp_counts();
    assert!(read("valid", len, &id, Some(endpoint.clone())).is_err());
    assert_eq!(peer.sftp_counts(), count);
    assert_eq!(count.1, 0);
    assert_eq!(peer.auth.load(Ordering::SeqCst), 1);
    terminal.close().unwrap();
}
