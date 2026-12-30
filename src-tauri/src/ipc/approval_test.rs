//! Isolated CLI wire → session owner → desktop review → SSH PTY regression.
//! The loopback SSH server records bytes; it does not execute commands.
use super::*;
use crate::mcp::{AgentApprovalManager, AgentGateway, ApprovalEvent, ApprovalOutcome};
use crate::ssh::FingerprintStore;
use interprocess::local_socket::Stream;
use russh::{server, server::Server as _, ChannelId};
use std::sync::mpsc;

#[derive(Clone)]
struct Recorder(mpsc::Sender<Vec<u8>>);

impl server::Server for Recorder {
    type Handler = Self;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self {
        self.clone()
    }
}
impl server::Handler for Recorder {
    type Error = russh::Error;
    async fn auth_password(&mut self, _: &str, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }
    async fn channel_open_session(
        &mut self,
        _: russh::Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }
    async fn pty_request(
        &mut self,
        ch: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(ch)
    }
    async fn shell_request(
        &mut self,
        ch: ChannelId,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(ch)?;
        session.data(ch, b"fixture$ ".to_vec())
    }
    async fn data(
        &mut self,
        _: ChannelId,
        bytes: &[u8],
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let _ = self.0.send(bytes.to_vec());
        Ok(())
    }
}

const TEST_WAIT: Duration = Duration::from_secs(5);

fn pair() -> Result<(Stream, Stream)> {
    #[cfg(unix)]
    {
        use interprocess::os::unix::uds_local_socket::Stream as Uds;
        let (a, b) = std::os::unix::net::UnixStream::pair()?;
        Ok((Uds::from(a).into(), Uds::from(b).into()))
    }
    #[cfg(windows)]
    {
        use interprocess::local_socket::traits::Listener as _;
        use interprocess::local_socket::ListenerOptions;
        let name =
            format!("vibeshell-test-{}", uuid::Uuid::new_v4()).to_ns_name::<GenericNamespaced>()?;
        let listener = ListenerOptions::new()
            .name(name.clone())
            .create_sync()
            .context("create fixture pipe")?;
        let client = Stream::connect(name).context("connect fixture pipe")?;
        Ok((client, listener.accept().context("accept fixture pipe")?))
    }
}

fn next(reader: &mut BufReader<Stream>) -> Result<IpcMessage> {
    IpcClient::read_response(reader, Some(Instant::now() + TEST_WAIT))
}

fn loopback_shell(
    temp: &tempfile::TempDir,
    db: &Database,
    rt: &tokio::runtime::Runtime,
) -> Result<(Arc<FingerprintStore>, mpsc::Receiver<Vec<u8>>)> {
    let (writes, written) = mpsc::channel();
    let mut ssh = Recorder(writes);
    let listener = rt.block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))?;
    let port = listener.local_addr()?.port();
    let mut server: crate::storage::Server = serde_json::from_value(
        serde_json::json!({"id":"", "name":"fixture", "host":"127.0.0.1", "port":port, "username":"fixture", "auth_type":"password", "tags":[], "created_at":0,"updated_at":0}),
    )?;
    db.server_add(&mut server)?;
    db.credential_save("fixture", "password", "fixture", None, None)?;
    let key: russh::keys::PrivateKey =
        russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&rand::random()).into();
    let trust = Arc::new(FingerprintStore::new_at(temp.path().join("trust.json"))?);
    trust.save(
        "127.0.0.1",
        port,
        &key.public_key()
            .fingerprint(russh::keys::HashAlg::Sha256)
            .to_string(),
        key.algorithm().as_ref(),
        None,
    )?;
    rt.spawn(async move {
        ssh.run_on_socket(
            Arc::new(server::Config {
                keys: vec![key],
                ..Default::default()
            }),
            &listener,
        )
        .await
        .unwrap()
    });

    Ok((trust, written))
}

