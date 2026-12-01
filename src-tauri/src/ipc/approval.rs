//! A CLI request is classified by its session owner. Only the desktop can
//! answer the resulting approval; a client-supplied approval flag is never used.
use std::{path::PathBuf, sync::Arc, time::Duration};

use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use uuid::Uuid;

use crate::{
    mcp::{
        approval::ApprovalRequest,
        gateway::{GatewayManifest, GatewayStatus},
        guard::{classify_command, TrackedAgentCommand},
        AgentApprovalManager, ApprovalOutcome, GuardConfig,
    },
    storage::Crypto,
};

pub(super) const WAIT: Duration = Duration::from_secs(60);
const UNAVAILABLE: &str = "Approval UI unavailable. Open VibeShell desktop with the matching service version and retry in the same session; no command was sent.";
const EXPIRED: &str = "Approval timed out; no command was sent. Review the request in the same session before retrying.";
const DENIED: &str =
    "User denied approval; no command was sent. Do not retry or open another session.";
const ROUTE: &str = "/ipc/approval";

pub(super) fn input_reasons(
    config: &GuardConfig,
    commands: &[TrackedAgentCommand],
    hide_text: bool,
) -> Vec<String> {
    let mut reasons = Vec::new();
    if config.enabled {
        for line in commands {
            if !line.is_verifiable {
                reasons.push("Shell editing hides the final command text".into());
            }
            let risk = classify_command(&line.command, config);
            if risk.requires_approval && hide_text {
                // A custom rule may itself contain part of a secret.
                reasons.push("Terminal input matched a command guard rule".into());
            } else {
                reasons.extend(risk.reasons);
            }
        }
        reasons.sort();
        reasons.dedup();
    }
    reasons
}

pub(super) fn input_preview(
    commands: &[TrackedAgentCommand],
    raw: &str,
    complete: Option<&str>,
    sensitive: bool,
    keyboard_echo: Option<&[u8]>,
) -> String {
    if sensitive {
        return "[sensitive input omitted]".into();
    }
    if let Some(echo) = keyboard_echo {
        // A keyboard paste may be a no-echo prompt. Show only a line the
        // terminal actually echoed, never the unchecked keyboard bytes.
        return match commands {
            [line]
                if line.is_verifiable
                    && String::from_utf8_lossy(echo)
                        .lines()
                        .last()
                        .is_some_and(|tail| tail.trim_end().ends_with(&line.command)) =>
            {
                line.command.clone()
            }
            _ => "Interactive input (final command not verified by terminal echo)".into(),
        };
    }
    complete.map(str::to_owned).unwrap_or_else(|| {
        let reconstructed = commands
            .iter()
            .map(|c| c.command.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "{reconstructed}\n\nInput bytes (escaped): {}",
            raw.escape_debug()
        )
    })
}

#[derive(Clone, Default)]
pub(super) enum ApprovalUi {
    #[default]
    Unavailable,
    Local(Arc<AgentApprovalManager>),
    Gateway(PathBuf),
}

