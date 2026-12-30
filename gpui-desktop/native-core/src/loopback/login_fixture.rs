//! Same-address host-key changes and password-style keyboard interaction.
//! Keep each ephemeral listener bound for the entire test, even across rotations.
use super::*;
use russh::keys::{
    ssh_key::{Cipher, Kdf, LineEnding},
    PrivateKey,
};
use std::{path::Path, sync::Mutex};

#[derive(Clone, Copy, PartialEq)]
pub enum LoginMode {
    Password,
    Key,
    Interactive,
    Suspended,
    NewPassword,
    OneTimePassword,
    Echo,
    OtpInstructions,
    NotOffered,
    Repeat,
}

pub struct Probe {
    mode: LoginMode,
    pub auth: Arc<AtomicUsize>,
    pub bridges: AtomicUsize,
    pub shells: AtomicUsize,
    pub challenges: AtomicUsize,
    pub replies: AtomicUsize,
    pub opened: AtomicUsize,
    pub closed: AtomicUsize,
    pub resume: tokio::sync::Notify,
}

impl Probe {
    pub(super) fn password_rejection(&self) -> Option<server::Auth> {
        match self.mode {
            LoginMode::Password | LoginMode::Key => None,
            LoginMode::NotOffered => Some(server::Auth::Reject {
                proceed_with_methods: Some([russh::MethodKind::PublicKey].as_slice().into()),
                partial_success: false,
            }),
            _ => Some(server::Auth::Reject {
                proceed_with_methods: Some(
                    [russh::MethodKind::KeyboardInteractive].as_slice().into(),
                ),
                partial_success: false,
            }),
        }
    }

    pub(super) async fn interactive(
        &self,
        user: &str,
        response: Option<server::Response<'_>>,
    ) -> server::Auth {
        use LoginMode::*;
        if matches!(self.mode, Password | Key) || user != "fixture" {
            return server::Auth::reject();
        }
        if let Some(mut answer) = response {
            let n = self.replies.fetch_add(1, Ordering::SeqCst);
            if !answer
                .next()
                .is_some_and(|v| v.as_ref() == b" test fixture ")
                || answer.next().is_some()
            {
                return server::Auth::reject();
            }
            if self.mode != Repeat || n != 0 {
                return server::Auth::Accept;
            }
        }
        self.challenges.fetch_add(1, Ordering::SeqCst);
        if self.mode == Suspended {
            self.resume.notified().await;
        }
        let prompt = match self.mode {
            OneTimePassword => "One-time password: ",
            NewPassword => "New password: ",
            _ => "Password: ",
        };
        server::Auth::Partial {
            name: "".into(),
            instructions: if self.mode == OtpInstructions {
                "Enter a verification code"
            } else {
                ""
            }
            .into(),
            prompts: vec![(prompt.into(), self.mode == Echo)].into(),
        }
    }
}

pub struct Host {
    pub port: u16,
    pub probe: Arc<Probe>,
    key: Arc<Mutex<PrivateKey>>,
    identity: Option<PrivateKey>,
    _runtime: tokio::runtime::Runtime,
}

fn fresh_key() -> PrivateKey {
    Ed25519Keypair::from_seed(&rand::random()).into()
}

impl Host {
    pub fn direct(mode: LoginMode) -> Self {
        Self::start(mode, None, None)
    }

    pub fn jump_to(destination: &Host) -> Self {
        Self::start(LoginMode::Password, Some(destination.port), None)
    }

    /// A quiet session must receive traffic within this interval to survive.
    pub fn with_idle_limit(limit: std::time::Duration) -> Self {
        Self::start(LoginMode::Password, None, Some(limit))
    }

    fn start(
        mode: LoginMode,
        destination: Option<u16>,
        idle_limit: Option<std::time::Duration>,
    ) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let socket = rt
            .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
            .unwrap();
        let port = socket.local_addr().unwrap().port();
        let identity = (mode == LoginMode::Key).then(fresh_key);
        let probe = Arc::new(Probe {
            mode,
            auth: Arc::default(),
            bridges: AtomicUsize::default(),
            shells: AtomicUsize::default(),
            challenges: AtomicUsize::default(),
            replies: AtomicUsize::default(),
            opened: AtomicUsize::default(),
            closed: AtomicUsize::default(),
            resume: tokio::sync::Notify::new(),
        });
        let mut fixture = Fixture {
            login: Some(probe.clone()),
            auth: probe.auth.clone(),
            exec_requests: Arc::default(),
            status_reads: Arc::default(),
            traffic: Arc::new(SftpTraffic {
                quiet_resize: true,
                prompt: true,
                ..Default::default()
            }),
            client_key: identity.as_ref().map(|key| key.public_key().clone()),
            destination,
        };
        let key = Arc::new(Mutex::new(fresh_key()));
        let current = key.clone();
        rt.spawn(async move {
            while let Ok((socket, addr)) = socket.accept().await {
                let handler = fixture.new_client(Some(addr));
                let mut config = server::Config {
                    keys: vec![current.lock().unwrap().clone()],
                    auth_rejection_time: std::time::Duration::ZERO,
                    ..Default::default()
                };
                if let Some(limit) = idle_limit {
                    config.inactivity_timeout = Some(limit);
                }
                let probe = fixture.login.clone().unwrap();
                probe.opened.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    if let Ok(session) = server::run_stream(Arc::new(config), socket, handler).await
                    {
                        let _ = session.await;
                    }
                    probe.closed.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
        Self {
            port,
            probe,
            key,
            identity,
            _runtime: rt,
        }
    }

    pub fn fingerprint(&self) -> String {
        self.key
            .lock()
            .unwrap()
            .public_key()
            .fingerprint(russh::keys::HashAlg::Sha256)
            .to_string()
    }

    pub fn rotate(&self) {
        *self.key.lock().unwrap() = fresh_key();
    }

    pub fn write_encrypted_identity(&self, path: &Path, phrase: &str) {
        use std::io::Write;
        let encrypted = self
            .identity
            .as_ref()
            .unwrap()
            .encrypt_with(
                Cipher::Aes256Ctr,
                Kdf::Bcrypt {
                    salt: rand::random::<[u8; 16]>().to_vec(),
                    rounds: 4,
                },
                rand::random(),
                phrase,
            )
            .unwrap()
            .to_openssh(LineEnding::LF)
            .unwrap();
        std::fs::File::create_new(path)
            .unwrap()
            .write_all(encrypted.as_bytes())
            .unwrap();
    }
}
