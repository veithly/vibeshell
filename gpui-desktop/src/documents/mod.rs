//! File pages share the workspace layout and tab rail. Their editors, draft
//! state and SFTP queues move together, independently of terminal ownership.
mod draft;
mod handoff;
pub(super) use handoff::Reservation;
mod io;
mod kind;
#[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
pub(super) mod pdf_worker;
mod preview;
mod recovery;
mod remote;
mod restore;
pub(crate) use restore::{Bookmark, RestoredFiles};
pub(crate) const MAX_FILES: usize = io::MAX_TABS;
use crate::i18n::tr;
pub(crate) use kind::FileKind;
use remote::{Remote, SaveOutcome};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Review {
    Atomic,
    InPlace,
}

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{Workspace, button, layout::PageId, terminal::Preferences, theme::Palette};
use gpui::{
    App, Context, Div, Entity, PathPromptOptions, Window, WindowHandle, div, prelude::*, px,
};
use gpui_base::input::{EditorState, InputEvent, InputState};

#[derive(Default)]
pub(super) struct Documents {
    tabs: Vec<Document>,
    bookmarks: std::collections::BTreeMap<PageId, restore::Bookmark>,
    opening: bool,
    #[cfg(target_os = "macos")]
    player: Option<preview::movie::Player>,
    #[cfg(target_os = "macos")]
    movie_read: Option<remote::PendingMovie>,
    shelf: recovery::Shelf,
    pending_opens: PendingOpens,
    // Main window only. These are existing editors, never requests to read disk.
    pending_selections: Vec<FileSelection>,
    next_check: u64,
}

struct FileSelection {
    path: PathBuf,
    focus: bool,
}

pub(super) struct Document {
    bindings: Vec<gpui::Subscription>,
    id: PageId,
    path: PathBuf,
    remote: Option<Remote>,
    confirm_remote: Option<Review>,
    // Held while awaiting a reviewed save, then only if publication is
    // uncertain. The earlier base remains in original, not the editor.
    remote_attempt: Option<RemoteAttempt>,
    observation: Option<&'static str>,
    editor: Entity<EditorState>,
    original: String,
    preview: preview::Preview,
    filter: Option<Entity<InputState>>,
    dirty: bool,
    saving: bool,
    pending_growth: usize,
    detached_charge: Option<std::rc::Rc<std::cell::Cell<usize>>>,
    discard: bool,
    error: Option<String>,
}

struct RemoteAttempt {
    bytes: Arc<str>,
    checking: Option<u64>,
}

impl Document {
    fn needs_attention(&self) -> bool {
        self.dirty || self.saving || self.remote_attempt.is_some()
    }

    fn retained(&self) -> usize {
        self.original.len()
            + self.pending_growth
            + self.preview.memory()
            + self.remote_attempt.as_ref().map_or(0, |a| a.bytes.len())
    }

    fn observe_save(&mut self, observed: &[u8], cx: &App) {
        let Some(attempt) = &self.remote_attempt else {
            return;
        };
        self.confirm_remote = None;
        self.discard = false;
        if observed == attempt.bytes.as_bytes() {
            self.original = attempt.bytes.to_string();
            self.dirty = self.editor.read(cx).value().as_ref() != self.original;
            self.remote_attempt = None;
            self.observation = Some(if self.dirty {
                "Remote file matches the attempted save. Your newer edits are unsaved."
            } else {
                "Remote file now matches your edits."
            });
        } else if observed == self.original.as_bytes() {
            self.dirty = self.editor.read(cx).value().as_ref() != self.original;
            self.remote_attempt = None;
            self.observation = Some(
                "Remote file currently matches the earlier version. The prior save timing is unknown. Review a new save before any write.",
            );
        } else {
            self.error = Some(
                "Remote contents match neither version. No changes applied. Keep a draft or reopen the file to compare."
                    .into(),
            );
        }
    }
}

#[derive(Default)]
struct PendingOpens {
    paths: Vec<PathBuf>,
    // Each FIFO index appears once. Picking a queued path renews its
    // selection without moving the file or consuming another slot.
    selection_order: Vec<usize>,
}

