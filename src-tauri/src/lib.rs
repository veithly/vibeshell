#[cfg(test)]
mod acl_tests;
pub mod cloud_sync;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod coding_agent;
pub mod commands;
pub mod dbconn;
pub mod install;
pub mod ipc;
pub mod local_shell;
pub mod logging;
pub mod mcp;
pub mod network;
pub mod platform;
pub mod plugins;
pub mod remote_tools;
pub mod replay;
pub mod services;
pub mod session;
pub mod sftp;
pub mod ssh;
pub mod ssh_import;
pub mod storage;
pub mod teleport;
pub mod tunnel;

use std::sync::Arc;

pub use ipc::{IpcServer, IpcServerRunError};
pub use mcp::{AgentGateway, AgentGatewayStatus, McpServer};
pub use session::SessionManager;
pub use storage::Database;

use commands::{
    add_group,
    add_server,
    // Agent command guard
    cancel_agent_auto_approve,
    clear_fingerprints,
    cloud_sync_create_vault,
    cloud_sync_export_file,
    cloud_sync_import_file,
    cloud_sync_join_vault,
    cloud_sync_lock,
    cloud_sync_now,
    cloud_sync_status,
    coding_agent_launch,
    coding_agent_list,
    coding_agent_workspace_diff,
    coding_agent_workspace_status,
    db_connection_columns,
    db_connection_databases,
    db_connection_delete,
    db_connection_list,
    db_connection_probe,
    db_connection_query,
    db_connection_save,
    db_connection_tables,
    db_connection_test,
    db_session_detect,
    delete_fingerprint,
    delete_fingerprint_by_id,
    delete_group,
    delete_recording,
    delete_server,
    detect_ai_tools,
    get_agent_guard_config,
    get_agent_guard_status,
    get_app_version,
    get_credential,
    // Fingerprint commands
    get_fingerprint,
    get_groups,
    get_runtime_capabilities,
    get_server_status,
    get_servers,
    get_session_recording_id,
    history_clear,
    history_delete,
    history_list,
    history_record,
    history_set_favorite,
    install_to_tool,
    is_session_recording,
    list_fingerprints,
    list_recordings,
    load_settings,
    local_shell_attach,
    local_shell_create,
    local_shell_detach,
    local_shell_get_default,
    local_shell_kill,
    local_shell_kill_all,
    local_shell_list_sessions,
    // Local shell commands
    local_shell_list_shells,
    local_shell_resize,
    local_shell_send_bytes,
    local_shell_send_input,
    open_external_url,
    pick_directory_for_upload,
    pick_download_directory,
    pick_files_for_upload,
    // Dialog commands
    pick_ssh_key_file,
    pick_workspace_directory,
    plugin_execute,
    plugin_export,
    plugin_import,
    plugin_install,
    plugin_list,
    plugin_set_enabled,
    plugin_uninstall,
    plugin_update_settings,
    probe_host_key,
    read_ssh_key_file,
    resolve_agent_approval,
    save_credential,
    save_fingerprint,
    save_settings,
    session_attach,
    session_connect,
    session_create,
    session_detach,
    session_exec_command,
    session_kill,
    session_list,
    session_resize,
    session_send_bytes,
    session_send_input,
    set_agent_guard_config,
    sftp_compress,
    sftp_delete,
    sftp_download_file,
    sftp_extract,
    sftp_get_upload_ignore_config,
    // SFTP commands
    sftp_init,
    sftp_list_dir,
    sftp_mkdir,
    sftp_pwd,
    sftp_read_file,
    sftp_rename,
    sftp_save_upload_ignore_config,
    sftp_upload_directory,
    sftp_upload_file,
    sftp_write_file,
    snippet_add,
    snippet_delete,
    // Snippet commands
    snippet_list,
    snippet_search,
    snippet_update,
    // Logging/recording commands
    start_recording,
    stop_recording,
    tunnel_config_add,
    tunnel_config_delete,
    // Tunnel commands
    tunnel_config_list,
    tunnel_config_update,
    tunnel_list_active,
    tunnel_start,
    tunnel_stop,
    tunnel_stop_all_for_session,
    uninstall_from_tool,
    update_server,
    verify_fingerprint,
    FingerprintState,
    SessionAccessMode,
    SessionAccessState,
    SftpState,
};

use cloud_sync::CloudSyncManager;
use local_shell::LocalShellManager;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tauri::Emitter;
use tauri::Manager;

/// Returns the current version of VibeShell
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Open developer tools (F12)
#[tauri::command]
fn open_devtools(webview: tauri::WebviewWindow) {
    webview.open_devtools();
}

#[tauri::command]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn get_agent_gateway_status(gateway: tauri::State<'_, AgentGateway>) -> AgentGatewayStatus {
    gateway.status()
}

