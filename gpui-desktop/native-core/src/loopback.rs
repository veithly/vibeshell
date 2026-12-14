//! Native adapter -> russh -> ephemeral loopback SSH + in-memory SFTP.
//! The fixture does not execute commands, read user keys or require sshd.
//! Even the encryption key files live under a disposable profile root.

use super::{
    ssh::FingerprintStore, AddServerSpec, Backend, BackendEvent, SftpCommand, SftpResponse, Target,
    Terminal,
};
use russh::{
    keys::ssh_key::private::Ed25519Keypair,
    server::{self, Server as _},
    Channel, ChannelId,
};
use russh_sftp::protocol::{
    Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode,
};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

const WAIT: Duration = Duration::from_secs(12);

#[derive(Clone)]
struct Fixture(Arc<AtomicUsize>);

impl server::Server for Fixture {
    type Handler = Peer;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Peer {
        Peer {
            auth: self.0.clone(),
            channels: HashMap::new(),
            shell: None,
            size: (0, 0),
        }
    }
}

struct Peer {
    auth: Arc<AtomicUsize>,
    channels: HashMap<ChannelId, Channel<server::Msg>>,
    shell: Option<ChannelId>,
    size: (u32, u32),
}

impl server::Handler for Peer {
    type Error = russh::Error;
    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        self.auth.fetch_add(1, Ordering::SeqCst);
        Ok(if user == "fixture" && password == " test fixture " {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }
    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }
    async fn pty_request(
        &mut self,
        id: ChannelId,
        _: &str,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.size = (cols, rows);
        s.channel_success(id)
    }
    async fn shell_request(
        &mut self,
        id: ChannelId,
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.shell = Some(id);
        s.channel_success(id)?;
        s.data(
            id,
            format!("pty:{}x{}", self.size.0, self.size.1).into_bytes(),
        )
    }
    async fn window_change_request(
        &mut self,
        id: ChannelId,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        s.data(id, format!("size:{cols}x{rows}").into_bytes())
    }
    async fn data(
        &mut self,
        id: ChannelId,
        bytes: &[u8],
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if self.shell == Some(id) {
            s.data(id, bytes.to_vec())?;
        }
        Ok(())
    }
    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if name != "sftp" {
            return s.channel_failure(id);
        }
        let channel = self.channels.remove(&id).unwrap();
        s.channel_success(id)?;
        russh_sftp::server::run(channel.into_stream(), MemoryFiles::default()).await;
        Ok(())
    }
}

#[derive(Default)]
struct MemoryFiles {
    files: HashMap<String, Vec<u8>>,
    listed: bool,
}
fn success(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}
impl russh_sftp::server::Handler for MemoryFiles {
    type Error = StatusCode;
    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }
    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        if flags.contains(OpenFlags::EXCLUDE) && self.files.contains_key(&path) {
            return Err(StatusCode::Failure);
        }
        if flags.contains(OpenFlags::CREATE) {
            self.files.entry(path.clone()).or_default();
        }
        let content = self.files.get_mut(&path).ok_or(StatusCode::NoSuchFile)?;
        if flags.contains(OpenFlags::TRUNCATE) {
            content.clear();
        }
        Ok(Handle { id, handle: path })
    }
    async fn write(
        &mut self,
        id: u32,
        path: String,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        let file = self.files.get_mut(&path).ok_or(StatusCode::NoSuchFile)?;
        if file.len() as u64 != offset {
            return Err(StatusCode::Failure);
        }
        file.extend_from_slice(&bytes);
        Ok(success(id))
    }
    async fn read(
        &mut self,
        id: u32,
        path: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        let file = self.files.get(&path).ok_or(StatusCode::NoSuchFile)?;
        let start = offset as usize;
        if start >= file.len() {
            return Err(StatusCode::Eof);
        }
        Ok(Data {
            id,
            data: file[start..(start + len as usize).min(file.len())].to_vec(),
        })
    }
    async fn close(&mut self, id: u32, _: String) -> Result<Status, StatusCode> {
        Ok(success(id))
    }
    async fn realpath(&mut self, id: u32, _: String) -> Result<Name, StatusCode> {
        Ok(Name {
            id,
            files: vec![File::dummy("/fixture")],
        })
    }
    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
        self.listed = false;
        Ok(Handle { id, handle: path })
    }
    async fn readdir(&mut self, id: u32, _: String) -> Result<Name, StatusCode> {
        if self.listed || self.files.is_empty() {
            return Err(StatusCode::Eof);
        }
        self.listed = true;
        Ok(Name {
            id,
            files: self
                .files
                .keys()
                .map(|path| File::dummy(path.rsplit('/').next().unwrap()))
                .collect(),
        })
    }
}