#[test]
fn desktop_restart_reopens_saved_pty_with_prompt_and_working_input() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = Arc::new(Database::new_at(temp.path().join("desktop.db"))?);
    let rt = tokio::runtime::Runtime::new()?;
    let (trust, written) = loopback_shell(&temp, &db, &rt)?;
    let mut previous = None;
    for _ in 0..2 {
        let manager = SessionManager::new(db.clone());
        manager.set_fingerprint_store(trust.clone());
        let info = rt
            .block_on(crate::services::session::open_saved_desktop_shell(
                &manager, "fixture",
            ))
            .map_err(anyhow::Error::msg)?;
        assert_eq!(info.state, crate::session::SessionState::Connected);
        assert_ne!(previous.as_ref(), Some(&info.id));
        let session = rt.block_on(manager.resolve(&info.id))?;
        previous = Some(info.id);
        rt.block_on(async {
            let (replay, mut live) = session.subscribe_with_replay().await;
            let mut prompt = replay.concat();
            tokio::time::timeout(TEST_WAIT, async {
                while prompt.len() < b"fixture$ ".len() {
                    prompt.extend(live.recv().await.unwrap());
                }
            })
            .await
            .expect("missing terminal prompt");
            assert_eq!(prompt, b"fixture$ ");
            session.write_to_ssh(b"restored\r").await
        })?;
        assert_eq!(written.recv_timeout(TEST_WAIT)?, b"restored\r");
        rt.block_on(manager.kill_all())?;
    }
    Ok(())
}

#[test]
fn desktop_busy_input_is_not_queued_across_revocation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = Arc::new(Database::new_isolated_at(
        temp.path().canonicalize()?.join("desktop.db"),
    )?);
    let rt = tokio::runtime::Runtime::new()?;
    let (trust, written) = loopback_shell(&temp, &db, &rt)?;
    let manager = Arc::new(SessionManager::new(db.clone()));
    manager.set_fingerprint_store(trust);
    let (session, _) = rt.block_on(manager.open_saved("fixture"))?;
    let access = profile_listener::Access::default();
    let send = || {
        IpcServer::handle_message(
            IpcMessage::SendInput {
                session_id: session.id.clone(),
                data: b"queued".to_vec(),
            },
            true,
            db.clone(),
            manager.clone(),
            Default::default(),
            rt.handle(),
            Some(&access),
            &|_| panic!("unexpected approval"),
        )
    };
    let lane = manager
        .agent_input_tracker
        .try_lock_session(&session.id)
        .unwrap();
    assert!(matches!(send(), IpcMessage::Error {message} if message.contains("busy")));
    access.close();
    drop(lane);
    // Simulate an already parsed request reaching dispatch after revocation.
    assert!(matches!(send(), IpcMessage::Error {message} if message.contains("stopped")));
    rt.block_on(session.write_to_ssh(b"live"))?;
    assert_eq!(written.recv_timeout(TEST_WAIT)?, b"live");
    rt.block_on(manager.kill_all())?;
    Ok(())
}

