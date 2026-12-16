//! Two independent handles to one disposable profile simulate a second
//! window editing either leg while the user is reading a host-key challenge.
use super::*;
use crate::session::manager::PostLogin;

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
