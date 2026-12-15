use crate::storage::{AuthType, ConnectionKind, Database, Server};
use serde::{Deserialize, Serialize};

/// Shared add-server payload used by the GUI command and the CLI IPC path.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct AddServerSpec {
    #[serde(default)]
    pub connection_kind: Option<String>,
    #[serde(default)]
    pub teleport_proxy: Option<String>,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_type: String,
    #[serde(default)]
    pub credential_id: Option<String>,
    pub group_id: Option<String>,
    #[serde(default)]
    pub group_name: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub jump_host_id: Option<String>,
    #[serde(default)]
    pub jump_host: Option<String>,
    #[serde(default)]
    pub post_login_command: Option<String>,
    #[serde(default)]
    pub agent_forwarding: bool,
    #[serde(default)]
    pub credential: Option<String>,
    #[serde(default)]
    pub passphrase: Option<String>,
    #[serde(default)]
    pub key_path: Option<String>,
}

// This payload can contain passwords, private keys, passphrases and commands.
// Make even accidental Debug logging safe, not just the normal IPC log path.
impl std::fmt::Debug for AddServerSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AddServerSpec { payload: [REDACTED] }")
    }
}

/// Keep the GUI edit path on the same input checks as new profiles.
pub(crate) fn validate_server_fields(spec: &AddServerSpec) -> Result<(), String> {
    let name = spec.name.trim().to_string();
    let host = spec.host.trim().to_string();
    let username = spec.username.trim().to_string();
    if name.is_empty() {
        return Err("Server name is required".to_string());
    }
    if host.is_empty() {
        return Err("Host is required".to_string());
    }
    if username.is_empty() {
        return Err("Username is required".to_string());
    }
    if spec.port == 0 {
        return Err("Port must be between 1 and 65535".to_string());
    }
    if !matches!(
        spec.auth_type.as_str(),
        "password" | "key" | "key_with_passphrase"
    ) {
        return Err("Unknown authentication type".into());
    }
    if host.starts_with('-')
        || host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "@/[]".contains(c))
    {
        return Err("Invalid host".into());
    }
    if host.contains(':') && host.parse::<std::net::Ipv6Addr>().is_err() {
        return Err("Host must not include a port; use the separate port field".into());
    }
    if username.starts_with('-')
        || username
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '@')
    {
        return Err("Invalid username".into());
    }
    if spec.group_id.is_some() && spec.group_name.is_some() {
        return Err("Specify a group ID or a group name, not both".into());
    }
    if spec.jump_host_id.is_some() && spec.jump_host.is_some() {
        return Err("Specify a jump host ID or name, not both".into());
    }
    if spec.credential_id.is_some() && spec.credential.is_some() {
        return Err("Specify an existing credential or a new secret, not both".into());
    }
    if spec.credential.is_none() && (spec.passphrase.is_some() || spec.key_path.is_some()) {
        return Err("A password or private key is required with credential options".into());
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    if spec.credential.is_some() {
        return Err("Saving credentials on mobile requires Keychain or Keystore support".into());
    }

    Ok(())
}

/// Insert a server row and optionally save device-local credentials.
///
/// `group_name` / `jump_host` are resolved by unique name when the corresponding
/// ID is not provided (CLI convenience).
pub fn add_server_spec(db: &Database, spec: AddServerSpec) -> Result<Server, String> {
    add_server_spec_reviewed_jump(db, spec, None)
}

