//! Typed adapter to the same validated plugin services used by the CLI and
//! desktop. Never create a second connection or write commands into a PTY.
use crate::{
    backend::{runtime, Backend},
    local_shell::LocalShellState,
    plugins::{
        agent, PluginExecuteRequest, PluginExecutionResult, PluginRecord, MAX_PLUGIN_SETTINGS_BYTES,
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
            let result = agent::execute(
                backend.database(),
                &backend.sessions,
                self.request,
                "ui.plugin",
                Some(&self.prepared.command),
            )
            .await;
            let _ = tx.send(result);
        });
        Ok(rx)
    }
}

impl Backend {
    pub fn plugins(&self) -> Result<Vec<PluginRecord>, String> {
        host::list_plugins(self.database())
    }

    /// External imports, including replacements, start disabled with no grants.
    pub fn import_plugin(&self, json: &str) -> Result<PluginRecord, String> {
        host::install_external_manifest(self.database(), json)
    }

    // Another open window may have reimported an external plugin, changed its
    // requested permissions or edited settings. Never grant a stale selection.
    fn check_plugin(&self, selected: &PluginRecord) -> Result<(), String> {
        let current = self
            .plugins()?
            .into_iter()
            .find(|r| r.manifest.id == selected.manifest.id)
            .ok_or("Plugin removed. Refresh the catalog.")?;
        if serde_json::to_value(&current).map_err(|e| e.to_string())?
            != serde_json::to_value(selected).map_err(|e| e.to_string())?
        {
            return Err("Plugin changed. Refresh and review the new version.".into());
        }
        Ok(())
    }

    pub fn change_plugin(
        &self,
        selected: &PluginRecord,
        change: PluginChange,
    ) -> Result<(), String> {
        self.check_plugin(selected)?;
        let db = self.database();
        let id = &selected.manifest.id;
        match change {
            PluginChange::Install if !selected.installed => {
                host::install_builtin(db, id)?;
            }
            PluginChange::Enable(enabled) if selected.installed => {
                host::set_plugin_enabled(db, id, enabled)?;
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
        self.check_plugin(selected)?;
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
        assert!(b
            .review_plugin(&current, "fixture", true, "status", BTreeMap::new())
            .is_ok());
        b.change_plugin(&current, PluginChange::Enable(false))
            .unwrap();
        assert!(b.change_plugin(&current, PluginChange::Uninstall).is_err());
        assert!(get(&b).granted_permissions.is_empty());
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
