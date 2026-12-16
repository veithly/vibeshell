//! Platform-independent VibeShell services for the native desktop shell.
//!
//! Keep one implementation of storage, host-key verification, command guards
//! and SSH transports shared with the CLI and existing desktop application.
//! In particular, this crate has no Tauri, webview or plugin runtime dependency.

#[path = "../../../src-tauri/src/cloud_sync/mod.rs"]
pub mod cloud_sync;
#[path = "../../../src-tauri/src/coding_agent/mod.rs"]
pub mod coding_agent;
#[path = "../../../src-tauri/src/dbconn/mod.rs"]
pub mod dbconn;
#[path = "../../../src-tauri/src/install/mod.rs"]
pub mod install;
#[path = "../../../src-tauri/src/ipc/mod.rs"]
pub mod ipc;
#[path = "../../../src-tauri/src/local_shell/mod.rs"]
pub mod local_shell;
#[path = "../../../src-tauri/src/logging/mod.rs"]
pub mod logging;
#[path = "../../../src-tauri/src/mcp/mod.rs"]
pub mod mcp;
#[path = "../../../src-tauri/src/network/mod.rs"]
pub mod network;
#[path = "../../../src-tauri/src/platform/app_data.rs"]
pub mod platform;
#[path = "../../../src-tauri/src/plugins/mod.rs"]
pub mod plugins;
#[path = "../../../src-tauri/src/remote_tools.rs"]
pub mod remote_tools;
#[path = "../../../src-tauri/src/replay.rs"]
pub mod replay;
#[path = "../../../src-tauri/src/session/mod.rs"]
pub mod session;
#[path = "../../../src-tauri/src/sftp/mod.rs"]
pub mod sftp;
#[path = "../../../src-tauri/src/ssh/mod.rs"]
pub mod ssh;
#[path = "../../../src-tauri/src/ssh_import/mod.rs"]
pub mod ssh_import;
#[path = "../../../src-tauri/src/storage/mod.rs"]
pub mod storage;
#[path = "../../../src-tauri/src/teleport/mod.rs"]
pub mod teleport;
#[path = "../../../src-tauri/src/tunnel/mod.rs"]
pub mod tunnel;

pub use ipc::{IpcServer, IpcServerRunError};
pub use mcp::{AgentGateway, AgentGatewayStatus, McpServer};
pub use session::SessionManager;
pub use storage::Database;

#[path = "../../../src-tauri/src/services/mod.rs"]
pub mod services;
pub use services::server::AddServerSpec;

mod backend;
pub use backend::{Backend, BackendEvent, Profile, Target, Terminal};

mod files;
mod local_files;
mod recordings;
pub use recordings::legacy as legacy_recordings;
mod tunnel_panel;
pub use files::{Sftp, SftpCommand, SftpEntry, SftpResponse, Transfer};
pub use recordings::{RecordingAction, RecordingPanel, TRANSCRIPT_BYTES};
pub use tunnel_panel::{TunnelAction, TunnelSnapshot};

#[cfg(any(test, feature = "loopback-fixture"))]
mod loopback;
#[cfg(feature = "loopback-fixture")]
pub use loopback::SshFixture;

mod plugin_panel;
pub use plugin_panel::{PluginChange, PluginReview};

pub mod profile_import;
pub mod ui_preferences_import;

pub mod profile_edit;

pub mod bridge;

mod db_profiles;
pub use db_profiles::{DatabaseCredential, DatabaseProfile, DatabaseProfileInput};
