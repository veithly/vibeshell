pub use crate::services::server::{add_server_spec, AddServerSpec};
use crate::services::server::{parse_connection_kind, string_to_auth_type, validate_transport};
use serde::Deserialize;
use std::sync::Arc;
use tauri::State;

#[cfg(test)]
use crate::services::server::resolve_server_id;
use crate::storage::database::Group;
use crate::storage::{Database, Server};

/// Server input from frontend (without auto-generated fields)
/// Frontend sends snake_case field names (auth_type, credential_id, etc.)
#[derive(Debug, Deserialize)]
pub struct ServerInput {
    #[serde(default, alias = "connectionKind")]
    pub connection_kind: Option<String>,
    #[serde(default, alias = "teleportProxy")]
    pub teleport_proxy: Option<String>,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    #[serde(alias = "authType")]
    pub auth_type: String,
    #[serde(alias = "credentialId")]
    pub credential_id: Option<String>,
    #[serde(alias = "groupId")]
    pub group_id: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    #[serde(alias = "jumpHostId")]
    pub jump_host_id: Option<String>,
    #[serde(default)]
    #[serde(alias = "postLoginCommand")]
    pub post_login_command: Option<String>,
    #[serde(default)]
    #[serde(alias = "agentForwarding")]
    pub agent_forwarding: bool,
}

/// Group input from frontend
#[derive(Debug, Deserialize)]
pub struct GroupInput {
    pub name: String,
    pub parent_id: Option<String>,
    pub color: String,
}

/// Get all servers
#[tauri::command]
pub fn get_servers(db: State<'_, Arc<Database>>) -> Result<Vec<Server>, String> {
    db.server_list(None, None)
        .map_err(|e| format!("Failed to get servers: {}", e))
}

/// Add a new server
#[tauri::command]
pub fn add_server(db: State<'_, Arc<Database>>, server: ServerInput) -> Result<Server, String> {
    add_server_spec(db.inner(), server.into())
}

impl From<ServerInput> for AddServerSpec {
    fn from(server: ServerInput) -> Self {
        Self {
            connection_kind: server.connection_kind,
            teleport_proxy: server.teleport_proxy,
            name: server.name,
            host: server.host,
            port: server.port,
            username: server.username,
            auth_type: server.auth_type,
            credential_id: server.credential_id,
            group_id: server.group_id,
            group_name: None,
            tags: server.tags,
            jump_host_id: server.jump_host_id,
            jump_host: None,
            post_login_command: server.post_login_command,
            agent_forwarding: server.agent_forwarding,
            credential: None,
            passphrase: None,
            key_path: None,
        }
    }
}

/// Partial server update input — all fields optional except name/host/port/username
#[derive(Deserialize)]
pub struct ServerUpdateInput {
    #[serde(default, alias = "connectionKind")]
    pub connection_kind: Option<String>,
    #[serde(
        default,
        alias = "teleportProxy",
        deserialize_with = "deserialize_present_option"
    )]
    pub teleport_proxy: Option<Option<String>>,
    /// Omitted means preserve credentials; never deserialize into Server itself.
    pub credentials: Option<crate::storage::database::CredentialUpdate>,
    pub name: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    #[serde(alias = "authType")]
    pub auth_type: Option<String>,
    #[serde(
        default,
        alias = "credentialId",
        deserialize_with = "deserialize_present_option"
    )]
    pub credential_id: Option<Option<String>>,
    #[serde(
        default,
        alias = "groupId",
        deserialize_with = "deserialize_present_option"
    )]
    pub group_id: Option<Option<String>>,
    pub tags: Option<Vec<String>>,
    #[serde(
        default,
        alias = "jumpHostId",
        deserialize_with = "deserialize_present_option"
    )]
    pub jump_host_id: Option<Option<String>>,
    #[serde(
        default,
        alias = "postLoginCommand",
        deserialize_with = "deserialize_present_option"
    )]
    pub post_login_command: Option<Option<String>>,
    #[serde(alias = "agentForwarding")]
    pub agent_forwarding: Option<bool>,
}

