//! Review metadata only. Passwords and private keys are never loaded into
//! an edit form. Preserve a secret only for the same endpoint and route.
use crate::{
    services::server::{resolve_server_id, string_to_auth_type, validate_server_fields},
    storage::{database::CredentialUpdate, AuthType, Server},
    AddServerSpec, Backend,
};

#[derive(Clone)]
pub struct ProfileEdit {
    pub server: Server,
    pub group: Option<String>,
    pub jump: Option<String>,
}

impl Backend {
    pub fn edit_profile(&self, id: &str) -> Result<ProfileEdit, String> {
        let db = self.database();
        let server = db
            .server_get(id)
            .map_err(|e| e.to_string())?
            .ok_or("Profile no longer exists.")?;
        let group = server
            .group_id
            .as_deref()
            .map(|id| {
                db.group_list()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|g| g.id == id)
                    .map(|g| g.name)
                    .ok_or("Group no longer exists.".to_owned())
            })
            .transpose()?;
        let jump = server
            .jump_host_id
            .as_deref()
            .map(|id| {
                db.server_get(id)
                    .map_err(|e| e.to_string())?
                    .map(|s| s.name)
                    .ok_or("Jump host no longer exists.".to_owned())
            })
            .transpose()?;
        Ok(ProfileEdit {
            server,
            group,
            jump,
        })
    }

    pub fn remove_profile(&self, edit: &ProfileEdit) -> Result<(), String> {
        crate::backend::runtime()?
            .block_on(self.sessions.remove_reviewed_profile(&edit.server))
            .map_err(|e| e.to_string())
    }

    pub fn update_profile(&self, edit: ProfileEdit, spec: AddServerSpec) -> Result<(), String> {
        // The shared add-server validator rejects a passphrase without a new
        // key, which is correct for creation but not for reviewed edits. A
        // passphrase-only patch deliberately retains the existing key bytes.
        let mut validation = spec.clone();
        if validation.credential.is_none() {
            validation.passphrase = None;
            validation.key_path = None;
        }
        validate_server_fields(&validation)?;
        let db = self.database();
        let old = edit.server;
        if old.is_teleport() != (spec.connection_kind.as_deref() == Some("teleport"))
            || !matches!(
                spec.connection_kind.as_deref(),
                None | Some("ssh" | "teleport")
            )
        {
            return Err("Create a new profile to change its connection type.".into());
        }
        if spec.credential_id.is_some() {
            return Err("Unexpected credential reference.".into());
        }
        let mut next = old.clone();
        next.name = spec.name.trim().into();
        next.host = spec.host.trim().into();
        next.port = spec.port;
        next.username = spec.username.trim().into();
        next.tags = spec.tags;
        next.teleport_proxy = spec.teleport_proxy;
        next.post_login_command = spec.post_login_command.filter(|s| !s.is_empty());
        next.agent_forwarding = spec.agent_forwarding;
        next.auth_type = string_to_auth_type(&spec.auth_type);
        if let Some(id) = spec.group_id {
            // Selected under Manage groups; never retarget by a reused name.
            // server_update_reviewed checks existence inside the transaction.
            next.group_id = Some(id);
        } else if spec.group_name != edit.group {
            next.group_id = spec
                .group_name
                .map(|name| {
                    db.group_list()
                        .map_err(|e| e.to_string())?
                        .into_iter()
                        .find(|g| g.name == name)
                        .map(|g| g.id)
                        .ok_or("Choose an existing group or leave it blank.".to_owned())
                })
                .transpose()?;
        }
        if let Some(id) = spec.jump_host_id {
            let jump = db
                .server_get(&id)
                .map_err(|e| e.to_string())?
                .ok_or("Jump host no longer exists.")?;
            if jump.id == old.id || jump.is_teleport() || jump.jump_host_id.is_some() {
                return Err("Choose a different direct SSH jump host.".into());
            }
            next.jump_host_id = Some(jump.id);
        } else if spec.jump_host != edit.jump {
            next.jump_host_id = spec
                .jump_host
                .map(|name| resolve_server_id(db, &name))
                .transpose()?;
        }
        if old.is_teleport() && (spec.credential.is_some() || next.auth_type != AuthType::Password)
        {
            return Err("Teleport authentication is managed by tsh.".into());
        }
        if !old.is_teleport()
            && spec.credential.is_none()
            && (next.host != old.host
                || next.port != old.port
                || next.username != old.username
                || next.jump_host_id != old.jump_host_id
                || next.auth_type != old.auth_type)
        {
            return Err(
                "Re-enter the password or select a key when changing endpoint, route or login."
                    .into(),
            );
        }
        // A passphrase-only edit is a real credential patch: credential=None
        // retains the existing key bytes while Some("") clears its passphrase.
        // The same patch shape carries an explicitly pasted key and path clear.
        let credentials =
            if spec.credential.is_some() || spec.passphrase.is_some() || spec.key_path.is_some() {
                Some(CredentialUpdate {
                    credential: spec.credential,
                    passphrase: spec.passphrase,
                    key_path: spec.key_path,
                })
            } else {
                None
            };
        db.server_update_reviewed(&next, credentials.as_ref(), Some(&old))
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(name: &str) -> AddServerSpec {
        AddServerSpec {
            name: name.into(),
            host: "127.0.0.1".into(),
            port: 22,
            username: "demo".into(),
            auth_type: "password".into(),
            credential: Some(" old ".into()),
            ..Default::default()
        }
    }

    #[test]
    fn reviewed_rename_keeps_identity_secret_and_rejects_stale_edits() {
        let temp = tempfile::tempdir().unwrap();
        let b = Backend::open_at(temp.path()).unwrap();
        let profile = b.add_profile(fixture("Before")).unwrap();
        let edit = b.edit_profile(&profile.id).unwrap();
        let mut changes = fixture("After");
        changes.tags = vec!["edge".to_owned()];
        changes.credential = None;
        b.update_profile(edit.clone(), changes.clone()).unwrap();
        assert!(b.update_profile(edit, changes.clone()).is_err());
        assert!(b.database().credential_get("Before").unwrap().is_none());
        assert_eq!(
            b.database()
                .credential_get("After")
                .unwrap()
                .unwrap()
                .credential,
            " old "
        );
        let edit = b.edit_profile(&profile.id).unwrap();
        assert_eq!(edit.server.tags, ["edge"]);
        changes.credential = Some(" new ".into());
        b.update_profile(edit.clone(), changes.clone()).unwrap();
        assert!(b.update_profile(edit, changes).is_err());
        assert_eq!(
            b.database()
                .credential_get("After")
                .unwrap()
                .unwrap()
                .credential,
            " new "
        );
    }

    #[test]
    fn removing_requires_the_same_server_and_never_downgrades_another_route() {
        let root = tempfile::tempdir().unwrap();
        let b = Backend::open_at(root.path()).unwrap();
        let jump = b.add_profile(fixture("Gateway")).unwrap();
        let old = b.edit_profile(&jump.id).unwrap();
        b.update_profile(old.clone(), fixture("Gateway v2"))
            .unwrap();
        assert!(b.remove_profile(&old).is_err());
        let current = b.edit_profile(&jump.id).unwrap();
        let mut target = fixture("Private");
        target.jump_host_id = Some(jump.id.clone());
        let app = b.add_profile(target).unwrap();
        assert!(b
            .remove_profile(&current)
            .unwrap_err()
            .contains("jump host"));
        let app = b.edit_profile(&app.id).unwrap();
        assert_eq!(app.server.jump_host_id, Some(jump.id));
        b.remove_profile(&app).unwrap();
        b.remove_profile(&current).unwrap();
        assert!(b.database().credential_get("Gateway v2").unwrap().is_none());
        assert!(b.profiles().unwrap().is_empty());
    }

    #[test]
    fn passphrase_only_edit_and_explicit_clear_preserve_key_atomically() {
        let temp = tempfile::tempdir().unwrap();
        let b = Backend::open_at(temp.path()).unwrap();
        let mut initial = fixture("Key");
        initial.auth_type = "key_with_passphrase".into();
        initial.credential =
            Some(include_str!("../../../src-tauri/tests/fixtures/server-add-test-key").into());
        initial.passphrase = Some(" phrase ".into());
        initial.key_path = Some("/tmp/original-key".into());
        let server = b.add_profile(initial).unwrap();
        let edit = b.edit_profile(&server.id).unwrap();
        let mut change = fixture("Key");
        change.credential = None;
        change.auth_type = "key_with_passphrase".into();
        change.passphrase = Some("new phrase".into());
        b.update_profile(edit, change).unwrap();
        let saved = b.database().credential_get("Key").unwrap().unwrap();
        assert_eq!(saved.passphrase.as_deref(), Some("new phrase"));
        assert_eq!(
            saved.credential,
            include_str!("../../../src-tauri/tests/fixtures/server-add-test-key")
        );
        assert_eq!(saved.key_path.as_deref(), Some("/tmp/original-key"));

        let edit = b.edit_profile(&server.id).unwrap();
        let mut clear = fixture("Key");
        clear.credential = None;
        clear.auth_type = "key_with_passphrase".into();
        clear.passphrase = Some(String::new());
        clear.key_path = Some(String::new());
        b.update_profile(edit, clear).unwrap();
        let saved = b.database().credential_get("Key").unwrap().unwrap();
        assert_eq!(saved.passphrase, None);
        assert_eq!(
            saved.credential,
            include_str!("../../../src-tauri/tests/fixtures/server-add-test-key")
        );
        assert_eq!(saved.key_path, None);
    }

    #[test]
    fn reviewed_route_is_not_a_password_redirect_or_nested_jump() {
        let temp = tempfile::tempdir().unwrap();
        let b = Backend::open_at(temp.path()).unwrap();
        let a = b.add_profile(fixture("A")).unwrap();
        let j = b.add_profile(fixture("J")).unwrap();
        let edit = b.edit_profile(&a.id).unwrap();
        let mut changes = fixture("A");
        changes.credential = None;
        changes.port = 2200;
        assert!(b.update_profile(edit.clone(), changes.clone()).is_err());
        changes.port = 22;
        changes.jump_host = Some("J".into());
        assert!(b.update_profile(edit.clone(), changes.clone()).is_err());
        changes.credential = Some("replacement".into());
        b.update_profile(edit, changes).unwrap();
        let mut recursive = fixture("J");
        recursive.jump_host = Some("A".into());
        assert!(b
            .update_profile(b.edit_profile(&j.id).unwrap(), recursive)
            .is_err());
        assert!(b.edit_profile(&j.id).unwrap().server.jump_host_id.is_none());
    }

    #[test]
    fn group_moves_preserve_routes_and_reject_stale_parent_and_member_changes() {
        let temp = tempfile::tempdir().unwrap();
        let b = Backend::open_at(temp.path()).unwrap();
        let db = b.database();
        let root = db.save_group_reviewed(None, "Root", None, "").unwrap();
        let child = db
            .save_group_reviewed(None, "Child", Some(&root), "#ABC123")
            .unwrap();
        assert!(db
            .save_group_reviewed(Some(&root), "Root", Some(&child), "")
            .is_err());
        assert!(db.delete_empty_group_reviewed(&root).is_err());
        assert!(db.save_group_reviewed(None, "Child", None, "").is_err());
        assert!(db
            .save_group_reviewed(None, "Bad", None, "invalid")
            .is_err());
        let jump = b.add_profile(fixture("Via")).unwrap();
        let mut spec = fixture("Server");
        spec.jump_host = Some("Via".into());
        spec.group_id = Some(child.id.clone());
        let server = b.add_profile(spec.clone()).unwrap();
        let original = b.edit_profile(&server.id).unwrap();
        let changed = db
            .save_group_reviewed(Some(&child), "Moved", None, "#123456")
            .unwrap();
        assert_eq!(changed.id, child.id);
        assert!(db.delete_empty_group_reviewed(&changed).is_err());
        assert!(db
            .save_group_reviewed(Some(&child), "Stale", None, "")
            .is_err());
        assert!(db
            .save_group_reviewed(None, "Stale child", Some(&child), "")
            .is_err());
        assert_eq!(b.edit_profile(&server.id).unwrap().server, original.server);
        assert_eq!(
            b.edit_profile(&server.id).unwrap().group.as_deref(),
            Some("Moved")
        );
        spec.credential = None;
        spec.group_id = Some(root.id.clone());
        b.update_profile(original, spec.clone()).unwrap();
        let now = b.edit_profile(&server.id).unwrap();
        assert_eq!(now.server.jump_host_id.as_deref(), Some(jump.id.as_str()));
        assert_eq!(now.server.group_id.as_deref(), Some(root.id.as_str()));
        assert_eq!(
            db.credential_get("Server").unwrap().unwrap().credential,
            " old "
        );
        db.delete_empty_group_reviewed(&changed).unwrap();
        let recreated = db.save_group_reviewed(None, "Moved", None, "").unwrap();
        spec.group_id = Some(changed.id.clone());
        assert!(b.update_profile(now, spec.clone()).is_err());
        spec.name = "Not created".into();
        spec.credential = Some(" fixture ".into());
        assert!(b.add_profile(spec).is_err());
        assert!(db.credential_get("Not created").unwrap().is_none());
        assert!(db.delete_empty_group_reviewed(&changed).is_err());
        assert!(db
            .group_cards()
            .unwrap()
            .iter()
            .any(|s| s.group.id == recreated.id && s.members == 0));
    }
}
