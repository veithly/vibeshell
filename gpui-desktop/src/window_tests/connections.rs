//! GPUI inputs, the actual SSH handshake and inert ephemeral peers.
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use vibeshell_native_core::{
    AddServerSpec, Profile,
    login_fixture::{Host, LoginMode},
};

fn count(n: &AtomicUsize) -> usize {
    n.load(Ordering::SeqCst)
}

fn add(backend: &Backend, peer: &Host, name: &str, jump: Option<&Profile>, key: bool) -> Profile {
    backend
        .add_profile(AddServerSpec {
            name: name.into(),
            host: "127.0.0.1".into(),
            port: peer.port,
            username: "fixture".into(),
            auth_type: if key {
                "key_with_passphrase"
            } else {
                "password"
            }
            .into(),
            credential: (!key).then(|| " test fixture ".into()),
            jump_host_id: jump.map(|p| p.id.clone()),
            ..Default::default()
        })
        .unwrap()
}

fn open(cx: &mut VisualTestContext, ws: &Entity<Workspace>, profile: &Profile) {
    cx.simulate_keystrokes("ctrl-shift-o");
    cx.run_until_parked();
    let index = cx.read_entity(ws, |s, _| {
        s.profiles.iter().position(|p| p == profile).unwrap()
    });
    click(cx, ["open-profile-0", "open-profile-1"][index]);
}

fn review(cx: &mut VisualTestContext, ws: &Entity<Workspace>, peer: &Host, trust: bool) {
    wait(cx, |v| v.debug_bounds("trust-and-connect").is_some());
    cx.read_entity(ws, |s, cx| {
        let tab = s.current().unwrap().read(cx);
        assert!(tab.connected.is_none() && !tab.ended);
        assert_eq!(
            tab.challenge.as_deref(),
            Some(
                format!(
                    "127.0.0.1:{}\nssh-ed25519  {}",
                    peer.port,
                    peer.fingerprint()
                )
                .as_str()
            )
        );
    });
    click(
        cx,
        if trust {
            "trust-and-connect"
        } else {
            "cancel-host-review"
        },
    );
}

fn ended(cx: &mut VisualTestContext, ws: &Entity<Workspace>) {
    wait(cx, |v| {
        v.read_entity(ws, |s, cx| s.current().unwrap().read(cx).ended)
    });
    cx.read_entity(ws, |s, cx| {
        let tab = s.current().unwrap().read(cx);
        assert!(tab.connected.is_none() && tab.challenge.is_none());
    });
}

fn connected(cx: &mut VisualTestContext, ws: &Entity<Workspace>) {
    wait(cx, |v| {
        v.read_entity(ws, |s, cx| {
            let tab = s.current().unwrap().read(cx);
            tab.connected.is_some()
                && tab
                    .terminal
                    .read(cx)
                    .visible_text_for_test()
                    .contains("fixture $")
        })
    });
}

fn disconnect(cx: &mut VisualTestContext, ws: &Entity<Workspace>) {
    cx.read_entity(ws, |s, cx| {
        s.current().unwrap().read(cx).disconnect_for_test()
    });
    ended(cx, ws);
}

fn close(cx: &mut VisualTestContext, ws: &Entity<Workspace>) {
    cx.update(|w, cx| ws.update(cx, |s, cx| s.ask_close(s.active.unwrap(), w, cx)));
    click(cx, "dialog-confirm-Close session");
    cx.read_entity(ws, |s, _| assert!(s.tabs.is_empty()));
}

