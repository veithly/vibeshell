use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use chrono::Utc;
use directories::ProjectDirs;
use log::{error, info, warn};
use tokio::io::AsyncWriteExt;
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::session::Session;
use crate::storage::models::{Recording, SyncStatus};
use crate::storage::Database;

struct LoggerHandle {
    // Kept through the final database update, including while stop drains.
    _capture_lock: Option<std::fs::File>,
    recording_id: String,
    session_id: String,
    /// Signaling this sender tells the writer task to flush and exit cleanly
    /// instead of being aborted mid-write.
    shutdown: tokio::sync::oneshot::Sender<()>,
    writer: tokio::task::JoinHandle<Result<()>>,
}

pub struct SessionLogger {
    active_loggers: Arc<RwLock<HashMap<String, LoggerHandle>>>,
    log_dir: PathBuf,
    database: Arc<Database>,
}

impl SessionLogger {
    pub fn new(database: Arc<Database>) -> Self {
        let log_dir = ProjectDirs::from("com", "vibeshell", "VibeShell")
            .map(|dirs| dirs.data_dir().join("recordings"))
            .unwrap_or_else(|| PathBuf::from("recordings"));

        Self::new_at(database, log_dir)
    }

    pub fn new_at(database: Arc<Database>, log_dir: PathBuf) -> Self {
        info!("[SessionLogger] Log directory: {:?}", log_dir);

        Self {
            active_loggers: Arc::new(RwLock::new(HashMap::new())),
            log_dir,
            database,
        }
    }

    pub fn directory(&self) -> &std::path::Path {
        &self.log_dir
    }

    /// Start recording a session's terminal output
    pub async fn start_recording(&self, session: Arc<Session>, server_id: &str) -> Result<String> {
        self.start(session, server_id, false).await
    }

    /// Native profiles can safely discard interrupted logs after a crash.
    /// Older writers do not take locks, so give this format a distinct suffix.
    pub async fn start_locked_recording(
        &self,
        session: Arc<Session>,
        server_id: &str,
    ) -> Result<String> {
        self.start(session, server_id, true).await
    }

    async fn start(
        &self,
        session: Arc<Session>,
        server_id: &str,
        lock_capture: bool,
    ) -> Result<String> {
        anyhow::ensure!(session.server_id == server_id, "Recording profile changed.");
        self.capture(session.id.clone(), server_id, lock_capture, || {
            session.subscribe()
        })
        .await
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub(crate) async fn start_locked_local_recording(
        &self,
        session: &crate::local_shell::LocalShellSession,
        server_id: &str,
    ) -> Result<String> {
        self.capture(session.id.clone(), server_id, true, || session.subscribe())
            .await
    }

    async fn capture(
        &self,
        session_id: String,
        server_id: &str,
        lock_capture: bool,
        subscribe: impl FnOnce() -> tokio::sync::broadcast::Receiver<Vec<u8>>,
    ) -> Result<String> {
        // Reserve the session until opening the file and installing the writer
        // have both completed. A simultaneous start/stop must not race setup.
        let mut loggers = self.active_loggers.write().await;
        anyhow::ensure!(
            !loggers.values().any(|h| h.session_id == session_id),
            "Session {} is already being recorded",
            session_id
        );
        anyhow::ensure!(Uuid::parse_str(&session_id).is_ok(), "Invalid session ID.");
        tokio::fs::create_dir_all(&self.log_dir).await?;
        anyhow::ensure!(
            tokio::fs::symlink_metadata(&self.log_dir).await?.is_dir(),
            "Recording root is not a directory"
        );

        // Create directory for this session's recordings
        let session_dir = self.log_dir.join(&session_id);
        tokio::fs::create_dir_all(&session_dir).await?;
        anyhow::ensure!(
            tokio::fs::symlink_metadata(&session_dir).await?.is_dir(),
            "Recording folder is not a directory"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&session_dir, std::fs::Permissions::from_mode(0o700))?;
        }

        // Generate file path
        let now = Utc::now();
        // Stopping and restarting in one second must not overwrite a previous log.
        let recording_id = Uuid::new_v4().to_string();
        let suffix = if lock_capture { ".capture.log" } else { ".log" };
        let filename = format!("{}_{recording_id}{suffix}", now.format("%Y-%m-%d_%H-%M-%S"));
        let file_path = session_dir.join(&filename);
        let file_path_str = file_path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("Invalid recording directory"))?
            .to_string();
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let file = options.open(&file_path).await?;
        let (file, capture_lock) = if lock_capture {
            let writer = file.into_std().await;
            let guard = match writer
                .try_lock()
                .map_err(std::io::Error::from)
                .and_then(|_| writer.try_clone())
            {
                Ok(guard) => guard,
                Err(error) => {
                    drop(writer);
                    let _ = tokio::fs::remove_file(&file_path).await;
                    return Err(error.into());
                }
            };
            (tokio::fs::File::from_std(writer), Some(guard))
        } else {
            (file, None)
        };

