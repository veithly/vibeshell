//! Server management commands for the CLI.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use vibeshell_core::ipc::IpcMessage;
use vibeshell_core::services::server::AddServerSpec;

use crate::ipc_support;
use crate::ssh_target;

pub struct AddServerArgs {
    pub connection_kind: String,
    pub teleport_proxy: Option<String>,
    pub target: String,
    pub name: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity: Option<PathBuf>,
    pub jump: Option<String>,
    pub agent_forwarding: bool,
    pub post_login: Option<String>,
    pub group: Option<String>,
    pub tags: Vec<String>,
}

/// List all configured servers known to VibeShell.
pub fn list() -> Result<()> {
    let response = ipc_support::send(&IpcMessage::ListServers)?;

    match response {
        IpcMessage::ServerList { servers } => {
            if servers.is_empty() {
                println!("No configured servers.");
                return Ok(());
            }

            println!("Configured servers:");
            for server in servers {
                if server.connection_kind == vibeshell_core::storage::ConnectionKind::Teleport {
                    println!(
                        "  {}  {}@{}  type=teleport proxy={} auth=tsh",
                        server.name,
                        server.username,
                        server.host,
                        server.teleport_proxy.as_deref().unwrap_or("(missing)")
                    );
                    continue;
                }
                println!(
                    "  {}  {}@{}:{}  auth={}",
                    server.name, server.username, server.host, server.port, server.auth_type
                );
            }
            Ok(())
        }
        IpcMessage::Error { message } => {
            bail!("Error listing servers: {}", message);
        }
        _ => {
            bail!("Unexpected response from background service");
        }
    }
}

/// Add a server from `user@host[:port]` shorthand. Secrets come from env vars,
/// never from argv: `SSH_PASSWORD` or `VIBESHELL_PASSWORD`, and
/// `VIBESHELL_KEY_PASSPHRASE` when `--identity` points at an encrypted key.
pub fn add(args: AddServerArgs) -> Result<()> {
    let target = ssh_target::parse_ssh_target(&args.target)?;
    let username = args
        .user
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .or(target.username)
        .ok_or_else(|| anyhow::anyhow!("Username is required (use user@host or pass --user)"))?;
    let host = target.host;
    let port = args.port.or(target.port).unwrap_or(22);
    let name = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| host.clone());

    let identity_path = args.identity.as_deref();
    let teleport = args.connection_kind == "teleport";
    if !matches!(args.connection_kind.as_str(), "ssh" | "teleport") {
        bail!("Unknown connection type; expected ssh or teleport");
    }
    if teleport
        && (identity_path.is_some()
            || args.jump.is_some()
            || args.agent_forwarding
            || args.port.is_some()
            || target.port.is_some())
    {
        bail!("Teleport profiles use --proxy and tsh login, not SSH identity/jump/forwarding/port options");
    }
    if teleport {
        vibeshell_core::teleport::TeleportTarget::new(
            args.teleport_proxy.as_deref().unwrap_or_default(),
            &username,
            &host,
        )?;
    } else if args.teleport_proxy.is_some() {
        bail!("--proxy requires --type teleport");
    }
    let ResolvedCredentials {
        auth_type,
        credential,
        passphrase,
        key_path,
    } = if teleport {
        ResolvedCredentials {
            auth_type: "password",
            credential: None,
            passphrase: None,
            key_path: None,
        }
    } else {
        resolve_credentials(identity_path)?
    };
    let saved_credentials = credential.is_some();

    let spec = AddServerSpec {
        connection_kind: Some(args.connection_kind),
        teleport_proxy: args.teleport_proxy,
        name: name.clone(),
        host: host.clone(),
        port,
        username: username.clone(),
        auth_type: auth_type.to_string(),
        credential_id: None,
        group_id: None,
        group_name: args.group,
        tags: args.tags,
        jump_host_id: None,
        jump_host: args.jump,
        post_login_command: args.post_login,
        agent_forwarding: args.agent_forwarding,
        credential,
        passphrase,
        key_path,
    };

    match ipc_support::send(&IpcMessage::AddServer { spec })? {
        IpcMessage::ServerAdded { server } => {
            println!(
                "Added server '{}' ({}@{}:{})",
                server.name, server.username, server.host, server.port
            );
            if teleport {
                eprintln!(
                    "Uses your existing tsh login. Run tsh login explicitly before connecting."
                );
            } else if !saved_credentials {
                if identity_path.is_some() {
                    eprintln!(
                        "Warning: --identity was set but the key file could not be stored. This should not happen."
                    );
                } else {
                    eprintln!(
                        "Credentials were not saved. Set SSH_PASSWORD or VIBESHELL_PASSWORD to store a password, or pass --identity KEYFILE."
                    );
                }
            }
            Ok(())
        }
        IpcMessage::Error { message } => {
            bail!("Error adding server: {}", message);
        }
        _ => bail!("Unexpected response from background service"),
    }
}

