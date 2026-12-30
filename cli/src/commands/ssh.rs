//! Open a persistent SSH shell through its owner. Reuse is decided in the
//! service, not from a CLI-side list that another invocation can race.
use std::time::Duration;

use anyhow::{bail, Result};
use vibeshell_core::ipc::IpcMessage;

use crate::{ipc_support, session_alias, terminal};

pub fn connect(server_name: &str, command: &[String], wait: bool, force_new: bool) -> Result<()> {
    if command.is_empty() {
        terminal::require_interactive_terminal()?;
    }
    let request = if force_new {
        IpcMessage::CreateSession {
            server_name: server_name.into(),
        }
    } else {
        IpcMessage::OpenSession {
            server_name: server_name.into(),
        }
    };
    let attempts = if wait { 30 } else { 1 };
    let mut attempt = 1;
    let (session_id, reused) = loop {
        // A transport error is ambiguous, even with --wait. Only retry a
        // connection the service explicitly reported as unsuccessful.
        match ipc_support::send(&request)? {
            IpcMessage::SessionCreated { session_id } => break (session_id, false),
            IpcMessage::SessionReused { session_id } => break (session_id, true),
            IpcMessage::Error { message } if attempt < attempts => {
                let delay = 2u64.pow(attempt.min(4));
                eprintln!(
                    "Connection failed: {message}. Retrying in {delay}s ({attempt}/{attempts})..."
                );
                std::thread::sleep(Duration::from_secs(delay));
                attempt += 1;
            }
            IpcMessage::Error { message } => {
                bail!("Error connecting to server '{server_name}': {message}")
            }
            _ => bail!("Unexpected session response; update the CLI and shared service together."),
        }
    };
    let alias =
        session_alias::register(&session_id, server_name).unwrap_or_else(|_| session_id.clone());
    let action = if reused { "Reusing" } else { "Connected to" };
    eprintln!("{action} server '{server_name}' (session: {session_id}, alias: {alias})");
    if !command.is_empty() {
        return super::session::exec(&session_id, command);
    }
    eprintln!("Press Ctrl+] to detach. Session continues in the background.\r");
    let result = terminal::run_interactive(&session_id);
    eprintln!(
        "\nReattach: {} ssh-session {alias}\nRun a command: {} ssh-session {alias} -- <command>",
        crate::client(),
        crate::client()
    );
    result
}