#[test]
fn cli_approval_on_both_owners_never_writes_before_review_or_duplicates_a_session() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = Arc::new(Database::new_at(temp.path().join("cli.db"))?);
    db.set_setting(
        crate::mcp::guard::GUARD_CONFIG_KEY,
        r#"{"customPatterns":["review-me"]}"#,
    )?;
    let manager = Arc::new(SessionManager::new(db.clone()));
    let rt = tokio::runtime::Runtime::new()?;
    let (trust, written) = loopback_shell(&temp, &db, &rt)?;
    manager.set_fingerprint_store(trust);

    let send = |message, ui| -> Result<BufReader<Stream>> {
        let (mut client, peer) = pair()?;
        let db = db.clone();
        let manager = manager.clone();
        let handle = rt.handle().clone();
        std::thread::spawn(move || {
            let _ = IpcServer::handle_connection(
                Arc::new(peer),
                db,
                manager,
                Default::default(),
                handle,
                ui,
                None,
            );
        });
        writeln!(
            client,
            "{}",
            serde_json::to_string(&WireRequest {
                cli: true,
                approval_progress: true,
                message
            })?
        )?;
        Ok(BufReader::new(client))
    };
    let open = || {
        send(
            IpcMessage::OpenSession {
                server_name: "fixture".into(),
            },
            ApprovalUi::Unavailable,
        )
    };
    let mut opens = [open()?, open()?, open()?];
    let mut ids = Vec::new();
    let mut created = 0;
    for reader in &mut opens {
        match next(reader)? {
            IpcMessage::SessionCreated { session_id } => {
                ids.push(session_id);
                created += 1;
            }
            IpcMessage::SessionReused { session_id } => ids.push(session_id),
            other => panic!("open failed: {other:?}"),
        }
    }
    assert_eq!(created, 1);
    assert!(ids.iter().all(|id| id == &ids[0]));
    let id = &ids[0];
    let (events, requests) = mpsc::channel();
    let approvals = Arc::new(AgentApprovalManager::new(Arc::new(move |event| {
        let _ = events.send(event);
    })));
    let manifest = temp.path().join("gateway.json");
    let input = |data: &str| IpcMessage::SendInput {
        session_id: id.clone(),
        data: data.as_bytes().to_vec(),
    };
    let mut headless = send(
        input("printf review-me\n"),
        ApprovalUi::Gateway(manifest.clone()),
    )?;
    assert!(
        matches!(next(&mut headless)?, IpcMessage::Error { message } if message.contains("Open VibeShell") && message.contains("same session"))
    );
    assert!(written.try_recv().is_err());
    // Desktop starts after the owner and has a different session manager.
    let desktop = Arc::new(SessionManager::new(db.clone()));
    let gateway = AgentGateway::start_at_path(
        db.clone(),
        desktop.clone(),
        Arc::new(|_| {}),
        Arc::new(|_| {}),
        approvals.clone(),
        desktop.agent_input_tracker.clone(),
        manifest.clone(),
    )?;
    // A stale discovery key must neither open a dialog nor authorize a write.
    let stale = temp.path().join("stale.json");
    let mut old: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest)?)?;
    use base64::Engine as _;
    old["approvalKey"] =
        serde_json::json!(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([0; 32]));
    std::fs::write(&stale, serde_json::to_vec(&old)?)?;
    let mut untrusted = send(input("printf review-me\n"), ApprovalUi::Gateway(stale))?;
    // Transport delays may cause an interim notice even on a failed review.
    let mut reply = next(&mut untrusted)?;
    if matches!(reply, IpcMessage::ApprovalPending { .. }) {
        reply = next(&mut untrusted)?;
    }
    assert!(matches!(reply, IpcMessage::Error { message } if message.contains("UI unavailable")));
    assert!(requests.try_recv().is_err() && written.try_recv().is_err());
    for ui in [
        ApprovalUi::Local(approvals.clone()),
        ApprovalUi::Gateway(manifest.clone()),
    ] {
        for guarded in [
            IpcMessage::ExecCommand {
                session_id: id.clone(),
                command: "printf review-me".into(),
                stdin: Some("private-stdin".into()),
            },
            IpcMessage::ExecQuickCommand {
                session_id: id.clone(),
                command: "printf review-me".into(),
            },
            IpcMessage::SendSensitiveInput {
                session_id: id.clone(),
                data: b"review-me-private\n".to_vec(),
            },
            IpcMessage::SendKeyboardInput {
                session_id: id.clone(),
                data: b"review-me-private\r".to_vec(),
            },
            // Previous CLI versions sent the human keyboard variant with cli=true.
            IpcMessage::SendUserInput {
                session_id: id.clone(),
                data: b"review-me-private\r".to_vec(),
            },
        ] {
            let mut reader = send(guarded, ui.clone())?;
            assert!(matches!(
                next(&mut reader)?,
                IpcMessage::ApprovalPending { .. }
            ));
            let ApprovalEvent::Request(request) = requests.recv_timeout(TEST_WAIT)? else {
                panic!("expected review");
            };
            assert!(!serde_json::to_string(&request)?.contains("private"));
            assert!(approvals.resolve(&request.id, ApprovalOutcome::Denied("test".into()), None));
            assert!(
                matches!(next(&mut reader)?, IpcMessage::Error { message } if message.contains("denied"))
            );
            assert!(matches!(
                requests.recv_timeout(TEST_WAIT)?,
                ApprovalEvent::Resolved(_)
            ));
        }
        let mut partial = send(input("printf review-me"), ui.clone())?;
        assert!(matches!(next(&mut partial)?, IpcMessage::Ok));
        assert_eq!(written.recv_timeout(TEST_WAIT)?, b"printf review-me");
        for action in ["deny", "cancel", "allow"] {
            let mut enter = send(input("\n"), ui.clone())?;
            assert!(matches!(
                next(&mut enter)?,
                IpcMessage::ApprovalPending { .. }
            ));
            let ApprovalEvent::Request(request) = requests.recv_timeout(TEST_WAIT)? else {
                panic!("expected review");
            };
            assert!(request.command.contains("printf review-me"));
            assert_eq!(request.session_id.as_deref(), Some(id.as_str()));
            assert!(written.try_recv().is_err());
            match action {
                "cancel" => drop(enter),
                "deny" => {
                    let mut duplicate = send(input("\n"), ui.clone())?;
                    assert!(
                        matches!(next(&mut duplicate)?, IpcMessage::Error { message } if message.contains("busy"))
                    );
                    assert!(requests.try_recv().is_err());
                    assert!(approvals.resolve(
                        &request.id,
                        ApprovalOutcome::Denied("test".into()),
                        None
                    ));
                    assert!(
                        matches!(next(&mut enter)?, IpcMessage::Error { message } if message.contains("denied"))
                    );
                }
                _ => {
                    assert!(approvals.resolve(&request.id, ApprovalOutcome::Approved, None));
                    assert!(matches!(next(&mut enter)?, IpcMessage::Ok));
                    assert_eq!(written.recv_timeout(TEST_WAIT)?, b"\n");
                }
            }
            assert!(
                matches!(requests.recv_timeout(TEST_WAIT)?, ApprovalEvent::Resolved(resolved) if resolved.id == request.id)
            );
            assert!(!approvals.resolve(&request.id, ApprovalOutcome::Approved, None));
            assert!(written.try_recv().is_err());
        }
    }
    let mut closing = send(input("printf review-me\n"), ApprovalUi::Gateway(manifest))?;
    assert!(matches!(
        next(&mut closing)?,
        IpcMessage::ApprovalPending { .. }
    ));
    let ApprovalEvent::Request(pending) = requests.recv_timeout(TEST_WAIT)? else {
        panic!("expected review");
    };
    gateway.shutdown();
    assert!(
        matches!(next(&mut closing)?, IpcMessage::Error { message } if message.contains("UI unavailable"))
    );
    assert!(!approvals.resolve(&pending.id, ApprovalOutcome::Approved, None));
    assert!(written.try_recv().is_err());
    assert_eq!(rt.block_on(manager.list()).len(), 1);
    let mut fresh = send(
        IpcMessage::CreateSession {
            server_name: "fixture".into(),
        },
        ApprovalUi::Unavailable,
    )?;
    assert!(
        matches!(next(&mut fresh)?, IpcMessage::SessionCreated { session_id } if session_id != *id)
    );
    assert_eq!(rt.block_on(manager.list()).len(), 2);
    rt.block_on(manager.kill_all())?;
    Ok(())
}