fn deserialize_present_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Update an existing server (partial update — only sent fields are changed)
///
/// Also keeps device-local credentials coherent with the new config:
/// - Renaming a server re-keys its saved credentials (they are name-keyed).
/// - Auth method changes require replacement credentials in the same transaction.
/// - Legacy key/key_with_passphrase normalization preserves saved key material.
#[tauri::command]
pub fn update_server(
    db: State<'_, Arc<Database>>,
    id: String,
    updates: ServerUpdateInput,
) -> Result<(), String> {
    let existing = db
        .server_get(&id)
        .map_err(|e| format!("Failed to get server: {}", e))?
        .ok_or_else(|| "Server not found".to_string())?;

    #[cfg(any(target_os = "android", target_os = "ios"))]
    if updates.credentials.is_some() {
        return Err("Saving credentials on mobile requires Keychain or Keystore support".into());
    }
    if updates
        .auth_type
        .as_deref()
        .is_some_and(|auth| !matches!(auth, "password" | "key" | "key_with_passphrase"))
    {
        return Err("Unknown authentication type".into());
    }

    if let Some(kind) = updates.connection_kind.as_deref() {
        if parse_connection_kind(Some(kind))? != existing.connection_kind {
            return Err("Create a new profile to change its transport; existing credentials and live sessions are preserved".into());
        }
    }
    if existing.is_teleport() && updates.credentials.is_some() {
        return Err("Teleport credentials are managed by tsh login".into());
    }
    let updated_server = Server {
        connection_kind: existing.connection_kind,
        teleport_proxy: updates.teleport_proxy.unwrap_or(existing.teleport_proxy),
        id: existing.id,
        name: updates.name.unwrap_or(existing.name),
        host: updates.host.unwrap_or(existing.host),
        port: updates.port.unwrap_or(existing.port),
        username: updates.username.unwrap_or(existing.username),
        auth_type: updates
            .auth_type
            .map(|a| string_to_auth_type(&a))
            .unwrap_or(existing.auth_type),
        credential_id: updates.credential_id.unwrap_or(existing.credential_id),
        group_id: updates.group_id.unwrap_or(existing.group_id),
        tags: updates.tags.unwrap_or(existing.tags),
        created_at: existing.created_at,
        updated_at: 0,
        jump_host_id: updates.jump_host_id.unwrap_or(existing.jump_host_id),
        post_login_command: updates
            .post_login_command
            .unwrap_or(existing.post_login_command),
        agent_forwarding: updates
            .agent_forwarding
            .unwrap_or(existing.agent_forwarding),
    };

    if updated_server.name.trim().is_empty()
        || updated_server.host.trim().is_empty()
        || updated_server.username.trim().is_empty()
        || updated_server.port == 0
    {
        return Err("Name, host, username and a valid port are required".into());
    }
    validate_transport(&updated_server)?;
    db.server_update_with_credentials(&updated_server, updates.credentials.as_ref())
        .map_err(|e| format!("Failed to update server: {}", e))
}

/// Delete a server and clean up everything attached to it:
/// active SSH sessions, per-session SFTP state, and saved credentials.
/// Tunnel configs and jump-host references are detached inside `server_delete`.
#[tauri::command]
pub async fn delete_server(
    db: State<'_, Arc<Database>>,
    manager: State<'_, Arc<crate::session::SessionManager>>,
    sftp_state: State<'_, Arc<super::SftpState>>,
    access: State<'_, Arc<super::session::SessionAccessState>>,
    id: String,
) -> Result<(), String> {
    // When the GUI is attached to a daemon, teardown must happen in the owner.
    if access.is_remote() {
        return match super::session::ipc_send(crate::ipc::IpcMessage::DeleteServer {
            name: id,
            confirmed: true,
        })
        .await?
        {
            crate::ipc::IpcMessage::Ok => Ok(()),
            crate::ipc::IpcMessage::Error { message } => Err(message),
            _ => Err("Update both the VibeShell GUI and service before deleting profiles".into()),
        };
    }
    db.server_get(&id)
        .map_err(|e| format!("Failed to get server: {}", e))?
        .ok_or_else(|| "Server not found".to_string())?;

    // Terminate live sessions first so nothing keeps using the doomed config.
    let killed_sessions = manager
        .kill_by_server_id(&id)
        .await
        .map_err(|e| format!("Failed to close sessions for server: {}", e))?;
    for session_id in &killed_sessions {
        sftp_state.cleanup_session(session_id).await;
    }

    db.server_delete(&id)
        .map_err(|e| format!("Failed to delete server: {}", e))
}