/// GPUI's closed-database importer supplies the verified destination jump.
/// Ordinary CLI/Tauri insertions use the unchanged name/ID resolution path.
pub(crate) fn add_server_spec_reviewed_jump(
    db: &Database,
    spec: AddServerSpec,
    expected_jump: Option<&Server>,
) -> Result<Server, String> {
    validate_server_fields(&spec)?;
    let name = spec.name.trim().to_string();
    let host = spec.host.trim().to_string();
    let username = spec.username.trim().to_string();
    if db
        .server_get_by_name(&name)
        .map_err(|e| format!("Failed to check existing servers: {e}"))?
        .is_some()
    {
        return Err(format!("A server named '{name}' already exists"));
    }

    if let Some(id) = &spec.group_id {
        if !db
            .group_list()
            .map_err(|e| e.to_string())?
            .iter()
            .any(|g| &g.id == id)
        {
            return Err("Group not found".into());
        }
    }

    let jump_host_id = if let Some(expected) = expected_jump {
        if spec.jump_host_id.as_deref() != Some(expected.id.as_str()) || spec.jump_host.is_some() {
            return Err("The reviewed jump host does not match the import.".into());
        }
        Some(expected.id.clone())
    } else if spec
        .jump_host_id
        .as_deref()
        .is_some_and(|id| !id.is_empty())
    {
        Some(resolve_server_id(
            db,
            spec.jump_host_id.as_deref().unwrap(),
        )?)
    } else if let Some(jump_name) = spec
        .jump_host
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(resolve_server_id(db, jump_name)?)
    } else {
        None
    };

    let connection_kind = parse_connection_kind(spec.connection_kind.as_deref())?;
    if connection_kind == ConnectionKind::Teleport
        && (spec.credential.is_some()
            || spec.credential_id.is_some()
            || spec.passphrase.is_some()
            || spec.key_path.is_some())
    {
        return Err("Teleport uses tsh login; do not attach SSH passwords or private keys".into());
    }
    let mut new_server = Server {
        connection_kind,
        teleport_proxy: spec.teleport_proxy,
        id: String::new(),
        name: name.clone(),
        host,
        port: spec.port,
        username,
        auth_type: string_to_auth_type(&spec.auth_type),
        credential_id: spec.credential_id,
        group_id: spec.group_id,
        tags: spec.tags,
        created_at: 0,
        updated_at: 0,
        jump_host_id,
        post_login_command: spec.post_login_command.filter(|value| !value.is_empty()),
        agent_forwarding: spec.agent_forwarding,
    };
    validate_transport(&new_server)?;

    let credentials =
        spec.credential
            .map(|credential| crate::storage::database::CredentialUpdate {
                credential: Some(credential),
                passphrase: spec.passphrase,
                key_path: spec.key_path,
            });
    db.insert_profile(
        &mut new_server,
        spec.group_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        credentials.as_ref(),
        true,
        expected_jump,
    )
    .map_err(|e| format!("Failed to add server: {e}"))?;

    Ok(new_server)
}

pub(crate) fn resolve_server_id(db: &Database, name_or_id: &str) -> Result<String, String> {
    let matches: Vec<_> = db
        .server_list(None, None)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|s| s.id == name_or_id || s.name == name_or_id)
        .collect();
    match matches.as_slice() {
        [server] => Ok(server.id.clone()),
        [] => Err("Server not found".into()),
        _ => Err("Ambiguous server name or ID; rename the conflicting profile first".into()),
    }
}

pub(crate) fn string_to_auth_type(s: &str) -> AuthType {
    match s {
        "password" => AuthType::Password,
        // Standalone "key" auth is deprecated: keys are always handled through
        // the key+passphrase flow (an empty passphrase means an unencrypted key).
        "key" | "key_with_passphrase" => AuthType::KeyWithPassphrase,
        _ => AuthType::Password,
    }
}

pub(crate) fn parse_connection_kind(value: Option<&str>) -> Result<ConnectionKind, String> {
    match value.unwrap_or("ssh") {
        "ssh" => Ok(ConnectionKind::Ssh),
        "teleport" => Ok(ConnectionKind::Teleport),
        _ => Err("Unknown connection type; expected ssh or teleport".into()),
    }
}

pub(crate) fn validate_transport(server: &Server) -> Result<(), String> {
    if server.is_teleport() {
        if server.jump_host_id.is_some()
            || server.agent_forwarding
            || server.port != 22
            || server.credential_id.is_some()
        {
            return Err("Teleport profiles do not accept raw SSH jump hosts, agent forwarding, ports or credentials".into());
        }
        crate::teleport::TeleportTarget::from_server(server).map_err(|e| e.to_string())?;
    } else if server.teleport_proxy.is_some() {
        return Err("A Teleport proxy requires connection type teleport".into());
    }
    Ok(())
}