impl ApprovalUi {
    pub(super) async fn request(&self, request: ApprovalRequest) -> Result<(), String> {
        match self {
            Self::Unavailable => Err(UNAVAILABLE.into()),
            Self::Local(manager) => review(manager, request, WAIT).await.map_err(str::to_owned),
            Self::Gateway(path) => {
                let manifest: GatewayManifest = std::fs::read(path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                    .ok_or(UNAVAILABLE)?;
                if manifest.status != GatewayStatus::Running {
                    return Err(UNAVAILABLE.into());
                }
                let port: u16 = manifest
                    .endpoint
                    .as_deref()
                    .and_then(|url| url.strip_prefix("http://127.0.0.1:"))
                    .and_then(|port| port.parse().ok())
                    .filter(|port| *port != 0)
                    .ok_or(UNAVAILABLE)?;
                let key: [u8; 32] = manifest
                    .approval_key
                    .and_then(|value| URL_SAFE_NO_PAD.decode(value).ok())
                    .and_then(|bytes| bytes.try_into().ok())
                    .ok_or(UNAVAILABLE)?;
                // A stopped desktop's port can belong to someone else. Neither
                // commands nor the gateway bearer may be disclosed to that listener;
                // only the current desktop can recover this one-request challenge.
                let challenge = Uuid::new_v4().to_string();
                let crypto = Crypto::from_key_bytes(&key).map_err(|_| UNAVAILABLE)?;
                let body = serde_json::to_vec(&(&challenge, request)).map_err(|_| UNAVAILABLE)?;
                let sealed = crypto.encrypt_base64(&body).map_err(|_| UNAVAILABLE)?;
                let response = reqwest::Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .connect_timeout(Duration::from_secs(1))
                    .timeout(WAIT + Duration::from_secs(2))
                    .build()
                    .map_err(|_| UNAVAILABLE)?
                    .post(format!("http://127.0.0.1:{port}{ROUTE}"))
                    .json(&sealed)
                    .send()
                    .await
                    .map_err(|err| {
                        if err.is_timeout() {
                            EXPIRED
                        } else {
                            UNAVAILABLE
                        }
                    })?;
                match response.status() {
                    StatusCode::OK
                        if response.content_length() == Some(challenge.len() as u64)
                            && response.text().await.ok().as_deref()
                                == Some(challenge.as_str()) =>
                    {
                        Ok(())
                    }
                    StatusCode::FORBIDDEN => Err(DENIED.into()),
                    StatusCode::REQUEST_TIMEOUT => Err(EXPIRED.into()),
                    _ => Err(UNAVAILABLE.into()),
                }
            }
        }
    }
}

async fn review(
    manager: &AgentApprovalManager,
    request: ApprovalRequest,
    timeout: Duration,
) -> Result<(), &'static str> {
    match tokio::time::timeout(timeout, manager.gate(request)).await {
        Ok(ApprovalOutcome::Approved) => Ok(()),
        Ok(ApprovalOutcome::Denied(_)) => Err(DENIED),
        Ok(ApprovalOutcome::Unavailable) => Err(UNAVAILABLE),
        Err(_) => Err(EXPIRED),
    }
}

/// Separate from bearer-authenticated MCP tools: the per-launch approval key
/// authenticates the envelope. This endpoint can ask, never resolve or execute.
pub(crate) fn relay_router(
    manager: Arc<AgentApprovalManager>,
    key: &[u8; 32],
) -> anyhow::Result<Router> {
    async fn handle(
        State((manager, crypto)): State<(Arc<AgentApprovalManager>, Arc<Crypto>)>,
        Json(sealed): Json<String>,
    ) -> Result<String, StatusCode> {
        let bytes = crypto
            .decrypt_base64(&sealed)
            .map_err(|_| StatusCode::UNAUTHORIZED)?;
        let (challenge, request): (String, ApprovalRequest) =
            serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
        match review(&manager, request, WAIT).await {
            Ok(()) => Ok(challenge),
            Err(EXPIRED) => Err(StatusCode::REQUEST_TIMEOUT),
            Err(DENIED) => Err(StatusCode::FORBIDDEN),
            Err(_) => Err(StatusCode::SERVICE_UNAVAILABLE),
        }
    }
    Ok(Router::new()
        .route(ROUTE, post(handle))
        .with_state((manager, Arc::new(Crypto::from_key_bytes(key)?))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::ApprovalEvent;

    #[tokio::test]
    async fn cli_review_expires_and_cannot_be_approved_later() {
        let (tx, rx) = std::sync::mpsc::channel();
        let manager = AgentApprovalManager::new(Arc::new(move |event| {
            tx.send(event).unwrap();
        }));
        let request = ApprovalRequest {
            tool: "cli.input".into(),
            command: "printf reviewed".into(),
            session_id: Some("fixture".into()),
            reasons: vec!["test rule".into()],
        };
        assert_eq!(
            review(&manager, request, Duration::from_millis(20)).await,
            Err(EXPIRED)
        );
        let ApprovalEvent::Request(event) = rx.try_recv().unwrap() else {
            panic!("missing review");
        };
        assert!(matches!(rx.try_recv(), Ok(ApprovalEvent::Resolved(r)) if r.id == event.id));
        assert!(manager.status().pending.is_empty());
        assert!(!manager.resolve(&event.id, ApprovalOutcome::Approved, Some(1000)));
    }
}