impl PendingOpens {
    fn enqueue(&mut self, path: PathBuf) -> Option<usize> {
        if let Some(index) = self.paths.iter().position(|p| p == &path) {
            return Some(index);
        }
        let index = self.paths.len();
        if index == io::MAX_TABS {
            return None;
        }
        self.paths.push(path);
        self.selection_order.push(index);
        Some(index)
    }

    fn confirm_picker(&mut self, paths: Vec<PathBuf>) {
        let mut picked = Vec::new();
        for path in paths {
            if let Some(index) = self.enqueue(path)
                && !picked.contains(&index)
            {
                picked.push(index);
            }
        }
        self.selection_order.retain(|i| !picked.contains(i));
        self.selection_order.extend(picked);
    }
}

impl Documents {
    pub(super) fn ids(&self) -> impl Iterator<Item = PageId> + '_ {
        self.tabs
            .iter()
            .map(|tab| tab.id)
            .chain(self.bookmarks.keys().copied())
    }

    pub(super) fn pending(&self) -> Option<PageId> {
        self.tabs.iter().find(|d| d.needs_attention()).map(|d| d.id)
    }

    pub(super) fn set_wrap(&self, wrap: bool, window: &mut Window, cx: &mut App) {
        for tab in &self.tabs {
            tab.editor
                .update(cx, |editor, cx| editor.set_soft_wrap(wrap, window, cx));
        }
    }
}