#[gpui::test]
fn trust_and_rotation_are_per_hop(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let b = Backend::open_at(root.path()).unwrap();
    let node = Host::direct(LoginMode::Password);
    let gateway = Host::jump_to(&node);
    let jump = add(&b, &gateway, "gateway", None, false);
    let target = add(&b, &node, "node", Some(&jump), false);
    let j = &gateway.probe;
    let t = &node.probe;
    let (ws, cx) = mount(cx, b.clone(), None);
    cx.simulate_accessibility_activation();
    open(cx, &ws, &target);
    review(cx, &ws, &gateway, false);
    ended(cx, &ws);
    assert!(b.trusted_hosts().unwrap().is_empty());
    assert_eq!(
        (count(&j.auth), count(&j.bridges), count(&t.opened)),
        (0, 0, 0)
    );

    click(cx, "reconnect-session");
    review(cx, &ws, &gateway, true);
    review(cx, &ws, &node, false);
    ended(cx, &ws);
    let pinned = b.trusted_hosts().unwrap();
    assert_eq!(pinned.len(), 1);
    assert_eq!(pinned[0].fingerprint, gateway.fingerprint());
    assert_eq!(
        (
            count(&j.auth),
            count(&j.bridges),
            count(&t.auth),
            count(&t.shells)
        ),
        (1, 1, 0, 0)
    );

    click(cx, "reconnect-session");
    review(cx, &ws, &node, true);
    connected(cx, &ws);
    disconnect(cx, &ws);
    click(cx, "reconnect-session");
    connected(cx, &ws);
    disconnect(cx, &ws);
    assert_eq!(
        (
            count(&j.auth),
            count(&j.bridges),
            count(&t.auth),
            count(&t.shells)
        ),
        (4, 4, 2, 2)
    );

    // Use the same address for each replacement. A changed target can
    // require one authenticated bridge, but must never receive a login.
    let pins = [
        (node.port, node.fingerprint()),
        (gateway.port, gateway.fingerprint()),
    ];
    for peer in [&node, &gateway] {
        peer.rotate();
        click(cx, "reconnect-session");
        ended(cx, &ws);
        cx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("HOST_KEY_CHANGED"));
            assert!(tree.contains(&format!("127.0.0.1:{}", peer.port)));
        });
        assert_eq!(
            (
                count(&j.auth),
                count(&j.bridges),
                count(&t.opened),
                count(&t.auth),
                count(&t.shells)
            ),
            (5, 5, 5, 2, 2)
        );
        assert_eq!(count(&j.shells), 0);
        let stored = b.trusted_hosts().unwrap();
        assert_eq!(stored.len(), 2);
        for (port, fp) in &pins {
            assert!(
                stored
                    .iter()
                    .any(|p| p.port == *port && p.fingerprint == *fp)
            );
        }
        assert!(b.live_sessions().unwrap().is_empty());
    }
}

#[gpui::test]
fn encrypted_identity_picker_one_time_sign_in(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let b = Backend::open_at(root.path()).unwrap();
    let node = Host::direct(LoginMode::Key);
    let target = add(&b, &node, "encrypted", None, true);
    let path = root.path().join("id_fixture");
    let phrase = " synthetic phrase ";
    node.write_encrypted_identity(&path, phrase);
    let (ws, cx) = mount(cx, b.clone(), None);
    cx.simulate_accessibility_activation();
    open(cx, &ws, &target);
    click(cx, "signin-choose");
    cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
    cx.run_until_parked();
    click(cx, "signin-secret");
    cx.simulate_input(phrase);
    cx.run_until_parked();
    cx.update(|w, _| assert!(!w.debug_a11y_tree_json().unwrap().contains(phrase.trim())));
    click(cx, "signin-cancel");
    assert_eq!(count(&node.probe.opened), 0);

    open(cx, &ws, &target);
    click(cx, "signin-choose");
    cx.simulate_path_prompt_response(|_| Some(vec![path]));
    cx.run_until_parked();
    click(cx, "signin-secret");
    cx.simulate_input(phrase);
    click(cx, "signin-connect");
    review(cx, &ws, &node, true);
    connected(cx, &ws);
    disconnect(cx, &ws);
    click(cx, "reconnect-session");
    click(cx, "signin-connect");
    click(cx, "signin-cancel");
    assert!(b.database().credential_get(&target.name).unwrap().is_none());
    assert_eq!(
        (
            count(&node.probe.auth),
            count(&node.probe.shells),
            count(&node.probe.opened)
        ),
        (1, 1, 2)
    );
}

fn keyboard(cx: &mut TestAppContext, mode: LoginMode) {
    let root = tempfile::tempdir().unwrap();
    let b = Backend::open_at(root.path()).unwrap();
    let node = Host::direct(mode);
    let p = &node.probe;
    let target = add(&b, &node, "keyboard", None, false);
    let (ws, cx) = mount(cx, b.clone(), None);
    open(cx, &ws, &target);
    review(cx, &ws, &node, true);
    match mode {
        LoginMode::Interactive => {
            connected(cx, &ws);
            disconnect(cx, &ws);
        }
        LoginMode::Suspended => {
            wait(cx, |_| count(&p.challenges) == 1);
            close(cx, &ws);
            p.resume.notify_one();
        }
        _ => ended(cx, &ws),
    }
    wait(cx, |_| count(&p.closed) == 2);
    assert_eq!(count(&p.auth), 1);
    assert_eq!(
        count(&p.challenges),
        match mode {
            LoginMode::NotOffered => 0,
            LoginMode::Repeat => 2,
            _ => 1,
        }
    );
    assert_eq!(
        (count(&p.opened), count(&p.replies), count(&p.shells)),
        (
            2,
            usize::from(matches!(mode, LoginMode::Interactive | LoginMode::Repeat)),
            usize::from(mode == LoginMode::Interactive)
        )
    );
    assert!(b.live_sessions().unwrap().is_empty());
}

