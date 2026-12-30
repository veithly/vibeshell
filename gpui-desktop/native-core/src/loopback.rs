//! Native adapter -> russh -> ephemeral loopback SSH + in-memory SFTP.
//! No command interpreter, user keys or sshd. Only the opt-in archive test
//! can invoke tools, with hardcoded programs, arguments and synthetic data.
//! Even the encryption key files live under a disposable profile root.

#[cfg(test)]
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
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
const WAIT: Duration = Duration::from_secs(12);

#[cfg(all(feature = "loopback-fixture", target_os = "macos"))]
mod archives;
mod document_store;
#[cfg(feature = "loopback-fixture")]
pub mod login_fixture;
#[cfg(feature = "loopback-fixture")]
mod webdav;
#[cfg(feature = "loopback-fixture")]
pub use webdav::WebDavFixture;
#[cfg(all(test, feature = "loopback-fixture", target_os = "macos"))]
mod movie_preview;
#[cfg(test)]
mod transfers;

#[cfg(test)]
mod reviewed_routes;

#[derive(Default)]
struct SftpTraffic {
    delete_samples: bool,
    #[cfg(feature = "loopback-fixture")]
    plugin_samples: std::sync::OnceLock<HashMap<Vec<u8>, Vec<u8>>>,
    #[cfg(all(feature = "loopback-fixture", target_os = "macos"))]
    archive_samples: bool,
    removals: std::sync::Mutex<Vec<String>>,
    channels: AtomicUsize,
    renames: AtomicUsize,
    closes_after_publish: AtomicUsize,
    resume_observation: tokio::sync::Notify,
    movie_paused: tokio::sync::Notify,
    // Only protocol tests need synthetic resize messages. A real TTY does not
    // inject window dimensions into the middle of commands typed in the UI.
    quiet_resize: bool,
    prompt: bool,
    #[cfg(test)]
    gate: ChannelGate,
}

#[cfg(test)]
#[derive(Default)]
struct ChannelGate {
    armed: std::sync::atomic::AtomicBool,
    opened: tokio::sync::Notify,
    resume: tokio::sync::Notify,
    closed: tokio::sync::Notify,
}

#[derive(Clone)]
struct Fixture {
    #[cfg(feature = "loopback-fixture")]
    login: Option<Arc<login_fixture::Probe>>,
    exec_requests: Arc<AtomicUsize>,
    status_reads: Arc<AtomicUsize>,
    auth: Arc<AtomicUsize>,
    traffic: Arc<SftpTraffic>,
    client_key: Option<russh::keys::PublicKey>,
    destination: Option<u16>,
}

impl server::Server for Fixture {
    type Handler = Peer;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Peer {
        let files = if self.traffic.delete_samples {
            MemoryFiles::delete_samples()
        } else {
            MemoryFiles::default()
        };
        #[cfg(all(feature = "loopback-fixture", target_os = "macos"))]
        let files = if self.traffic.archive_samples {
            MemoryFiles::archive_samples()
        } else {
            files
        };
        Peer {
            fixture: self.clone(),
            channels: HashMap::new(),
            files: Arc::new(tokio::sync::Mutex::new(files)),
            shells: HashSet::new(),
            #[cfg(test)]
            gated: None,
            size: (0, 0),
            reverse: None,
        }
    }
}

struct Peer {
    files: Arc<tokio::sync::Mutex<MemoryFiles>>,
    fixture: Fixture,
    channels: HashMap<ChannelId, Channel<server::Msg>>,
    shells: HashSet<ChannelId>,
    #[cfg(test)]
    gated: Option<ChannelId>,
    size: (u32, u32),
    reverse: Option<(u32, tokio::sync::oneshot::Sender<()>)>,
}

