//! Recording controls for an isolated desktop, never a service or a different
//! tab's transport. Only completed, privately owned log files can be reviewed.
use crate::{backend::runtime, session::SessionState, storage::Recording, Backend};
use anyhow::{anyhow, ensure, Result};
use chrono::{DateTime, Utc};
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
};
use uuid::Uuid;

pub mod legacy;

pub enum RecordingAction {
    List,
    Start,
    Stop(String),
    View(String),
    Delete(String),
}

pub struct RecordingItem {
    pub id: String,
    pub label: String,
    pub complete: bool,
}

#[derive(Default)]
pub struct RecordingPanel {
    pub active: Option<String>,
    pub items: Vec<RecordingItem>,
    pub output: Option<Vec<u8>>,
    pub error: Option<String>,
}

pub const TRANSCRIPT_BYTES: usize = 256 * 1024;

fn checked_path(root: &Path, row: &Recording) -> Result<PathBuf> {
    let timestamp = DateTime::<Utc>::from_timestamp(row.started_at, 0)
        .ok_or_else(|| anyhow!("Invalid recording time."))?;
    ensure!(
        Uuid::parse_str(&row.session_id).is_ok() && Uuid::parse_str(&row.id).is_ok(),
        "Invalid recording identifier."
    );
    let directory = root.join(&row.session_id);
    let expected = directory.join(format!(
        "{}_{}.log",
        timestamp.format("%Y-%m-%d_%H-%M-%S"),
        row.id,
    ));
    // Never follow a location supplied by a copied/edited database. This
    // includes historical flat logs, whose ownership cannot be established.
    ensure!(
        Path::new(&row.file_path) == expected
            && root.symlink_metadata()?.is_dir()
            && directory.symlink_metadata()?.is_dir()
            && expected.symlink_metadata()?.is_file()
            && expected.canonicalize()?.parent()
                == Some(root.canonicalize()?.join(&row.session_id).as_path()),
        "Recording is not a regular file in the isolated profile."
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            expected.symlink_metadata()?.nlink() == 1,
            "Recording has a second file link."
        );
    }
    Ok(expected)
}

impl Backend {
    pub fn recording_request(
        &self,
        owner: Option<(String, String)>,
        action: RecordingAction,
    ) -> Result<mpsc::Receiver<RecordingPanel>, String> {
        let backend = self.clone();
        let (tx, rx) = mpsc::channel();
        runtime()?.spawn(async move {
            let mut state = RecordingPanel::default();
            let result = backend.recording_operation(owner.as_ref(), action).await;
            match result {
                Ok(output) => state.output = output,
                Err(e) => state.error = Some(e.to_string()),
            }
            // Refresh even on a failed final flush. Do not leave a stale REC
            // indicator that prevents closing a tab after the writer exits.
            if let (Some((id, _)), Some(logger)) = (&owner, backend.sessions.recording_service()) {
                state.active = logger.get_recording_id(id).await;
            }
            match backend
                .database()
                .recording_list(owner.as_ref().map(|(_, s)| s.as_str()))
            {
                Err(error) => {
                    state.error.get_or_insert(error.to_string());
                }
                Ok(rows) => {
                    state.items = rows
                        .into_iter()
                        .map(|row| {
                            let date = DateTime::<Utc>::from_timestamp(row.started_at, 0)
                                .map(|d| d.format("%Y-%m-%d %H:%M:%S UTC").to_string())
                                .unwrap_or_default();
                            let length = row
                                .ended_at
                                .map(|end| {
                                    format!("{}s", end.saturating_sub(row.started_at).max(0))
                                })
                                .unwrap_or_else(|| "active or interrupted".into());
                            RecordingItem {
                                label: format!(
                                    "{date} · {length} · #{}",
                                    row.id.chars().take(8).collect::<String>()
                                ),
                                id: row.id,
                                complete: row.ended_at.is_some(),
                            }
                        })
                        .collect();
                }
            }
            let _ = tx.send(state);
        });
        Ok(rx)
    }

