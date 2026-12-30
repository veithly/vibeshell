//! Real CLI binary and authenticated HTTP requests against a single disposable
//! GPUI owner. The SSH peer echoes PTY bytes; it doesn't execute a shell.
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Command, Stdio},
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};
use vibeshell_core::{
    mcp::{gateway::GatewayManifest, guard::GUARD_CONFIG_KEY, server::AgentActivityStatus},
    session::manager::PostLogin,
    AgentServices, BackendEvent, Login, SshFixture, Target, Terminal,
};

const WAIT: Duration = Duration::from_secs(10);

fn desktop_cli() -> Command {
    let binary = std::env::var_os("VIBESHELL_TEST_GPUI_CLI")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_vibeshell-gpui-cli").into());
    Command::new(binary)
}

#[test]
fn versions_follow_the_native_and_legacy_channels_without_opening_a_profile() {
    for flag in ["--version", "version"] {
        for (mut command, name, version) in [
            (
                desktop_cli(),
                "vibeshell-gpui-cli",
                vibeshell_core::GPUI_VERSION,
            ),
            (
                Command::new(env!("CARGO_BIN_EXE_vibeshell")),
                "vibeshell",
                env!("CARGO_PKG_VERSION"),
            ),
        ] {
            let output = command
                .arg(flag)
                .env("VIBESHELL_GPUI_DATA_DIR", "invalid-relative-home")
                .env("VIBESHELL_SKIP_SKILL_AUTO_INSTALL", "1")
                .output()
                .unwrap();
            assert!(output.status.success());
            assert_eq!(
                String::from_utf8(output.stdout).unwrap().trim(),
                format!("{name} {version}")
            );
        }
    }
}

fn cli(f: &SshFixture, args: &[&str]) -> Command {
    let mut cmd = desktop_cli();
    cmd.arg("--gpui-home")
        .arg(f.bridge_test_profile())
        .args(args)
        .env(
            "VIBESHELL_GPUI_DATA_DIR",
            f.bridge_test_profile().join("wrong"),
        )
        .env("VIBESHELL_IPC_NAME", "ignored-legacy-override")
        .env("VIBESHELL_SKIP_SKILL_AUTO_INSTALL", "1")
        .env(
            "VIBESHELL_SESSION_STORE",
            f.bridge_test_profile().join("must-not-be-used.json"),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn pending(service: &AgentServices, session: &str) -> String {
    let start = Instant::now();
    loop {
        if let Some(item) = service.pending().first() {
            assert_eq!(item.session_id.as_deref(), Some(session));
            return item.id.clone();
        }
        assert!(start.elapsed() < WAIT, "missing desktop review");
        thread::sleep(Duration::from_millis(20));
    }
}
fn next(t: &Terminal) -> BackendEvent {
    t.events.recv_timeout(WAIT).unwrap()
}
fn echo(t: &Terminal, expected: &[u8]) {
    let mut out = Vec::new();
    while out.len() < expected.len() {
        let BackendEvent::Output(data) = next(t) else {
            panic!("expected SSH output")
        };
        out.extend(data);
    }
    assert_eq!(out, expected);
}
fn mcp_response(path: &str, tool: &str, args: Value) -> Option<Value> {
    let manifest: GatewayManifest = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let endpoint = manifest.endpoint.unwrap();
    let addr = endpoint
        .strip_prefix("http://127.0.0.1:")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let mut stream = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, addr)).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let body = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":tool,"arguments":args}}).to_string();
    write!(stream, "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nConnection: close\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{}", manifest.token.unwrap(),body.len(),body).unwrap();
    let mut raw = String::new();
    match stream.read_to_string(&mut raw) {
        Ok(0) => return None,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ) =>
        {
            return None
        }
        Err(e) => panic!("MCP response failed: {e}"),
        Ok(_) => (),
    }
    assert!(raw.starts_with("HTTP/1.1 200"));
    let message: Value = serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert!(message["error"].is_null());
    Some(message["result"].clone())
}