impl Workspace {
    pub(super) fn page_ids(&self) -> impl Iterator<Item = PageId> + '_ {
        self.page_order.iter().copied()
    }

    pub(super) fn allocate_page(&mut self) -> PageId {
        let mut id = self.next_id;
        while self.page_ids().any(|existing| existing == id)
            || self.detached.contains_key(&id)
            || self
                .opening_windows
                .values()
                .any(|w| w.tabs.iter().any(|t| t.id == id))
        {
            id = id.wrapping_add(1);
        }
        self.next_id = id.wrapping_add(1);
        id
    }

    /// Only a real local document can inherit a previously selected terminal.
    /// Pending restore bookmarks and stale remote files must stay unbound.
    pub(super) fn document_terminal(&self, id: PageId, cx: &App) -> Option<gpui::EntityId> {
        let doc = self.documents.tabs.iter().find(|d| d.id == id)?;
        let Some(remote) = &doc.remote else {
            return self.last_terminal;
        };
        self.tabs.iter().find_map(|tab| {
            let session = tab.session.read(cx);
            (!session.ended && session.connected.as_ref() == Some(&remote.id)
                && matches!(&session.target, vibeshell_native_core::Target::Saved(profile) if profile == &remote.profile))
                .then(|| tab.session.entity_id())
        })
    }

    pub(super) fn has_active_document(&self) -> bool {
        self.documents.ids().any(|id| Some(id) == self.active)
    }

    pub(super) fn can_save_active(&self) -> bool {
        self.documents.tabs.iter().any(|d| {
            Some(d.id) == self.active
                && !d.preview.read_only()
                && !d.saving
                && d.remote_attempt.is_none()
        })
    }

    pub(super) fn active_editor(&self) -> Option<&Entity<EditorState>> {
        self.documents
            .tabs
            .iter()
            .find(|t| Some(t.id) == self.active)
            .filter(|d| d.preview.has_editor())
            .map(|d| &d.editor)
    }

    pub(super) fn reveal_active(&self) {
        if let Some(index) = self.page_ids().position(|id| Some(id) == self.active) {
            self.tab_scroll.scroll_to_item(index);
        }
    }

    /// argv supplies literal paths, never shell commands or URLs.
    pub(super) fn queue_documents(
        &mut self,
        cwd: &Path,
        args: impl IntoIterator<Item = OsString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = args
            .into_iter()
            .filter(|arg| {
                let text = arg.to_string_lossy();
                !text.is_empty() && !text.starts_with('-') && !text.contains("://")
            })
            .map(|arg| cwd.join(arg));
        self.queue_local_paths(paths, window, cx);
    }

    pub(super) fn queue_local_paths(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.owner.is_some() {
            return;
        }
        for path in paths {
            if self.documents.pending_opens.enqueue(path).is_none() {
                break;
            }
        }
        self.open_launch_documents(window, cx);
    }

    pub(super) fn file_review_active(&self, cx: &App) -> bool {
        self.dialog.is_some()
            || self.current().is_some_and(|tab| {
                let session = tab.read(cx);
                session.challenge.is_some() || session.panels.read(cx).has_agent_link()
            })
            || self
                .documents
                .tabs
                .iter()
                .any(|d| Some(d.id) == self.active && (d.discard || d.confirm_remote.is_some()))
    }

    fn local_open_blocked(&self, cx: &App) -> bool {
        self.documents.opening
            || self.opening.is_some()
            || !self.opening_windows.is_empty()
            || self.file_review_active(cx)
    }

    fn active_child_review(&self, cx: &App) -> bool {
        let active = cx.active_window();
        self.detached_windows
            .values()
            .filter_map(|w| w.upgrade())
            .any(|child| {
                let s = child.read(cx);
                Some(s.window_handle) == active && s.file_review_active(cx)
            })
    }

    fn local_page(&self, path: &Path) -> Option<PageId> {
        self.documents
            .tabs
            .iter()
            .find(|t| t.remote.is_none() && t.path == path)
            .map(|t| t.id)
    }

    fn next_file_selection(&self, cx: &App) -> Option<(usize, WindowHandle<Self>, PageId)> {
        if self.documents.pending_selections.is_empty()
            || self.local_open_blocked(cx)
            || self.active_child_review(cx)
        {
            return None;
        }
        self.documents
            .pending_selections
            .iter()
            .enumerate()
            .find_map(|(index, request)| {
                let (target, id) = self
                    .windows(cx)
                    .find_map(|s| s.local_page(&request.path).map(|id| (s, id)))?;
                if target.local_open_blocked(cx) {
                    return None;
                }
                Some((index, target.window_handle.downcast::<Self>()?, id))
            })
    }

    fn resume_file_selections(&self, cx: &mut Context<Self>) {
        // During render these reads subscribe the main window to the target
        // and the active review. A dismissal or a Return wakes it without a
        // timer, another disk read, or a redraw loop while the child is busy.
        if self.next_file_selection(cx).is_none() {
            return;
        }
        let Some(main) = self.window_handle.downcast::<Self>() else {
            return;
        };
        cx.defer(move |cx| {
            // Re-resolve after deferral. activate() notifies the main workspace,
            // so release its borrow after claiming each request exactly once.
            while let Ok(Some((target, id, focus))) = main.update(cx, |s, _, cx| {
                let (index, target, id) = s.next_file_selection(cx)?;
                let request = s.documents.pending_selections.remove(index);
                Some((target, id, request.focus))
            }) {
                let _ = target.update(cx, |s, w, cx| {
                    s.activate(id, w, cx);
                    if focus && !w.is_window_active() {
                        w.activate_window();
                    }
                });
            }
        });
    }

    pub(super) fn open_launch_documents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Restoration and first-frame transfers settle the page IDs and
        // reservations. Never take a batch while the shared loader is busy.
        if self.documents.pending_opens.paths.is_empty() {
            self.resume_file_selections(cx);
            return;
        }
        if self.local_open_blocked(cx) {
            return;
        }
        self.cancel_gesture(cx);
        self.documents.opening = true;
        let pending = std::mem::take(&mut self.documents.pending_opens);
        let open = self
            .documents
            .tabs
            .iter()
            .filter(|t| t.remote.is_none())
            .map(|t| t.path.clone())
            .chain(
                self.reservations()
                    .filter_map(|r| r.local_path().map(Path::to_owned)),
            )
            .collect();
        let used = self.document_bytes();
        let zh = crate::i18n::chinese(cx);
        cx.spawn_in(window, async move |weak, cx| {
            let (pending, batch) = cx
                .background_spawn(async move {
                    let batch = io::read_batch(pending.paths.clone(), open, used, false, zh);
                    (pending, batch)
                })
                .await;
            let _ = weak.update_in(cx, |s, window, cx| {
                s.documents.opening = false;
                if s.local_open_blocked(cx) {
                    // A review started during I/O. Do not change the layout,
                    // replace its notice, or retain decoded bytes behind it.
                    // Only OS/launch paths can arrive while the loader is busy.
                    let later = std::mem::replace(&mut s.documents.pending_opens, pending);
                    s.queue_local_paths(later.paths, window, cx);
                } else {
                    s.open_documents(batch, pending.selection_order, window, cx);
                    s.open_launch_documents(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn pick_documents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.local_open_blocked(cx) {
            return;
        }
        if self.owner.is_some() {
            // A menu invoked in a child still belongs to its main workspace.
            // Never use the child as a fallback if the parent has closed.
            if let Some(parent) = self.parent_workspace().and_then(|p| p.upgrade())
                && let Some(main) = parent.read(cx).window_handle.downcast::<Workspace>()
            {
                cx.defer(move |cx| {
                    let _ = main.update(cx, |s, w, cx| {
                        if s.owner.is_none() && !s.local_open_blocked(cx) {
                            w.activate_window();
                            s.pick_documents(w, cx);
                        }
                    });
                });
            }
            return;
        }
        self.cancel_gesture(cx);
        self.documents.opening = true;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr(cx, "Open files").into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let selection = picker.await;
            let _ = weak.update_in(cx, |s, window, cx| {
                s.documents.opening = false;
                let paths = match selection {
                    Ok(Ok(selected)) => selected.unwrap_or_default(),
                    _ => {
                        s.notice = Some(tr(cx, "The system file picker is unavailable.").into());
                        Vec::new()
                    }
                };
                s.documents.pending_opens.confirm_picker(paths);
                // Cancellation must also release OS requests queued meanwhile.
                s.open_launch_documents(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_documents(
        &mut self,
        batch: io::Batch,
        selection_order: Vec<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        enum Target {
            Main(PageId),
            Detached(PathBuf),
        }

        // Install pages in arrival order. Failed reads and editors closed
        // during I/O leave empty slots, never a shifted selection.
        let mut targets: Vec<_> = selection_order.iter().map(|_| None).collect();
        for (path, text, index) in batch.files {
            if let Some(id) = self.local_page(&path) {
                targets[index] = Some(Target::Main(id));
                continue;
            }
            if self.reservations().any(|r| r.local_path() == Some(&path)) {
                targets[index] = Some(Target::Detached(path));
                continue;
            }
            let Some(loaded) = text else { continue };
            // Other tabs can grow while a background decoder is running.
            let used = self.document_bytes();
            if self.document_count() >= io::MAX_TABS
                || used + loaded.text.len() + loaded.preview.memory() > io::BATCH_LIMIT
            {
                self.notice = Some("Close some files before opening another document.".into());
                break;
            }
            let id = self.insert_document(path, loaded, None, window, cx);
            targets[index] = Some(Target::Main(id));
        }
        let mut selected = None;
        let mut focus_child = None;
        for target in selection_order
            .into_iter()
            .filter_map(|i| targets[i].take())
        {
            match target {
                Target::Main(id) => {
                    selected = Some(id);
                    focus_child = None;
                }
                Target::Detached(path) => focus_child = Some(path),
            }
        }
        // A mixed batch still needs a selection in the main window even
        // when the last request is for a document in a detached split.
        if let Some(id) = selected {
            // A waiting editor may already have returned. In that case this
            // newer selection supersedes it in the same window, not elsewhere.
            let tabs = &self.documents.tabs;
            self.documents.pending_selections.retain(|request| {
                !tabs
                    .iter()
                    .any(|t| t.remote.is_none() && t.path == request.path)
            });
            self.activate(id, window, cx);
        }
        if selected.is_some() || focus_child.is_some() {
            // A later batch owns foreground activation. Older requests may
            // still select their editors when their windows become ready.
            for request in &mut self.documents.pending_selections {
                request.focus = false;
            }
        }
        if let Some(path) = focus_child {
            self.notice = Some(tr(cx, "This file is open in a separate window.").into());
            let pending = &mut self.documents.pending_selections;
            pending.retain(|request| request.path != path);
            pending.push(FileSelection { path, focus: true });
        } else if selected.is_some() && !window.is_window_active() && !self.active_child_review(cx)
        {
            window.activate_window();
        }
        if batch.error.is_some() {
            self.notice = batch.error;
        }
    }

    fn insert_document(
        &mut self,
        path: PathBuf,
        loaded: preview::Loaded,
        remote: Option<Remote>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PageId {
        let id = self.allocate_page();
        self.install_document(id, path, loaded, remote, window, cx);
        self.insert_new_page(id);
        self.groups.push(crate::workspace::single(id));
        self.changed(cx);
        id
    }

    fn install_document(
        &mut self,
        id: PageId,
        path: PathBuf,
        loaded: preview::Loaded,
        remote: Option<Remote>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preview::Loaded {
            text: original,
            preview,
        } = loaded;
        let wrap = cx.global::<Preferences>().wrap;
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .default_value(original.clone())
                .line_number(true)
                .soft_wrap(wrap)
                .folding(false)
                .autocorrect(false)
        });
        if matches!(preview, preview::Preview::TextPrefix) {
            editor.update(cx, |state, cx| state.set_readonly(true, cx));
        }
        let mut doc = Document {
            bindings: Vec::new(),
            id,
            path,
            remote,
            confirm_remote: None,
            remote_attempt: None,
            observation: None,
            original,
            filter: preview.search(window, cx),
            preview,
            editor,
            dirty: false,
            saving: false,
            pending_growth: 0,
            detached_charge: None,
            discard: false,
            error: None,
        };
        doc.bind(self, cx);
        self.documents.tabs.push(doc);
    }

    pub(super) fn save_document(&mut self, cx: &mut Context<Self>) {
        self.save_reviewed(None, cx)
    }

    fn retained_across_windows(&self, cx: &App) -> usize {
        self.parent_workspace()
            .and_then(|owner| owner.upgrade())
            .map_or_else(
                || self.document_bytes(),
                |owner| owner.read(cx).document_bytes(),
            )
    }

    fn save_reviewed(&mut self, confirmed: Option<Review>, cx: &mut Context<Self>) {
        if self.dialog.is_some() {
            return;
        }
        // A detached editor still consumes the main workspace's file budget.
        let held = self.retained_across_windows(cx);
        let Some(tab) = self
            .documents
            .tabs
            .iter_mut()
            .find(|d| Some(d.id) == self.active)
        else {
            return;
        };
        if tab.preview.read_only() || tab.saving {
            return;
        }
        if tab.remote_attempt.is_some() {
            self.notice = Some("Check the remote file before reviewing another save.".into());
            cx.notify();
            return;
        }
        let edited = tab.editor.read(cx).value();
        if edited.as_ref() == tab.original {
            tab.dirty = false;
            tab.confirm_remote = None;
            cx.notify();
            return;
        }
        tab.discard = false;
        if tab.remote.is_some() && (confirmed.is_none() || tab.confirm_remote != confirmed) {
            tab.confirm_remote = Some(Review::Atomic);
            cx.notify();
            return;
        }
        tab.confirm_remote = None;
        let remote = tab.remote.clone();
        // A remote attempt must retain both versions until verification.
        let growth = if remote.is_some() {
            edited.len()
        } else {
            edited.len().saturating_sub(tab.original.len())
        };
        if edited.len() > crate::panels::paths::MAX_EDIT_BYTES || held + growth > io::BATCH_LIMIT {
            tab.error = Some(
                tr(
                    cx,
                    "Save limit: 4 MiB per file and 96 MiB across all windows.",
                )
                .into(),
            );
            cx.notify();
            return;
        }
        let edited: Arc<str> = Arc::from(edited.as_ref());
        tab.remote_attempt = remote.as_ref().map(|_| RemoteAttempt {
            bytes: edited.clone(),
            checking: None,
        });
        if remote.is_none() {
            tab.pending_growth = growth;
        }
        tab.update_charge();
        tab.saving = true;
        tab.observation = None;
        tab.error = None;
        let id = tab.id;
        let path = tab.path.clone();
        let expected = tab.original.clone();
        cx.spawn(async move |this, cx| {
            let (result, edited) = if let Some(remote) = remote {
                (
                    remote::save(
                        remote,
                        &expected,
                        &edited,
                        confirmed == Some(Review::InPlace),
                        &this,
                        cx,
                    )
                    .await,
                    edited,
                )
            } else {
                cx.background_spawn(async move {
                    (
                        io::save(&path, &expected, &edited).map(|_| SaveOutcome::Committed),
                        edited,
                    )
                })
                .await
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(doc) = this.documents.tabs.iter_mut().find(|d| d.id == id) {
                    doc.saving = false;
                    doc.pending_growth = 0;
                    if !matches!(&result, Ok(SaveOutcome::Unconfirmed(_))) {
                        doc.remote_attempt = None;
                    }
                    match result {
                        Ok(SaveOutcome::ReviewInPlace) => {
                            if doc.dirty && doc.editor.read(cx).value().as_ref() == edited.as_ref()
                            {
                                doc.confirm_remote = Some(Review::InPlace);
                            } else {
                                doc.error = Some(
                                    "File unchanged: edits changed during save review.".into(),
                                );
                            }
                        }
                        Ok(SaveOutcome::Committed) => {
                            // Later typing remains unsaved, even if the user changed tabs.
                            doc.original = edited.to_string();
                            doc.dirty = doc.editor.read(cx).value().as_ref() != doc.original;
                        }
                        Ok(SaveOutcome::Unconfirmed(message)) | Err(message) => {
                            doc.error = Some(message)
                        }
                    }
                    doc.update_charge();
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn close_document(
        &mut self,
        id: PageId,
        discard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.documents.bookmarks.remove(&id).is_some() {
            #[cfg(target_os = "macos")]
            if self
                .documents
                .movie_read
                .as_ref()
                .is_some_and(|job| job.bookmark == Some(id))
            {
                self.documents.cancel_movie();
            }
            self.remove_file_page(id, window, cx);
            return;
        }
        let Some(index) = self.documents.tabs.iter().position(|d| d.id == id) else {
            return;
        };
        let tab = &mut self.documents.tabs[index];
        if self.owner.is_some() || self.opening == Some(id) {
            return;
        }
        if tab.saving {
            self.notice = Some("Wait for the document to finish saving.".into());
            cx.notify();
            return;
        }
        if tab.needs_attention() && !(discard && tab.discard && self.active == Some(id)) {
            if let Some(attempt) = &mut tab.remote_attempt {
                attempt.checking = None;
            }
            tab.confirm_remote = None;
            tab.discard = true;
            self.activate(id, window, cx);
            return;
        }
        if tab.remote.is_none() {
            self.documents
                .pending_selections
                .retain(|request| request.path != tab.path);
        }
        #[cfg(target_os = "macos")]
        if self.active == Some(id) {
            self.stop_movie();
        }
        self.documents
            .tabs
            .remove(index)
            .preview
            .release(window, cx);
        self.remove_file_page(id, window, cx);
    }

    fn remove_file_page(&mut self, id: PageId, window: &mut Window, cx: &mut Context<Self>) {
        self.page_order.retain(|page| *page != id);
        let sibling = self.remove_from_group(id);
        if self.active == Some(id) {
            self.active = sibling.or_else(|| self.page_order.last().copied());
            self.reveal_active();
            self.refocus(window, cx);
        }
        self.changed(cx);
    }

    pub(super) fn document_label(&self, id: PageId) -> (String, bool) {
        let doc = self.documents.tabs.iter().find(|d| d.id == id);
        let title = if let Some(bookmark) = self.documents.bookmarks.get(&id) {
            bookmark.title()
        } else if let Some(remote) = doc.and_then(|d| d.remote.as_ref()) {
            remote
                .path
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_string()
        } else {
            doc.expect("tab from document list")
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        (
            title,
            doc.is_some_and(|d| d.dirty || d.remote_attempt.is_some()),
        )
    }

    pub(super) fn document_view(&self, id: PageId, p: Palette, cx: &Context<Self>) -> Option<Div> {
        if let Some(bookmark) = self.documents.bookmarks.get(&id) {
            return Some(self.bookmark_view(id, bookmark, p, cx));
        }
        let doc = self.documents.tabs.iter().find(|d| d.id == id)?;
        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .p_2()
            .flex_none()
            .child(
                div().flex_1().min_w_0().truncate().child(
                    doc.remote
                        .as_ref()
                        .map(Remote::label)
                        .unwrap_or_else(|| doc.path.display().to_string()),
                ),
            );
        if doc.saving {
            header = header.child(tr(cx, "Saving…"));
        } else if doc.needs_attention() {
            if doc.discard {
                header = header
                    .when(doc.dirty && draft::root(cx).is_some(), |h| {
                        h.child(
                            button(cx, "Keep draft & close", p, false)
                                .debug_selector(|| "keep-draft".into())
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if s.active == Some(id) {
                                        s.keep_draft(w, cx)
                                    }
                                })),
                        )
                    })
                    .child(if doc.remote_attempt.is_some() {
                        "Save not confirmed."
                    } else {
                        "Discard changes?"
                    })
                    .child(
                        button(
                            cx,
                            if doc.remote_attempt.is_some() {
                                "Close without checking"
                            } else {
                                "Discard"
                            },
                            p,
                            false,
                        )
                        .text_color(p.red)
                        .debug_selector(|| "discard-document".into())
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.close_document(id, true, w, cx)),
                        ),
                    )
                    .child(
                        button(cx, "Keep editing", p, false)
                            .debug_selector(|| "keep-editing-document".into())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if let Some(d) = s.documents.tabs.iter_mut().find(|d| d.id == id) {
                                    d.discard = false;
                                    s.refocus(w, cx);
                                    cx.notify();
                                }
                            })),
                    );
            }
            if let Some(attempt) = &doc.remote_attempt {
                if !doc.discard {
                    header = if self.owner.is_some() {
                        header.child(tr(
                            cx,
                            "Return the file to the main window to check the remote save.",
                        ))
                    } else if attempt.checking.is_some() {
                        header.child(tr(cx, "Checking remote file…"))
                    } else {
                        header.child(
                            button(cx, "Check remote file", p, true)
                                .debug_selector(|| "check-remote-document".into())
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if s.active == Some(id) {
                                        s.check_remote_document(cx);
                                        s.refocus(w, cx);
                                    }
                                })),
                        )
                    };
                }
            } else if let Some(review) = doc.confirm_remote {
                let direct = review == Review::InPlace;
                header = header
                    .child(
                        button(
                            cx,
                            if direct {
                                "Overwrite in place"
                            } else {
                                "Confirm remote save"
                            },
                            p,
                            !direct,
                        )
                        .when(direct, |b| b.text_color(p.red))
                        .debug_selector(move || {
                            if direct {
                                "confirm-in-place".into()
                            } else {
                                "confirm-remote-save".into()
                            }
                        })
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if s.active == Some(id) {
                                s.save_reviewed(Some(review), cx);
                                s.refocus(w, cx)
                            }
                        })),
                    )
                    .child(
                        button(cx, "Cancel", p, false)
                            .debug_selector(|| "cancel-remote-save".into())
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(doc) = s.documents.tabs.iter_mut().find(|t| t.id == id)
                                {
                                    doc.confirm_remote = None;
                                    cx.notify();
                                }
                            })),
                    );
            } else {
                header = header.child(
                    button(cx, "Save", p, true)
                        .debug_selector(|| "save-document".into())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if s.active == Some(id) && s.dialog.is_none() {
                                s.save_document(cx);
                                s.refocus(w, cx)
                            }
                        })),
                );
            }
        } else {
            header = header.child(div().text_color(p.fg_dark).child(tr(
                cx,
                if matches!(doc.preview, preview::Preview::TextPrefix) {
                    "Read only · first 4 MiB"
                } else if doc.preview.read_only() {
                    "Read only"
                } else {
                    "UTF-8"
                },
            )));
        }
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .bg(crate::material::current(cx).panel(p))
                .child(header)
                .when_some(doc.confirm_remote, |d, review| {
                    let (color, label) = match review {
                        Review::InPlace => (p.red, "Atomic replacement unavailable. Nothing was written. In-place overwrite can damage the original if interrupted. Cancel to keep editing."),
                        Review::Atomic => (p.fg_dark, "Stage and replace this remote file. Owner and mode are checked. ACLs, hard links and extended attributes may change. Avoid concurrent saves."),
                    };
                    d.child(div().px_3().pb_2().text_color(color).child(label))
                })
                .when_some(doc.observation, |d, message| {
                    d.child(div().px_3().pb_2().text_color(p.fg_dark).child(message))
                })
                .when_some(doc.error.clone(), |d, error| {
                    d.child(div().px_3().pb_2().text_color(p.red).child(error))
                })
                .child(preview::content(doc, p, cx)),
        )
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod tests;