pub fn delete(name: &str, confirmed: bool) -> Result<()> {
    // Refuse before starting a daemon or sending any mutation.
    if !confirmed {
        if crate::GPUI_PROFILE.get().is_some() {
            bail!("Deletion removes saved credentials. Close active sessions and remove jump-host dependencies first. Confirm with --yes");
        }
        bail!("Deletion closes active sessions and removes saved credentials. Confirm with --yes");
    }
    let name = name.trim();
    if name.is_empty() {
        bail!("Server name is required");
    }

    match ipc_support::send(&IpcMessage::DeleteServer {
        name: name.to_string(),
        confirmed,
    })? {
        IpcMessage::Ok => {
            println!("Deleted server '{name}'");
            Ok(())
        }
        IpcMessage::Error { message } => {
            bail!("Error deleting server: {}", message);
        }
        _ => bail!("Unexpected response from background service"),
    }
}

struct ResolvedCredentials {
    auth_type: &'static str,
    credential: Option<String>,
    passphrase: Option<String>,
    key_path: Option<String>,
}

fn resolve_credentials(identity: Option<&Path>) -> Result<ResolvedCredentials> {
    if let Some(path) = identity {
        let key = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read identity file {}", path.display()))?;
        if key.trim().is_empty() {
            bail!("Identity file {} is empty", path.display());
        }
        let passphrase =
            env_nonempty("VIBESHELL_KEY_PASSPHRASE").or_else(|| env_nonempty("SSH_KEY_PASSPHRASE"));
        Ok(ResolvedCredentials {
            auth_type: "key_with_passphrase",
            credential: Some(key),
            passphrase,
            key_path: Some(path.display().to_string()),
        })
    } else if let Some(password) =
        env_nonempty("SSH_PASSWORD").or_else(|| env_nonempty("VIBESHELL_PASSWORD"))
    {
        Ok(ResolvedCredentials {
            auth_type: "password",
            credential: Some(password),
            passphrase: None,
            key_path: None,
        })
    } else {
        Ok(ResolvedCredentials {
            auth_type: "password",
            credential: None,
            passphrase: None,
            key_path: None,
        })
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::env_nonempty;

    #[test]
    fn env_nonempty_preserves_exact_secret_bytes() {
        std::env::set_var("VIBESHELL_TEST_EMPTY_SECRET", "   ");
        assert!(env_nonempty("VIBESHELL_TEST_EMPTY_SECRET").as_deref() == Some("   "));
        std::env::set_var("VIBESHELL_TEST_EMPTY_SECRET", " secret \n");
        assert!(env_nonempty("VIBESHELL_TEST_EMPTY_SECRET").as_deref() == Some(" secret \n"));
        std::env::set_var("VIBESHELL_TEST_EMPTY_SECRET", "");
        assert!(env_nonempty("VIBESHELL_TEST_EMPTY_SECRET").is_none());
        std::env::remove_var("VIBESHELL_TEST_EMPTY_SECRET");
    }

    #[test]
    fn deletion_without_confirmation_never_contacts_service() {
        assert!(super::delete("anything", false)
            .unwrap_err()
            .to_string()
            .contains("--yes"));
    }
}