#[gpui::test]
fn keyboard_password_once(cx: &mut TestAppContext) {
    keyboard(cx, LoginMode::Interactive);
}
#[gpui::test]
fn keyboard_cancel_during_prompt(cx: &mut TestAppContext) {
    keyboard(cx, LoginMode::Suspended);
}
#[gpui::test]
fn keyboard_no_otp(cx: &mut TestAppContext) {
    keyboard(cx, LoginMode::OneTimePassword);
}
#[gpui::test]
fn keyboard_no_change(cx: &mut TestAppContext) {
    keyboard(cx, LoginMode::NewPassword);
}
#[gpui::test]
fn keyboard_no_echo(cx: &mut TestAppContext) {
    keyboard(cx, LoginMode::Echo);
}
#[gpui::test]
fn keyboard_no_repeat(cx: &mut TestAppContext) {
    keyboard(cx, LoginMode::Repeat);
}
#[gpui::test]
fn keyboard_rejects_code_instructions(cx: &mut TestAppContext) {
    keyboard(cx, LoginMode::OtpInstructions);
}
#[gpui::test]
fn keyboard_only_when_offered(cx: &mut TestAppContext) {
    keyboard(cx, LoginMode::NotOffered);
}

#[cfg(unix)]
#[gpui::test]
#[ignore = "runs a private inert tsh executable in a local PTY; use an isolated test account"]
fn teleport_preview_to_pty(cx: &mut TestAppContext) {
    use std::{env, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};
    use vibeshell_native_core::ssh_import::preview_teleport_import;

    // Never evaluate the supplied startup command. Only echo its readiness
    // nonce and acknowledge one fixed input. No external tools, no cluster.
    const TSH: &str = r#"#!/bin/sh
set -eu
[ "$1" = --proxy ] && [ "$2" = 127.0.0.1:443 ] || exit 21
if [ "$#" = 4 ] && [ "$3" = ls ] && [ "$4" = --format=json ]; then
    printf 'list\n' >> "$HOME/events"
    printf '%s\n' '[{"kind":"node","metadata":{"name":"Node-1"},"spec":{"hostname":"duplicate"}}]'
    exit 0
fi
[ "$#" = 9 ] && [ "$3" = ssh ] && [ "$4" = --no-relogin ] &&
[ "$5" = --request-mode=off ] && [ "$6" = --tty ] &&
[ "$7" = -- ] && [ "$8" = fixture@Node-1 ] || exit 22
printf 'pty\n' >> "$HOME/events"
[ ! -f "$HOME/refuse" ] || exit 23
nonce=${9#*vibeshell-ready;}
nonce=${nonce%%\\*}
[ "${#nonce}" = 32 ] || exit 24
case "$nonce" in *[!0-9a-f]*) exit 25;; esac
printf '\033]999;vibeshell-ready;%s\007fixture $ ' "$nonce"
IFS= read -r line
[ "$line" = "ping" ] || exit 26
printf 'input\n' >> "$HOME/events"
printf 'pong\n'
IFS= read -r line
[ "$line" = "done" ]
"#;
    // Apply PATH only in this child, never process-wide. portable-pty
    // checks HOME before PATH; both point at this test's private directory.
    let Some(home) = env::var_os("VS_INERT_TSH_HOME").map(PathBuf::from) else {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap();
        assert!(!home.as_os_str().as_encoded_bytes().contains(&b':'));
        let stub = home.join("tsh");
        fs::write(&stub, TSH).unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(home.join("tmp")).unwrap();
        let status = Command::new(env::current_exe().unwrap())
            .env_clear()
            .env("VS_INERT_TSH_HOME", &home)
            .env("PATH", &home)
            .env("HOME", &home)
            .env("TMPDIR", home.join("tmp"))
            .env("USER", "fixture")
            .env("LOGNAME", "fixture")
            .env("SHELL", "/bin/sh")
            .env("LANG", "en_US.UTF-8")
            .env("VIBESHELL_GPUI_DATA_DIR", home.join("data"))
            .env("VIBESHELL_SKIP_SKILL_AUTO_INSTALL", "1")
            .env("VIBESHELL_IPC_NAME", "s2-inert-tsh")
            .current_dir(&home)
            .args([
                "--ignored",
                "--exact",
                "--test-threads=1",
                "window_tests::connections::teleport_preview_to_pty",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            fs::read_to_string(home.join("events")).unwrap(),
            "list\npty\ninput\npty\n"
        );
        return;
    };
    assert_eq!(env::current_dir().unwrap(), home);
    assert_eq!(env::var_os("HOME").unwrap(), home.as_os_str());
    assert_eq!(
        env::split_paths(&env::var_os("PATH").unwrap()).collect::<Vec<_>>(),
        [home.clone()]
    );
    assert_eq!(fs::read_to_string(home.join("tsh")).unwrap(), TSH);
    let preview = preview_teleport_import("127.0.0.1:443", "fixture").unwrap();
    let path = home.join("preview.json");
    fs::write(&path, serde_json::to_vec(&preview).unwrap()).unwrap();
    let b = Backend::open_at(&home.join("data")).unwrap();
    let (ws, cx) = mount(cx, b.clone(), None);
    cx.update(|w, cx| ws.update(cx, |s, cx| s.panel(panels::Page::Connect, w, cx)));
    cx.run_until_parked();
    click(cx, "Import profile JSON…");
    cx.simulate_path_prompt_response(|_| Some(vec![path]));
    click(cx, "review-profile-0");
    assert!(b.profiles().unwrap().is_empty());
    click(cx, "Save imported server");
    click(cx, "Done");
    let metadata = b.database().server_get_by_name("Node-1").unwrap().unwrap();
    assert!(metadata.is_teleport() && metadata.host == "Node-1" && metadata.username == "fixture");
    assert_eq!(metadata.teleport_proxy.as_deref(), Some("127.0.0.1:443"));
    assert_eq!(metadata.tags, ["import:teleport"]);
    assert!(b.database().credential_get("Node-1").unwrap().is_none());
    assert_eq!(fs::read_to_string(home.join("events")).unwrap(), "list\n");
    click(cx, "open-profile-0");
    connected(cx, &ws);
    cx.simulate_input("ping");
    cx.simulate_keystrokes("enter");
    wait(cx, |v| {
        v.read_entity(&ws, |s, cx| {
            s.current()
                .unwrap()
                .read(cx)
                .terminal
                .read(cx)
                .visible_text_for_test()
                .contains("pong")
        })
    });
    cx.simulate_input("done");
    cx.simulate_keystrokes("enter");
    ended(cx, &ws);
    fs::write(home.join("refuse"), "").unwrap();
    click(cx, "reconnect-session");
    ended(cx, &ws);
    assert!(b.live_sessions().unwrap().is_empty());
    assert!(b.trusted_hosts().unwrap().is_empty());
    crate::ui_tests::open_workspace_tools(cx);
    assert!(cx.debug_bounds("alternate-login").is_none());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
}

#[gpui::test]
fn stored_identity_can_update_just_the_passphrase(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let b = Backend::open_at(root.path()).unwrap();
    let node = Host::direct(LoginMode::Key);
    let target = add(&b, &node, "saved", None, true);
    let path = root.path().join("id_fixture");
    let phrase = " fixture key phrase ";
    node.write_encrypted_identity(&path, phrase);
    let identity = fs::read_to_string(&path).unwrap();
    let (ws, cx) = mount(cx, b.clone(), None);
    cx.simulate_accessibility_activation();
    cx.simulate_keystrokes("ctrl-shift-o");
    cx.run_until_parked();

    // Set the encrypted identity once. Explicitly clear, then restore its
    // local passphrase without choosing the file again or trying a login.
    for (pick, value) in [(true, Some(phrase)), (false, None), (false, Some(phrase))] {
        let compact = !pick && value.is_some();
        if compact {
            cx.update(|_, cx| cx.global_mut::<Preferences>().language = crate::i18n::Language::Zh);
            cx.simulate_resize(size(px(800.), px(600.)));
            cx.run_until_parked();
        }
        click(cx, "edit-server-0");
        assert!(cx.debug_bounds("profile-Passphrase").is_none());
        if pick {
            click(cx, "Choose key…");
            cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
            cx.run_until_parked();
        }
        click(cx, "Change passphrase: off");
        if let Some(value) = value {
            click(cx, "profile-Passphrase");
            cx.simulate_input(value);
            cx.run_until_parked();
        }
        cx.update(|w, _| assert!(!w.debug_a11y_tree_json().unwrap().contains(phrase.trim())));
        if compact {
            let position = cx.debug_bounds("Change passphrase: on").unwrap().center();
            cx.simulate_event(gpui::ScrollEvent {
                position,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-600.))),
                ..Default::default()
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("Save changes").unwrap().bottom() <= px(600.));
        }
        click(cx, "Save changes");
        wait(cx, |v| {
            v.read_entity(&ws, |s, _| s.dialog == Some(Dialog::Launcher))
        });
        let saved = b.database().credential_get(&target.name).unwrap().unwrap();
        assert!(saved.credential == identity && saved.key_path.as_deref() == path.to_str());
        assert!(saved.passphrase.as_deref() == value);
        assert_eq!(count(&node.probe.opened), 0);
    }
    click(cx, "open-profile-0");
    review(cx, &ws, &node, true);
    connected(cx, &ws);
    disconnect(cx, &ws);
    click(cx, "reconnect-session");
    connected(cx, &ws);
    disconnect(cx, &ws);
    assert_eq!((count(&node.probe.auth), count(&node.probe.shells)), (2, 2));
}