/// Get all groups
#[tauri::command]
pub fn get_groups(db: State<'_, Arc<Database>>) -> Result<Vec<Group>, String> {
    db.group_list()
        .map_err(|e| format!("Failed to get groups: {}", e))
}

/// Add a new group
#[tauri::command]
pub fn add_group(db: State<'_, Arc<Database>>, group: GroupInput) -> Result<Group, String> {
    let mut new_group = Group {
        id: String::new(),
        name: group.name,
        parent_id: group.parent_id,
        color: group.color,
    };

    db.group_add(&mut new_group)
        .map_err(|e| format!("Failed to add group: {}", e))?;

    Ok(new_group)
}

/// Delete a group
#[tauri::command]
pub fn delete_group(db: State<'_, Arc<Database>>, id: String) -> Result<(), String> {
    db.group_delete(&id)
        .map_err(|e| format!("Failed to delete group: {}", e))
}

/// Input for saving credentials
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveCredentialInput {
    pub server_name: String,
    pub auth_type: String,
    pub credential: String,
    pub passphrase: Option<String>,
    pub key_path: Option<String>,
}

/// Input for getting/deleting credentials
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialServerInput {
    pub server_name: String,
}

/// Save credentials for a server
#[tauri::command]
pub fn save_credential(
    db: State<'_, Arc<Database>>,
    request: SaveCredentialInput,
) -> Result<String, String> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (db, request);
        return Err(
            "Saving credentials on mobile requires Keychain or Keystore support".to_string(),
        );
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    db.credential_save(
        &request.server_name,
        &request.auth_type,
        &request.credential,
        request.passphrase.as_deref(),
        request.key_path.as_deref(),
    )
    .map_err(|e| format!("Failed to save credentials: {}", e))
}

/// Get credentials for a server
#[tauri::command]
pub fn get_credential(
    db: State<'_, Arc<Database>>,
    request: CredentialServerInput,
) -> Result<Option<crate::storage::database::Credential>, String> {
    db.credential_get(&request.server_name)
        .map_err(|e| format!("Failed to get credentials: {}", e))
}

#[cfg(test)]
mod tests {
    use super::{ServerInput, ServerUpdateInput};
    use serde_json::json;

    #[test]
    fn server_input_deserializes_snake_case_auth_type() {
        let value = json!({
            "name": "prod-1",
            "host": "10.0.0.1",
            "port": 22,
            "username": "root",
            "auth_type": "password"
        });

        let parsed: ServerInput =
            serde_json::from_value(value).expect("snake_case should deserialize");
        assert_eq!(parsed.auth_type, "password");
    }

    #[test]
    fn server_input_deserializes_camel_case_auth_type() {
        let value = json!({
            "name": "prod-1",
            "host": "10.0.0.1",
            "port": 22,
            "username": "root",
            "authType": "password"
        });

        let parsed: ServerInput =
            serde_json::from_value(value).expect("camelCase should deserialize");
        assert_eq!(parsed.auth_type, "password");
    }

    #[test]
    fn server_update_distinguishes_missing_relationships_from_explicit_null() {
        let omitted: ServerUpdateInput =
            serde_json::from_value(json!({})).expect("omitted fields should deserialize");
        assert!(omitted.group_id.is_none());
        assert!(omitted.jump_host_id.is_none());

        let explicit_null: ServerUpdateInput = serde_json::from_value(json!({
            "groupId": null,
            "jumpHostId": null
        }))
        .expect("explicit null fields should deserialize");
        assert!(explicit_null.group_id.is_some());
        assert!(explicit_null.jump_host_id.is_some());
    }

    #[test]
    fn add_server_spec_saves_optional_credentials_and_jump_host() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::storage::Database::new_at(dir.path().join("vibeshell.db")).unwrap();

