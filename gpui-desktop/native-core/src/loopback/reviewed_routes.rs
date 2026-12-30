//! Two independent handles to one disposable profile simulate a second
//! window editing either leg while the user is reading a host-key challenge.
use super::*;
use crate::{
    session::manager::{PostLogin, SshCredential},
    Login,
};

fn spec(name: &str, port: u16) -> AddServerSpec {
    AddServerSpec {
        name: name.into(),
        host: "127.0.0.1".into(),
        username: "fixture".into(),
        port,
        auth_type: "password".into(),
        credential: Some(" test fixture ".into()),
        ..Default::default()
    }
}

fn rejects_old_route(backend: &Backend, previous: &crate::Profile) {
    for policy in [PostLogin::RunConfigured, PostLogin::Skip] {
        assert!(matches!(
            backend.launch_reviewed(
                Target::Saved(previous.id.clone()), Some(previous), 80, 24, policy
            ),
            Err(reason) if reason.contains("changed")
        ));
    }
}

#[test]
fn stale_profile_while_reviewing_does_not_persist_a_key_or_authenticate() {
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let other = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (port, auth, _) = serve(&rt, None, None);
    let old = backend.add_profile(spec("staging", port)).unwrap();
    let term = backend
        .launch(Target::Saved(old.id.clone()), 80, 24)
        .unwrap();
    assert!(matches!(next(&term), BackendEvent::HostKey { .. }));

    let edit = other.edit_profile(&old.id).unwrap();
    other.update_profile(edit, spec("renamed", port)).unwrap();
    // The old name remains valid, but now belongs to a different profile.
    other.add_profile(spec("staging", port)).unwrap();
    term.trust(true).unwrap();
    assert!(matches!(next(&term), BackendEvent::Error(s) if s.contains("changed")));
    assert!(matches!(next(&term), BackendEvent::Closed));
    assert!(backend.trusted_hosts().unwrap().is_empty());
    assert_eq!(auth.load(Ordering::SeqCst), 0);
    rejects_old_route(&backend, &old);
}

#[test]
fn unchanged_target_does_not_authorize_an_edited_jump() {
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let other = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (port, auth, _) = serve(&rt, None, None);
    let (jump_port, jump_auth, _) = serve(&rt, None, Some(port));
    let jump = backend.add_profile(spec("gateway", jump_port)).unwrap();
    let mut spec_target = spec("staging", port);
    spec_target.jump_host_id = Some(jump.id.clone());
    let old = backend.add_profile(spec_target).unwrap();
    let target = Target::Saved(old.id.clone());
    let term = backend.launch(target.clone(), 80, 24).unwrap();
    assert!(matches!(next(&term), BackendEvent::HostKey {port:p,..} if p==jump_port));

    // Only the jump's credential revision changes; name and route ID are stable.
    let edit = other.edit_profile(&jump.id).unwrap();
    other
        .update_profile(edit, spec("gateway", jump_port))
        .unwrap();
    term.trust(true).unwrap();
    assert!(matches!(next(&term), BackendEvent::Error(s) if s.contains("changed")));
    assert!(matches!(next(&term), BackendEvent::Closed));
    assert!(backend.trusted_hosts().unwrap().is_empty());
    assert_eq!(jump_auth.load(Ordering::SeqCst), 0);
    assert_eq!(auth.load(Ordering::SeqCst), 0);
    rejects_old_route(&backend, &old);

    // A second edit after the jump was trusted must also block target trust.
    let term = backend.launch(target, 80, 24).unwrap();
    assert!(matches!(next(&term), BackendEvent::HostKey {port:p,..} if p==jump_port));
    term.trust(true).unwrap();
    assert!(matches!(next(&term), BackendEvent::HostKey {port:p,..} if p==port));
    let edit = other.edit_profile(&jump.id).unwrap();
    other
        .update_profile(edit, spec("new-gateway", jump_port))
        .unwrap();
    term.trust(true).unwrap();
    assert!(matches!(next(&term), BackendEvent::Error(s) if s.contains("changed")));
    assert!(matches!(next(&term), BackendEvent::Closed));
    let trusted = backend.trusted_hosts().unwrap();
    assert_eq!(trusted.len(), 1);
    assert_eq!(trusted[0].port, jump_port);
    assert_eq!(jump_auth.load(Ordering::SeqCst), 1);
    assert_eq!(auth.load(Ordering::SeqCst), 0);
}