impl server::Handler for Peer {
    type Error = russh::Error;
    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        self.fixture.auth.fetch_add(1, Ordering::SeqCst);
        #[cfg(feature = "loopback-fixture")]
        if let Some(probe) = &self.fixture.login {
            if let Some(rejection) = probe.password_rejection() {
                return Ok(rejection);
            }
        }
        Ok(
            if self.fixture.client_key.is_none()
                && user == "fixture"
                && password == " test fixture "
            {
                server::Auth::Accept
            } else {
                server::Auth::reject()
            },
        )
    }
    #[cfg(feature = "loopback-fixture")]
    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<server::Auth, Self::Error> {
        let Some(probe) = &self.fixture.login else {
            return Ok(server::Auth::reject());
        };
        Ok(probe.interactive(user, response).await)
    }
    async fn auth_publickey(
        &mut self,
        user: &str,
        key: &russh::keys::PublicKey,
    ) -> Result<server::Auth, Self::Error> {
        self.fixture.auth.fetch_add(1, Ordering::SeqCst);
        Ok(
            if user == "fixture" && self.fixture.client_key.as_ref() == Some(key) {
                server::Auth::Accept
            } else {
                server::Auth::reject()
            },
        )
    }
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<server::Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        // The fixture can only bridge to this test's own second listener.
        if host != "127.0.0.1" || self.fixture.destination.map(u32::from) != Some(port) {
            reply
                .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }
        #[cfg(feature = "loopback-fixture")]
        if let Some(probe) = &self.fixture.login {
            probe.bridges.fetch_add(1, Ordering::SeqCst);
        }
        let mut target = tokio::net::TcpStream::connect(("127.0.0.1", port as u16)).await?;
        reply.accept().await;
        tokio::spawn(async move {
            let mut origin = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut origin, &mut target).await;
        });
        Ok(())
    }
    // Reverse-forward fixture: one ephemeral loopback-only listener, and one
    // forwarded channel at a time. Dropping the peer cancels the listener.
    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut server::Session,
    ) -> Result<bool, Self::Error> {
        // A nonzero port may only be the fixture's own occupied target.
        if self.reverse.is_some()
            || address != "127.0.0.1"
            || (*port != 0 && Some(*port) != self.fixture.destination.map(u32::from))
        {
            return Ok(false);
        }
        let Ok(listener) = tokio::net::TcpListener::bind(("127.0.0.1", *port as u16)).await else {
            return Ok(false);
        };
        let assigned = u32::from(listener.local_addr()?.port());
        let handle = session.handle();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        self.reverse = Some((assigned, stop));
        *port = assigned;
        tokio::spawn(async move {
            tokio::select! {
                _ = stopped => {}
                _ = async {
                    while let Ok((mut tcp, origin)) = listener.accept().await {
                        let Ok(channel) = handle.channel_open_forwarded_tcpip(
                            "127.0.0.1", assigned, "127.0.0.1", u32::from(origin.port())
                        ).await else { break };
                        let mut stream = channel.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut tcp, &mut stream).await;
                    }
                } => {}
            }
        });
        Ok(true)
    }
    async fn cancel_tcpip_forward(
        &mut self,
        address: &str,
        port: u32,
        _: &mut server::Session,
    ) -> Result<bool, Self::Error> {
        if address != "127.0.0.1" || !self.reverse.as_ref().is_some_and(|(id, _)| *id == port) {
            return Ok(false);
        }
        self.reverse.take();
        Ok(true)
    }
    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        #[cfg(test)]
        {
            let gate = &self.fixture.traffic.gate;
            if gate.armed.swap(false, Ordering::SeqCst) {
                self.gated = Some(channel.id());
                gate.opened.notify_one();
                tokio::time::timeout(WAIT, gate.resume.notified())
                    .await
                    .unwrap();
            }
        }
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }
    #[cfg(test)]
    async fn channel_close(
        &mut self,
        id: ChannelId,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if self.gated == Some(id) {
            self.gated = None;
            self.fixture.traffic.gate.closed.notify_one();
        }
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
        // Only SFTP reads the channel stream. Shell input goes through data();
        // retaining its unread duplicate queue would stall russh at 100 messages.
        self.channels.remove(&id);
        self.shells.insert(id);
        #[cfg(feature = "loopback-fixture")]
        if let Some(probe) = &self.fixture.login {
            probe.shells.fetch_add(1, Ordering::SeqCst);
        }
        s.channel_success(id)?;
        if self.fixture.traffic.prompt {
            return s.data(id, b"fixture $ ".to_vec());
        }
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
        if self.fixture.traffic.quiet_resize {
            return Ok(());
        }
        s.data(id, format!("size:{cols}x{rows}").into_bytes())
    }
    async fn data(
        &mut self,
        id: ChannelId,
        bytes: &[u8],
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if self.shells.contains(&id) {
            s.data(id, bytes.to_vec())?;
            if self.fixture.traffic.prompt && bytes.ends_with(b"\r") {
                s.data(id, b"\nfixture $ ".to_vec())?;
            }
        }
        Ok(())
    }
    async fn exec_request(
        &mut self,
        id: ChannelId,
        data: &[u8],
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.channels.remove(&id);
        self.fixture.exec_requests.fetch_add(1, Ordering::SeqCst);
        #[cfg(all(feature = "loopback-fixture", target_os = "macos"))]
        if self.fixture.traffic.archive_samples {
            let mut files = self.files.lock().await;
            let Some((code, acknowledge)) = files.archive_case(data) else {
                return s.channel_failure(id);
            };
            s.channel_success(id)?;
            if acknowledge {
                s.exit_status_request(id, code)?;
            }
            s.eof(id)?;
            return s.close(id);
        }
        #[cfg(feature = "loopback-fixture")]
        if let Some(samples) = self.fixture.traffic.plugin_samples.get() {
            if data != crate::services::session::REMOTE_STATUS_COMMAND.as_bytes() {
                let Some(row) = samples.get(data) else {
                    return s.channel_failure(id);
                };
                s.channel_success(id)?;
                s.data(id, row.clone())?;
                s.exit_status_request(id, 0)?;
                s.eof(id)?;
                return s.close(id);
            }
        }
        if data.starts_with(b"docker ") {
            if let Some(result) = container_wire(self, id, data, s) {
                return result;
            }
        }
        if data == crate::services::session::REMOTE_STATUS_COMMAND.as_bytes() {
            // One fixed wire response per status exec; never interpret the command.
            let n = self.fixture.status_reads.fetch_add(1, Ordering::SeqCst);
            let rx = 1_000_000 + n * 40_000;
            let tx = 2_000_000 + n * 10_000;
            let sample = format!(
                "===HOSTNAME===\nfixture-status\n===UPTIME===\n12345.0 0.0\n\
                 ===LOADAVG===\n0.42 0.33 0.17 1/80 17\n===CPUCOUNT===\n4\n\
                 ===CPUSTAT===\ncpu  10 0 10 80 0\n===MEMINFO===\n\
                 MemTotal: 2048 kB\nMemAvailable: 512 kB\nSwapTotal: 1024 kB\nSwapFree: 768 kB\n\
                 ===DISKINFO===\nFilesystem 1024-blocks Used Available Capacity Mounted on\n\
                 /dev/fixture 4000 3000 1000 75% /\n===NETDEV===\nInter-| Receive | Transmit\n\
                 face |bytes packets |bytes packets\neth0: {rx} 10 0 0 0 0 0 0 {tx} 20 0 0 0 0 0 0\n"
            );
            s.channel_success(id)?;
            s.data(id, sample.into_bytes())?;
            s.exit_status_request(id, 0)?;
            s.eof(id)?;
            return s.close(id);
        }
        if data == b"qa-missing-tool" {
            s.channel_success(id)?;
            s.data(id, b"qa-missing-tool: not found\n".to_vec())?;
            s.exit_status_request(id, 127)?;
            s.eof(id)?;
            return s.close(id);
        }
        if data == b"qa-access-denied" {
            s.channel_success(id)?;
            s.extended_data(id, 1, b"fixture: permission denied\n".to_vec())?;
            s.exit_status_request(id, 1)?;
            s.eof(id)?;
            return s.close(id);
        }
        if data == b"qa-large-output" {
            s.channel_success(id)?;
            let mut output = vec![b'x'; crate::plugins::MAX_PLUGIN_OUTPUT_BYTES - 1];
            output.extend_from_slice("茶".as_bytes());
            s.data(id, output)?;
            s.exit_status_request(id, 0)?;
            s.eof(id)?;
            return s.close(id);
        }
        let response: &[u8] = match data {
            command if command == r#"printf '%s\t%s\t%s\t%s\n' 'A B'"'"'s 茶' 7 false beta"#.as_bytes() =>
                "A B's 茶\t7\tfalse\tbeta\n".as_bytes(),
            br"printf '%s\t%s\t%s\t%s\n' Second 7 false beta" => b"Second\t7\tfalse\tbeta\n",
            b"inert-fixture 'two words'" => b"fixture-response",
            b"ps -eo pid,ppid,user,%cpu,%mem,rss,etime,comm --sort=-%cpu" =>
                b"    PID    PPID USER %CPU %MEM RSS ELAPSED COMMAND\n\
                  4242 1 alice 17.4 2.1 8192 01:03 worker\n\
                  4243 1 bob 1.5 1.3 4096 00:32 scheduler\n",
            br#"sh -c 'tr "\0" " " < /proc/$1/cmdline; echo; printf "cwd: "; readlink /proc/$1/cwd 2>/dev/null || echo -; printf "exe: "; readlink /proc/$1/exe 2>/dev/null || echo -' vibeshell 4242"# =>
                b"fixture-worker\ncwd: /fixture\nexe: /fixture/worker\n",
            _ => match dashboard_sample(data) {
                Some(response)=>response,
                None=>return s.channel_failure(id),
            },
        };
        s.channel_success(id)?;
        s.data(id, response.to_vec())?;
        s.exit_status_request(id, 0)?;
        s.eof(id)?;
        s.close(id)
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
        self.fixture.traffic.channels.fetch_add(1, Ordering::SeqCst);
        russh_sftp::server::run(
            channel.into_stream(),
            document_store::SharedFiles::new(
                self.files.clone(),
                self.fixture.traffic.clone(),
                (s.handle(), id),
            ),
        )
        .await;
        Ok(())
    }
}