        let jump = super::add_server_spec(
            &db,
            super::AddServerSpec {
                name: "bastion".to_string(),
                connection_kind: None,
                teleport_proxy: None,
                host: "bastion.example.com".to_string(),
                port: 22,
                username: "jump".to_string(),
                auth_type: "password".to_string(),
                credential_id: None,
                group_id: None,
                group_name: None,
                tags: vec![],
                jump_host_id: None,
                jump_host: None,
                post_login_command: None,
                agent_forwarding: false,
                credential: Some("jump-secret".to_string()),
                passphrase: None,
                key_path: None,
            },
        )
        .unwrap();

        let added = super::add_server_spec(
            &db,
            super::AddServerSpec {
                name: "prod-web".to_string(),
                connection_kind: None,
                teleport_proxy: None,
                host: "prod.example.com".to_string(),
                port: 2222,
                username: "root".to_string(),
                auth_type: "key".to_string(),
                credential_id: None,
                group_id: None,
                group_name: Some("production".to_string()),
                tags: vec!["web".to_string()],
                jump_host_id: None,
                jump_host: Some("bastion".to_string()),
                post_login_command: Some("uptime".to_string()),
                agent_forwarding: true,
                credential: Some(include_str!("../../tests/fixtures/server-add-test-key").into()),
                passphrase: Some(" phrase ".to_string()),
                key_path: Some("/tmp/id_ed25519".to_string()),
            },
        )
        .unwrap();

        assert_eq!(added.host, "prod.example.com");
        assert_eq!(added.port, 2222);
        assert_eq!(added.jump_host_id.as_deref(), Some(jump.id.as_str()));
        assert!(added.agent_forwarding);
        assert_eq!(added.post_login_command.as_deref(), Some("uptime"));
        assert_eq!(added.tags, vec!["web".to_string()]);
        assert!(added.credential_id.is_some());
        assert!(added.group_id.is_some());

        let cred = db.credential_get("prod-web").unwrap().unwrap();
        assert_eq!(cred.auth_type, "key_with_passphrase");
        assert!(cred.passphrase.as_deref() == Some(" phrase "));
        assert!(cred.credential == include_str!("../../tests/fixtures/server-add-test-key"));
        assert_eq!(cred.key_path.as_deref(), Some("/tmp/id_ed25519"));

