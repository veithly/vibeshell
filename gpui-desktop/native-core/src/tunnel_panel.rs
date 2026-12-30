//! GPUI tunnel operations always use the live session that opened the panel.
//! Never auto-start, reconnect, dispatch via IPC, or borrow another tab's SSH.
use crate::{
    backend::{runtime, Backend},
    network::{ProxySettings, Route},
    session::SessionState,
    storage::{TunnelConfig, TunnelInfo, TunnelType},
};
use anyhow::{anyhow, ensure, Result};
use std::{net::IpAddr, sync::mpsc};

pub enum TunnelAction {
    Refresh,
    Save {
        previous: Option<TunnelConfig>,
        config: TunnelConfig,
    },
    Delete(TunnelConfig),
    Start(TunnelConfig),
    Stop(String),
}

#[derive(Debug, Default)]
pub struct TunnelSnapshot {
    pub configs: Vec<TunnelConfig>,
    pub active: Vec<TunnelInfo>,
}

type Reply = Result<TunnelSnapshot, String>;

fn host(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 253
        && (value.parse::<IpAddr>().is_ok()
            || value.trim_end_matches('.').split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            }) && !value.ends_with(".."))
}

fn validate(config: &TunnelConfig) -> Result<()> {
    use TunnelType::*;
    let local = config.local_host.as_str();
    let remote = config.remote_host.as_deref().unwrap_or_default();
    let bind = if config.tunnel_type == Remote {
        remote
    } else {
        local
    };
    ensure!(
        bind.parse::<IpAddr>().is_ok_and(|addr| addr.is_loopback()),
        "Use a loopback listener such as 127.0.0.1 or ::1."
    );
    match config.tunnel_type {
        Local => ensure!(
            host(remote) && config.remote_port.is_some_and(|p| p > 0),
            "Enter a remote destination host and a nonzero port."
        ),
        Remote => ensure!(
            host(local) && config.local_port > 0 && config.remote_port.is_some(),
            "Enter a local destination host and a nonzero port."
        ),
        Dynamic => ensure!(
            config.remote_host.is_none() && config.remote_port.is_none(),
            "SOCKS5 has no fixed destination."
        ),
    }
    ensure!(
        config.enabled && !config.auto_start,
        "Only enabled, manual configurations can be started."
    );
    Ok(())
}

fn require_reviewed(saved: &[TunnelConfig], selected: &TunnelConfig) -> Result<()> {
    let current = saved
        .iter()
        .find(|row| row.id == selected.id)
        .ok_or_else(|| anyhow!("Configuration removed. Refresh the list."))?;
    ensure!(
        serde_json::to_value(current)? == serde_json::to_value(selected)?,
        "Configuration changed. Refresh and review it again."
    );
    Ok(())
}

impl Backend {
    /// Non-blocking from GPUI. A start runs to completion even if the view is
    /// dropped, so that a concurrent disconnect can never strand a listener.
    pub fn tunnel_request(
        &self,
        session_id: &str,
        server_id: &str,
        action: TunnelAction,
    ) -> Result<mpsc::Receiver<Reply>, String> {
        let (tx, rx) = mpsc::channel();
        let backend = self.clone();
        let session_id = session_id.to_owned();
        let server_id = server_id.to_owned();
        runtime()?.spawn(async move {
            let result = backend.apply_tunnel(&session_id, &server_id, action).await;
            let _ = tx.send(result.map_err(|e| format!("{e:#}")));
        });
        Ok(rx)
    }

