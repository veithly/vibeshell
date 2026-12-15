#![cfg(feature = "loopback-fixture")]
use serde_json::{json, Value};
use std::{
    io::Write,
    process::{Child, Command, Stdio},
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};
use vibeshell_native_core::{
    bridge::{Bridge, Review},
    BackendEvent, SshFixture, Target, Terminal,
};

fn request(f: &SshFixture, b: &Bridge, input: Option<Value>) -> Child {
    let mut child = Command::new(env!("CARGO_BIN_EXE_vibeshell-session"))
        .args([if input.is_some() { "mcp" } else { "read" }, b.link()])
        .env("VIBESHELL_GPUI_DATA_DIR", f.bridge_test_profile())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(input) = input {
        let mut pipe = child.stdin.take().unwrap();
        for call in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":input}),
        ] {
            writeln!(pipe, "{call}").unwrap();
        }
    }
    child
}
fn pending(b: &Bridge) -> Review {
    let start = Instant::now();
    loop {
        if let Some(item) = b.pending() {
            return item;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "Missing approval"
        );
        thread::sleep(Duration::from_millis(10));
    }
}
fn next(t: &Terminal) -> BackendEvent {
    t.events.recv_timeout(Duration::from_secs(10)).unwrap()
}
fn connection(f: &SshFixture) -> (Terminal, String) {
    let term = f
        .backend
        .launch(Target::Saved(f.profile.id.clone()), 80, 24)
        .unwrap();
    assert!(matches!(next(&term), BackendEvent::HostKey { .. }));
    term.trust(true).unwrap();
    let BackendEvent::Connected { id } = next(&term) else {
        panic!("Missing SSH owner")
    };
    assert!(matches!(next(&term), BackendEvent::Output(_)));
    (term, id)
}
fn responses(child: Child) -> Vec<Value> {
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    let replies = std::str::from_utf8(&result.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect::<Vec<Value>>();
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[1]["result"]["tools"][0]["name"], "session_read");
    assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 1);
    replies
}

#[test]
fn cli_and_mcp_read_only_the_frozen_approved_session() {
    let f = SshFixture::new();
    let (term, id) = connection(&f);
    let b = f.backend.share_ssh_excerpt(&id).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = f
            .bridge_test_profile()
            .join(format!("session-{}", b.link()));
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(
            path.join("link.json")
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let cli = request(&f, &b, None);
    let first = pending(&b);
    assert_eq!(first.source, "cli.session_read");
    assert_eq!(first.excerpt, "pty:80x24");
    term.send(b"DO-NOT-SHARE\x1b!".to_vec()).unwrap();
    assert!(matches!(next(&term), BackendEvent::Output(_)));
    assert!(b.decide(&first.id, true));
    let output = cli.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"pty:80x24\n");
    let mcp = request(
        &f,
        &b,
        Some(json!({"name":"session_read","arguments":{"max_bytes":2}})),
    );
    let second = pending(&b);
    assert_eq!(second.source, "mcp.session_read");
    assert_eq!(second.excerpt, "\\u{1b}!");
    assert!(!b.decide(&first.id, true));
    assert!(b.decide(&second.id, true));
    let r = responses(mcp);
    assert_eq!(r[2]["result"]["isError"], false);
    assert_eq!(r[2]["result"]["content"][0]["text"], second.excerpt);

    for invalid in [
        json!({"name":"session_read","arguments":{"session_id":"other"}}),
        json!({"name":"session_input"}),
        json!({"name":"session_read","arguments":{"max_bytes":5000}}),
    ] {
        let r = responses(request(&f, &b, Some(invalid)));
        assert_eq!(r[2]["error"]["code"], -32602);
        assert!(b.pending().is_none());
    }
    let denied = request(&f, &b, None);
    let third = pending(&b);
    assert!(b.decide(&third.id, false));
    let output = denied.wait_with_output().unwrap();
    assert!(!output.status.success() && output.stdout.is_empty());
    assert!(!String::from_utf8(output.stderr)
        .unwrap()
        .contains("DO-NOT-SHARE"));
    let history = f
        .backend
        .database()
        .agent_activity_list(None, None, 40)
        .unwrap();
    assert_eq!(
        history
            .iter()
            .filter(|e| e.origin.as_deref() == Some("gpui-bridge"))
            .count(),
        6
    );
    assert!(history
        .iter()
        .filter(|e| e.origin.as_deref() == Some("gpui-bridge"))
        .all(|e| !e.event.summary.contains("DO-NOT-SHARE")));
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
}

#[test]
fn closing_owner_or_review_does_not_grant_access() {
    let f = SshFixture::new();
    let (term, id) = connection(&f);
    let b = f.backend.share_ssh_excerpt(&id).unwrap();
    let path = f
        .bridge_test_profile()
        .join(format!("session-{}", b.link()));
    let denied = request(&f, &b, None);
    let _pending = pending(&b);
    drop(b);
    assert!(!path.exists());
    let result = denied.wait_with_output().unwrap();
    assert!(!result.status.success() && result.stdout.is_empty());
    let b = f.backend.share_ssh_excerpt(&id).unwrap();
    let mut closed = request(&f, &b, None);
    let pending_client = pending(&b);
    closed.kill().unwrap();
    closed.wait().unwrap();
    let start = Instant::now();
    while b.pending().is_some() {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!b.decide(&pending_client.id, true));
    let stale = request(&f, &b, None);
    let review = pending(&b);
    term.close().unwrap();
    while !matches!(next(&term), BackendEvent::Closed) {}
    b.decide(&review.id, true);
    let result = stale.wait_with_output().unwrap();
    assert!(!result.status.success() && result.stdout.is_empty());
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
}

#[cfg(unix)]
#[test]
fn companion_rejects_shared_or_aliased_tickets_without_prompting() {
    use std::{
        fs,
        os::unix::fs::{symlink, PermissionsExt},
    };
    let f = SshFixture::new();
    let (_term, id) = connection(&f);
    let b = f.backend.share_ssh_excerpt(&id).unwrap();
    let dir = f
        .bridge_test_profile()
        .join(format!("session-{}", b.link()));
    let file = dir.join("link.json");
    let other = dir.join("copy.json");
    let denied = || {
        let result = request(&f, &b, None).wait_with_output().unwrap();
        assert!(!result.status.success() && result.stdout.is_empty());
        assert!(b.pending().is_none());
    };
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o710)).unwrap();
    denied();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    denied();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::hard_link(&file, &other).unwrap();
    denied();
    fs::remove_file(&file).unwrap();
    symlink(&other, &file).unwrap();
    denied();
    fs::remove_file(&other).unwrap();
    assert!(f.backend.share_history(None).unwrap().0.is_empty());
}
