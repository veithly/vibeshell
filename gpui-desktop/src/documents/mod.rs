//! Standalone, main-window document tabs. They share the tab rail and
//! keyboard navigation with sessions, not their transports or snapshot.
mod draft;
mod io;
mod kind;
#[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
pub(super) mod pdf_worker;
mod preview;
mod recovery;
mod remote;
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

use crate::{
    Workspace, button, icon, launcher::tool, layout::PageId, terminal::Preferences, theme::Palette,
};
use gpui::{
    App, Context, Div, Entity, MouseButton, PathPromptOptions, Role, Stateful, Window, div,
    prelude::*, px,
};
use gpui_base::input::{EditorState, InputEvent, InputState};

#[derive(Default)]
pub(super) struct Documents {
    tabs: Vec<Document>,
    opening: bool,
    shelf: recovery::Shelf,
    launch_paths: Vec<PathBuf>,
    next_check: u64,
}

struct Document {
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

impl Documents {
    pub(super) fn ids(&self) -> impl Iterator<Item = PageId> + '_ {
        self.tabs.iter().map(|tab| tab.id)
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
        self.tabs
            .iter()
            .map(|tab| tab.id)
            .chain(self.documents.ids())
    }

    pub(super) fn allocate_page(&mut self) -> PageId {
        let mut id = self.next_id;
        while self.page_ids().any(|existing| existing == id) || self.detached.contains_key(&id) {
            id = id.wrapping_add(1);
        }
        self.next_id = id.wrapping_add(1);
        id
    }

    pub(super) fn has_active_document(&self) -> bool {
        self.documents.ids().any(|id| Some(id) == self.active)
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

    /// Explicit cold-start paths only. Never run a command, handle a URL,
    /// or consume file associations from another running instance.
    pub(super) fn queue_documents(
        &mut self,
        cwd: &Path,
        args: impl IntoIterator<Item = OsString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.owner.is_some() {
            return;
        }
        self.documents.launch_paths = args
            .into_iter()
            .filter(|arg| {
                let text = arg.to_string_lossy();
                !text.is_empty() && !text.starts_with('-') && !text.contains("://")
            })
            .map(|arg| cwd.join(arg))
            .collect();
        self.open_launch_documents(window, cx);
    }

    pub(super) fn open_launch_documents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Restore first, so saved session IDs never collide with document IDs.
        if self.dialog.is_none() && !self.documents.launch_paths.is_empty() {
            let paths = std::mem::take(&mut self.documents.launch_paths);
            self.load_documents(Some(paths), window, cx);
        }
    }

