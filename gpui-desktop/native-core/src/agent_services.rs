//! One opt-in lifetime for all CLI and MCP requests to this desktop. The
//! excerpt-only companion is independent and never upgrades to this grant.
use crate::{
    backend::{checked_data_dir, runtime},
    ipc::{socket::ProfileIpc, IpcClient},
    mcp::{
        approval::ApprovalRequestEvent, AgentApprovalManager, AgentGateway, AgentGatewayStatus,
        ApprovalOutcome,
    },
    session::SessionState,
    Backend, SessionManager,
};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

// Path identity, not an authentication credential. The OS restricts access
// to this user (private socket directory / named pipe security descriptor).
fn endpoint(root: &Path) -> String {
    let tag = Sha256::digest(root.as_os_str().as_encoded_bytes());
    format!("gpui-{:x}", tag)
}

/// A pasteable, profile-bound macOS/Linux shell or Windows PowerShell invocation.
pub fn cli_prefix(exe: &str, home: &str, powershell: bool) -> Option<String> {
    if [exe, home]
        .iter()
        .any(|path| path.chars().any(char::is_control))
    {
        return None;
    }
    // PowerShell treats smart apostrophes as quotes too. Never let a path
    // introduce a second command on paste.
    if powershell
        && [exe, home]
            .iter()
            .any(|p| p.contains(['\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}']))
    {
        return None;
    }
    let quote = if powershell { "''" } else { "'\\''" };
    let prefix = if powershell { "& " } else { "" };
    Some(format!(
        "{prefix}'{}' --gpui-home '{}'",
        exe.replace('\'', quote),
        home.replace('\'', quote)
    ))
}

#[test]
fn copied_cli_uses_only_quoted_absolute_paths() {
    assert_eq!(
        cli_prefix("/apps/R's desktop/cli", "/data/$USER", false).unwrap(),
        r"'/apps/R'\''s desktop/cli' --gpui-home '/data/$USER'"
    );
    assert_eq!(
        cli_prefix(r"C:\R's desktop\cli.exe", r"C:\Data & Files", true).unwrap(),
        r"& 'C:\R''s desktop\cli.exe' --gpui-home 'C:\Data & Files'"
    );
    assert!(cli_prefix("cli", "bad\npath", false).is_none());
    assert!(cli_prefix("cli", "bad’path", true).is_none());
}

pub struct AgentServices {
    ipc: ProfileIpc,
    gateway: AgentGateway,
    approvals: Arc<AgentApprovalManager>,
    sessions: Arc<SessionManager>,
    _owner: File,
}

impl Backend {
    /// Standalone CLI startup only. Do not change process environment or open
    /// a database to discover the running desktop.
    pub fn select_cli_profile_at(home: Option<&Path>) -> Result<PathBuf> {
        let root = match home {
            Some(home) => {
                checked_data_dir(home).and_then(|root| crate::profile_import::selected_dir(&root))
            }
            None => Self::data_dir(),
        }
        .map_err(anyhow::Error::msg)?;
        IpcClient::select_profile(endpoint(&root))?;
        Ok(root)
    }

    pub fn cli_home(&self) -> &Path {
        &self.home_root
    }

    pub fn agent_exchange(&self) -> PathBuf {
        self.profile_root.join("agent-files")
    }

    pub fn start_agent_services(&self) -> Result<AgentServices> {
        let root = checked_data_dir(&self.profile_root).map_err(anyhow::Error::msg)?;
        ensure!(root == self.profile_root, "The desktop profile has moved");
        let _selection = self.lock_current_profile()?;
        let service = root.join("agent-services");
        std::fs::create_dir_all(&service)?;
        std::fs::create_dir_all(root.join("agent-files"))?;
        let owner = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(service.join("owner.lock"))?;
        owner
            .try_lock()
            .context("Another desktop already owns CLI & MCP for this profile")?;
        let io = runtime().map_err(anyhow::Error::msg)?.handle();
        let approvals = Arc::new(AgentApprovalManager::with_timeout(
            Arc::new(|_| {}),
            Duration::from_secs(60),
        ));
        let gateway = AgentGateway::start_for_profile(
            self.db.clone(),
            self.sessions.clone(),
            approvals.clone(),
            io.clone(),
        )?;
        let status = gateway.status();
        ensure!(
            status.running,
            "{}",
            status
                .error
                .unwrap_or_else(|| "Gateway failed to start".into())
        );
        let ipc = ProfileIpc::start(
            endpoint(&root),
            self.db.clone(),
            self.sessions.clone(),
            io.clone(),
            approvals.clone(),
        )?;
        Ok(AgentServices {
            ipc,
            gateway,
            approvals,
            sessions: self.sessions.clone(),
            _owner: owner,
        })
    }
}

impl AgentServices {
    pub fn status(&self) -> AgentGatewayStatus {
        self.gateway.status()
    }
    pub fn running(&self) -> bool {
        self.ipc.running() && self.gateway.status().running
    }
    pub fn pending(&self) -> Vec<ApprovalRequestEvent> {
        let mut pending = self.approvals.status().pending;
        // A closed shell cannot grant authority to its replacement. Resolve
        // stale requests even while the review panel is hidden.
        pending.retain(|request| {
            let Some(id) = &request.session_id else {
                return true;
            };
            let live = runtime().is_ok_and(|rt| {
                rt.block_on(async {
                    match self.sessions.get(id).await {
                        Some(session) => session.get_state().await == SessionState::Connected,
                        None => false,
                    }
                })
            });
            if !live {
                self.approvals
                    .resolve(&request.id, ApprovalOutcome::Unavailable, None);
            }
            live
        });
        pending
    }
    pub fn decide(&self, id: &str, approve: bool) -> bool {
        if !self.running() || !self.pending().iter().any(|request| request.id == id) {
            return false;
        }
        let outcome = if approve {
            ApprovalOutcome::Approved
        } else {
            ApprovalOutcome::Denied("User denied approval".into())
        };
        self.approvals.resolve(id, outcome, None)
    }
}

impl Drop for AgentServices {
    fn drop(&mut self) {
        self.approvals.close();
        self.gateway.shutdown();
    }
}

#[cfg(feature = "loopback-fixture")]
impl crate::SshFixture {
    /// Test the real HTTP Gateway without exposing a bearer to the UI test.
    pub fn request_test_input(&self, session_id: String) -> std::thread::JoinHandle<bool> {
        use crate::mcp::gateway::{GatewayManifest, GATEWAY_MANIFEST_FILE};
        let manifest = self
            .backend
            .profile_root
            .join("agent-services")
            .join(GATEWAY_MANIFEST_FILE);
        std::thread::spawn(move || {
            let manifest: GatewayManifest =
                serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
            let endpoint = manifest.endpoint.unwrap();
            assert!(endpoint.starts_with("http://127.0.0.1:"));
            runtime().unwrap().block_on(async move {
                let request=serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                    "name":"session_send_input","arguments":{"session_id":session_id,"data":"echo desktop-review", "append_enter":true}
                }});
                let reply = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(70)).build().unwrap()
                    .post(endpoint).bearer_auth(manifest.token.unwrap()).json(&request).send().await.unwrap();
                let value:serde_json::Value=reply.json().await.unwrap();
                value["error"].is_null() && value["result"]["content"].is_array() && value["result"]["isError"]!=true
            })
        })
    }
}
