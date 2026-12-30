//! A desktop-owned CLI listener. Every enable creates a fresh lifetime; an
//! accepted client can never resume under a later grant for the same profile.
use super::{
    named_socket, ApprovalUi, Database, IpcMessage, IpcServer, IpcServerRunError, ProfileRuntime,
    SessionManager, WireRequest,
};
use crate::{ipc::RuntimeRequest, mcp::AgentApprovalManager};
use anyhow::{ensure, Context, Result};
use interprocess::local_socket::{traits::Stream as _, Stream};
use std::{
    io::{BufRead, BufReader, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, Weak,
    },
    thread::{self, JoinHandle},
};

#[derive(Default)]
pub(super) struct Access {
    stopped: AtomicBool,
    peers: Mutex<Vec<Weak<Stream>>>,
}

impl Access {
    pub(super) fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub(super) fn ensure_active(&self) -> Result<(), String> {
        if self.stopped() {
            return Err("CLI access stopped. No command was sent.".into());
        }
        Ok(())
    }

    pub(super) fn check(&self, request: &IpcMessage) -> Result<(), String> {
        self.ensure_active()?;
        // Desktop control messages and daemon-to-daemon delegation are not
        // CLI requests. In particular, a client must own its own attachment.
        match request {
            IpcMessage::SessionService {
                request: RuntimeRequest::ContainerList { .. } | RuntimeRequest::ContainerOpen { .. },
            }
            | IpcMessage::ProfileRoute { .. }
            | IpcMessage::ProfileImport { .. }
            | IpcMessage::ListServers
            | IpcMessage::AddServer { .. }
            | IpcMessage::DeleteServer { .. }
            | IpcMessage::ListSessions
            | IpcMessage::CreateSession { .. }
            | IpcMessage::OpenSession { .. }
            | IpcMessage::OpenFileSession { .. }
            | IpcMessage::AttachSession { .. }
            | IpcMessage::AttachSessionLive { .. }
            | IpcMessage::KillSession { .. }
            | IpcMessage::SendInput { .. }
            | IpcMessage::SendKeyboardInput { .. }
            | IpcMessage::SendUserInput { .. }
            | IpcMessage::SendSensitiveInput { .. }
            | IpcMessage::Resize { .. }
            | IpcMessage::ExecCommand { .. }
            | IpcMessage::PluginList { .. }
            | IpcMessage::PluginDescribe { .. }
            | IpcMessage::PluginExecute { .. }
            | IpcMessage::SftpInit { .. }
            | IpcMessage::SftpListDir { .. }
            | IpcMessage::SftpDownloadFile { .. }
            | IpcMessage::SftpUploadFile { .. }
            | IpcMessage::SftpUploadDirectory {
                delete_extra: false,
                ..
            }
            | IpcMessage::SftpMkdir { .. }
            | IpcMessage::SftpDelete { .. }
            | IpcMessage::SftpRename { .. }
            | IpcMessage::SftpPwd { .. }
            | IpcMessage::SftpStat { .. }
            | IpcMessage::SftpReadFile { .. }
            | IpcMessage::SftpWriteFile { .. }
            | IpcMessage::SftpAddFile { .. } => Ok(()),
            IpcMessage::SftpUploadDirectory {
                delete_extra: true, ..
            } => Err("Desktop sync keeps remote-only files. Omit --delete.".into()),
            _ => Err("Not a supported desktop CLI request".into()),
        }
    }