        // Only report a recording after its private output file exists.
        let mut recording = Recording {
            id: recording_id.clone(),
            session_id: session_id.clone(),
            server_id: server_id.to_string(),
            started_at: now.timestamp(),
            ended_at: None,
            file_path: file_path_str.clone(),
            sync_status: SyncStatus::Local,
        };

        if let Err(error) = self.database.recording_add(&mut recording) {
            drop(file);
            let _ = tokio::fs::remove_file(&file_path).await;
            return Err(error);
        }

        // Subscribe to session output
        let mut receiver = subscribe();

        // Spawn the logging task
        let rec_id = recording_id.clone();
        let fp = file_path.clone();
        // Shutdown signal: stop_recording sends on this so the writer can
        // flush its BufWriter before exiting instead of being aborted.
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let writer = tokio::spawn(async move {
            let mut incomplete = false;
            let mut writer = tokio::io::BufWriter::new(file);
            let mut flush_interval = tokio::time::interval(std::time::Duration::from_secs(5));

            info!("[SessionLogger] Started recording {} to {:?}", rec_id, fp);

            loop {
                tokio::select! {
                    biased;
                    _ = &mut shutdown_rx => {
                        // Drain just the pending messages, not an unbounded feed.
                        for _ in 0..receiver.len() {
                            match receiver.try_recv() {
                                Ok(data) => writer.write_all(&data).await?,
                                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {
                                    incomplete = true;
                                }
                                Err(_) => break,
                            }
                        }
                        break;
                    }
                    result = receiver.recv() => {
                        match result {
                            Ok(data) => {
                                writer.write_all(&data).await?;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                info!("[SessionLogger] Channel closed for {}", rec_id);
                                break;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                                incomplete = true;
                                warn!("[SessionLogger] Lagged {} messages for {}", n, rec_id);
                            }
                        }
                    }
                    _ = flush_interval.tick() => {
                        writer.flush().await?;
                    }
                }
            }

            // Final flush
            writer.flush().await?;
            anyhow::ensure!(
                !incomplete,
                "Recording may be incomplete: some output was skipped."
            );
            info!("[SessionLogger] Finished recording {}", rec_id);
            Ok(())
        });

        // Store the handle
        loggers.insert(
            recording_id.clone(),
            LoggerHandle {
                _capture_lock: capture_lock,
                recording_id: recording_id.clone(),
                session_id,
                shutdown: shutdown_tx,
                writer,
            },
        );

        info!(
            "[SessionLogger] Recording {} started for file {:?}",
            recording_id, file_path
        );
        Ok(recording_id)
    }

    async fn finish(&self, handle: LoggerHandle) -> Result<()> {
        let _ = handle.shutdown.send(());
        // Do not expose an ended recording until the writer actually flushed.
        // On I/O failure keep the row without ended_at as an interrupted log.
        handle.writer.await??;
        self.database
            .recording_update_ended(&handle.recording_id, Utc::now().timestamp())?;
        Ok(())
    }

    /// Stop an active recording
    pub async fn stop_recording(&self, recording_id: &str) -> Result<()> {
        let handle = self
            .active_loggers
            .write()
            .await
            .remove(recording_id)
            .ok_or_else(|| anyhow::anyhow!("Recording {} not found", recording_id))?;
        self.finish(handle).await
    }

    /// Check if a session is being recorded
    pub async fn is_recording(&self, session_id: &str) -> bool {
        let loggers = self.active_loggers.read().await;
        loggers.values().any(|h| h.session_id == session_id)
    }

    /// Get the recording ID for a session
    pub async fn get_recording_id(&self, session_id: &str) -> Option<String> {
        let loggers = self.active_loggers.read().await;
        loggers
            .values()
            .find(|h| h.session_id == session_id)
            .map(|h| h.recording_id.clone())
    }

    /// Stop all active recordings
    pub async fn stop_all(&self) {
        let pending: Vec<_> = self
            .active_loggers
            .write()
            .await
            .drain()
            .map(|(_, h)| h)
            .collect();
        for handle in pending {
            if let Err(error) = self.finish(handle).await {
                error!("[SessionLogger] Failed to finish recording: {error}");
            }
        }
    }

    /// Stop all recordings for a specific session
    pub async fn stop_for_session(&self, session_id: &str) {
        if let Some(id) = self.get_recording_id(session_id).await {
            if let Err(error) = self.stop_recording(&id).await {
                error!("[SessionLogger] Failed to finish recording: {error}");
            }
        }
    }
}