fn mcp(path: &str, tool: &str, args: Value) -> Value {
    mcp_response(path, tool, args).expect("unexpected MCP disconnect")
}

fn file_session_lifetimes(f: &SshFixture, path: &str, original_id: &str) {
    let name = f.profile.name.as_str();
    let db = f.backend.database();
    let ok = |args: &[&str]| {
        let result = cli(f, args).output().unwrap();
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    assert_eq!(ok(&["sftp", name, "pwd"]).trim(), "/fixture");
    ok(&[
        "add-file",
        name,
        "/fixture/共享.txt",
        "--content",
        "same transport",
    ]);
    assert_eq!(
        ok(&["get-content", name, "/fixture/共享.txt"]).trim(),
        "same transport"
    );
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
    let rejected = mcp(
        path,
        "sftp_sync_directory",
        json!({"session_id":original_id,
        "local_path":"unused", "remote_path":"/fixture", "delete_extra":true}),
    );
    assert_eq!(rejected["isError"], true, "{rejected}");
    assert!(rejected["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("delete_extra"));

    // Same display name, different endpoint. The other loopback service is
    // deliberately untrusted. Neither file entry point can borrow the old SSH.
    let mut server = db.server_get(&f.profile.id).unwrap().unwrap();
    server.port = f.destination;
    db.server_update(&server).unwrap();
    for args in [
        vec!["sftp", name, "pwd"],
        vec!["get-content", name, "/fixture/共享.txt"],
    ] {
        let result = cli(f, &args).output().unwrap();
        assert!(!result.status.success(), "{args:?} read the previous host");
    }
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
    // Changing a policy on the original endpoint also retires the old route.
    server.port = f.profile.port;
    server.post_login_command = Some("do-not-run-in-files".into());
    db.server_update(&server).unwrap();
    let mut repl = cli(f, &["sftp", name])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(repl.stdout.take().unwrap());
    let mut banner = String::new();
    stdout.read_line(&mut banner).unwrap();
    assert!(banner.contains("via SFTP"), "{banner}");
    assert_eq!(f.auth.load(Ordering::SeqCst), 2);
    let live = f.backend.live_sessions().unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].id, original_id);
    let file_id = db
        .agent_activity_list(None, None, 50)
        .unwrap()
        .into_iter()
        .find(|r| {
            r.event.tool == "cli.files_open"
                && r.event
                    .session_id
                    .as_deref()
                    .is_some_and(|id| id != original_id)
        })
        .and_then(|r| r.event.session_id)
        .unwrap();
    assert!(!ok(&["sessions"]).contains(&file_id));
    assert_eq!(
        mcp(path, "session_attach", json!({"session_id":file_id}))["isError"],
        true
    );
    assert!(!cli(f, &["send-key", &file_id, "wrong shell"])
        .status()
        .unwrap()
        .success());
    let profile = f
        .backend
        .profiles()
        .unwrap()
        .into_iter()
        .find(|s| s.id == server.id)
        .unwrap();
    let tab = f
        .backend
        .launch_login(
            Target::Saved(profile.id.clone()),
            Some(&profile),
            80,
            24,
            PostLogin::Skip,
            Login::ReuseOrStart,
        )
        .unwrap();
    let BackendEvent::Connected { id: new_id } = next(&tab) else {
        panic!("no new desktop connection")
    };
    assert_ne!(new_id, original_id);
    assert_ne!(new_id, file_id);
    assert_eq!(f.auth.load(Ordering::SeqCst), 3);
    echo(&tab, b"pty:80x24");
    repl.stdin
        .take()
        .unwrap()
        .write_all(b"pwd\nquit\n")
        .unwrap();
    let mut tail = String::new();
    stdout.read_to_string(&mut tail).unwrap();
    assert!(
        repl.wait().unwrap().success() && tail.contains("/fixture"),
        "{tail}"
    );
    tab.send(b"still open".to_vec()).unwrap();
    echo(&tab, b"still open");
    assert_eq!(f.backend.live_sessions().unwrap().len(), 2);
    tab.close().unwrap();
    assert!(matches!(next(&tab), BackendEvent::Closed));
    server.post_login_command = None;
    db.server_update(&server).unwrap();
}

#[test]
fn gpui_owns_cli_and_authenticated_mcp() {
    // Don't change process-global environment while other tests are running.
    if std::env::var_os("VIBESHELL_TEST_GPUI_CHILD").is_none() {
        let f = SshFixture::new();
        let root = f.bridge_test_profile().join("test-home");
        std::fs::create_dir(&root).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "gpui_owns_cli_and_authenticated_mcp",
                "--nocapture",
            ])
            .env("VIBESHELL_TEST_GPUI_CHILD", "1")
            .env("HOME", &root)
            .env("USERPROFILE", &root)
            .env("APPDATA", &root)
            .env("LOCALAPPDATA", &root)
            .env("XDG_DATA_HOME", &root)
            .env("XDG_RUNTIME_DIR", &root)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!root.join("com.vibeshell.desktop").exists());
        assert!(!root.join(".vibeshell").exists());
        return;
    }
    let f = SshFixture::new();
    let db = f.backend.database();
    db.set_setting(GUARD_CONFIG_KEY, r#"{"customPatterns":["review-me"]}"#)
        .unwrap();
    let t = f
        .backend
        .launch(Target::Saved(f.profile.id.clone()), 80, 24)
        .unwrap();
    assert!(matches!(next(&t), BackendEvent::HostKey { .. }));
    t.trust(true).unwrap();
    let BackendEvent::Connected { id } = next(&t) else {
        panic!("no SSH owner")
    };
    echo(&t, b"pty:80x24");
    for args in [
        vec!["ssh", "--help"],
        vec!["servers", "add", "--help"],
        vec!["ssh-session", "999"],
        vec!["ssh", "example"],
    ] {
        let result = cli(&f, &args).output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        let help = args.last() == Some(&"--help");
        assert_eq!(result.status.success(), help, "{text}");
        assert!(
            !text.contains("vibeshell ")
                && !text.contains("starts a headless daemon automatically"),
            "{text}"
        );
        if !help {
            assert!(
                text.contains("--gpui-home") && text.contains("vibeshell-gpui-cli"),
                "{text}"
            );
        }
    }
    let services = f.backend.start_agent_services().unwrap();
    assert!(f.backend.start_agent_services().is_err());
    let path = services.status().manifest_path;
    let list = cli(&f, &["sessions"]).output().unwrap();
    assert!(
        list.status.success(),
        "{}",
        String::from_utf8_lossy(&list.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&list.stdout).matches(&id).count(),
        1
    );
    let mut legacy = Command::new(env!("CARGO_BIN_EXE_vibeshell"));
    let old = legacy
        .args(["--gpui", "sessions"])
        .env("VIBESHELL_GPUI_DATA_DIR", f.bridge_test_profile())
        .output()
        .unwrap();
    assert!(old.status.success() && String::from_utf8_lossy(&old.stdout).contains(&id));
    let default = desktop_cli()
        .arg("sessions")
        .env("VIBESHELL_GPUI_DATA_DIR", f.bridge_test_profile())
        .output()
        .unwrap();
    assert!(default.status.success());
    assert_eq!(default.stdout, list.stdout);
    assert_eq!(String::from_utf8_lossy(&list.stdout).lines().count(), 2);
    let sessions = mcp(&path, "session_list", json!({}));
    let sessions: Value =
        serde_json::from_str(sessions["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(sessions.as_array().unwrap().len(), 1);
    assert!(id.starts_with(sessions[0]["id"].as_str().unwrap()));
    let send = || {
        cli(&f, &["send-key", &id, "printf review-me", "enter"])
            .spawn()
            .unwrap()
    };
    let info = f.backend.live_sessions().unwrap().pop().unwrap();
    assert_eq!(info.id, id);
    assert!(f.backend.attach_existing(&info, 80, 24).is_err());
    let clients = || f.backend.live_sessions().unwrap()[0].clients;
    let attach = |tool| mcp(&path, tool, json!({"session_id":id}));
    assert_eq!(clients(), 1);
    assert_eq!(attach("session_detach")["isError"], true);
    assert_eq!(clients(), 1);
    for _ in 0..2 {
        assert_ne!(attach("session_attach")["isError"], true);
        assert_eq!(clients(), 2);
    }
    assert_ne!(attach("session_detach")["isError"], true);
    assert_eq!(clients(), 1);
    let protected = |name: &str, sid: &str, reason: &str| {
        let deleted = cli(&f, &["servers", "delete", name, "--yes"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&deleted.stderr);
        assert!(
            !deleted.status.success() && error.contains(reason),
            "{error}"
        );
        let result = mcp(&path, "server_delete", json!({"id":sid}));
        assert_eq!(result["isError"], true, "{result}");
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{result}"
        );
        assert!(db.server_get(sid).unwrap().is_some());
    };
    protected(&f.profile.name, &info.server_id, "active sessions");
    assert_eq!(clients(), 1);
    t.detach().unwrap();
    assert!(matches!(next(&t), BackendEvent::Closed));
    assert!(!f.backend.is_displayed(&id));
    let run = cli(&f, &["send-key", &id, "detached-echo", "enter"])
        .output()
        .unwrap();
    assert!(run.status.success());
    let t = f.backend.attach_existing(&info, 80, 24).unwrap();
    assert!(matches!(next(&t),BackendEvent::Connected {id: owner} if owner == id));
    echo(&t, b"pty:80x24detached-echo\r");
    let denied = send();
    let first = pending(&services, &id);
    t.send(b"must not be queued".to_vec()).unwrap();
    assert!(matches!(next(&t), BackendEvent::Error(e) if e.contains("not sent")));
    let busy = cli(&f, &["send-key", &id, "not queued"]).output().unwrap();
    assert!(!busy.status.success());
    let busy = mcp(
        &path,
        "session_send_input",
        json!({"session_id":id, "data":"not queued"}),
    );
    assert_eq!(busy["isError"], true, "{busy}");
    assert!(services.decide(&first, false));
    assert!(!denied.wait_with_output().unwrap().status.success());
    let allowed = send();
    let second = pending(&services, &id);
    assert!(!services.decide(&first, true));
    assert!(services.decide(&second, true));
    assert!(!services.decide(&second, true));
    assert!(allowed.wait_with_output().unwrap().status.success());
    echo(&t, b"printf review-me\r");
    let args = json!({"session_id":id,"data":"printf review-me MCP","append_enter":true});
    let p = path.clone();
    let request = thread::spawn(move || mcp(&p, "session_send_input", args));
    let third = pending(&services, &id);
    assert!(services.decide(&third, true));
    assert_ne!(request.join().unwrap()["isError"], true);
    echo(&t, b"printf review-me MCP\r");
    let denied_file = mcp(
        &path,
        "sftp_upload",
        json!({"session_id":id,"local_path":path,"remote_path":"/fixture/forbidden"}),
    );
    assert_eq!(denied_file["isError"], true);
    let update = mcp(
        &path,
        "server_update",
        json!({"id":info.server_id,"host":"different.example.invalid"}),
    );
    assert_eq!(update["isError"], true);
    assert_eq!(f.backend.profiles().unwrap()[0].host, "127.0.0.1");
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
    file_session_lifetimes(&f, &path, &id);
    let source = f.bridge_test_profile().join("fixture.ssh");
    std::fs::write(
        &source,
        "Host sample\n    HostName sample.example.invalid\n    User example\n",
    )
    .unwrap();
    let import = [
        "import",
        "openssh",
        "--path",
        source.to_str().unwrap(),
        "--json",
    ];
    let imported = cli(&f, &import).output().unwrap();
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&imported.stdout).unwrap()["imported"],
        1
    );
    assert_eq!(f.backend.profiles().unwrap().len(), 2);
    let jump = db.server_get_by_name("sample").unwrap().unwrap();
    let mut child = jump.clone();
    child.id.clear();
    child.name = "through-sample".into();
    child.jump_host_id = Some(jump.id.clone());
    db.server_add(&mut child).unwrap();
    protected(&jump.name, &jump.id, "jump host");
    assert_eq!(
        db.server_get(&child.id)
            .unwrap()
            .unwrap()
            .jump_host_id
            .as_ref(),
        Some(&jump.id)
    );
    assert!(cli(&f, &["servers", "delete", &child.name, "--yes"])
        .status()
        .unwrap()
        .success());
    assert!(db.server_get(&child.id).unwrap().is_none());
    let mut route = cli(
        &f,
        &[
            "proxy",
            "set",
            "--mode",
            "custom",
            "--url",
            "socks5://proxy.invalid:91",
            "--username",
            "fixture",
            "--password-stdin",
        ],
    )
    .stdin(Stdio::piped())
    .spawn()
    .unwrap();
    route
        .stdin
        .take()
        .unwrap()
        .write_all(b" fixture-only-secret ")
        .unwrap();
    let applied = route.wait_with_output().unwrap();
    assert!(applied.status.success());
    let route = cli(&f, &["proxy", "show"]).output().unwrap();
    assert_eq!(applied.stdout, route.stdout);
    assert_eq!(
        serde_json::from_slice::<Value>(&route.stdout).unwrap()["hasPassword"],
        true
    );
    assert!(!String::from_utf8_lossy(&route.stdout).contains("fixture-only-secret"));
    assert!(cli(&f, &["proxy", "set", "--mode", "direct"])
        .status()
        .unwrap()
        .success());
    // The accepted, authenticated HTTP connection deliberately never finishes
    // its JSON body. Stopping access must not wait for this client to close.
    let manifest: GatewayManifest = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let port = manifest
        .endpoint
        .unwrap()
        .strip_prefix("http://127.0.0.1:")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let mut slow = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).unwrap();
    slow.set_read_timeout(Some(WAIT)).unwrap();
    write!(slow,"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nContent-Length: 900\r\nExpect: 100-continue\r\n\r\n",manifest.token.unwrap()).unwrap();
    let mut confirm = [0; 25];
    slow.read_exact(&mut confirm).unwrap();
    assert!(confirm.starts_with(b"HTTP/1.1 100"));
    slow.write_all(b"{").unwrap();
    assert_ne!(attach("session_attach")["isError"], true);
    assert_eq!(clients(), 2);
    let cancelled = send();
    let stale = pending(&services, &id);
    let (stopped_tx, stopped_rx) = std::sync::mpsc::channel();
    let stopper = thread::spawn(move || {
        drop(services);
        let _ = stopped_tx.send(());
    });
    stopped_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("revocation stalled on an incomplete MCP request");
    stopper.join().unwrap();
    assert_eq!(clients(), 1);
    match slow.read(&mut [0; 1]) {
        Ok(0) => (),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::BrokenPipe
            ) =>
        {
            ()
        }
        other => panic!("incomplete MCP request was not disconnected: {other:?}"),
    }
    assert!(!cancelled.wait_with_output().unwrap().status.success());
    let stopped: GatewayManifest = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(stopped.token.is_none() && stopped.endpoint.is_none());
    std::fs::write(
        &source,
        "Host second\n    HostName other.example.invalid\n    User example\n",
    )
    .unwrap();
    for args in [
        vec!["sessions"],
        vec!["daemon", "run"],
        vec!["proxy", "set", "--mode", "system"],
        vec!["proxy", "show"],
        import.to_vec(),
    ] {
        let off = cli(&f, &args).output().unwrap();
        assert!(!off.status.success());
        assert!(String::from_utf8_lossy(&off.stderr).contains("GPUI"));
    }
    assert_eq!(f.backend.profiles().unwrap().len(), 2);
    assert_eq!(
        vibeshell_core::network::ProxySettings::load(db)
            .unwrap()
            .mode,
        vibeshell_core::network::ProxyMode::Direct
    );
    let services = f.backend.start_agent_services().unwrap();
    assert!(!services.decide(&stale, true));
    // The shell already has the prefix. A cancelled Enter must roll back the
    // approval tracker so a later bare Enter cannot bypass a fresh review.
    let prefix = mcp(
        &path,
        "session_send_input",
        json!({"session_id":id,"data":"printf review-me"}),
    );
    assert_ne!(prefix["isError"], true, "{prefix}");
    echo(&t, b"printf review-me");
    let enter = || {
        let p = path.clone();
        let args = json!({"session_id":id, "append_enter":true});
        thread::spawn(move || mcp_response(&p, "session_send_input", args))
    };
    let first_enter = enter();
    let retired = pending(&services, &id);
    drop(services);
    if let Some(response) = first_enter.join().unwrap() {
        assert_eq!(response["isError"], true);
    }
    let services = f.backend.start_agent_services().unwrap();
    assert!(!services.decide(&retired, true));
    let next_enter = enter();
    let current = pending(&services, &id);
    assert!(services.decide(&current, false));
    assert_eq!(next_enter.join().unwrap().unwrap()["isError"], true);
    t.send(vec![3]).unwrap();
    echo(&t, &[3]);
    t.send(b"still here".to_vec()).unwrap();
    echo(&t, b"still here");
    let events = db.agent_activity_list(None, None, 100).unwrap();
    assert!(events
        .iter()
        .all(|r| !r.event.summary.contains("fixture-only-secret")));
    assert!(events.iter().any(|r| r.origin.as_deref() == Some("cli")
        && r.event.session_id.as_ref() == Some(&id)
        && matches!(r.event.status, AgentActivityStatus::Failed)));
    assert_eq!(
        events
            .iter()
            .filter(|r| r.origin.as_deref() == Some("cli")
                && r.event.summary == "printf review-me"
                && matches!(r.event.status, AgentActivityStatus::Succeeded))
            .count(),
        1
    );
    assert!(events.iter().any(|r| r.event.tool == "session_send_input"
        && matches!(r.event.status, AgentActivityStatus::Succeeded)));
    assert!(!f
        .bridge_test_profile()
        .join("must-not-be-used.json")
        .exists());
    drop(services);
    t.close().unwrap();
    assert!(matches!(next(&t), BackendEvent::Closed));
}