    /// The socket is the file lease. No global session or cross-client SFTP
    /// working directory is created, even briefly. Disconnect also handles a
    /// crashed client, failed initial reply or revocation of the grant.
    pub(super) fn serve_files(
        &self,
        name: &str,
        mut reader: BufReader<&Stream>,
        database: Arc<Database>,
        desktop: Arc<SessionManager>,
        rt: &tokio::runtime::Handle,
        approvals: &ApprovalUi,
    ) -> Result<()> {
        use crate::mcp::server::{AgentActivityEvent, AgentActivityStatus};
        let mut stream = *reader.get_ref();
        let mut reply = |msg: IpcMessage| -> Result<()> {
            writeln!(stream, "{}", serde_json::to_string(&msg)?)?;
            stream.flush()?;
            Ok(())
        };
        let mut event = AgentActivityEvent {
            id: uuid::Uuid::new_v4().to_string(),
            tool: "cli.files_open".into(),
            session_id: None,
            summary: name.to_string(),
            timestamp: chrono::Utc::now().timestamp_millis(),
            status: AgentActivityStatus::Started,
        };
        if database
            .activity_record_origin(&event, Some("cli"))
            .is_err()
        {
            return reply(IpcMessage::Error {
                message: "Cannot record file session request.".into(),
            });
        }
        let runtime = ProfileRuntime {
            handle: rt,
            database: database.clone(),
        };
        let opened = runtime.block_on(desktop.file_connection(name));
        event.timestamp = chrono::Utc::now().timestamp_millis();
        event.status = if opened.is_ok() && !self.stopped() {
            AgentActivityStatus::Succeeded
        } else {
            AgentActivityStatus::Failed
        };
        if let Ok((_, session, _)) = &opened {
            event.session_id = Some(session.id.clone());
        }
        if let Err(error) = database.activity_record_origin(&event, Some("cli")) {
            log::error!("File session completion audit failed: {error}");
        }
        let (owner, session, reused) = match opened {
            Ok(connection) => connection,
            Err(e) => {
                return reply(IpcMessage::Error {
                    message: e.to_string(),
                })
            }
        };
        let session_id = session.id.clone();
        let result = (|| {
            self.ensure_active().map_err(anyhow::Error::msg)?;
            reply(if reused {
                IpcMessage::SessionReused { session_id }
            } else {
                IpcMessage::SessionCreated { session_id }
            })?;
            let contexts = Arc::new(Mutex::new(std::collections::HashMap::new()));
            let mut line = String::new();
            while !self.stopped() {
                line.clear();
                if reader.read_line(&mut line)? == 0 {
                    break;
                }
                let WireRequest {
                    message,
                    approval_progress,
                    ..
                } = serde_json::from_str(&line)?;
                if let Err(message) = self
                    .check(&message)
                    .and_then(|_| file_request(&message, &session.id))
                {
                    return reply(IpcMessage::Error { message });
                }
                let response = IpcServer::handle_message(
                    message,
                    true,
                    database.clone(),
                    owner.clone(),
                    contexts.clone(),
                    rt,
                    Some(self),
                    &|request| {
                        IpcServer::wait_for_approval(
                            reader.get_ref(),
                            rt,
                            approvals,
                            request,
                            approval_progress,
                        )
                    },
                );
                reply(response)?;
            }
            Ok(())
        })();
        if !reused {
            runtime.block_on(owner.kill(&session.id))?;
        }
        result
    }

    pub(super) fn close(&self) {
        self.stopped.store(true, Ordering::Release);
        for peer in self
            .peers
            .lock()
            .unwrap()
            .drain(..)
            .filter_map(|p| p.upgrade())
        {
            disconnect(&peer);
        }
    }
}

fn file_request(message: &IpcMessage, expected: &str) -> Result<(), String> {
    use IpcMessage::*;
    let id = match message {
        ExecCommand { session_id, .. }
        | SftpInit { session_id }
        | SftpListDir { session_id, .. }
        | SftpDownloadFile { session_id, .. }
        | SftpUploadFile { session_id, .. }
        | SftpUploadDirectory { session_id, .. }
        | SftpMkdir { session_id, .. }
        | SftpDelete { session_id, .. }
        | SftpRename { session_id, .. }
        | SftpPwd { session_id }
        | SftpStat { session_id, .. }
        | SftpReadFile { session_id, .. }
        | SftpWriteFile { session_id, .. }
        | SftpAddFile { session_id, .. } => session_id,
        _ => return Err("Expected a file operation.".into()),
    };
    if id != expected {
        return Err("File session changed. Reconnect before continuing.".into());
    }
    std::result::Result::Ok(())
}

