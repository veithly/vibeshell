//! All file requests traverse the same authenticated russh channel and request
//! queue as a live panel. Fixture-only prefixes select protocol failure modes.
use super::*;
use std::{fs, time::Instant};

#[test]
fn transfer_failures_never_publish_partial_files_or_replace_a_competitor() {
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (port, auth, _) = serve(&rt, None, None);
    let profile = backend
        .add_profile(AddServerSpec {
            name: "transfers".into(),
            host: "127.0.0.1".into(),
            port,
            username: "fixture".into(),
            auth_type: "password".into(),
            credential: Some(" test fixture ".into()),
            ..Default::default()
        })
        .unwrap();
    let terminal = backend.launch(Target::Saved(profile.id), 80, 24).unwrap();
    assert!(matches!(next(&terminal), BackendEvent::HostKey { .. }));
    terminal.trust(true).unwrap();
    let BackendEvent::Connected { id } = next(&terminal) else {
        panic!("not connected")
    };
    expect_output(&terminal, b"pty:80x24");

    let files = backend.sftp(&id).unwrap();
    let request = |cmd| files.request(cmd).unwrap().recv_timeout(WAIT).unwrap();
    let local = root.path().join("local.bin");
    let data = vec![0x99; 256 * 1024 + 1];
    fs::write(&local, &data).unwrap();
    let upload = |remote: &str| SftpCommand::Upload {
        local: local.clone(),
        remote: remote.into(),
    };
    let list = || {
        let SftpResponse::Entries(entries) = request(SftpCommand::List(".".into())).unwrap() else {
            panic!("not a listing")
        };
        entries.into_iter().map(|e| e.name).collect::<Vec<_>>()
    };
    let read = |remote: &str| {
        let SftpResponse::Data(bytes) = request(SftpCommand::Read(remote.into())).unwrap() else {
            panic!("not file data")
        };
        bytes
    };

    for remote in ["/fail-write/out", "/fail-close/out", "/truncate/out"] {
        assert!(request(upload(remote)).is_err());
        assert!(
            list().is_empty(),
            "destination or partial survived: {remote}"
        );
    }

    let (response, control) = files.transfer(upload("/slow/test")).unwrap();
    let deadline = Instant::now() + WAIT;
    while control.progress().0 == 0 {
        assert!(Instant::now() < deadline, "no acknowledged write");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(control.progress().1, data.len() as u64);
    assert!(control.cancel());
    assert!(response
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap_err()
        .contains("canceled"));
    assert!(list().is_empty());

    let race = "/race/collision";
    assert!(request(upload(race)).is_err());
    assert_eq!(list(), ["collision"]);
    assert_eq!(read(race), b"other client");
    assert!(request(upload(race))
        .unwrap_err()
        .contains("Destination exists"));
    assert_eq!(read(race), b"other client");

    let complete = "/unconfirmed/complete";
    assert!(request(upload(complete))
        .unwrap_err()
        .contains("not confirmed"));
    assert_eq!(read(complete), data);
    assert_eq!(list(), ["collision", "complete"]);

    let short = "/short-download/short";
    request(upload(short)).unwrap();
    let dest = root.path().join("download");
    fs::create_dir(&dest).unwrap();
    assert!(request(SftpCommand::Download {
        remote: short.into(),
        local: dest.join("out")
    })
    .unwrap_err()
    .contains("Incomplete transfer"));
    assert_eq!(dest.read_dir().unwrap().count(), 0);

    fs::write(&local, []).unwrap();
    let (response, control) = files.transfer(upload("/fixture/empty")).unwrap();
    response.recv_timeout(WAIT).unwrap().unwrap();
    assert!(!control.cancel());
    assert!(read("/fixture/empty").is_empty());

    let warning = request(upload("/cleanup-denied/not-published")).unwrap_err();
    let names = list();
    assert!(!names.iter().any(|n| n == "not-published"));
    let partial = names
        .iter()
        .find(|n| n.starts_with(".vibeshell-") && n.ends_with(".part"))
        .unwrap();
    assert!(warning.contains("cleanup") && warning.contains(partial));

    assert_eq!(auth.load(Ordering::SeqCst), 1);
    terminal.send(b"still connected".to_vec()).unwrap();
    expect_output(&terminal, b"still connected");
    terminal.close().unwrap();
    assert!(matches!(next(&terminal), BackendEvent::Closed));
}
