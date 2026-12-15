//! Documents opened from Files keep the exact originating SSH session and
//! its serialized queue. A disconnect never falls through to a local path or
//! silently rebinds the document to another connection to the same profile.
use super::{Document, Documents, Workspace, io, preview};
use crate::panels::{Page, Panels};
use gpui::{App, AppContext, Context, Entity, Window};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError},
    time::Duration,
};
use vibeshell_native_core::{Sftp, SftpCommand as Command, SftpResponse as Response, Target};

#[derive(Clone)]
pub(super) struct Remote {
    pub(super) profile: String,
    pub(super) title: String,
    id: String,
    pub(super) queue: Sftp,
    // SFTP paths are POSIX even in a Windows client. Never reinterpret their
    // separators, case or prefix with the local filesystem's comparison rules.
    pub(super) path: String,
}

impl Remote {
    pub(super) fn label(&self) -> String {
        format!("SFTP · {} · {}", self.title, self.path)
    }

    fn same_file(&self, d: &Document) -> bool {
        d.remote
            .as_ref()
            .is_some_and(|other| other.id == self.id && other.path == self.path)
    }

    fn live(&self, s: &Workspace, cx: &App) -> bool {
        s.tabs.iter().any(|t| {
            let session = t.session.read(cx);
            !session.ended
                && session.connected.as_ref() == Some(&self.id)
                && matches!(&session.target, Target::Saved(profile) if profile == &self.profile)
        })
    }
}

impl Documents {
    pub(crate) fn pending_for(&self, session: Option<&String>) -> bool {
        self.tabs.iter().any(|d| {
            (d.saving || d.dirty) && d.remote.as_ref().is_some_and(|r| Some(&r.id) == session)
        })
    }
}

// Do not park either the GPUI thread or an executor worker on network I/O.
async fn response(
    rx: Receiver<Result<Response, String>>,
    deadline: Option<std::time::Instant>,
    cx: &gpui::AsyncApp,
) -> Result<Response, String> {
    loop {
        match rx.try_recv() {
            Ok(result) => return result,
            Err(TryRecvError::Disconnected) => return Err("SFTP session closed.".into()),
            Err(TryRecvError::Empty) => {
                if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
                    return Err(
                        "SFTP save timeout. Verify the file before retrying; edits kept.".into(),
                    );
                }
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
            }
        }
    }
}

impl Workspace {
    pub(crate) fn open_panel_document(
        &mut self,
        panel: Entity<Panels>,
        session_id: String,
        path: String,
        queue: Sftp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.owner.is_some() {
            self.notice =
                Some("Return this session to the main window before opening a file tab.".into());
            cx.notify();
            return;
        }
        if self.dialog.is_some() || self.opening.is_some() || self.documents.opening {
            return;
        }
        let Some(session) = self.current().map(|s| s.read(cx)) else {
            return;
        };
        if session.panels != panel
            || session.connected.as_ref() != Some(&session_id)
            || session.ended
            || session.panel != Some(Page::Files)
        {
            return;
        }
        let Target::Saved(profile) = &session.target else {
            if queue.is_local() {
                self.load_documents(Some(vec![PathBuf::from(path)]), window, cx);
            }
            return;
        };
        if queue.is_local() || !path.starts_with('/') || path.chars().any(char::is_control) {
            self.notice = Some("Cannot open this remote file path.".into());
            cx.notify();
            return;
        }
        let remote = Remote {
            profile: profile.clone(),
            title: session.title.clone(),
            id: session_id,
            queue,
            path,
        };
        if let Some(tab) = self.documents.tabs.iter().find(|t| remote.same_file(t)) {
            self.activate(tab.id, window, cx);
            return;
        }
        let rx = match remote.queue.request(Command::Read(remote.path.clone())) {
            Ok(rx) => rx,
            Err(message) => {
                self.notice = Some(message);
                cx.notify();
                return;
            }
        };
        self.documents.opening = true;
        cx.spawn_in(window, async move |weak, cx| {
            // Only decode the bytes returned by this session. The remote path
            // supplies a display name/extension; it is never opened locally.
            let result = match response(rx, None, cx).await {
                Ok(Response::Data(bytes))
                    if bytes.len() <= crate::panels::paths::MAX_EDIT_BYTES =>
                {
                    let path = PathBuf::from(&remote.path);
                    cx.background_spawn(async move { preview::from_bytes(&path, bytes) })
                        .await
                }
                Ok(Response::Data(_)) => Err("Remote previews are limited to 1 MiB.".into()),
                Ok(_) => Err("Unexpected SFTP read response.".into()),
                Err(error) => Err(error),
            };
            let _ = weak.update_in(cx, |this, window, cx| {
                this.documents.opening = false;
                if !remote.live(this, cx) {
                    this.notice =
                        Some("Original SSH session unavailable. Reopen the file in Files.".into());
                } else {
                    match result {
                        Ok(loaded) => {
                            let used: usize = this
                                .documents
                                .tabs
                                .iter()
                                .map(|d| d.original.len() + d.preview.memory())
                                .sum();
                            if this.documents.tabs.len() >= io::MAX_TABS
                                || used + loaded.text.len() + loaded.preview.memory()
                                    > io::BATCH_LIMIT
                            {
                                this.notice = Some(
                                    "Close some files before opening another document.".into(),
                                );
                            } else {
                                let focus =
                                    this.current().is_some_and(|s| s.read(cx).panels == panel)
                                        && this.dialog.is_none();
                                let id = this.insert_document(
                                    PathBuf::from(&remote.path),
                                    loaded,
                                    Some(remote),
                                    window,
                                    cx,
                                );
                                if focus {
                                    this.activate(id, window, cx);
                                }
                            }
                        }
                        Err(message) => this.notice = Some(message),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

pub(super) enum SaveOutcome {
    Committed,
    ReviewInPlace,
}

// SFTP v3 offers no compare-and-swap. Check again on this same transport
// immediately before the reviewed write. Preserve the buffer on every error.
pub(super) async fn save(
    remote: Remote,
    expected: &str,
    edited: &str,
    in_place: bool,
    owner: &gpui::WeakEntity<Workspace>,
    cx: &mut gpui::AsyncApp,
) -> Result<SaveOutcome, String> {
    if edited.len() > crate::panels::paths::MAX_EDIT_BYTES || edited.contains('\0') {
        return Err("SFTP editing requires UTF-8 text up to 1 MiB without NUL bytes.".into());
    }
    let live = |cx: &gpui::AsyncApp| {
        owner
            .read_with(cx, |s, cx| remote.live(s, cx))
            .unwrap_or(false)
    };
    let gone = "Return the original connected SSH tab first. Your edits are intact.";
    if !live(cx) {
        return Err(gone.into());
    }
    let command = Command::reviewed_document(
        remote.path.clone(),
        expected.as_bytes().to_vec(),
        edited.as_bytes().to_vec(),
        in_place,
    );
    let deadline = command.save_deadline();
    let rx = remote.queue.request(command)?;
    match response(rx, deadline, cx).await? {
        Response::Done => Ok(SaveOutcome::Committed),
        Response::InPlaceReview if !in_place => Ok(SaveOutcome::ReviewInPlace),
        _ => Err("SFTP save not confirmed. Check the remote file before retrying.".into()),
    }
}