// No shell or Docker daemon. Reply only to the inventory, inspect and PTY
// handshake vectors used by the native container tests.
fn container_wire(
    peer: &mut Peer,
    id: ChannelId,
    bytes: &[u8],
    s: &mut server::Session,
) -> Option<Result<(), russh::Error>> {
    let command = std::str::from_utf8(bytes).ok()?;
    let fixture = [
        ("alpha", 'a', true),
        ("beta", 'b', true),
        ("offline", 'c', false),
        ("replaced", 'd', true),
    ];
    let reply = |s: &mut server::Session, data: String| {
        s.channel_success(id)?;
        s.data(id, data.into_bytes())?;
        s.exit_status_request(id, 0)?;
        s.eof(id)?;
        s.close(id)
    };
    if command == "docker ps --all --no-trunc --format '{{json .}}'" {
        let rows=fixture.iter().map(|(name,c,running)|serde_json::json!({
            "ID":c.to_string().repeat(64),"Names":name,"Image":"fixture:1",
            "State":if *running {"running"} else {"exited"},"Status":if *running {"Up"} else {"Exited"}
        }).to_string()).collect::<Vec<_>>().join("\n");
        return Some(reply(s, rows));
    }
    for (name, c, running) in fixture {
        let full = c.to_string().repeat(64);
        if command.starts_with("docker inspect --type container --format ")
            && command.ends_with(&format!(" -- '{full}'"))
        {
            let actual = if name == "replaced" {
                "e".repeat(64)
            } else {
                full
            };
            return Some(reply(
                s,
                serde_json::json!({"id":actual,"name":format!("/{name}"),"running":running})
                    .to_string(),
            ));
        }
        if !running
            || !command.starts_with("docker exec -it ")
            || !command.contains(&format!(" -- '{full}' "))
        {
            continue;
        }
        let nonce = command
            .split_once("vibeshell-container;")?
            .1
            .split_once(r"\007")?
            .0;
        if nonce.len() != 32 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(s.channel_failure(id));
        }
        if command.contains("'/bin/zsh'") {
            return Some(reply(s, "shell not installed".into()));
        }
        if command.contains("'/bin/ash'") {
            return Some(reply(s, "\x1b]999;vibeshell-container;stale\x07".into()));
        }
        if command.contains("'/bin/bash'")
            && !command.contains("--user '1000:1000' --workdir '/app/测试' ")
        {
            return Some(s.channel_failure(id));
        }
        peer.shells.insert(id);
        return Some((|| {
            s.channel_success(id)?;
            s.data(id, b"\x1b]999;vibeshell-container;".to_vec())?;
            s.data(id, format!("{nonce}\x07{name} $ ").into_bytes())
        })());
    }
    None
}

// Match *only* the read-only test vectors below. A manifest contributes
// argument formatting for the long clients; no command is interpreted.
fn dashboard_sample(command: &[u8]) -> Option<&'static [u8]> {
    use crate::plugins::{builtin_catalog, render_remote_command, PluginEntry};
    use std::collections::BTreeMap;
    match command {
        b"df -P -h" => Some(
            b"Filesystem Size Used Avail Use% Mounted on\n/dev/fixture 10G 9G 1G 90% /fixture\n",
        ),
        b"git status --short --branch" => Some(b"## fixture\n M demo.rs\n"),
        b"journalctl --no-pager -n 200" => Some(b"warning: fixture paused\n"),
        b"ss -lntup" => Some(b"tcp LISTEN 0 4096 [::1]:6250 [::]:* fixture\n"),
        b"systemctl list-units --type=service --all --no-legend --no-pager --plain -o json" => {
            Some(br#"[{"unit":"fixture.service","active":"active","sub":"running"}]"#)
        }
        b"sh -c 'crontab -l 2>&1 || true'" => Some(b"*/5 * * * * echo fixture\n"),
        b"kubectl get pods --all-namespaces -o wide" => {
            Some(b"NAMESPACE NAME READY STATUS\nqa fixture-pod 1/1 Running 0 1h\n")
        }
        _ => {
            for manifest in builtin_catalog().ok()? {
                let mut inputs = BTreeMap::new();
                let (id, sample): (&str, &[u8]) = match manifest.id.as_str() {
                    "redis-inspector" => {
                        inputs.insert("section".to_string(), serde_json::json!("all"));
                        ("info", b"redis_version:fixture\n")
                    }
                    "database-inspector" => ("postgres-databases", b"fixture_db\n"),
                    "docker-containers" => (
                        "running-containers",
                        b"abcd1234\tfixture\tweb:latest\trunning\tUp 1 hour\t8080/tcp\n",
                    ),
                    _ => continue,
                };
                let PluginEntry::Commands { actions } = manifest.entry else {
                    continue;
                };
                let action = actions
                    .iter()
                    .find(|a| a.id == id && !a.elevate && !a.requires_confirmation)?;
                if render_remote_command(action, &inputs).ok()?.as_bytes() == command {
                    return Some(sample);
                }
            }
            None
        }
    }
}