#[test]
fn deadline_reads_work_with_a_queued_request_and_buffered_followup() -> Result<()> {
    let (mut client, mut peer) = pair()?;
    // On Windows a queued write prevents switching the client to PIPE_NOWAIT.
    // Keep the request unread while consuming the two replies on its duplex pipe.
    client.write_all(b"request\n")?;
    peer.write_all(
        b"{\"type\":\"Ok\"}\n{\"type\":\"Error\",\"payload\":{\"message\":\"second frame\"}}\n",
    )?;
    let mut reader = BufReader::new(client);
    IpcClient::read_attach_ack(&mut reader)?;
    assert!(
        matches!(next(&mut reader)?, IpcMessage::Error { message } if message == "second frame")
    );
    let mut request = [0; 8];
    std::io::Read::read_exact(&mut peer, &mut request)?;
    assert_eq!(&request, b"request\n");
    Ok(())
}

#[test]
fn stalled_or_partial_control_reply_has_a_deadline() -> Result<()> {
    let (client, mut peer) = pair()?;
    peer.write_all(b"{\"type\":")?;
    let mut reader = BufReader::new(client);
    let err = IpcClient::read_response(
        &mut reader,
        Some(Instant::now() + Duration::from_millis(50)),
    )
    .unwrap_err();
    assert!(err.to_string().contains("execution status is unknown"));
    Ok(())
}
