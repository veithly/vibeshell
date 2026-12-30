//! Documents opened from Files keep the exact originating SSH session and
//! its serialized queue. A disconnect never falls through to a local path or
//! silently rebinds the document to another connection to the same profile.
use super::{Document, Documents, FileKind, Workspace, io, preview};
use crate::panels::{Page, Panels};
use gpui::{App, AppContext, Context, Entity, Window};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError},
    time::Duration,
};
use vibeshell_native_core::{
    Profile, Sftp, SftpCommand as Command, SftpResponse as Response, Target,
    session::session::DocumentEndpoint,
};

#[derive(Clone)]
pub(super) struct Remote {
    pub(super) profile: String,
    pub(super) title: String,
    pub(super) id: String,
    pub(super) reviewed: Option<Profile>,
    pub(super) endpoint: Option<DocumentEndpoint>,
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

    fn live(&self, workspace: &Workspace, cx: &App) -> bool {
        workspace.session_tabs(cx).any(|t| {
            let session = t.session.read(cx);
            !session.ended
                && session.connected.as_ref() == Some(&self.id)
                && matches!(&session.target, Target::Saved(profile) if profile == &self.profile)
        })
    }

    #[cfg(target_os = "macos")]
    fn movie_origin(&self, s: &Workspace, cx: &App) -> Option<Entity<crate::Session>> {
        let reviewed = self.reviewed.as_ref()?;
        let tab = s.session_tabs(cx).find(|tab| {
            let session = tab.session.read(cx);
            !session.ended
                && !session.temporary_login
                && !session.attachment
                && session.container.is_none()
                && session.connected.as_ref() == Some(&self.id)
                && session.reviewed_profile() == Some(reviewed)
        })?;
        Some(tab.session.clone())
    }

    pub(super) fn can_observe(&self, s: &Workspace, cx: &App) -> bool {
        let (Some(profile), Some(endpoint)) = (&self.reviewed, &self.endpoint) else {
            return false;
        };
        endpoint.teleport_proxy.is_none()
            && self.queue.document_endpoint() == Some(endpoint)
            && self.live(s, cx)
            && s.session_tabs(cx).any(|t| {
                let session = t.session.read(cx);
                session.connected.as_ref() == Some(&self.id)
                    && session.reviewed_profile() == Some(profile)
            })
    }

    fn observe(
        &self,
    ) -> Result<
        (
            Receiver<Result<Response, String>>,
            Option<std::time::Instant>,
        ),
        String,
    > {
        let (Some(profile), Some(endpoint)) = (&self.reviewed, &self.endpoint) else {
            return Err("Original verified SSH route is unavailable.".into());
        };
        let command = Command::observe_document(
            self.id.clone(),
            endpoint.clone(),
            profile.clone(),
            self.path.clone(),
        );
        let deadline = command.observation_deadline();
        Ok((self.queue.request(command)?, deadline))
    }
}

#[cfg(target_os = "macos")]
pub(super) struct PendingMovie {
    pub(super) bookmark: Option<crate::PageId>,
    pub(super) origin: gpui::WeakEntity<crate::Session>,
    _ticket: vibeshell_native_core::MovieRead,
    _task: gpui::Task<()>,
    _bindings: Vec<gpui::Subscription>,
}

impl Documents {
    #[cfg(target_os = "macos")]
    pub(super) fn cancel_movie(&mut self) {
        if self.movie_read.take().is_some() {
            self.opening = false;
        }
    }

    pub(crate) fn pending_for(&self, session: Option<&String>) -> bool {
        self.tabs.iter().any(|d| {
            d.needs_attention() && d.remote.as_ref().is_some_and(|r| Some(&r.id) == session)
        })
    }
}

