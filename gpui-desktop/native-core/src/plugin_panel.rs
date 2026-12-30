//! Typed adapter to the same validated plugin services used by the CLI and
//! desktop. Never create a second connection or write commands into a PTY.
use crate::{
    backend::{runtime, Backend},
    local_shell::LocalShellState,
    plugins::{
        agent, PluginExecuteRequest, PluginExecutionResult, PluginLifetime, PluginRecord,
        MAX_PLUGIN_SETTINGS_BYTES,
    },
    services::plugin as host,
    session::SessionState,
};
use serde_json::Value;
use std::{collections::BTreeMap, sync::mpsc};

pub enum PluginChange {
    Install,
    Enable(bool),
    Preferences(Value),
    Uninstall,
}

/// One-use, immutable request. No caller-supplied confirmation flag or password.
pub struct PluginReview {
    request: PluginExecuteRequest,
    local: bool,
    prepared: agent::PreparedAction,
}

impl PluginReview {
    pub fn command(&self) -> &str {
        if self.local && self.prepared.native_status {
            "Read CPU, memory, disk and network metrics on this computer"
        } else {
            &self.prepared.command
        }
    }

    pub fn guarded(&self) -> bool {
        self.prepared.requires_confirmation
    }

    pub fn lifetime(&self) -> PluginLifetime {
        self.prepared.lifetime
    }

    /// Consume this exact review after an explicit user action. Agent::execute
    /// revalidates the installation, grants and rendered command after approval.
    pub fn run(
        mut self,
        host: &Backend,
    ) -> Result<mpsc::Receiver<Result<PluginExecutionResult, String>>, String> {
        let backend = host.clone();
        let (tx, rx) = mpsc::channel();
        runtime()?.spawn(async move {
            let id = &self.request.session_id;
            let live = if self.local {
                match backend.local.get_session(id).await {
                    Some(shell) => shell.get_state().await == LocalShellState::Running,
                    None => false,
                }
            } else {
                match backend.sessions.get(id).await {
                    Some(session) => {
                        session.get_state().await == SessionState::Connected
                            && !agent::is_local(&backend.sessions, id).await
                    }
                    None => false,
                }
            };
            if !live {
                let _ = tx.send(Err("The reviewed session is no longer connected.".into()));
                return;
            }
            self.request.confirmed = true;
            let result = agent::execute_bound(
                backend.database(),
                &backend.sessions,
                self.request,
                "ui.plugin",
                Some(&self.prepared.command),
                Some(self.prepared.lifetime),
            )
            .await;
            let _ = tx.send(result);
        });
        Ok(rx)
    }
}