        let duplicate = super::add_server_spec(
            &db,
            super::AddServerSpec {
                name: "prod-web".to_string(),
                host: "other.example.com".to_string(),
                connection_kind: None,
                teleport_proxy: None,
                port: 22,
                username: "root".to_string(),
                auth_type: "password".to_string(),
                credential_id: None,
                group_id: None,
                group_name: None,
                tags: vec![],
                jump_host_id: None,
                jump_host: None,
                post_login_command: None,
                agent_forwarding: false,
                credential: None,
                passphrase: None,
                key_path: None,
            },
        );
        assert!(duplicate.unwrap_err().contains("already exists"));
    }

    #[test]
    fn gui_adapter_preserves_saved_credential_association() {
        let input: ServerInput = serde_json::from_value(json!({
            "name":"gui", "host":"host.invalid", "port":22, "username":"user",
            "auth_type":"password", "credential_id":"existing-credential"
        }))
        .unwrap();
        let spec = super::AddServerSpec::from(input);
        assert_eq!(spec.credential_id.as_deref(), Some("existing-credential"));
        let dir = tempfile::tempdir().unwrap();
        let db = crate::storage::Database::new_at(dir.path().join("gui.db")).unwrap();
        let server = super::add_server_spec(&db, spec).unwrap();
        assert_eq!(
            db.server_get(&server.id)
                .unwrap()
                .unwrap()
                .credential_id
                .as_deref(),
            Some("existing-credential")
        );
    }

    #[test]
    fn whitespace_passwords_are_preserved_and_unknown_auth_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::storage::Database::new_at(dir.path().join("password.db")).unwrap();
        for (i, secret) in [" padded password \n", "   "].into_iter().enumerate() {
            let name = format!("server-{i}");
            super::add_server_spec(
                &db,
                super::AddServerSpec {
                    name: name.clone(),
                    host: "host.invalid".into(),
                    port: 22,
                    username: "u".into(),
                    auth_type: "password".into(),
                    credential: Some(secret.into()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(db.credential_get(&name).unwrap().unwrap().credential == secret);
        }
        assert!(super::add_server_spec(
            &db,
            super::AddServerSpec {
                name: "bad".into(),
                host: "host.invalid".into(),
                port: 22,
                username: "u".into(),
                auth_type: "typo".into(),
                ..Default::default()
            }
        )
        .is_err());
        assert_eq!(db.server_list(None, None).unwrap().len(), 2);
    }

    #[test]
    fn name_id_collision_is_not_silently_resolved() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::storage::Database::new_at(dir.path().join("ambiguous.db")).unwrap();
        let spec = super::AddServerSpec {
            name: "one".into(),
            host: "host.invalid".into(),
            port: 22,
            username: "u".into(),
            auth_type: "password".into(),
            ..Default::default()
        };
        let first = super::add_server_spec(&db, spec.clone()).unwrap();
        super::add_server_spec(
            &db,
            super::AddServerSpec {
                name: first.id.clone(),
                ..spec
            },
        )
        .unwrap();
        assert!(super::resolve_server_id(&db, &first.id)
            .unwrap_err()
            .contains("Ambiguous"));
    }

    #[test]
    fn teleport_profiles_roundtrip_without_ssh_credentials_or_transport_downgrade() {
        use crate::storage::{ConnectionKind, Database};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("transport.db");
        let db = Database::new_at(path.clone()).unwrap();
        let spec = super::AddServerSpec {
            connection_kind: Some("teleport".into()),
            teleport_proxy: Some("proxy.example:443".into()),
            name: "teleport".into(),
            host: "node-uuid".into(),
            port: 22,
            username: "CaseSensitive".into(),
            auth_type: "password".into(),
            ..Default::default()
        };
        for invalid in [
            super::AddServerSpec {
                credential: Some("must-not-be-saved".into()),
                ..spec.clone()
            },
            super::AddServerSpec {
                agent_forwarding: true,
                ..spec.clone()
            },
            super::AddServerSpec {
                port: 2222,
                ..spec.clone()
            },
            super::AddServerSpec {
                teleport_proxy: None,
                ..spec.clone()
            },
            super::AddServerSpec {
                host: "env=production".into(),
                ..spec.clone()
            },
        ] {
            assert!(super::add_server_spec(&db, invalid).is_err());
            assert!(db.server_list(None, None).unwrap().is_empty());
            assert!(db.credential_get("teleport").unwrap().is_none());
        }
        let server = super::add_server_spec(&db, spec).unwrap();
        assert!(server.is_teleport());
        assert!(server.credential_id.is_none());
        let mut edited = server.clone();
        edited.name = "renamed".into();
        edited.teleport_proxy = Some("other-proxy:443".into());
        db.server_update(&edited).unwrap();
        let secret_update = crate::storage::database::CredentialUpdate {
            credential: Some("not-a-tsh-password".into()),
            passphrase: None,
            key_path: None,
        };
        assert!(db
            .server_update_with_credentials(&edited, Some(&secret_update))
            .is_err());
        let mut downgrade = edited.clone();
        downgrade.connection_kind = ConnectionKind::Ssh;
        downgrade.teleport_proxy = None;
        assert!(db.server_update(&downgrade).is_err());
        drop(db);
        let db = Database::new_at(path).unwrap();
        let restored = db.server_get(&server.id).unwrap().unwrap();
        assert!(restored.is_teleport());
        assert_eq!(restored.username, "CaseSensitive");
        assert_eq!(restored.teleport_proxy.as_deref(), Some("other-proxy:443"));
        assert!(db.credential_get("renamed").unwrap().is_none());
        let mut legacy = serde_json::to_value(&restored).unwrap();
        legacy.as_object_mut().unwrap().remove("connection_kind");
        legacy.as_object_mut().unwrap().remove("teleport_proxy");
        let legacy: crate::storage::Server = serde_json::from_value(legacy).unwrap();
        assert_eq!(legacy.connection_kind, ConnectionKind::Ssh);
        assert_eq!(legacy.teleport_proxy, None);
    }
}