    pub(super) fn pick_documents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_documents(None, window, cx);
    }

    fn load_documents(
        &mut self,
        paths: Option<Vec<PathBuf>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.owner.is_some() || self.dialog.is_some() || self.documents.opening {
            return;
        }
        self.cancel_gesture(cx);
        self.documents.opening = true;
        let picker = paths.is_none().then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some("Open files".into()),
            })
        });
        cx.spawn_in(window, async move |this, cx| {
            let selection = if let Some(picker) = picker {
                match picker.await {
                    Ok(Ok(selected)) => Ok(selected),
                    _ => Err("The system file picker is unavailable."),
                }
            } else {
                Ok(paths)
            };
            let result = match selection {
                Ok(Some(paths)) => {
                    let Ok((open, used)) = this.read_with(cx, |s, _| {
                        let tabs = &s.documents.tabs;
                        (
                            tabs.iter()
                                .filter(|t| t.remote.is_none())
                                .map(|t| t.path.clone())
                                .collect(),
                            tabs.iter().map(Document::retained).sum(),
                        )
                    }) else {
                        return;
                    };
                    Ok(Some(
                        cx.background_spawn(async move { io::load(paths, open, used) })
                            .await,
                    ))
                }
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.documents.opening = false;
                match result {
                    Ok(Some(batch)) => this.open_documents(batch, window, cx),
                    Ok(None) => (),
                    Err(error) => this.notice = Some(error.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_documents(&mut self, batch: io::Batch, window: &mut Window, cx: &mut Context<Self>) {
        let mut selected = None;
        for (path, text) in batch.files {
            if let Some(tab) = self
                .documents
                .tabs
                .iter()
                .find(|t| t.remote.is_none() && t.path == path)
            {
                selected = Some(tab.id);
                continue;
            }
            // A duplicate may have closed during asynchronous loading.
            let Some(loaded) = text else { continue };
            // Other tabs can grow while a background decoder is running.
            let used: usize = self.documents.tabs.iter().map(Document::retained).sum();
            if self.documents.tabs.len() >= io::MAX_TABS
                || used + loaded.text.len() + loaded.preview.memory() > io::BATCH_LIMIT
            {
                self.notice = Some("Close some files before opening another document.".into());
                break;
            }
            let id = self.insert_document(path, loaded, None, window, cx);
            selected = Some(id);
        }
        // Do not move focus out of a dialog that opened during a long read.
        if self.dialog.is_none()
            && let Some(id) = selected
        {
            self.activate(id, window, cx);
        }
        if batch.error.is_some() {
            self.notice = batch.error;
        }
        cx.notify();
    }

    fn insert_document(
        &mut self,
        path: PathBuf,
        loaded: preview::Loaded,
        remote: Option<Remote>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PageId {
        let preview::Loaded {
            text: original,
            preview,
        } = loaded;
        let wrap = cx.global::<Preferences>().wrap;
        let id = self.allocate_page();
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .default_value(original.clone())
                .line_number(true)
                .soft_wrap(wrap)
                .folding(false)
                .autocorrect(false)
        });
        cx.subscribe(&editor, move |this, editor, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(doc) = this.documents.tabs.iter_mut().find(|d| d.id == id)
                && !doc.preview.is_binary()
            {
                doc.dirty = editor.read(cx).value().as_ref() != doc.original;
                doc.discard = false;
                doc.confirm_remote = None;
                cx.notify();
            }
        })
        .detach();
        self.documents.tabs.push(Document {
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
            discard: false,
            error: None,
        });
        id
    }

    pub(super) fn save_document(&mut self, cx: &mut Context<Self>) {
        self.save_reviewed(None, cx)
    }

    fn save_reviewed(&mut self, confirmed: Option<Review>, cx: &mut Context<Self>) {
        if self.dialog.is_some() {
            return;
        }
        let held: usize = self.documents.tabs.iter().map(Document::retained).sum();
        let Some(tab) = self
            .documents
            .tabs
            .iter_mut()
            .find(|d| Some(d.id) == self.active)
        else {
            return;
        };
        if tab.preview.is_binary() || tab.saving {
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
        if remote.is_some()
            && (edited.len() > crate::panels::paths::MAX_EDIT_BYTES
                || held + edited.len() > io::BATCH_LIMIT)
        {
            tab.error = Some(
                "Cannot hold this save for verification (1 MiB per attempt, 32 MiB total).".into(),
            );
            cx.notify();
            return;
        }
        let edited: Arc<str> = Arc::from(edited.as_ref());
        tab.remote_attempt = remote.as_ref().map(|_| RemoteAttempt {
            bytes: edited.clone(),
            checking: None,
        });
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
        let Some(index) = self.documents.tabs.iter().position(|d| d.id == id) else {
            return;
        };
        let tab = &mut self.documents.tabs[index];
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
        self.documents
            .tabs
            .remove(index)
            .preview
            .release(window, cx);
        if self.active == Some(id) {
            self.active = self
                .documents
                .tabs
                .get(index)
                .or(self.documents.tabs.last())
                .map(|d| d.id)
                .or_else(|| self.tabs.last().map(|t| t.id));
            self.reveal_active();
            self.refocus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn document_tab(&self, id: PageId, p: Palette, cx: &Context<Self>) -> Stateful<Div> {
        let doc = self
            .documents
            .tabs
            .iter()
            .find(|d| d.id == id)
            .expect("tab from document list");
        let title = if let Some(remote) = &doc.remote {
            format!(
                "{} · {}",
                remote.title,
                remote.path.rsplit('/').next().unwrap_or_default()
            )
        } else {
            doc.path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        div()
            .id(("document-tab", id))
            .debug_selector(move || format!("document-tab-{id}"))
            .role(Role::Tab)
            .aria_label(title.clone())
            .h(px(36.))
            .rounded(px(12.))
            .border_1()
            .border_color(gpui::transparent_black())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .cursor_pointer()
            .when(self.active == Some(id), |d| {
                d.bg(p.bg).border_color(p.bg_hl).shadow_sm()
            })
            .hover(move |d| d.bg(p.bg_hl))
            .child(icon::icon(icon::DOCUMENT, 15., p.fg_dark))
            .child(div().w(px(112.)).truncate().child(title))
            .when(doc.dirty || doc.remote_attempt.is_some(), |d| {
                d.child(div().size(px(7.)).rounded_full().bg(p.accent))
            })
            .on_click(cx.listener(move |s, _, w, cx| s.activate(id, w, cx)))
            .child(
                tool("Close file", icon::CLOSE, p)
                    .size(px(20.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.close_document(id, false, w, cx);
                    })),
            )
    }

    pub(super) fn document_view(&self, p: Palette, cx: &Context<Self>) -> Option<Div> {
        let doc = self
            .documents
            .tabs
            .iter()
            .find(|d| Some(d.id) == self.active)?;
        let id = doc.id;
        let mut header = div().flex().items_center().gap_2().p_2().flex_none().child(
            div().flex_1().min_w_0().truncate().child(
                doc.remote
                    .as_ref()
                    .map(Remote::label)
                    .unwrap_or_else(|| doc.path.display().to_string()),
            ),
        );
        if doc.saving {
            header = header.child("Saving…");
        } else if doc.needs_attention() {
            if doc.discard {
                header = header
                    .when(doc.dirty && draft::root(cx).is_some(), |h| {
                        h.child(
                            button("Keep draft & close", p, false)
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
                        button("Keep editing", p, false)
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
                    header = if attempt.checking.is_some() {
                        header.child("Checking remote file…")
                    } else {
                        header.child(
                            button("Check remote file", p, true)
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
                        button("Cancel", p, false)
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
                    button("Save", p, true)
                        .debug_selector(|| "save-document".into())
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.save_document(cx);
                            s.refocus(w, cx)
                        })),
                );
            }
        } else {
            header = header.child(
                div()
                    .text_color(p.fg_dark)
                    .child(if doc.preview.is_binary() {
                        "Read only"
                    } else {
                        "UTF-8"
                    }),
            );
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
