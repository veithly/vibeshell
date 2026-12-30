//! Isolated streaming tests: synthetic session, temporary DB, unique endpoint.
//! No user profiles, credentials, default IPC service or SSH server are used.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

type AttachedStream = (
    BufReader<interprocess::local_socket::Stream>,
    std::sync::mpsc::Receiver<Result<()>>,
);

struct Fixture {
    _directory: tempfile::TempDir,
    runtime: tokio::runtime::Runtime,
    manager: Arc<SessionManager>,
    session: Arc<crate::session::Session>,
}

impl Fixture {
    fn new() -> Result<Self> {
        let directory = tempfile::tempdir()?;
        let database = Arc::new(Database::new_at(directory.path().join("stream.db"))?);
        let mut server: crate::storage::models::Server = serde_json::from_value(
            serde_json::json!({
                "id":"", "name":"stream-fixture", "host":"127.0.0.1", "port":1,
                "username":"fixture", "auth_type":"password", "tags":[], "created_at":0,"updated_at":0
            }),
        )?;
        database.server_add(&mut server)?;
        let runtime = tokio::runtime::Runtime::new()?;
        let manager = Arc::new(SessionManager::new(database));
        // create() registers a disconnected synthetic session, not an SSH connection.
        let session = runtime.block_on(manager.create(&server.id))?;
        runtime.block_on(session.publish_output(b"fixture prompt\r\n".to_vec()));
        Ok(Self {
            _directory: directory,
            runtime,
            manager,
            session,
        })
    }

    fn attach(&self) -> Result<AttachedStream> {
        #[cfg(windows)]
        let pipe_name = format!("vibeshell-output-test-{}", uuid::Uuid::new_v4());
        #[cfg(windows)]
        let listener =
            windows_listener_options(format!(r"\\.\pipe\{pipe_name}"))?.create_duplex::<Bytes>()?;
        #[cfg(windows)]
        let name = pipe_name.to_ns_name::<GenericNamespaced>()?;
        #[cfg(not(windows))]
        let name = self
            ._directory
            .path()
            .join(uuid::Uuid::new_v4().simple().to_string())
            .to_string_lossy()
            .into_owned()
            .to_fs_name::<GenericFilePath>()?;
        #[cfg(not(windows))]
        let listener = listener_options(name.clone()).create_sync()?;
        let manager = self.manager.clone();
        let id = self.session.id.clone();
        let handle = self.runtime.handle().clone();
        let (done, completed) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            #[cfg(not(windows))]
            let connection = listener.accept();
            #[cfg(windows)]
            let connection = accept_windows_pipe(&listener);
            let result = connection.map_err(anyhow::Error::from).and_then(|stream| {
                IpcServer::handle_streaming_attach(&stream, id, manager, &handle, None, true)
            });
            let _ = done.send(result);
        });
        let stream = interprocess::local_socket::Stream::connect(name)?;
        let mut reader = BufReader::new(stream);
        IpcClient::read_attach_ack(&mut reader)?;
        Ok((reader, completed))
    }
}

fn next_output(reader: &mut BufReader<interprocess::local_socket::Stream>) -> Result<Vec<u8>> {
    match IpcClient::read_response(reader, Some(Instant::now() + Duration::from_secs(3)))? {
        IpcMessage::SessionOutput { data, .. } => Ok(data),
        message => anyhow::bail!("Expected synthetic output, got {message:?}"),
    }
}

#[test]
fn idle_stream_delivers_replay_and_live_bytes_without_client_writes() -> Result<()> {
    let fixture = Fixture::new()?;
    let (mut reader, done) = fixture.attach()?;
    assert_eq!(next_output(&mut reader)?, b"fixture prompt\r\n");
    // Let the disconnect watcher settle before publishing. The old Windows
    // blocking read on a duplicate pipe stalled this subsequent WriteFile.
    std::thread::sleep(Duration::from_millis(150));
    fixture
        .runtime
        .block_on(fixture.session.publish_output(b"live output\r\n".to_vec()));
    assert_eq!(next_output(&mut reader)?, b"live output\r\n");
    assert_eq!(fixture.runtime.block_on(fixture.session.client_count()), 1);
    drop(reader);
    done.recv_timeout(Duration::from_secs(3))??;
    assert_eq!(fixture.runtime.block_on(fixture.session.client_count()), 0);
    Ok(())
}

#[test]
fn cancelling_a_silent_window_keeps_other_clients_and_replay_alive() -> Result<()> {
    let fixture = Fixture::new()?;
    let (mut first, first_done) = fixture.attach()?;
    let (mut second, second_done) = fixture.attach()?;
    assert_eq!(next_output(&mut first)?, b"fixture prompt\r\n");
    assert_eq!(next_output(&mut second)?, b"fixture prompt\r\n");
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        stop.store(true, Ordering::Release);
    });
    assert!(IpcClient::read_stream_message(&mut first, &cancelled)?.is_none());
    drop(first);
    first_done.recv_timeout(Duration::from_secs(3))??;
    assert_eq!(fixture.runtime.block_on(fixture.session.client_count()), 1);
    fixture.runtime.block_on(
        fixture
            .session
            .publish_output(b"second client still live".to_vec()),
    );
    assert_eq!(next_output(&mut second)?, b"second client still live");
    drop(second);
    second_done.recv_timeout(Duration::from_secs(3))??;
    let (mut restored, restored_done) = fixture.attach()?;
    assert_eq!(next_output(&mut restored)?, b"fixture prompt\r\n");
    assert_eq!(next_output(&mut restored)?, b"second client still live");
    drop(restored);
    restored_done.recv_timeout(Duration::from_secs(3))??;
    assert_eq!(fixture.runtime.block_on(fixture.session.client_count()), 0);
    Ok(())
}