    async fn recording_operation(
        &self,
        owner: Option<&(String, String)>,
        action: RecordingAction,
    ) -> Result<Option<Vec<u8>>> {
        use RecordingAction::*;
        let logger = self
            .sessions
            .recording_service()
            .ok_or_else(|| anyhow!("Recording service unavailable."))?;
        match action {
            List => (),
            Start | Stop(_) => {
                let (id, server) = owner.ok_or_else(|| anyhow!("Choose an SSH session."))?;
                let session = self
                    .sessions
                    .get(id)
                    .await
                    .ok_or_else(|| anyhow!("SSH session has closed."))?;
                ensure!(
                    &session.server_id == server
                        && session.get_state().await == SessionState::Connected,
                    "This SSH session is no longer connected to this profile."
                );
                if let Stop(recording) = action {
                    ensure!(
                        logger.get_recording_id(id).await.as_ref() == Some(&recording),
                        "Recording changed. Review the current session again."
                    );
                    logger.stop_recording(&recording).await?;
                } else {
                    let recording = logger.start_recording(session.clone(), server).await?;
                    if self.sessions.get(id).await.is_none()
                        || session.get_state().await != SessionState::Connected
                    {
                        let _ = logger.stop_recording(&recording).await;
                        anyhow::bail!("SSH session ended during recording setup.");
                    }
                }
            }
            View(ref id) | Delete(ref id) => {
                let row = self
                    .database()
                    .recording_get(id)?
                    .ok_or_else(|| anyhow!("Recording no longer exists."))?;
                ensure!(
                    owner.is_none_or(|(_, server)| *server == row.server_id)
                        && row.ended_at.is_some(),
                    "Choose a completed recording in this profile."
                );
                let path = checked_path(logger.directory(), &row)?;
                if matches!(action, Delete(_)) {
                    tokio::fs::remove_file(&path).await?;
                    self.database().recording_delete(id)?;
                } else {
                    use tokio::io::AsyncReadExt;
                    let mut bytes = Vec::new();
                    tokio::fs::File::open(&path)
                        .await?
                        .take(TRANSCRIPT_BYTES as u64 + 1)
                        .read_to_end(&mut bytes)
                        .await?;
                    return Ok(Some(bytes));
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;
    use std::{fs, sync::Arc};
    use tokio::sync::{broadcast, mpsc};

    fn session(capacity: usize) -> Arc<Session> {
        Arc::new(Session::new(
            "qa".into(),
            "Test server".into(),
            mpsc::channel(8).0,
            broadcast::channel(capacity).0,
        ))
    }

    #[tokio::test]
    async fn stop_flushes_pending_output_and_restart_does_not_truncate_or_cross_profiles() {
        let temp = tempfile::tempdir().unwrap();
        let backend = Backend::open_at(temp.path()).unwrap();
        let logger = backend.sessions.recording_service().unwrap();
        let channel = session(256);
        assert!(logger
            .start_recording(channel.clone(), "other")
            .await
            .is_err());
        let first = logger.start_recording(channel.clone(), "qa").await.unwrap();
        assert!(logger.start_recording(channel.clone(), "qa").await.is_err());
        let expected = (0..128)
            .map(|i| format!("line {i}\r\n"))
            .collect::<String>();
        for line in expected.split_inclusive('\n') {
            channel
                .output_sender()
                .send(line.as_bytes().to_vec())
                .unwrap();
        }
        logger.stop_recording(&first).await.unwrap();
        let second = logger.start_recording(channel.clone(), "qa").await.unwrap();
        channel.output_sender().send(b"new".to_vec()).unwrap();
        logger.stop_for_session(&channel.id).await;
        let row = backend.database().recording_get(&first).unwrap().unwrap();
        let second_row = backend.database().recording_get(&second).unwrap().unwrap();
        assert!(row.ended_at.is_some() && second_row.ended_at.is_some());
        assert_ne!(row.file_path, second_row.file_path);
        assert_eq!(fs::read_to_string(&row.file_path).unwrap(), expected);
        assert_eq!(fs::read(&second_row.file_path).unwrap(), b"new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&row.file_path).unwrap().permissions().mode() & 0o077,
                0
            );
        }
        let other = Some((channel.id.clone(), "other".to_string()));
        assert!(backend
            .recording_operation(other.as_ref(), RecordingAction::View(first.clone()))
            .await
            .is_err());
        assert!(backend
            .recording_operation(other.as_ref(), RecordingAction::Delete(first.clone()))
            .await
            .is_err());
        assert_eq!(
            backend
                .recording_operation(None, RecordingAction::View(first.clone()))
                .await
                .unwrap()
                .unwrap(),
            expected.as_bytes()
        );
        let mut mismatched = row;
        mismatched.file_path = second_row.file_path;
        assert!(checked_path(logger.directory(), &mismatched).is_err());
        backend
            .recording_operation(None, RecordingAction::Delete(first.clone()))
            .await
            .unwrap();
        assert!(backend.database().recording_get(&first).unwrap().is_none());
        assert_eq!(fs::read(mismatched.file_path).unwrap(), b"new");
    }

    #[tokio::test]
    async fn skipped_frames_do_not_publish_a_complete_log() {
        let temp = tempfile::tempdir().unwrap();
        let backend = Backend::open_at(temp.path()).unwrap();
        let logger = backend.sessions.recording_service().unwrap();
        let channel = session(2);
        let id = logger.start_recording(channel.clone(), "qa").await.unwrap();
        for _ in 0..8 {
            channel.output_sender().send(vec![1]).unwrap();
        }
        assert!(logger.stop_recording(&id).await.is_err());
        assert!(!logger.is_recording(&channel.id).await);
        assert!(backend
            .database()
            .recording_get(&id)
            .unwrap()
            .unwrap()
            .ended_at
            .is_none());
        assert!(backend
            .recording_operation(None, RecordingAction::View(id))
            .await
            .is_err());
    }
}