#[test]
fn once_rechecks_the_route_and_never_runs_a_configured_command() {
    use russh::keys::ssh_key::{Cipher, Kdf, LineEnding};
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let user_key: russh::keys::PrivateKey = Ed25519Keypair::from_seed(&rand::random()).into();
    let encrypted = user_key
        .encrypt_with(
            Cipher::Aes256Ctr,
            Kdf::Bcrypt {
                salt: rand::random::<[u8; 16]>().to_vec(),
                rounds: 4,
            },
            rand::random(),
            "fixture passphrase",
        )
        .unwrap()
        .to_openssh(LineEnding::LF)
        .unwrap();

    let (port, auth, _) = serve(&rt, Some(user_key.public_key().clone()), None);
    let mut first = spec("old", port);
    first.credential = None;
    let old = backend.add_profile(first).unwrap();
    let once = |profile: &crate::Profile| {
        backend
            .launch_login(
                Target::Saved(profile.id.clone()),
                Some(profile),
                80,
                24,
                PostLogin::RunConfigured,
                Login::Once(SshCredential::PrivateKey {
                    key: encrypted.to_string(),
                    passphrase: Some("fixture passphrase".into()),
                }),
            )
            .unwrap()
    };
    let term = once(&old);
    assert!(matches!(next(&term), BackendEvent::HostKey { .. }));
    let mut renamed = spec("renamed", port);
    renamed.post_login_command = Some("should-not-run".into());
    renamed.credential = None;
    backend
        .update_profile(backend.edit_profile(&old.id).unwrap(), renamed)
        .unwrap();
    term.trust(true).unwrap();
    assert!(matches!(next(&term), BackendEvent::Error(e) if e.contains("changed")));
    assert!(matches!(next(&term), BackendEvent::Closed));
    assert_eq!(auth.load(Ordering::SeqCst), 0);
    assert!(backend.trusted_hosts().unwrap().is_empty());
    let term = once(&backend.profiles().unwrap()[0]);
    assert!(matches!(next(&term), BackendEvent::HostKey { .. }));
    term.trust(true).unwrap();
    assert!(matches!(next(&term), BackendEvent::Connected { .. }));
    expect_output(&term, b"pty:80x24");
    assert!(matches!(
        term.events.recv_timeout(Duration::from_millis(1300)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));
    assert!(backend
        .database()
        .credential_get("renamed")
        .unwrap()
        .is_none());
    term.close().unwrap();
    assert!(matches!(next(&term), BackendEvent::Closed));
}

#[test]
fn cli_and_desktop_open_the_same_route_once_even_during_first_contact() {
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (port, auth, _) = serve(&rt, None, None);
    let profile = backend.add_profile(spec("shared", port)).unwrap();
    let target = Target::Saved(profile.id.clone());
    let launch = || {
        backend
            .launch_login(
                target.clone(),
                Some(&profile),
                80,
                24,
                PostLogin::Skip,
                Login::ReuseOrStart,
            )
            .unwrap()
    };
    let term = launch();
    assert!(matches!(next(&term), BackendEvent::HostKey { .. }));
    let sessions = backend.sessions.clone();
    let (ready, started) = std::sync::mpsc::channel();
    let cli = crate::backend::runtime().unwrap().spawn(async move {
        ready.send(()).unwrap();
        sessions.open_saved("shared").await.unwrap()
    });
    started.recv_timeout(WAIT).unwrap();
    term.trust(true).unwrap();
    let BackendEvent::Connected { id } = next(&term) else {
        panic!("connect")
    };
    let (session, reused) = rt.block_on(cli).unwrap();
    assert!(reused);
    assert_eq!(session.id, id);
    assert_eq!(auth.load(Ordering::SeqCst), 1);
    expect_output(&term, b"pty:80x24");
    term.detach().unwrap();
    assert!(matches!(next(&term), BackendEvent::Closed));
    let reattached = launch();
    assert!(matches!(next(&reattached), BackendEvent::Connected {id: current} if current == id));
    expect_output(&reattached, b"pty:80x24");
    assert_eq!(auth.load(Ordering::SeqCst), 1);
    let edit = backend.edit_profile(&profile.id).unwrap();
    let mut changed = spec("shared", port);
    changed.post_login_command = Some("different-policy".into());
    backend.update_profile(edit, changed).unwrap();
    assert!(rt
        .block_on(backend.sessions.find_reusable_by_server_name("shared"))
        .is_none());
    reattached.close().unwrap();
    assert!(matches!(next(&reattached), BackendEvent::Closed));
}

#[test]
fn expired_suggestions_do_not_queue_behind_approval_or_append_to_an_edited_line() {
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (port, _, _) = serve(&rt, None, None);
    let profile = backend.add_profile(spec("shared", port)).unwrap();
    let term = backend
        .launch(Target::Saved(profile.id.clone()), 80, 24)
        .unwrap();
    assert!(matches!(next(&term), BackendEvent::HostKey { .. }));
    term.trust(true).unwrap();
    let BackendEvent::Connected { id } = next(&term) else {
        panic!("connect")
    };
    expect_output(&term, b"pty:80x24");
    let source = term.completion_source().unwrap();
    term.send(b"gi".to_vec()).unwrap();
    expect_output(&term, b"gi");
    assert!(source.review(1, "gi").is_none());
    assert!(source.review(2, "no-echo").is_none());
    let line = source.review(2, "gi").unwrap();
    let tracker = &backend.sessions.agent_input_tracker;
    let lock = rt.block_on(tracker.lock_session(&id));
    assert!(source.review(2, "gi").is_none());
    let reject = |s: &str| {
        term.complete(line.clone(), s.into()).unwrap();
        assert!(matches!(next(&term),BackendEvent::Error(e) if e.contains("expired")));
    };
    reject("t");
    drop(lock);
    reject("t\r");
    reject("t\x1b[D");
    // An independently edited line invalidates the stamp even if the final
    // tracked prefix is byte-for-byte identical and no echo has arrived yet.
    let _lane = rt.block_on(tracker.lock_session(&id));
    rt.block_on(tracker.checkpoint_and_observe(&id, "x\x7f", &[], false));
    drop(_lane);
    reject("t");
    term.send(b"-still-live\r".to_vec()).unwrap();
    expect_output(&term, b"-still-live\r");
    term.close().unwrap();
    assert!(matches!(next(&term), BackendEvent::Closed));
}