#[tauri::command]
#[cfg(any(target_os = "android", target_os = "ios"))]
fn get_agent_gateway_status() -> AgentGatewayStatus {
    AgentGatewayStatus {
        configured_port: 0,
        error: None,
        running: false,
        endpoint: None,
        manifest_path: String::new(),
        pid: None,
        protocol_version: String::new(),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Initialize logging with RUST_LOG environment variable support
    // Set RUST_LOG=debug or RUST_LOG=vibeshell=debug for detailed logs
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    log::info!("[VibeShell] Starting application v{}", version());

    let builder =
        tauri::Builder::default().manage(commands::local_files::PendingOpenFiles::default());

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let builder = builder
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            commands::local_files::queue_file_arguments(app, args, std::path::Path::new(&cwd));
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build());

    builder
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_fs::init())
        .on_window_event(|window, event| {
            if window.label() != "main" && !window.label().starts_with("detach-") {
                return;
            }
            if matches!(event, tauri::WindowEvent::Destroyed) {
                platform::forget_window(window);
                if let Some(access) = window.try_state::<Arc<SessionAccessState>>() {
                    access.close_window_outputs(window.label());
                }
            }
            #[cfg(target_os = "macos")]
            if matches!(
                event,
                tauri::WindowEvent::Resized(_) | tauri::WindowEvent::ScaleFactorChanged { .. }
            ) {
                platform::update_macos_shape(window);
            }
            #[cfg(target_os = "windows")]
            if matches!(
                event,
                tauri::WindowEvent::Resized(_) | tauri::WindowEvent::ScaleFactorChanged { .. }
            ) {
                platform::update_windows_shape(window);
            }
        })
        .setup(|app| {
            platform::configure_native_glass(app);

            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            commands::local_files::install_workspace_menu(app)?;
            if let Ok(cwd) = std::env::current_dir() {
                commands::local_files::queue_file_arguments(app.handle(), std::env::args(), &cwd);
            }
            let app_data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&app_data_dir)?;

            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            let primary_install = app.config().identifier == platform::APP_BUNDLE_IDENTIFIER;
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if primary_install {
                platform::copy_legacy_app_data(&app_data_dir)?;
            }

            let database = Arc::new(Database::new_at(platform::database_path(&app_data_dir))?);
            network::initialize(database.clone());
            let session_manager = Arc::new(SessionManager::new(database.clone()));
            let sftp_state = Arc::new(SftpState::new());
            let fingerprint_state =
                FingerprintState::new_at(platform::fingerprint_path(&app_data_dir))
                    .map_err(std::io::Error::other)?;
            // SSH host-key (TOFU) verification: every connect path in the
            // session manager checks the server key against the SAME store
            // the fingerprint UI commands use (one shared instance, no stale
            // reads between the approval dialog saving a key and the
            // subsequent connect consulting it).
            session_manager.set_fingerprint_store(fingerprint_state.store.clone());
            let local_shell_manager = Arc::new(LocalShellManager::new());
            let tunnel_manager = Arc::new(tunnel::TunnelManager::new());
            let session_logger = Arc::new(logging::SessionLogger::new(database.clone()));

            // Backend lifecycle closure: every teardown path in SessionManager
            // (kill, kill_all, delete_server via kill_by_server_id, reaper)
            // also stops the dying session's tunnels and recording, which only
            // the frontend used to remember.
            session_manager.set_tunnel_manager(tunnel_manager.clone());
            session_manager.set_session_logger(session_logger.clone());

            // Session reaper: only the CLI IPC loop called
            // reap_inactive_sessions and that loop never runs in the GUI, so
            // idle detached sessions lived forever. Same cadence and idle TTL
            // as ipc/socket.rs.
            {
                const SESSION_REAPER_INTERVAL: std::time::Duration =
                    std::time::Duration::from_secs(60);
                const SESSION_IDLE_TTL: std::time::Duration =
                    std::time::Duration::from_secs(30 * 60);

                let reaper = session_manager.clone();
                tauri::async_runtime::spawn(async move {
                    let mut interval = tokio::time::interval(SESSION_REAPER_INTERVAL);
                    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

                    loop {
                        interval.tick().await;
                        if let Err(err) = reaper.reap_inactive_sessions(SESSION_IDLE_TTL).await {
                            log::warn!("[SessionManager] Session reaper failed: {}", err);
                        }
                    }
                });
            }

            let session_access_state = Arc::new(SessionAccessState::new(SessionAccessMode::Local));
            session_access_state.bind_manager(&session_manager);
            let _ = session_manager
                .local_shell_manager
                .set(local_shell_manager.clone());
            let cloud_sync_manager = Arc::new(CloudSyncManager::new(database.clone())?);
            let agent_input_tracker = session_manager.agent_input_tracker.clone();

            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            {
                let activity_handle = app.handle().clone();
                let activity_emitter = Arc::new(move |event| {
                    let _ = activity_handle.emit("agent-gateway-activity", event);
                });

                let terminal_handle = app.handle().clone();
                let terminal_input_emitter = Arc::new(move |event| {
                    let _ = terminal_handle.emit("agent-terminal-input", event);
                });

                let persisted_auto_approve_until = database
                    .get_setting(mcp::approval::AUTO_APPROVE_UNTIL_KEY)?
                    .and_then(|value| value.parse::<i64>().ok());
                let approval_handle = app.handle().clone();
                let approval_manager =
                    Arc::new(mcp::AgentApprovalManager::with_auto_approve_until(
                        Arc::new(move |event| match event {
                            mcp::ApprovalEvent::Request(request) => {
                                if approval_handle
                                    .emit_to("main", "agent-approval-request", request)
                                    .is_err()
                                {
                                    log::warn!("Could not deliver command approval event to main");
                                }
                                if let Some(window) = approval_handle.get_webview_window("main") {
                                    let _ = window.show();
                                    let _ = window.unminimize();
                                    let _ = window.set_focus();
                                    if !window.is_focused().unwrap_or(false) {
                                        // Windows can decline foreground activation from a CLI
                                        // process. Raise the review without pinning the app or
                                        // changing an existing always-on-top preference.
                                        #[cfg(target_os = "windows")]
                                        if matches!(window.is_always_on_top(), Ok(false))
                                            && window.set_always_on_top(true).is_ok()
                                        {
                                            let _ = window.set_always_on_top(false);
                                        }
                                        let _ = window.request_user_attention(Some(
                                            tauri::UserAttentionType::Critical,
                                        ));
                                    }
                                }
                            }
                            mcp::ApprovalEvent::Resolved(resolved) => {
                                let _ = approval_handle.emit("agent-approval-resolved", resolved);
                            }
                            mcp::ApprovalEvent::State(state) => {
                                let _ = approval_handle.emit("agent-approval-state", state);
                            }
                        }),
                        persisted_auto_approve_until,
                    ));

                if primary_install {
                    // Never replace a daemon's live sessions. It discovers our approval
                    // gateway on demand; a GUI-owned service can use the manager directly.
                    if ipc::IpcClient::is_server_running() {
                        session_access_state.set_mode(SessionAccessMode::Remote);
                    } else {
                        let db = database.clone();
                        let manager = session_manager.clone();
                        let access = session_access_state.clone();
                        let approvals = approval_manager.clone();
                        std::thread::spawn(move || {
                            let server =
                                IpcServer::new(db, manager).with_desktop_approvals(approvals);
                            if let Err(error) = server.run() {
                                if ipc::IpcClient::is_server_running() {
                                    access.set_mode(SessionAccessMode::Remote);
                                } else {
                                    log::error!("Could not start shared CLI service: {error}");
                                }
                            }
                        });
                    }
                }
                let gateway = if primary_install {
                    AgentGateway::start(
                        database.clone(),
                        session_manager.clone(),
                        activity_emitter,
                        terminal_input_emitter,
                        approval_manager.clone(),
                        agent_input_tracker.clone(),
                    )
                } else {
                    // Alternate bundle identifiers must not replace the normal
                    // application's CLI/agent discovery manifest during UI QA.
                    AgentGateway::start_at_path(
                        database.clone(),
                        session_manager.clone(),
                        activity_emitter,
                        terminal_input_emitter,
                        approval_manager.clone(),
                        agent_input_tracker.clone(),
                        app_data_dir.join("agent-gateway.json"),
                    )
                }?;
                app.manage(gateway);
                app.manage(approval_manager);
            }

            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if primary_install && std::env::var_os("VIBESHELL_SKIP_SKILL_AUTO_INSTALL").is_none() {
                std::thread::spawn(|| {
                    if let Err(error) = crate::install::install_bundled_cli_for_user() {
                        log::warn!("[Install] Could not install native CLI: {}", error);
                    }
                    for result in crate::install::install_to_all() {
                        if !result.success {
                            log::warn!(
                                "[Install] Could not install VibeShell skill for {}: {}",
                                result.tool.name,
                                result.error.unwrap_or_else(|| "unknown error".to_string())
                            );
                        }
                    }
                });
            }

            app.manage(database);
            app.manage(agent_input_tracker);
            app.manage(session_manager);
            app.manage(sftp_state);
            app.manage(fingerprint_state);
            app.manage(local_shell_manager);
            app.manage(tunnel_manager);
            app.manage(session_logger);
            app.manage(session_access_state);
            app.manage(cloud_sync_manager);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::history::agent_activity_list,
            open_devtools,
            commands::workspace_window::workspace_pointer_state,
            commands::workspace_window::workspace_configure_native_glass,
            commands::workspace_window::workspace_exit,
            commands::workspace_window::workspace_save_handler_ready,
            open_external_url,
            get_app_version,
            get_runtime_capabilities,
            get_agent_gateway_status,
            commands::container::container_list,
            commands::container::container_open,
            commands::settings::get_gateway_port,
            commands::settings::set_gateway_port,
            commands::network::get_network_proxy,
            commands::network::set_network_proxy,
            commands::network::network_request,
            commands::network::network_cancel,
            commands::network::network_check_update,
            // Agent command guard
            cancel_agent_auto_approve,
            get_agent_guard_config,
            get_agent_guard_status,
            resolve_agent_approval,
            set_agent_guard_config,
            // End-to-end encrypted cloud sync
            cloud_sync_create_vault,
            cloud_sync_export_file,
            cloud_sync_import_file,
            cloud_sync_join_vault,
            cloud_sync_lock,
            cloud_sync_status,
            cloud_sync_now,
            // Coding agents launched inside VibeShell PTYs
            coding_agent_list,
            coding_agent_launch,
            coding_agent_workspace_status,
            coding_agent_workspace_diff,
            db_connection_list,
            db_connection_save,
            db_connection_delete,
            db_connection_test,
            db_connection_probe,
            db_connection_databases,
            db_connection_tables,
            db_connection_columns,
            db_connection_query,
            db_session_detect,
            // Plugin marketplace commands
            plugin_list,
            plugin_install,
            plugin_import,
            plugin_export,
            plugin_uninstall,
            plugin_set_enabled,
            plugin_update_settings,
            plugin_execute,
            // Session commands
            session_list,
            session_create,
            session_connect,
            session_kill,
            session_send_input,
            session_send_bytes,
            session_resize,
            session_attach,
            session_detach,
            session_exec_command,
            get_server_status,
            // Settings persistence (SQLite settings table)
            load_settings,
            save_settings,
            // AI tool installation commands
            detect_ai_tools,
            install_to_tool,
            uninstall_from_tool,
            // Server management commands
            get_servers,
            add_server,
            update_server,
            delete_server,
            get_groups,
            add_group,
            delete_group,
            // Credential commands
            save_credential,
            get_credential,
            // Dialog commands
            pick_ssh_key_file,
            pick_files_for_upload,
            pick_directory_for_upload,
            pick_download_directory,
            pick_workspace_directory,
            read_ssh_key_file,
            // SFTP commands
            sftp_init,
            sftp_list_dir,
            sftp_download_file,
            sftp_upload_file,
            sftp_upload_directory,
            sftp_mkdir,
            sftp_delete,
            sftp_rename,
            sftp_pwd,
            sftp_read_file,
            sftp_write_file,
            commands::local_files::pick_local_files,
            commands::local_files::local_file_stat,
            commands::local_files::local_file_read,
            commands::local_files::local_file_write,
            commands::local_files::take_pending_open_files,
            commands::local_files::export_theme_css,
            sftp_compress,
            sftp_extract,
            sftp_get_upload_ignore_config,
            sftp_save_upload_ignore_config,
            // Fingerprint commands
            get_fingerprint,
            save_fingerprint,
            delete_fingerprint,
            delete_fingerprint_by_id,
            list_fingerprints,
            verify_fingerprint,
            clear_fingerprints,
            probe_host_key,
            // Local shell commands
            local_shell_list_shells,
            local_shell_get_default,
            local_shell_list_sessions,
            local_shell_create,
            local_shell_send_input,
            local_shell_send_bytes,
            local_shell_resize,
            local_shell_attach,
            local_shell_detach,
            local_shell_kill,
            local_shell_kill_all,
            // Snippet commands
            snippet_list,
            snippet_add,
            snippet_update,
            snippet_delete,
            snippet_search,
            // Command history commands
            history_list,
            history_record,
            history_set_favorite,
            history_delete,
            history_clear,
            // Tunnel commands
            tunnel_config_list,
            tunnel_config_add,
            tunnel_config_update,
            tunnel_config_delete,
            tunnel_start,
            tunnel_stop,
            tunnel_list_active,
            tunnel_stop_all_for_session,
            // Recording/logging commands
            start_recording,
            stop_recording,
            list_recordings,
            is_session_recording,
            get_session_recording_id,
            delete_recording,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { ref urls } = event {
                commands::local_files::queue_open_files(
                    app,
                    urls.iter().filter_map(|url| url.to_file_path().ok()),
                );
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                }
            }
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if let tauri::RunEvent::ExitRequested {
                code: None, api, ..
            } = event
            {
                if commands::workspace_window::save_handler_ready()
                    && app.get_webview_window("main").is_some()
                {
                    // The frontend flushes all windows, then workspace_exit uses code Some(0).
                    api.prevent_exit();
                    let _ = app.emit_to("main", "vibeshell://save-and-quit", ());
                }
            }
        });
}