fn next(terminal: &Terminal) -> BackendEvent {
    terminal
        .events
        .recv_timeout(WAIT)
        .expect("native terminal event")
}
fn expect_output(terminal: &Terminal, expected: &[u8]) {
    let mut seen = Vec::new();
    while seen.len() < expected.len() {
        match next(terminal) {
            BackendEvent::Output(chunk) => seen.extend(chunk),
            other => panic!("expected output, got {other:?}"),
        }
    }
    assert_eq!(seen, expected);
}

#[test]
fn saved_profile_trust_pty_resize_sftp_and_reconnect() {
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let socket = rt
        .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
        .unwrap();
    let port = socket.local_addr().unwrap().port();
    let auth = Arc::new(AtomicUsize::new(0));
    let mut fixture = Fixture(auth.clone());
    let key: russh::keys::PrivateKey = Ed25519Keypair::from_seed(&rand::random()).into();
    let fingerprint = key
        .public_key()
        .fingerprint(russh::keys::HashAlg::Sha256)
        .to_string();
    rt.spawn(async move {
        fixture
            .run_on_socket(
                Arc::new(server::Config {
                    keys: vec![key],
                    ..Default::default()
                }),
                &socket,
            )
            .await
            .unwrap();
    });
    let profile = backend
        .add_profile(AddServerSpec {
            name: "fixture".into(),
            host: "127.0.0.1".into(),
            port,
            username: "fixture".into(),
            auth_type: "password".into(),
            credential: Some(" test fixture ".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(backend.profiles().unwrap(), [profile.clone()]);
    let target = Target::Saved(profile.id);
    let trust = FingerprintStore::new_at(crate::platform::fingerprint_path(root.path())).unwrap();

    // First decline; not a single password request should reach the fixture.
    let terminal = backend.launch(target.clone(), 95, 31).unwrap();
    assert!(matches!(next(&terminal), BackendEvent::HostKey { .. }));
    terminal.trust(false).unwrap();
    assert!(matches!(next(&terminal), BackendEvent::Error(_)));
    assert!(matches!(next(&terminal), BackendEvent::Closed));
    trust.reload().unwrap();
    assert!(trust.list().is_empty());
    assert_eq!(auth.load(Ordering::SeqCst), 0);

    let terminal = backend.launch(target.clone(), 95, 31).unwrap();
    match next(&terminal) {
        BackendEvent::HostKey {
            host,
            port: presented,
            algorithm,
            fingerprint: actual,
        } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(presented, port);
            assert_eq!(actual, fingerprint);
            assert_eq!(algorithm, "ssh-ed25519");
        }
        other => panic!("missing first-contact prompt: {other:?}"),
    }
    assert_eq!(auth.load(Ordering::SeqCst), 0);
    terminal.trust(true).unwrap();
    assert!(terminal.trust(true).is_err());
    let id = match next(&terminal) {
        BackendEvent::Connected { id } => id,
        other => panic!("not connected: {other:?}"),
    };
    trust.reload().unwrap();
    assert_eq!(
        trust.get("127.0.0.1", port).unwrap().fingerprint,
        fingerprint
    );
    expect_output(&terminal, b"pty:95x31");
    terminal.send(vec![0xc3, 0xa9, 0, 0xff]).unwrap();
    expect_output(&terminal, &[0xc3, 0xa9, 0, 0xff]);
    terminal.resize(127, 39).unwrap();
    expect_output(&terminal, b"size:127x39");

    let files = backend.sftp(&id).unwrap();
    let request = |cmd| files.request(cmd).unwrap().recv_timeout(WAIT).unwrap();
    let path = "/fixture/你好.txt".to_owned();
    request(SftpCommand::Write {
        path: path.clone(),
        data: b"exact\0bytes".to_vec(),
    })
    .unwrap();
    assert!(
        matches!(request(SftpCommand::Read(path.clone())).unwrap(), SftpResponse::Data(data) if data==b"exact\0bytes")
    );
    assert!(
        matches!(request(SftpCommand::List(".".into())).unwrap(), SftpResponse::Entries(entries) if entries.len()==1 && entries[0].path==path)
    );
    assert_eq!(files.cwd().as_deref(), Some("/fixture"));
    let local = root.path().join("transfer.bin");
    let payload = vec![0x5a; 1024 * 1024 + 1];
    std::fs::write(&local, &payload).unwrap();
    let upload = || SftpCommand::Upload {
        local: local.clone(),
        remote: "/fixture/big".into(),
    };
    request(upload()).unwrap();
    assert!(request(upload()).is_err());
    assert!(request(SftpCommand::Read("/fixture/big".into()))
        .unwrap_err()
        .contains("1 MiB"));
    let dst = root.path().join("download.bin");
    let download = || SftpCommand::Download {
        remote: "/fixture/big".into(),
        local: dst.clone(),
    };
    request(download()).unwrap();
    assert_eq!(std::fs::read(&dst).unwrap(), payload);
    assert!(request(download()).is_err());

    terminal.close().unwrap();
    assert!(matches!(next(&terminal), BackendEvent::Closed));
    assert!(request(SftpCommand::List(".".into())).is_err());
    let reopened = Backend::open_at(root.path()).unwrap();
    let terminal = reopened.launch(target.clone(), 80, 24).unwrap();
    assert!(matches!(next(&terminal), BackendEvent::Connected { .. }));
    expect_output(&terminal, b"pty:80x24");
    terminal.close().unwrap();
    assert!(matches!(next(&terminal), BackendEvent::Closed));
    assert_eq!(auth.load(Ordering::SeqCst), 2);

    // Simulate a conflicting concurrent trust change. The next handshake must
    // fail closed rather than offering to automatically replace the stored key.
    trust
        .save("127.0.0.1", port, "different", "ssh-ed25519", None)
        .unwrap();
    let terminal = reopened.launch(target, 80, 24).unwrap();
    assert!(matches!(next(&terminal),BackendEvent::Error(e) if e.contains("HOST_KEY_CHANGED")));
    assert_eq!(auth.load(Ordering::SeqCst), 2);
}

#[test]
fn concurrent_first_contact_cannot_replace_an_approved_key() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("trust.json");
    let stale = FingerprintStore::new_at(&path).unwrap();
    let fresh = FingerprintStore::new_at(path).unwrap();
    fresh
        .trust_first_use("fixture", 22, "first", "ssh-ed25519")
        .unwrap();
    assert!(stale
        .trust_first_use("fixture", 22, "other", "ssh-ed25519")
        .is_err());
    fresh.reload().unwrap();
    assert_eq!(fresh.get("fixture", 22).unwrap().fingerprint, "first");
}

#[test]
fn isolated_profiles_do_not_share_ssh_keys_or_credentials() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let save = |root: &std::path::Path, secret: &str| {
        let app = Backend::open_at(root).unwrap();
        assert!(!root.join("ssh_credentials.key").exists());
        app.add_profile(AddServerSpec {
            name: "same-name".into(),
            host: "127.0.0.1".into(),
            port: 22,
            username: "fixture".into(),
            auth_type: "password".into(),
            credential: Some(secret.into()),
            ..Default::default()
        })
        .unwrap();
        assert!(root.join("ssh_credentials.key").is_file());
        let cipher = app
            .database()
            .credentials
            .get()
            .unwrap()
            .encrypt_base64(secret.as_bytes())
            .unwrap();
        (app, cipher)
    };
    let ((a, one), (b, two)) = std::thread::scope(|scope| {
        let a = scope.spawn(|| save(first.path(), "alpha fixture"));
        let b = scope.spawn(|| save(second.path(), "beta fixture"));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert!(a
        .database()
        .credentials
        .get()
        .unwrap()
        .decrypt_base64(&two)
        .is_err());
    assert!(b
        .database()
        .credentials
        .get()
        .unwrap()
        .decrypt_base64(&one)
        .is_err());
    assert_eq!(
        a.database()
            .credential_get("same-name")
            .unwrap()
            .unwrap()
            .credential,
        "alpha fixture"
    );
    assert_eq!(
        b.database()
            .credential_get("same-name")
            .unwrap()
            .unwrap()
            .credential,
        "beta fixture"
    );
    assert!(Backend::open_at(std::path::Path::new("relative")).is_err());
}