impl Backend {
    /// Bind a saved tab to the installed manifest, including replacements
    /// imported under the same ID and version. Settings, grants and runtime
    /// inputs are neither part of this identity nor stored in the layout.
    pub fn plugin_revision(record: &PluginRecord) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let identity = (
            &record.source,
            record.lifetime.map(|l| l.instance),
            &record.manifest,
        );
        let bytes = serde_json::to_vec(&identity).expect("a validated plugin manifest is JSON");
        Sha256::digest(bytes).into()
    }

    pub fn matches_plugin_revision(record: &PluginRecord, revision: [u8; 32]) -> bool {
        use sha2::{Digest, Sha256};
        let Some(lifetime) = record.lifetime else {
            return false;
        };
        if Self::plugin_revision(record) == revision {
            return true;
        }
        // Only the original rows present at upgrade can match a pre-instance
        // v4 bookmark. No later import or reinstall can regain this flag.
        if !lifetime.accepts_legacy_bookmark {
            return false;
        }
        let old = (&record.source, record.installed_at, &record.manifest);
        let bytes = serde_json::to_vec(&old).expect("a validated plugin manifest is JSON");
        <[u8; 32]>::from(Sha256::digest(bytes)) == revision
    }

    pub fn check_plugin_route(&self, profile: &crate::Profile) -> Result<(), String> {
        self.check_document_profile(profile)
            .map_err(|_| "The original SSH route changed.".into())
    }

    pub fn plugins(&self) -> Result<Vec<PluginRecord>, String> {
        host::list_plugins(self.database())
    }

    /// External imports, including replacements, start disabled with no grants.
    pub fn import_plugin(&self, json: &str) -> Result<PluginRecord, String> {
        host::install_external_manifest(self.database(), json)
    }

    // Another open window may have reimported an external plugin, changed its
    // requested permissions or edited settings. Never grant a stale selection.
    fn check_plugin(&self, selected: &PluginRecord) -> Result<Option<PluginLifetime>, String> {
        let current = self
            .plugins()?
            .into_iter()
            .find(|r| r.manifest.id == selected.manifest.id)
            .ok_or("Plugin removed. Refresh the catalog.")?;
        if current.lifetime.map(|l| l.instance) != selected.lifetime.map(|l| l.instance)
            || serde_json::to_value(&current).map_err(|e| e.to_string())?
                != serde_json::to_value(selected).map_err(|e| e.to_string())?
        {
            return Err("Plugin changed. Refresh and review the new version.".into());
        }
        Ok(current.lifetime)
    }

    pub fn change_plugin(
        &self,
        selected: &PluginRecord,
        change: PluginChange,
    ) -> Result<(), String> {
        if self.check_plugin(selected)? != selected.lifetime {
            return Err("Plugin permissions changed. Refresh the catalog.".into());
        }
        let db = self.database();
        let id = &selected.manifest.id;
        match change {
            PluginChange::Install if !selected.installed => {
                host::install_builtin(db, id)?;
            }
            PluginChange::Enable(enabled) if selected.installed => {
                host::set_plugin_enabled_for(db, id, enabled, selected.lifetime)?;
            }
            PluginChange::Preferences(value) if selected.installed => {
                if !value.is_object() {
                    return Err("Preferences must be a JSON object.".into());
                }
                let json = value.to_string();
                if json.len() > MAX_PLUGIN_SETTINGS_BYTES {
                    return Err("Plugin preferences exceed 16 KiB.".into());
                }
                db.plugin_installation_update_settings(id, &json)
                    .map_err(|e| e.to_string())?;
            }
            PluginChange::Uninstall if selected.installed => {
                db.plugin_installation_delete(id)
                    .map_err(|e| e.to_string())?;
            }
            _ => return Err("Installation changed. Refresh the catalog.".into()),
        }
        Ok(())
    }

    pub fn review_plugin(
        &self,
        selected: &PluginRecord,
        session_id: &str,
        local: bool,
        action_id: &str,
        inputs: BTreeMap<String, Value>,
    ) -> Result<PluginReview, String> {
        let lifetime = self.check_plugin(selected)?;
        if session_id.is_empty() {
            return Err("Connect a session first.".into());
        }
        let request = PluginExecuteRequest {
            confirmed: false,
            plugin_id: selected.manifest.id.clone(),
            action_id: action_id.into(),
            session_id: session_id.into(),
            inputs,
            try_sudo: false,
            sudo_password: None,
        };
        let prepared = agent::prepare(self.database(), &request, local)?;
        if Some(prepared.lifetime) != lifetime {
            return Err("Plugin changed. Refresh and review the new version.".into());
        }
        let program = prepared
            .command
            .split_ascii_whitespace()
            .next()
            .unwrap_or_default();
        if matches!(program.rsplit('/').next(), Some("sudo" | "doas" | "pkexec")) {
            return Err("Elevated actions are unavailable in the native preview.".into());
        }
        if cfg!(windows) && local && !prepared.native_status && std::env::var_os("SHELL").is_none()
        {
            return Err(
                "Local command actions require a POSIX shell. Use an SSH session instead.".into(),
            );
        }
        Ok(PluginReview {
            request,
            local,
            prepared,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // No process is ever launched and no production directory is opened.
    fn fixture() -> (tempfile::TempDir, Backend) {
        let dir = tempfile::tempdir().unwrap();
        let backend = Backend::open_at(dir.path()).unwrap();
        (dir, backend)
    }

    fn manifest() -> String {
        json!({
            "schemaVersion": 1, "id": "example.inert", "name": "Example",
            "description": "Never executed", "version": "1.0.0", "author": "Fixture",
            "category": "operations", "icon": "wrench", "permissions": ["remote_exec"],
            "sessionTypes": ["ssh"], "entry": {"type": "commands", "actions": [{
                "id": "read", "name": "Read", "description": "Fixture only",
                "program": "inert-fixture", "args": ["{{input.text}}"],
                "inputs": [{"id": "text", "label": "Text", "required": true}]
            }]}
        })
        .to_string()
    }

    #[test]
    fn legacy_bookmarks_only_match_the_installation_present_at_upgrade() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let path = crate::platform::database_path(dir.path());
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE plugin_installations (
                plugin_id TEXT PRIMARY KEY, version TEXT NOT NULL, manifest_json TEXT NOT NULL,
                source TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 0,
                granted_permissions_json TEXT NOT NULL DEFAULT '[]',
                settings_json TEXT NOT NULL DEFAULT '{}', installed_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL);",
        )
        .unwrap();
        db.execute(
            r#"INSERT INTO plugin_installations VALUES
               ('example.inert','1.0.0',?1,'external',1,'["remote_exec"]','{}',3,3)"#,
            [manifest()],
        )
        .unwrap();
        drop(db);
        let b = Backend::open_at(dir.path()).unwrap();
        let get = |b: &Backend| {
            b.plugins()
                .unwrap()
                .into_iter()
                .find(|r| r.manifest.id == "example.inert")
                .unwrap()
        };
        let original = get(&b);
        let old = (&original.source, original.installed_at, &original.manifest);
        let legacy = Sha256::digest(serde_json::to_vec(&old).unwrap()).into();
        let current = Backend::plugin_revision(&original);
        assert!(Backend::matches_plugin_revision(&original, legacy));
        assert_ne!(current, legacy);
        drop(b);
        let b = Backend::open_at(dir.path()).unwrap();
        assert_eq!(Backend::plugin_revision(&get(&b)), current);
        let fresh = b.import_plugin(&manifest()).unwrap();
        assert_eq!(fresh.installed_at, original.installed_at);
        assert!(!Backend::matches_plugin_revision(&fresh, current));
        assert!(!Backend::matches_plugin_revision(&fresh, legacy));
        let wire = serde_json::to_value(&fresh).unwrap();
        assert_eq!(wire.as_object().unwrap().len(), 7);
        assert!(wire.get("lifetime").is_none());
    }

    #[test]
    fn catalog_lifecycle_is_persistent_and_checks_stale_grants() {
        let (dir, b) = fixture();
        let get = |b: &Backend| {
            b.plugins()
                .unwrap()
                .into_iter()
                .find(|r| r.manifest.id == "server-performance")
                .unwrap()
        };
        let first = get(&b);
        assert!(!first.installed);
        b.change_plugin(&first, PluginChange::Install).unwrap();
        let installed = get(&b);
        assert!(installed.enabled);
        assert!(b
            .change_plugin(&installed, PluginChange::Preferences(json!([])))
            .is_err());
        assert!(b
            .change_plugin(
                &installed,
                PluginChange::Preferences(json!({"test": "x".repeat(MAX_PLUGIN_SETTINGS_BYTES)}))
            )
            .is_err());
        let prefs = json!({"refreshInterval":"60s","defaultExpanded":false});
        b.change_plugin(&installed, PluginChange::Preferences(prefs.clone()))
            .unwrap();
        drop(b);
        let b = Backend::open_at(dir.path()).unwrap();
        let current = get(&b);
        assert_eq!(current.settings, prefs);
        let bookmark = Backend::plugin_revision(&installed);
        assert_eq!(Backend::plugin_revision(&current), bookmark);
        assert!(b
            .review_plugin(&current, "fixture", true, "status", BTreeMap::new())
            .is_ok());
        b.change_plugin(&current, PluginChange::Enable(false))
            .unwrap();
        assert!(b.change_plugin(&current, PluginChange::Uninstall).is_err());
        assert!(get(&b).granted_permissions.is_empty());
        b.change_plugin(&get(&b), PluginChange::Enable(true))
            .unwrap();
        let reenabled = get(&b);
        assert_eq!(Backend::plugin_revision(&reenabled), bookmark);
        assert_ne!(current.lifetime, reenabled.lifetime);
        assert_eq!(
            serde_json::to_value(&current).unwrap(),
            serde_json::to_value(&reenabled).unwrap()
        );
        assert!(b.change_plugin(&current, PluginChange::Uninstall).is_err());
        b.change_plugin(&get(&b), PluginChange::Uninstall).unwrap();
        assert!(!get(&b).installed);
    }

    #[test]
    fn imports_revoke_permissions_and_review_is_bound_to_a_live_target() {
        let (_dir, b) = fixture();
        let json = manifest();
        let disabled = b.import_plugin(&json).unwrap();
        assert!(!disabled.enabled && disabled.granted_permissions.is_empty());
        let args = BTreeMap::from([("text".into(), json!("two words"))]);
        let review =
            |p: &PluginRecord, local| b.review_plugin(p, "missing", local, "read", args.clone());
        assert!(review(&disabled, false).is_err());
        b.change_plugin(&disabled, PluginChange::Enable(true))
            .unwrap();
        let enabled = b
            .plugins()
            .unwrap()
            .into_iter()
            .find(|r| r.manifest.id == "example.inert")
            .unwrap();
        assert!(review(&enabled, true).is_err());
        let preview = review(&enabled, false).unwrap();
        assert_eq!(preview.command(), "inert-fixture 'two words'");
        let result = preview
            .run(&b)
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert!(result.unwrap_err().contains("no longer connected"));
        let fresh = b
            .import_plugin(&json.replace("inert-fixture", "other-fixture"))
            .unwrap();
        assert!(fresh.granted_permissions.is_empty() && !fresh.enabled);
        assert!(b
            .change_plugin(&disabled, PluginChange::Enable(true))
            .is_err());
        assert!(review(&enabled, false).is_err());
        assert!(b
            .import_plugin(&json.replace("example.inert", "server-performance"))
            .is_err());
    }
}