fn save_timing(cx: &mut VisualTestContext, timeout: &str, keepalive: &str) {
    use crate::terminal::PreferenceStore;
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    click(cx, "SSH defaults");
    for (id, text) in [("ssh-timeout", timeout), ("ssh-keepalive", keepalive)] {
        click(cx, id);
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        });
        cx.simulate_input(text);
    }
    // Close immediately, before the idle-save timer runs.
    cx.simulate_keystrokes("escape");
    cx.update(|_, cx| {
        let saved = Preferences::load(cx.global::<PreferenceStore>(), None);
        assert_eq!(saved.ssh_timing.timeout_secs.to_string(), timeout);
        assert_eq!(saved.ssh_timing.keepalive_secs.to_string(), keepalive);
        // Exercise the preference reload before connecting.
        cx.set_global(saved);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn connection_deadline_includes_the_ssh_banner(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    // TCP opens, but no SSH banner ever arrives.
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let profile = backend
        .add_profile(AddServerSpec {
            name: "Silent peer".into(),
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            username: "fixture".into(),
            auth_type: "password".into(),
            credential: Some(" test fixture ".into()),
            ..Default::default()
        })
        .unwrap();
    let (ws, cx) = mount(cx, backend.clone(), None);
    cx.simulate_accessibility_activation();
    cx.update(|_, cx| cx.set_global(crate::terminal::PreferenceStore(Ok(root.path().to_owned()))));
    save_timing(cx, "5", "0");
    let start = Instant::now();
    open(cx, &ws, &profile);
    ended(cx, &ws);
    assert!(start.elapsed() >= Duration::from_secs(5));
    cx.update(|w, _| {
        assert!(
            w.debug_a11y_tree_json()
                .unwrap()
                .contains("timed out after 5s")
        )
    });
    assert!(backend.live_sessions().unwrap().is_empty());
    assert!(backend.trusted_hosts().unwrap().is_empty());
}

#[gpui::test]
fn keepalive_changes_only_on_a_new_connection(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let node = Host::with_idle_limit(Duration::from_secs(3));
    let profile = add(&backend, &node, "quiet", None, false);
    let (ws, cx) = mount(cx, backend.clone(), None);
    cx.update(|_, cx| cx.set_global(crate::terminal::PreferenceStore(Ok(root.path().to_owned()))));
    save_timing(cx, "5", "1");
    open(cx, &ws, &profile);
    review(cx, &ws, &node, true);
    connected(cx, &ws);
    save_timing(cx, "5", "0");
    // No application traffic for longer than both the server idle limit
    // and the connect timeout. Only protocol keepalives can sustain the tab.
    std::thread::sleep(Duration::from_millis(5500));
    cx.simulate_input("still-here");
    wait(cx, |v| {
        v.read_entity(&ws, |s, cx| {
            s.current()
                .unwrap()
                .read(cx)
                .terminal
                .read(cx)
                .visible_text_for_test()
                .ends_with("still-here")
        })
    });
    disconnect(cx, &ws);
    click(cx, "reconnect-session");
    connected(cx, &ws);
    // Same idle peer now times out the unmaintained connection.
    ended(cx, &ws);
    assert_eq!(count(&node.probe.shells), 2);
    assert_eq!(count(&node.probe.auth), 2);
    assert_eq!(backend.trusted_hosts().unwrap().len(), 1);
}