#[derive(Default)]
struct MemoryFiles {
    files: HashMap<String, Vec<u8>>,
    dirs: std::collections::HashSet<String>,
    links: HashMap<String, String>,
    listed: bool,
    #[cfg(all(feature = "loopback-fixture", target_os = "macos"))]
    archives: Option<tempfile::TempDir>,
}
impl MemoryFiles {
    fn delete_samples() -> Self {
        let mut tree = Self::default();
        for folder in ["D 中", "D 中/Nested", "Kept"] {
            tree.dirs.insert(format!("/fixture/{folder}"));
        }
        for file in [
            "D 中/.hidden",
            "D 中/Nested/child.txt",
            "Kept/safe.txt",
            ".hidden",
            "a.txt",
            "locked.txt",
            "z.txt",
        ] {
            tree.files
                .insert(format!("/fixture/{file}"), file.as_bytes().to_owned());
        }
        for link in ["D 中/Nested/external", "link"] {
            tree.links
                .insert(format!("/fixture/{link}"), "/fixture/Kept".into());
        }
        tree
    }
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
        attrs: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        if path.contains("/.vibeshell-") && flags.contains(OpenFlags::WRITE) {
            assert!(flags.contains(OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE));
            assert!(!flags.contains(OpenFlags::TRUNCATE));
            assert_eq!(attrs.permissions, Some(0o600));
        }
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
        if file.len() as u64 != offset || (offset > 0 && path.starts_with("/fail-write/")) {
            return Err(StatusCode::Failure);
        }
        if offset > 0 && (path.starts_with("/slow/") || path.starts_with("/fixture/slow/")) {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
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
    async fn close(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
        if path.starts_with("/fail-close/") {
            return Err(StatusCode::Failure);
        }
        if path.starts_with("/truncate/") {
            self.files.get_mut(&path).unwrap().pop();
        }
        Ok(success(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _: FileAttributes,
    ) -> Result<Status, StatusCode> {
        let (parent, _) = path.rsplit_once('/').ok_or(StatusCode::Failure)?;
        if (parent != "/fixture" && !self.dirs.contains(parent))
            || self.files.contains_key(&path)
            || !self.dirs.insert(path)
        {
            return Err(StatusCode::Failure);
        }
        Ok(success(id))
    }

    // STAT follows the synthetic links, LSTAT reports the link itself.
    async fn stat(
        &mut self,
        id: u32,
        path: String,
    ) -> Result<russh_sftp::protocol::Attrs, StatusCode> {
        let target = self.links.get(&path).cloned().unwrap_or(path);
        self.lstat(id, target).await
    }

    async fn lstat(
        &mut self,
        id: u32,
        path: String,
    ) -> Result<russh_sftp::protocol::Attrs, StatusCode> {
        let mut attrs = FileAttributes::empty();
        if path == "/fixture" || self.dirs.contains(&path) {
            attrs.set_dir(true);
        } else if self.links.contains_key(&path) {
            attrs.set_symlink(true);
        } else {
            let file = self.files.get(&path).ok_or(StatusCode::NoSuchFile)?;
            attrs.set_regular(true);
            attrs.size = Some(file.len() as u64);
        }
        Ok(russh_sftp::protocol::Attrs { id, attrs })
    }

    async fn fstat(
        &mut self,
        id: u32,
        path: String,
    ) -> Result<russh_sftp::protocol::Attrs, StatusCode> {
        let mut stat = self.lstat(id, path.clone()).await?;
        if path.starts_with("/short-download/") {
            stat.attrs.size = Some(stat.attrs.len() + 1);
        }
        Ok(stat)
    }

    async fn remove(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
        if path.starts_with("/cleanup-denied/") {
            return Err(StatusCode::PermissionDenied);
        }
        if self.links.remove(&path).is_none() {
            self.files.remove(&path).ok_or(StatusCode::NoSuchFile)?;
        }
        Ok(success(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
        let prefix = format!("{path}/");
        if self
            .dirs
            .iter()
            .chain(self.files.keys())
            .chain(self.links.keys())
            .any(|p| p.starts_with(&prefix))
        {
            return Err(StatusCode::Failure);
        }
        if !self.dirs.remove(&path) {
            return Err(StatusCode::NoSuchFile);
        }
        Ok(success(id))
    }

    async fn rename(&mut self, id: u32, from: String, to: String) -> Result<Status, StatusCode> {
        assert_eq!(
            from.rsplit_once('/').unwrap().0,
            to.rsplit_once('/').unwrap().0
        );
        if to.starts_with("/race/") {
            // Another client wins after the last LSTAT.
            self.files.insert(to.clone(), b"other client".to_vec());
        }
        if self.files.contains_key(&to) || to.starts_with("/cleanup-denied/") {
            return Err(StatusCode::Failure);
        }
        let data = self.files.remove(&from).ok_or(StatusCode::NoSuchFile)?;
        self.files.insert(to.clone(), data);
        if to.starts_with("/unconfirmed/") {
            // A completed operation without a successful acknowledgement.
            return Err(StatusCode::Failure);
        }
        Ok(success(id))
    }
    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
        let path = self.links.get(&path).cloned().unwrap_or(path);
        Ok(Name {
            id,
            files: vec![File::dummy(if path.starts_with('/') {
                path
            } else {
                "/fixture".to_owned()
            })],
        })
    }
    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
        self.listed = false;
        let handle = self.links.get(&path).cloned().unwrap_or(path);
        Ok(Handle { id, handle })
    }
    async fn readdir(&mut self, id: u32, directory: String) -> Result<Name, StatusCode> {
        if self.listed {
            return Err(StatusCode::Eof);
        }
        self.listed = true;
        let mut files = Vec::new();
        for (path, bytes) in &self.files {
            // Single-file failure fixtures flatten their synthetic prefixes.
            if !self.dirs.is_empty() && path.rsplit_once('/').map(|(p, _)| p) != Some(&directory) {
                continue;
            }
            let mut attrs = FileAttributes::empty();
            attrs.set_regular(true);
            attrs.size = Some(bytes.len() as u64);
            files.push(File::new(path.rsplit('/').next().unwrap(), attrs));
        }
        for path in &self.dirs {
            if let Some((parent, name)) = path.rsplit_once('/') {
                if parent == directory {
                    let mut attrs = FileAttributes::empty();
                    attrs.set_dir(true);
                    files.push(File::new(name, attrs));
                }
            }
        }
        for path in self.links.keys() {
            if let Some((parent, name)) = path.rsplit_once('/') {
                if parent == directory {
                    let mut attrs = FileAttributes::empty();
                    attrs.set_symlink(true);
                    files.push(File::new(name, attrs));
                }
            }
        }
        if files.is_empty() {
            return Err(StatusCode::Eof);
        }
        Ok(Name { id, files })
    }
}

#[cfg(test)]
fn next(terminal: &Terminal) -> BackendEvent {
    terminal
        .events
        .recv_timeout(WAIT)
        .expect("native terminal event")
}
#[cfg(test)]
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

fn serve(
    rt: &tokio::runtime::Runtime,
    client_key: Option<russh::keys::PublicKey>,
    destination: Option<u16>,
) -> (u16, Arc<AtomicUsize>, String) {
    serve_counted(
        rt,
        client_key,
        destination,
        Arc::default(),
        Arc::default(),
        Arc::default(),
    )
}

fn serve_counted(
    rt: &tokio::runtime::Runtime,
    client_key: Option<russh::keys::PublicKey>,
    destination: Option<u16>,
    status_reads: Arc<AtomicUsize>,
    exec_requests: Arc<AtomicUsize>,
    traffic: Arc<SftpTraffic>,
) -> (u16, Arc<AtomicUsize>, String) {
    let socket = rt
        .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
        .unwrap();
    let port = socket.local_addr().unwrap().port();
    let auth = Arc::new(AtomicUsize::new(0));
    let mut fixture = Fixture {
        #[cfg(feature = "loopback-fixture")]
        login: None,
        status_reads,
        exec_requests,
        auth: auth.clone(),
        traffic,
        client_key,
        destination,
    };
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
    (port, auth, fingerprint)
}

// Only compiled by explicit test builds. A disposable SSH identity with an
// in-memory server, no process execution and a single allowed loopback target.
#[cfg(feature = "loopback-fixture")]
pub struct SshFixture {
    pub backend: crate::Backend,
    pub profile: crate::Profile,
    pub destination: u16,
    pub fingerprint: String,
    pub auth: Arc<AtomicUsize>,
    pub status_reads: Arc<AtomicUsize>,
    pub exec_requests: Arc<AtomicUsize>,
    traffic: Arc<SftpTraffic>,
    _runtime: tokio::runtime::Runtime,
    _root: tempfile::TempDir,
}

#[cfg(feature = "loopback-fixture")]
impl SshFixture {
    pub fn new() -> Self {
        Self::with_prompt(false)
    }

    /// Only exact, pre-rendered catalog vectors and the fixed status read.
    /// Even for a guarded action, nothing is parsed or executed by the peer.
    pub fn with_plugin_samples() -> Self {
        use crate::plugins::{builtin_catalog, render_remote_command, PluginEntry};
        let f = Self::new();
        let mut samples = HashMap::new();
        for manifest in builtin_catalog().unwrap() {
            let PluginEntry::Commands { actions } = manifest.entry else {
                continue;
            };
            for action in actions {
                assert!(!action.elevate);
                let inputs = action
                    .inputs
                    .iter()
                    .map(|input| {
                        let value = match input.id.as_str() {
                            "pid" => "4242".to_owned(),
                            "section" => "all".to_owned(),
                            "setting" => "maxmemory".to_owned(),
                            key => format!("fixture-{key}"),
                        };
                        (input.id.clone(), serde_json::Value::String(value))
                    })
                    .collect();
                let wire = render_remote_command(&action, &inputs).unwrap();
                let row = match action.id.as_str() {
                    "postgres-query-csv" | "sqlite-query-csv" => {
                        format!("id,value\n1,fixture-{}\n", action.id)
                    }
                    "mysql-query-batch" => "id\tvalue\n1\tfixture-mysql-query-batch\n".to_owned(),
                    "running-containers" | "exited-containers" => {
                        format!("id\tfixture-{}\timage\tstate\tstatus\tport\n", action.id)
                    }
                    "containers" => "id\tfixture-containers\timage\tstatus\tport\n".to_owned(),
                    "stats" => "fixture-stats\t2%\t4M\t1K\t3K\n".to_owned(),
                    "images" => "fixture-images\tid\t4M\ttoday\n".to_owned(),
                    "volumes" | "networks" => format!("fixture-{}\tdriver\tlocal\n", action.id),
                    _ => format!("fixture-{}\n", action.id),
                };
                assert!(
                    samples
                        .insert(wire.into_bytes(), row.into_bytes())
                        .is_none(),
                    "Duplicate wire vector: {}",
                    action.id
                );
            }
        }
        assert!(f.traffic.plugin_samples.set(samples).is_ok());
        f
    }

    pub fn with_prompt(prompt: bool) -> Self {
        Self::start(prompt, false, false, false)
    }

    /// Raw binary echo on the only permitted destination. No shell or SSH banner.
    pub fn with_tcp_echo() -> Self {
        Self::start(true, false, false, true)
    }

    /// Simulate a lost transport without closing the client or the test profile.
    pub fn disconnect_peer(self) -> tempfile::TempDir {
        self._root
    }

    pub fn with_delete_samples() -> Self {
        Self::start(false, true, false, false)
    }

    pub fn removal_requests(&self) -> Vec<String> {
        self.traffic.removals.lock().unwrap().clone()
    }

    #[cfg(target_os = "macos")]
    pub fn with_archive_samples() -> Self {
        Self::start(false, false, true, false)
    }

    fn start(prompt: bool, delete_samples: bool, _archive_samples: bool, tcp_echo: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let backend = crate::Backend::open_at(root.path()).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let destination = if tcp_echo {
            let listener = rt
                .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
                .unwrap();
            let port = listener.local_addr().unwrap().port();
            rt.spawn(async move {
                while let Ok((socket, _)) = listener.accept().await {
                    tokio::spawn(async move {
                        let (mut reader, mut writer) = socket.into_split();
                        let _ = tokio::io::copy(&mut reader, &mut writer).await;
                    });
                }
            });
            port
        } else {
            serve(&rt, None, None).0
        };
        let traffic = Arc::new(SftpTraffic {
            quiet_resize: true,
            prompt,
            delete_samples,
            #[cfg(target_os = "macos")]
            archive_samples: _archive_samples,
            ..Default::default()
        });
        let status_reads = Arc::<AtomicUsize>::default();
        let exec_requests = Arc::<AtomicUsize>::default();
        let (port, auth, fingerprint) = serve_counted(
            &rt,
            None,
            Some(destination),
            status_reads.clone(),
            exec_requests.clone(),
            traffic.clone(),
        );
        let profile = backend
            .add_profile(crate::AddServerSpec {
                name: "Loopback fixture".into(),
                host: "127.0.0.1".into(),
                port,
                username: "fixture".into(),
                auth_type: "password".into(),
                credential: Some(" test fixture ".into()),
                ..Default::default()
            })
            .unwrap();
        Self {
            backend,
            profile,
            destination,
            fingerprint,
            auth,
            status_reads,
            exec_requests,
            traffic,
            _runtime: rt,
            _root: root,
        }
    }

    pub fn release_observation(&self) {
        self.traffic.resume_observation.notify_one();
    }

    /// Number of SFTP channels, POSIX renames, and channel closes after a publish.
    pub fn sftp_counts(&self) -> (usize, usize, usize) {
        (
            self.traffic.channels.load(Ordering::SeqCst),
            self.traffic.renames.load(Ordering::SeqCst),
            self.traffic.closes_after_publish.load(Ordering::SeqCst),
        )
    }
}

#[test]
fn plugin_review_roundtrips_on_its_existing_ssh_transport() {
    use crate::mcp::server::AgentActivityStatus;
    use crate::PluginChange;
    use serde_json::json;
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let traffic = Arc::<SftpTraffic>::default();
    let execs = Arc::<AtomicUsize>::default();
    let (port, auth, _) = serve_counted(
        &rt,
        None,
        None,
        Arc::default(),
        execs.clone(),
        traffic.clone(),
    );
    let profile = backend
        .add_profile(AddServerSpec {
            name: "plugin-fixture".into(),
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
    let manifest = json!({
        "schemaVersion":1,"id":"example.inert","name":"Test","description":"Protocol fixture",
        "version":"1.0.0","author":"Test","category":"test","icon":"terminal",
        "permissions":["remote_exec"],"sessionTypes":["ssh"],
        "entry":{"type":"commands","actions":[{
            "id":"echo","name":"Echo","description":"No real program",
            "program":"inert-fixture","args":["{{input.text}}"],"requiresConfirmation":true,
            "inputs":[{"id":"text","label":"Text","required":true}]
        }]}
    })
    .to_string();
    let current = |host: &Backend| {
        host.plugins()
            .unwrap()
            .into_iter()
            .find(|r| r.manifest.id == "example.inert")
            .unwrap()
    };
    let grant = |json: &str| {
        let imported = backend.import_plugin(json).unwrap();
        backend
            .change_plugin(&imported, PluginChange::Enable(true))
            .unwrap();
        current(&backend)
    };
    let prepare = |record: &crate::plugins::PluginRecord| {
        backend
            .review_plugin(
                record,
                &id,
                false,
                "echo",
                std::collections::BTreeMap::from([("text".into(), json!("two words"))]),
            )
            .unwrap()
    };
    let run =
        |review: crate::PluginReview| review.run(&backend).unwrap().recv_timeout(WAIT).unwrap();
    let record = grant(&manifest);
    let review = prepare(&record);
    assert!(review.guarded());
    assert_eq!(run(review).unwrap().output, "fixture-response");
    // Bypass the GPUI controls entirely: the asynchronous dispatch must
    // reject a pre-revocation approval even when the command still matches.
    let revoked = prepare(&record);
    let other = Backend::open_at(root.path()).unwrap();
    other
        .change_plugin(&record, PluginChange::Enable(false))
        .unwrap();
    other
        .change_plugin(&current(&other), PluginChange::Enable(true))
        .unwrap();
    assert!(run(revoked).unwrap_err().contains("changed"));
    assert_eq!(run(prepare(&record)).unwrap().output, "fixture-response");

    // Revoke from another connection *after* dispatch but before SSH accepts
    // the channel. Both regrant and an identical import must invalidate it.
    let gate = &traffic.gate;
    let wait = |signal: &tokio::sync::Notify| {
        rt.block_on(async { tokio::time::timeout(WAIT, signal.notified()).await.unwrap() });
    };
    let latest = || {
        backend
            .database()
            .agent_activity_list(None, None, 10)
            .unwrap()
            .into_iter()
            .find(|row| row.event.tool == "ui.plugin")
            .unwrap()
            .event
    };
    for replace in [false, true] {
        let before = execs.load(Ordering::SeqCst);
        let original = current(&backend);
        gate.armed.store(true, Ordering::SeqCst);
        let pending = prepare(&original).run(&backend).unwrap();
        wait(&gate.opened);
        let started = latest();
        assert_eq!(started.status, AgentActivityStatus::Started);
        if replace {
            other.import_plugin(&manifest).unwrap();
        } else {
            other
                .change_plugin(&original, PluginChange::Enable(false))
                .unwrap();
        }
        other
            .change_plugin(&current(&other), PluginChange::Enable(true))
            .unwrap();
        gate.resume.notify_one();
        let outcome = pending.recv_timeout(WAIT).unwrap();
        assert_eq!(execs.load(Ordering::SeqCst), before);
        assert!(outcome.unwrap_err().contains("changed"));
        wait(&gate.closed);
        let done = latest();
        assert_eq!(done.id, started.id);
        assert_eq!(done.status, AgentActivityStatus::Failed);
        assert_eq!(
            run(prepare(&current(&backend))).unwrap().output,
            "fixture-response"
        );
        assert_eq!(execs.load(Ordering::SeqCst), before + 1);
    }
    let record = current(&backend);
    let stale = prepare(&record);
    let replaced = grant(&manifest);
    assert!(run(stale).unwrap_err().contains("changed"));
    let stale = prepare(&replaced);
    grant(&manifest.replace("inert-fixture", "changed-fixture"));
    assert!(run(stale).unwrap_err().contains("changed"));
    assert_eq!(auth.load(Ordering::SeqCst), 1);
    terminal.send(b"unchanged PTY".to_vec()).unwrap();
    expect_output(&terminal, b"unchanged PTY");
    terminal.close().unwrap();
    assert!(matches!(next(&terminal), BackendEvent::Closed));
}

#[test]
fn saved_profile_trust_pty_resize_sftp_and_reconnect() {
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (port, auth, fingerprint) = serve(&rt, None, None);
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
    assert!(terminal.failed());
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
    let tracker = &backend.sessions.agent_input_tracker;
    let review = rt.block_on(tracker.lock_session(&id));
    terminal.send(b"must not run later".to_vec()).unwrap();
    assert!(matches!(next(&terminal), BackendEvent::Error(e) if e.contains("not sent")));
    assert!(!terminal.failed());
    assert!(tracker.try_lock_session("other-session").is_some());
    drop(review);
    terminal.send(vec![0xc3, 0xa9, 0, 0xff]).unwrap();
    expect_output(&terminal, &[0xc3, 0xa9, 0, 0xff]);
    terminal.resize(127, 39).unwrap();
    expect_output(&terminal, b"size:127x39");

    let files = backend.sftp(&id).unwrap();
    let request = |cmd| files.request(cmd).unwrap().recv_timeout(WAIT).unwrap();
    let path = "/fixture/你好.txt".to_owned();
    let seed = root.path().join("fixture.bin");
    std::fs::write(&seed, b"exact\0bytes").unwrap();
    request(SftpCommand::Upload {
        local: seed,
        remote: path.clone(),
    })
    .unwrap();
    assert!(request(SftpCommand::Write {
        path: path.clone(),
        data: b"not reviewed".to_vec()
    })
    .is_err());
    assert!(
        matches!(request(SftpCommand::Read(path.clone())).unwrap(), SftpResponse::Data(data) if data==b"exact\0bytes")
    );
    assert!(
        matches!(request(SftpCommand::List(".".into())).unwrap(), SftpResponse::Entries(entries) if entries.len()==1 && entries[0].path==path)
    );
    assert_eq!(files.cwd().as_deref(), Some("/fixture"));
    let local = root.path().join("transfer.bin");
    let payload = vec![0x5a; crate::EDIT_LIMIT + 1];
    std::fs::write(&local, &payload).unwrap();
    let upload = || SftpCommand::Upload {
        local: local.clone(),
        remote: "/fixture/big".into(),
    };
    request(upload()).unwrap();
    assert!(request(upload()).is_err());
    assert!(request(SftpCommand::Read("/fixture/big".into()))
        .unwrap_err()
        .contains("4 MiB"));
    let preview = |kind| SftpCommand::Preview {
        path: "/fixture/big".into(),
        kind,
        listed_size: payload.len() as u64,
    };
    assert!(
        matches!(request(preview(crate::PreviewKind::Text)).unwrap(),SftpResponse::TextPrefix(bytes) if bytes==payload[..crate::EDIT_LIMIT])
    );
    assert!(
        matches!(request(preview(crate::PreviewKind::Binary)).unwrap(),SftpResponse::Data(bytes) if bytes==payload)
    );
    assert!(request(SftpCommand::Preview {
        path: "/fixture/big".into(),
        kind: crate::PreviewKind::Binary,
        listed_size: 1
    })
    .is_err());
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

#[cfg(test)]
mod tunnels;

#[test]
fn jump_and_target_have_independent_identity_auth_and_teardown() {
    use crate::ipc::{runtime_services::dispatch, RuntimeRequest};
    use crate::storage::{TunnelConfig, TunnelInfo, TunnelType};
    use russh::keys::ssh_key::{Cipher, Kdf, LineEnding};
    use std::io::Read;

    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let user_key: russh::keys::PrivateKey = Ed25519Keypair::from_seed(&rand::random()).into();
    let (target_port, target_auth, target_fp) =
        serve(&rt, Some(user_key.public_key().clone()), None);
    let (jump_port, jump_auth, jump_fp) = serve(&rt, None, Some(target_port));
    let jump = backend
        .add_profile(AddServerSpec {
            name: "gateway".into(),
            host: "127.0.0.1".into(),
            port: jump_port,
            username: "fixture".into(),
            auth_type: "password".into(),
            credential: Some(" test fixture ".into()),
            ..Default::default()
        })
        .unwrap();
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
    let target = backend
        .add_profile(AddServerSpec {
            name: "target".into(),
            host: "127.0.0.1".into(),
            port: target_port,
            username: "fixture".into(),
            jump_host_id: Some(jump.id.clone()),
            auth_type: "key_with_passphrase".into(),
            credential: Some(encrypted.to_string()),
            passphrase: Some("fixture passphrase".into()),
            ..Default::default()
        })
        .unwrap();
    let terminal = backend
        .launch(Target::Saved(target.id.clone()), 87, 29)
        .unwrap();
    for (expected_port, expected_fp) in [(jump_port, jump_fp), (target_port, target_fp)] {
        match next(&terminal) {
            BackendEvent::HostKey {
                port, fingerprint, ..
            } => {
                assert_eq!(port, expected_port);
                assert_eq!(fingerprint, expected_fp);
            }
            other => panic!("missing host approval: {other:?}"),
        }
        assert_eq!(target_auth.load(Ordering::SeqCst), 0);
        terminal.trust(true).unwrap();
    }
    let id = match next(&terminal) {
        BackendEvent::Connected { id } => id,
        other => panic!("failed encrypted key login through test gateway: {other:?}"),
    };
    expect_output(&terminal, b"pty:87x29");
    assert_eq!(target_auth.load(Ordering::SeqCst), 1);
    assert_eq!(jump_auth.load(Ordering::SeqCst), 2);
    let dispatch = |request| rt.block_on(dispatch(&backend.sessions, request)).unwrap();
    let recording = dispatch(RuntimeRequest::RecordingStart {
        session_id: id.clone(),
        server_id: target.id,
    });
    terminal.send(b"recording fixture".to_vec()).unwrap();
    expect_output(&terminal, b"recording fixture");
    terminal.close().unwrap();
    assert!(matches!(next(&terminal), BackendEvent::Closed));
    let row = backend
        .database()
        .recording_get(recording.as_str().unwrap())
        .unwrap()
        .unwrap();
    // macOS tempdir paths can start at /var while the isolated profile
    // resolves to /private/var. Verify the actual file and its exact session
    // directory, not a lexical prefix that can reject equivalent roots.
    let recordings = root.path().join("recordings");
    assert!(recordings.symlink_metadata().unwrap().is_dir());
    let canonical = recordings.canonicalize().unwrap();
    assert_eq!(
        canonical,
        root.path().canonicalize().unwrap().join("recordings")
    );
    assert_eq!(row.session_id, id);
    let session_dir = canonical.join(&id);
    assert!(session_dir.symlink_metadata().unwrap().is_dir());
    let file = std::path::Path::new(&row.file_path);
    assert!(file.symlink_metadata().unwrap().is_file());
    assert_eq!(
        file.canonicalize().unwrap().parent(),
        Some(session_dir.as_path())
    );
    assert!(row.ended_at.is_some());

    // Run a local forward through the now-trusted fixture gateway. Only its
    // specific loopback target is accepted; the target never receives auth.
    let terminal = backend
        .launch(Target::Saved(jump.id.clone()), 80, 24)
        .unwrap();
    let id = match next(&terminal) {
        BackendEvent::Connected { id } => id,
        other => panic!("failed gateway login: {other:?}"),
    };
    expect_output(&terminal, b"pty:80x24");
    let config = TunnelConfig {
        id: String::new(),
        server_id: jump.id,
        tunnel_type: TunnelType::Local,
        local_host: "127.0.0.1".into(),
        local_port: 0,
        remote_host: Some("127.0.0.1".into()),
        remote_port: Some(target_port),
        auto_start: false,
        enabled: true,
    };
    let info: TunnelInfo = serde_json::from_value(dispatch(RuntimeRequest::TunnelStart {
        session_id: id.clone(),
        config,
    }))
    .unwrap();
    let mut probe = std::net::TcpStream::connect(("127.0.0.1", info.config.local_port)).unwrap();
    probe.set_read_timeout(Some(WAIT)).unwrap();
    let mut hello = [0; 8];
    probe.read_exact(&mut hello).unwrap();
    assert_eq!(&hello, b"SSH-2.0-");
    drop(probe);
    terminal.close().unwrap();
    assert!(matches!(next(&terminal), BackendEvent::Closed));
    assert_eq!(
        dispatch(RuntimeRequest::TunnelList {
            session_id: Some(id)
        }),
        serde_json::json!([])
    );
    assert_eq!(target_auth.load(Ordering::SeqCst), 1);
}

#[test]
fn workspace_restore_skips_login_command_but_explicit_launch_still_sends_it() {
    use crate::session::manager::PostLogin;
    use std::sync::mpsc::RecvTimeoutError;

    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (port, auth, _) = serve(&rt, None, None);
    // This fixture only echoes bytes. No commands are run on a real machine.
    let profile = backend
        .add_profile(AddServerSpec {
            name: "restore".into(),
            host: "127.0.0.1".into(),
            port,
            username: "fixture".into(),
            auth_type: "password".into(),
            credential: Some(" test fixture ".into()),
            post_login_command: Some("login-marker".into()),
            ..Default::default()
        })
        .unwrap();
    let target = Target::Saved(profile.id.clone());
    // Exercise the first-contact retry, which must retain the restore policy.
    let restored = backend
        .launch_with_policy(target.clone(), 80, 24, PostLogin::Skip)
        .unwrap();
    assert!(matches!(next(&restored), BackendEvent::HostKey { .. }));
    restored.trust(true).unwrap();
    assert!(matches!(next(&restored), BackendEvent::Connected { .. }));
    expect_output(&restored, b"pty:80x24");
    // Normal SSH schedules its post-login write after 800 ms.
    assert!(matches!(
        restored.events.recv_timeout(Duration::from_millis(1500)),
        Err(RecvTimeoutError::Timeout)
    ));
    restored.send(b"interactive".to_vec()).unwrap();
    expect_output(&restored, b"interactive");
    restored.close().unwrap();
    assert!(matches!(next(&restored), BackendEvent::Closed));
    assert_eq!(
        backend
            .database()
            .server_get(&profile.id)
            .unwrap()
            .unwrap()
            .post_login_command
            .as_deref(),
        Some("login-marker")
    );
    let explicit = backend.launch(target, 80, 24).unwrap();
    assert!(matches!(next(&explicit), BackendEvent::Connected { .. }));
    expect_output(&explicit, b"pty:80x24");
    expect_output(&explicit, b"login-marker\n");
    explicit.close().unwrap();
    assert!(matches!(next(&explicit), BackendEvent::Closed));
    assert_eq!(auth.load(Ordering::SeqCst), 2);
}

#[test]
fn output_lag_reports_skipped_chunks_without_killing_the_session() {
    let root = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(root.path()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (port, auth, _) = serve(&rt, None, None);
    let profile = backend
        .add_profile(AddServerSpec {
            name: "backpressure".into(),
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
        panic!("expected a connected terminal")
    };
    expect_output(&terminal, b"pty:80x24");
    let session = rt.block_on(backend.sessions.get(&id)).unwrap();

    // Stop reading UI events and overrun both the output broadcast ring
    // and the bounded UI queue. Inject at the session publish boundary so
    // SSH packet coalescing cannot change the test's chunk count.
    const COUNT: u64 = 2048;
    rt.block_on(async {
        for _ in 0..COUNT {
            session.publish_output(vec![b'x']).await;
        }
        session.publish_output(b"tail".to_vec()).await;
    });
    let mut skipped = 0;
    let mut seen = 0;
    loop {
        match next(&terminal) {
            BackendEvent::OutputLagged(n) => skipped += n,
            BackendEvent::Output(bytes) if bytes == b"tail" => break,
            BackendEvent::Output(bytes) if bytes == b"x" => seen += 1,
            event => panic!("unexpected event while draining output: {event:?}"),
        }
    }
    assert!(skipped > 0);
    assert_eq!(seen + skipped, COUNT);
    assert!(Arc::ptr_eq(
        &session,
        &rt.block_on(backend.sessions.get(&id)).unwrap()
    ));
    terminal.send(b"still-here".to_vec()).unwrap();
    expect_output(&terminal, b"still-here");
    terminal.resize(103, 37).unwrap();
    expect_output(&terminal, b"size:103x37");
    assert_eq!(auth.load(Ordering::SeqCst), 1);
    terminal.close().unwrap();
    assert!(matches!(next(&terminal), BackendEvent::Closed));
}