#[test]
fn session_exit_releases_forward_and_flushes_output() {
    use vibeshell_core::{
        storage::{TunnelConfig, TunnelType},
        RecordingAction, TunnelAction,
    };

    let f = SshFixture::with_tcp_echo();
    let backend = f.backend.clone();
    let services = backend.start_agent_services().unwrap();
    let t = backend
        .launch(Target::Saved(f.profile.id.clone()), 80, 24)
        .unwrap();
    assert!(
        matches!(next(&t), BackendEvent::HostKey { fingerprint, .. } if fingerprint == f.fingerprint)
    );
    t.trust(true).unwrap();
    let saved = TunnelConfig {
        id: String::new(),
        server_id: f.profile.id.clone(),
        tunnel_type: TunnelType::Local,
        local_host: "127.0.0.1".into(),
        local_port: 0,
        remote_host: Some("127.0.0.1".into()),
        remote_port: Some(f.destination),
        auto_start: false,
        enabled: true,
    };
    let mut t = t;
    let mut config = None;
    for exit in ["cli", "desktop", "detached-peer"] {
        let BackendEvent::Connected { id } = next(&t) else {
            panic!("missing SSH")
        };
        echo(&t, b"fixture $ ");
        let tunnel = |action| {
            backend
                .tunnel_request(&id, &f.profile.id, action)
                .unwrap()
                .recv_timeout(WAIT)
                .unwrap()
                .unwrap()
        };
        let rule = config.get_or_insert_with(|| {
            tunnel(TunnelAction::Save {
                previous: None,
                config: saved.clone(),
            })
            .configs
            .remove(0)
        });
        let port = tunnel(TunnelAction::Start(rule.clone())).active[0]
            .config
            .local_port;
        let owner = Some((id.clone(), f.profile.id.clone()));
        let recording = backend
            .recording_request(owner, RecordingAction::Start)
            .unwrap()
            .recv_timeout(WAIT)
            .unwrap()
            .active
            .unwrap();
        let other = vibeshell_core::Backend::open_at(f.bridge_test_profile()).unwrap();
        let denied = other
            .recording_request(None, RecordingAction::DiscardInterrupted(recording.clone()))
            .unwrap()
            .recv_timeout(WAIT)
            .unwrap();
        assert!(denied.error.is_some() && !denied.items[0].discardable);
        drop(other);
        let sent = cli(&f, &["send-key", &id, exit]).output().unwrap();
        assert!(sent.status.success());
        echo(&t, exit.as_bytes());
        // A short-lived CLI observer must not terminate a desktop transport.
        assert_eq!(backend.live_sessions().unwrap()[0].id, id);
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        stream.write_all(b"s7").unwrap();
        let mut buf = [0; 2];
        stream.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"s7");
        let verify = || {
            let deadline = Instant::now() + Duration::from_secs(4);
            while backend
                .database()
                .recording_get(&recording)
                .unwrap()
                .unwrap()
                .ended_at
                .is_none()
            {
                assert!(Instant::now() < deadline, "recording survived {exit}");
                thread::sleep(Duration::from_millis(20));
            }
            assert!(backend.live_sessions().unwrap().is_empty());
            match stream.peek(&mut [0; 1]) {
                Ok(0) => (),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                    ) =>
                {
                    ()
                }
                other => panic!("stream survived {exit}: {other:?}"),
            }
            assert!(
                TcpStream::connect(("127.0.0.1", port)).is_err(),
                "listener survived {exit}"
            );
            let row = backend
                .database()
                .recording_get(&recording)
                .unwrap()
                .unwrap();
            assert!(row.ended_at.is_some());
            assert_eq!(std::fs::read(&row.file_path).unwrap(), exit.as_bytes());
            let removed = backend
                .recording_request(None, RecordingAction::Delete(recording.clone()))
                .unwrap()
                .recv_timeout(WAIT)
                .unwrap();
            assert!(removed.error.is_none() && removed.items.is_empty());
            assert!(!std::path::Path::new(&row.file_path).exists());
        };
        match exit {
            "cli" => assert!(cli(&f, &["kill", &id]).output().unwrap().status.success()),
            "desktop" => t.close().unwrap(),
            _ => {
                t.detach().unwrap();
                assert!(matches!(next(&t), BackendEvent::Closed));
                let info = backend.live_sessions().unwrap().remove(0);
                assert_eq!(info.id, id);
                // A rejected reattach must not cancel the detached monitor.
                assert!(backend.attach_existing(&info, 0, 24).is_err());
                assert!(!backend.is_displayed(&id));
                drop(services);
                let _root = f.disconnect_peer();
                verify();
                break;
            }
        }
        assert!(matches!(next(&t), BackendEvent::Closed));
        verify();
        let listed = cli(&f, &["sessions"]).output().unwrap();
        assert!(listed.status.success() && !String::from_utf8_lossy(&listed.stdout).contains(&id));
        t = backend
            .launch(Target::Saved(f.profile.id.clone()), 80, 24)
            .unwrap();
    }
}