    async fn apply_tunnel(
        &self,
        session_id: &str,
        server_id: &str,
        action: TunnelAction,
    ) -> Result<TunnelSnapshot> {
        use TunnelAction::*;
        // Prevent two GPUI windows racing a reviewed start versus edit/delete,
        // or a stale stop versus a restart in another session. Never queue an
        // action behind a long network operation without the user's knowledge.
        let _guard =
            if matches!(action, Refresh) {
                None
            } else {
                Some(self.tunnel_actions.try_lock().map_err(|_| {
                    anyhow!("Another tunnel operation is in progress. Retry shortly.")
                })?)
            };
        let session = self
            .sessions
            .get(session_id)
            .await
            .ok_or_else(|| anyhow!("SSH session closed."))?;
        ensure!(
            session.container.is_none()
                && session.server_id == server_id
                && session.get_state().await == SessionState::Connected,
            "The selected SSH session no longer matches this profile."
        );
        let manager = self
            .sessions
            .tunnel_service()
            .ok_or_else(|| anyhow!("Tunnel manager unavailable."))?;
        let db = self.database();
        let reviewed_stopped = |saved: &[TunnelConfig],
                                selected: &TunnelConfig,
                                running: &[TunnelInfo]|
         -> Result<()> {
            require_reviewed(saved, selected)?;
            ensure!(
                !running.iter().any(|r| r.config.id == selected.id),
                "Stop this tunnel in its owning tab first."
            );
            Ok(())
        };
        match action {
            Refresh => (),
            Save {
                previous,
                mut config,
            } => {
                ensure!(config.server_id == server_id, "Wrong SSH profile.");
                validate(&config)?;
                if let Some(previous) = previous {
                    ensure!(previous.id == config.id, "Configuration ID changed.");
                    reviewed_stopped(
                        &db.tunnel_config_list(server_id)?,
                        &previous,
                        &manager.list_tunnels(None).await,
                    )?;
                    db.tunnel_config_update(&config)?;
                } else {
                    ensure!(config.id.is_empty(), "Expected a new configuration.");
                    db.tunnel_config_add(&mut config)?;
                }
            }
            Delete(selected) => {
                reviewed_stopped(
                    &db.tunnel_config_list(server_id)?,
                    &selected,
                    &manager.list_tunnels(None).await,
                )?;
                db.tunnel_config_delete(&selected.id)?;
            }
            Start(config) => {
                validate(&config)?;
                reviewed_stopped(
                    &db.tunnel_config_list(server_id)?,
                    &config,
                    &manager.list_tunnels(None).await,
                )?;
                let ssh = session
                    .get_ssh_client()
                    .await
                    .ok_or_else(|| anyhow!("A native SSH transport is required."))?;
                let route = if config.tunnel_type == TunnelType::Remote {
                    Some(Route::from_settings(&ProxySettings::load(db)?)?)
                } else {
                    None
                };
                let started = manager
                    .create_tunnel_with_route(session_id, ssh, config, route)
                    .await?;
                // SessionManager::kill removes the session before enumerating
                // tunnels. If that enumeration raced startup, clean up here.
                if self.sessions.get(session_id).await.is_none()
                    || session.get_state().await != SessionState::Connected
                {
                    let _ = manager.stop_tunnel(&started.id).await;
                    anyhow::bail!("Session ended during tunnel startup.");
                }
            }
            Stop(id) => {
                ensure!(
                    manager
                        .list_tunnels(Some(session_id))
                        .await
                        .iter()
                        .any(|info| info.id == id),
                    "Tunnel is no longer active in this tab."
                );
                manager.stop_tunnel(&id).await?;
            }
        }
        Ok(TunnelSnapshot {
            configs: db.tunnel_config_list(server_id)?,
            active: manager.list_tunnels(Some(session_id)).await,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn listener_and_destination_are_checked_for_each_direction() {
        let mut c = TunnelConfig {
            id: String::new(),
            server_id: "fixture".into(),
            tunnel_type: TunnelType::Local,
            local_host: "127.0.0.1".into(),
            local_port: 0,
            remote_host: Some("db.internal".into()),
            remote_port: Some(443),
            auto_start: false,
            enabled: true,
        };
        validate(&c).unwrap();
        for value in ["0.0.0.0", "::", "db.internal", "127.0.0.1\n"] {
            c.local_host = value.into();
            assert!(validate(&c).is_err());
        }
        c.local_host = "::1".into();
        c.remote_host = Some("https://example.test:80".into());
        assert!(validate(&c).is_err());
        c.remote_host = Some("127.0.0.1".into());
        c.remote_port = Some(0);
        assert!(validate(&c).is_err());
        c.tunnel_type = TunnelType::Remote;
        assert!(validate(&c).is_err());
        c.local_port = 8080;
        validate(&c).unwrap();
        c.remote_host = Some("0.0.0.0".into());
        assert!(validate(&c).is_err());
        c.tunnel_type = TunnelType::Dynamic;
        assert!(validate(&c).is_err());
        c.remote_host = None;
        c.remote_port = None;
        validate(&c).unwrap();
        c.auto_start = true;
        assert!(validate(&c).is_err());
    }
}