#[cfg(unix)]
fn disconnect(stream: &Stream) {
    use std::{
        net::Shutdown,
        os::{fd::AsFd, unix::net::UnixStream},
    };
    let Stream::UdSocket(socket) = stream;
    if let Ok(fd) = socket.as_fd().try_clone_to_owned() {
        let _ = UnixStream::from(fd).shutdown(Shutdown::Both);
    }
}

#[cfg(windows)]
fn disconnect(stream: &Stream) {
    use std::os::windows::io::{AsHandle, AsRawHandle};
    let Stream::NamedPipe(pipe) = stream;
    // SAFETY: the accepted server end is borrowed for this whole call. This
    // never touches the listener's pending pipe or a different connection.
    unsafe {
        windows_sys::Win32::System::Pipes::DisconnectNamedPipe(pipe.as_handle().as_raw_handle());
    }
}

pub(super) struct ProfileListener {
    ready: mpsc::SyncSender<Result<(), IpcServerRunError>>,
    access: Arc<Access>,
}

impl ProfileListener {
    pub(super) fn ready(&self) -> Result<(), IpcServerRunError> {
        self.ready
            .send(Ok(()))
            .map_err(|_| IpcServerRunError::Runtime(anyhow::anyhow!("CLI startup cancelled")))
    }
    pub(super) fn stopped(&self) -> bool {
        self.access.stopped()
    }
    pub(super) fn register(&self, stream: &Arc<Stream>) -> Arc<Access> {
        let mut peers = self.access.peers.lock().unwrap();
        peers.retain(|p| p.strong_count() > 0);
        if self.stopped() {
            disconnect(stream);
        } else {
            peers.push(Arc::downgrade(stream));
        }
        self.access.clone()
    }
}

pub struct ProfileIpc {
    name: String,
    access: Arc<Access>,
    approvals: Arc<AgentApprovalManager>,
    thread: Option<JoinHandle<()>>,
}

impl ProfileIpc {
    pub fn start(
        name: String,
        database: Arc<Database>,
        sessions: Arc<SessionManager>,
        runtime: tokio::runtime::Handle,
        approvals: Arc<AgentApprovalManager>,
    ) -> Result<Self> {
        ensure!(
            database.credentials.profile_root().is_some(),
            "A separate profile is required"
        );
        ensure!(super::valid_profile_name(&name), "Invalid profile endpoint");
        let server = IpcServer::on_runtime(database, sessions, runtime, None)
            .with_desktop_approvals(approvals.clone());
        let (ready, rx) = mpsc::sync_channel(1);
        let access = Arc::<Access>::default();
        let listener = ProfileListener {
            ready,
            access: access.clone(),
        };
        let base = name.clone();
        let thread = thread::Builder::new()
            .name("vibeshell-desktop-cli".into())
            .spawn(move || {
                let result = server.listen(&base, Some(&listener));
                listener.access.close();
                if let Err(error) = result {
                    let _ = listener.ready.try_send(Err(error));
                }
            })?;
        rx.recv().context("CLI listener exited during startup")??;
        Ok(Self {
            name,
            access,
            approvals,
            thread: Some(thread),
        })
    }

    pub fn running(&self) -> bool {
        !self.access.stopped()
    }
}

impl Drop for ProfileIpc {
    fn drop(&mut self) {
        self.approvals.close();
        self.access.close();
        // Wake a blocking accept, not a spin loop. The stop flag is checked
        // before dispatching the accepted stream, including this wakeup.
        if let Some(thread) = self.thread.take() {
            if thread.is_finished()
                || named_socket(&self.name)
                    .and_then(|name| Ok(Stream::connect(name)?))
                    .is_ok()
            {
                let _ = thread.join();
            }
        }
    }
}
