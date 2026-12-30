//! A new container PTY belongs to the request until the window adopts it.
//! A closed picker, removed parent or failed tab attachment releases only the
//! new channel, never the shared SSH connection.
use crate::{
    backend::runtime,
    network,
    session::{
        container::{ContainerInfo, ContainerOpenRequest},
        SessionInfo, SessionState,
    },
    Backend,
};
use std::time::Duration;

pub struct OpenedContainer {
    owner: Option<Backend>,
    info: SessionInfo,
}

impl OpenedContainer {
    pub fn info(&self) -> &SessionInfo {
        &self.info
    }
    pub fn adopted(mut self) {
        self.owner = None;
    }
}

impl Drop for OpenedContainer {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.take() {
            let id = self.info.id.clone();
            // The runtime is process-wide and initialized before this lease.
            if let Ok(rt) = runtime() {
                rt.spawn(async move {
                    let _ = owner.sessions.kill(&id).await;
                });
            }
        }
    }
}

impl Backend {
    /// Blocking adapters for GPUI background workers, not the render thread.
    pub fn containers(&self, parent: &str) -> Result<Vec<ContainerInfo>, String> {
        let mut list = runtime()?.block_on(network::with_database(self.db.clone(), async {
            let session = self
                .sessions
                .get(parent)
                .await
                .ok_or("The parent session ended.")?;
            if session.get_ssh_client().await.is_none() {
                return Err("Choose a native SSH host to open a container terminal.".to_owned());
            }
            self.sessions
                .list_containers(parent)
                .await
                .map_err(|e| e.to_string())
        }))?;
        let mut ids = std::collections::HashSet::new();
        for item in &list {
            if item.id.len() != 64
                || !item.id.bytes().all(|c| c.is_ascii_hexdigit())
                || !ids.insert(&item.id)
            {
                return Err(
                    "Docker did not return unique full container IDs. Refresh the list.".into(),
                );
            }
        }
        list.sort_by(|a, b| {
            (a.state != "running", &a.name, &a.id).cmp(&(b.state != "running", &b.name, &b.id))
        });
        Ok(list)
    }

    pub fn open_container(&self, request: ContainerOpenRequest) -> Result<OpenedContainer, String> {
        if request.container.len() != 64
            || !request.container.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err("Select a container from the current inventory.".into());
        }
        let parent = request.parent_session_id.clone();
        runtime()?.block_on(network::with_database(self.db.clone(), async {
            let child = tokio::time::timeout(
                Duration::from_secs(45),
                self.sessions.create_container(request),
            )
            .await
            .map_err(|_| "Timed out starting the container shell.")?
            .map_err(|e| e.to_string())?;
            let pending = OpenedContainer {
                owner: Some(self.clone()),
                info: child.get_info().await,
            };
            if pending.info.state != SessionState::Connected
                || self.sessions.get(&parent).await.is_none()
            {
                return Err("The SSH host or container session ended.".into());
            }
            Ok(pending)
        }))
    }
}