enum ReplyError {
    Backend(String),
    NoReply(&'static str),
}
impl ReplyError {
    fn message(self) -> String {
        match self {
            Self::Backend(message) => message,
            Self::NoReply(message) => message.into(),
        }
    }
}

// Do not park either the GPUI thread or an executor worker on network I/O.
async fn response(
    rx: Receiver<Result<Response, String>>,
    deadline: Option<std::time::Instant>,
    cx: &gpui::AsyncApp,
) -> Result<Response, ReplyError> {
    loop {
        match rx.try_recv() {
            Ok(result) => return result.map_err(ReplyError::Backend),
            Err(TryRecvError::Disconnected) => {
                return Err(ReplyError::NoReply("SFTP session closed."));
            }
            Err(TryRecvError::Empty) => {
                if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
                    return Err(ReplyError::NoReply("No SFTP response before the deadline."));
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
        entry: vibeshell_native_core::SftpEntry,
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
        let path = entry.path;
        let Target::Saved(profile) = &session.target else {
            if queue.is_local() {
                self.queue_local_paths([PathBuf::from(path)], window, cx);
            }
            return;
        };
        if queue.is_local() || !path.starts_with('/') || path.chars().any(char::is_control) {
            self.notice = Some("Cannot open this remote file path.".into());
            cx.notify();
            return;
        }
        let kind = FileKind::for_remote(&path);
        if kind == FileKind::Unsupported {
            self.notice = Some(FileKind::NO_VIEWER.into());
            cx.notify();
            return;
        }
        let remote = Remote {
            profile: profile.clone(),
            title: session.title.clone(),
            id: session_id,
            reviewed: session.reviewed_profile().cloned(),
            endpoint: queue.document_endpoint().cloned(),
            queue,
            path,
        };
        if let Some(tab) = self.documents.tabs.iter().find(|t| remote.same_file(t)) {
            self.activate(tab.id, window, cx);
            return;
        }
        let bookmarked_elsewhere = self
            .detached_windows
            .values()
            .filter_map(|w| w.upgrade())
            .any(|w| {
                w.read(cx).documents.bookmarks.values().any(|b| {
                    self.current()
                        .is_some_and(|s| s.entity_id() == b.origin.entity_id())
                        && b.file.path == remote.path
                })
            });
        if bookmarked_elsewhere || self.reservations().any(|r| r.remote_file(&remote)) {
            self.notice =
                Some(crate::i18n::tr(cx, "This file is open in a separate window.").into());
            cx.notify();
            return;
        }
        let bookmark = self.documents.bookmarks.iter().find_map(|(&id, b)| {
            (b.origin.entity_id() == self.current()?.entity_id() && b.file.path == remote.path)
                .then_some(id)
        });
        self.load_remote(remote, Some(entry.size), bookmark, window, cx);
    }

    pub(super) fn load_remote(
        &mut self,
        mut remote: Remote,
        listed: Option<u64>,
        bookmark: Option<crate::layout::PageId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = FileKind::for_remote(&remote.path);
        let preview_kind = kind.preview_kind();
        let limit = preview_kind.limit();
        if kind != FileKind::Text && listed.is_some_and(|n| n > limit as u64) {
            self.notice = Some(match kind {
                #[cfg(target_os = "macos")]
                FileKind::Movie => crate::i18n::tr(cx, "MP4 exceeds 64 MiB.").into(),
                _ => format!(
                    "Preview limit: {} MiB. Download this file instead.",
                    limit / (1024 * 1024)
                ),
            });
            cx.notify();
            return;
        }
        let held = self.retained_across_windows(cx);
        let minimum = match kind {
            FileKind::Text => listed.unwrap_or(0).min(limit as u64) as usize,
            #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
            FileKind::Pdf => listed.unwrap_or(0) as usize + super::pdf_worker::PAGE_BUDGET,
            #[cfg(target_os = "macos")]
            FileKind::Movie => preview::movie::BUDGET,
            _ => 1,
        };
        if (bookmark.is_none() && self.document_count() >= io::MAX_TABS)
            || held + minimum > io::BATCH_LIMIT
        {
            self.notice = Some("Close some files before opening another document.".into());
            cx.notify();
            return;
        }
        let deadline = std::time::Instant::now() + vibeshell_native_core::PREVIEW_TIMEOUT;
        let path = remote.path.clone();
        let preview_command = || match listed {
            Some(listed_size) => Command::Preview {
                path,
                kind: preview_kind,
                listed_size,
            },
            None => Command::ReopenPreview {
                path,
                kind: preview_kind,
            },
        };
        #[cfg(not(target_os = "macos"))]
        let command = preview_command();
        #[cfg(target_os = "macos")]
        let (command, pending) = if kind == FileKind::Movie {
            let Some(origin) = remote.movie_origin(self, cx).filter(|_| {
                if listed.is_some() {
                    remote.can_observe(self, cx)
                } else {
                    bookmark.is_some() && remote.live(self, cx)
                }
            }) else {
                self.notice = Some(crate::i18n::tr(cx, preview::movie::DISCONNECTED).into());
                cx.notify();
                return;
            };
            let (command, ticket) = Command::stage_movie(
                remote.id.clone(),
                remote.endpoint.clone(),
                remote.reviewed.clone().unwrap(),
                remote.path.clone(),
                listed,
            );
            (command, Some((ticket, origin)))
        } else {
            (preview_command(), None)
        };
        let rx = match remote.queue.request(command) {
            Ok(rx) => rx,
            Err(message) => {
                self.notice = Some(message);
                cx.notify();
                return;
            }
        };
        self.documents.opening = true;
        cx.notify();
        let task = cx.spawn_in(window, async move |weak, cx| {
            // Only decode the bytes returned by this session. The remote path
            // supplies a display name/extension; it is never opened locally.
            let result = match response(rx, Some(deadline), cx).await {
                #[cfg(target_os = "macos")]
                Ok(Response::Movie(file)) if kind == FileKind::Movie => Ok(preview::movie::Movie::loaded(file)),
                Ok(Response::Data(bytes))
                    if bytes.len() <= limit
                        && (kind == FileKind::Text
                            || listed.is_none_or(|n| bytes.len() as u64 == n)) =>
                {
                    let path = PathBuf::from(&remote.path);
                    cx.background_spawn(async move { preview::decode(&path, kind, bytes) })
                        .await
                }
                Ok(Response::TextPrefix(bytes))
                    if kind == FileKind::Text && bytes.len() == limit =>
                {
                    cx.background_spawn(async move { preview::text_prefix(bytes) })
                        .await
                }
                Ok(_) => Err("Unexpected SFTP read response.".into()),
                Err(error) => Err(error.message()),
            };
            let _ = weak.update_in(cx, |this, window, cx| {
                #[cfg(target_os = "macos")]
                let origin = if kind == FileKind::Movie {
                    let Some(job) = this.documents.movie_read.take() else {
                        return;
                    };
                    Some(job.origin)
                } else {
                    None
                };
                this.documents.opening = false;
                this.open_launch_documents(window, cx);
                cx.notify();
                if bookmark.is_some_and(|id| !this.documents.bookmarks.contains_key(&id)) {
                    return; // The user closed the page while the remote read was pending.
                }
                remote.endpoint = remote.queue.document_endpoint().cloned();
                #[cfg(target_os = "macos")]
                if let Some(origin) = &origin {
                    if this.file_review_active(cx) || this.active_child_review(cx) {
                        return;
                    }
                    if !remote.can_observe(this, cx)
                        || remote.movie_origin(this, cx).is_none_or(|s| s != *origin)
                    {
                        this.notice = Some(crate::i18n::tr(cx, preview::movie::DISCONNECTED).into());
                        return;
                    }
                    if result.is_err() {
                        this.notice = Some(crate::i18n::tr(cx, "Cannot verify the complete MP4 from this SSH session. Refresh Files and try again.").into());
                        return;
                    }
                }
                if !remote.live(this, cx) {
                    this.notice =
                        Some("Original SSH session unavailable. Reopen the file in Files.".into());
                } else {
                    match result {
                        Ok(loaded) => {
                            #[cfg(target_os = "macos")]
                            let loaded = {
                                let mut loaded = loaded;
                                if let preview::Preview::Movie(movie) = &mut loaded.preview {
                                    movie.origin = origin;
                                }
                                loaded
                            };
                            let used = this.retained_across_windows(cx);
                            if (bookmark.is_none() && this.document_count() >= io::MAX_TABS)
                                || used + loaded.text.len() + loaded.preview.memory()
                                    > io::BATCH_LIMIT
                            {
                                this.notice = Some(
                                    "Close some files before opening another document.".into(),
                                );
                            } else {
                                let focus = this.dialog.is_none()
                                    && (bookmark.is_some() && this.active == bookmark
                                        || listed.is_some()
                                            && this.current().is_some_and(|s| {
                                                s.read(cx).connected.as_ref() == Some(&remote.id)
                                            }));
                                let path = PathBuf::from(&remote.path);
                                let id = if let Some(id) = bookmark {
                                    this.documents.bookmarks.remove(&id);
                                    this.install_document(
                                        id,
                                        path,
                                        loaded,
                                        Some(remote),
                                        window,
                                        cx,
                                    );
                                    if let Some(owner) = &this.owner {
                                        let doc = this
                                            .documents
                                            .tabs
                                            .iter_mut()
                                            .find(|d| d.id == id)
                                            .expect("installed document");
                                        let _ = owner.update(cx, |s, cx| {
                                            s.detached.insert(
                                                id,
                                                crate::DetachedPage::Document(doc.reservation()),
                                            );
                                            s.changed(cx);
                                        });
                                    }
                                    id
                                } else {
                                    this.insert_document(path, loaded, Some(remote), window, cx)
                                };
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
        });
        #[cfg(target_os = "macos")]
        if let Some((ticket, origin)) = pending {
            self.documents.movie_read = Some(PendingMovie {
                bookmark,
                origin: origin.downgrade(),
                _ticket: ticket,
                _task: task,
                _bindings: self.observe_movie_origin(&origin, cx),
            });
            return;
        }
        task.detach();
    }
}

pub(super) enum SaveOutcome {
    Committed,
    ReviewInPlace,
    Unconfirmed(String),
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
        return Err("SFTP editing requires UTF-8 text up to 4 MiB without NUL bytes.".into());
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
    match response(rx, deadline, cx).await {
        Ok(Response::Done) => Ok(SaveOutcome::Committed),
        Ok(Response::InPlaceReview) if !in_place => Ok(SaveOutcome::ReviewInPlace),
        Ok(Response::SaveUnconfirmed(message)) => Ok(SaveOutcome::Unconfirmed(message)),
        Err(ReplyError::Backend(message)) => Err(message),
        _ => Ok(SaveOutcome::Unconfirmed(
            "SFTP save not confirmed. The server may have received the save.".into(),
        )),
    }
}

impl Workspace {
    /// A discarded/stale observation may still finish reading on its old
    /// channel; it cannot update an unfocused tab or enqueue anything else.
    pub(crate) fn cancel_remote_checks(&mut self) {
        for doc in &mut self.documents.tabs {
            if let Some(attempt) = &mut doc.remote_attempt {
                attempt.checking = None;
            }
        }
    }

    pub(super) fn check_remote_document(&mut self, cx: &mut Context<Self>) {
        if self.dialog.is_some() || self.owner.is_some() {
            return;
        }
        let Some(index) = self
            .documents
            .tabs
            .iter()
            .position(|d| Some(d.id) == self.active)
        else {
            return;
        };
        let doc = &self.documents.tabs[index];
        if doc.saving
            || doc.discard
            || doc
                .remote_attempt
                .as_ref()
                .is_none_or(|a| a.checking.is_some())
        {
            return;
        }
        let Some(remote) = doc.remote.clone() else {
            return;
        };
        let id = doc.id;
        if !remote.can_observe(self, cx) {
            self.documents.tabs[index].error = Some(
                "Cannot check without the original verified SSH route. Your edits are intact."
                    .into(),
            );
            cx.notify();
            return;
        }
        let (rx, deadline) = match remote.observe() {
            Ok(job) => job,
            Err(error) => {
                self.documents.tabs[index].error = Some(error);
                cx.notify();
                return;
            }
        };
        self.documents.next_check = self.documents.next_check.wrapping_add(1);
        let token = self.documents.next_check;
        let doc = &mut self.documents.tabs[index];
        doc.remote_attempt.as_mut().unwrap().checking = Some(token);
        doc.error = None;
        cx.spawn(async move |weak, cx| {
            let result = response(rx, deadline, cx).await;
            let _ = weak.update(cx, |this, cx| {
                let visible =
                    this.active == Some(id) && this.dialog.is_none() && this.owner.is_none();
                let live = remote.can_observe(this, cx);
                let Some(doc) = this.documents.tabs.iter_mut().find(|doc| doc.id == id) else {
                    return;
                };
                let Some(attempt) = doc.remote_attempt.as_mut() else {
                    return;
                };
                if attempt.checking != Some(token) {
                    return;
                }
                attempt.checking = None;
                if !visible || !remote.same_file(doc) {
                    cx.notify();
                    return;
                }
                if !live {
                    doc.error = Some(
                        "Original SSH session unavailable. No remote contents were applied.".into(),
                    );
                } else {
                    match result {
                        Ok(Response::Data(bytes)) => doc.observe_save(&bytes, cx),
                        Err(error) => {
                            doc.error = Some(format!("Save still unconfirmed. {}", error.message()))
                        }
                        Ok(_) => {
                            doc.error =
                                Some("Unexpected remote file check response. Edits kept.".into())
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
