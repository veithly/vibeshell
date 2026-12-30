//! The browser and editor share the same session-bound queue. No fallback
//! to a local file operation is ever attempted on a remote error.
use super::{Panels, button, field, input, paths, row};
use crate::i18n::{localized, tr};
use crate::{documents::FileKind, theme::Palette};
use directories::UserDirs;
use gpui::{
    ClipboardItem, Context, Div, Entity, ExternalPaths, Focusable, PathPromptOptions, Role, Window,
    div, prelude::*, px, uniform_list,
};
use gpui_base::input::{Editor, EditorState, InputEvent, InputState};
use std::{path::PathBuf, sync::mpsc::TryRecvError, time::Duration};
use vibeshell_native_core::{
    ArchiveOutcome, Sftp, SftpCommand as Command, SftpEntry as Entry, SftpResponse as Response,
};

fn is_archive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tar.xz", ".txz", ".tar", ".zip", ".gz", ".bz2",
        ".xz", ".7z", ".rar",
    ]
    .iter()
    .any(|suffix| lower.ends_with(suffix))
}

mod archives;
mod delete;
mod prompt;
mod transfers;
mod updates;
mod views;
use transfers::{Direction, Plan};

#[derive(Default)]
pub(super) struct Files {
    generation: u64,
    id: String,
    session: Option<Sftp>,
    location: String,
    entries: Vec<Entry>,
    browser: views::Browser,
    // Selection indices belong to this listing, not just the SSH session.
    rows_revision: u64,
    queue_revision: u64,
    selected: std::collections::BTreeSet<usize>,
    anchor: Option<usize>,
    running: Option<transfers::Running>,
    report: Option<transfers::Report>,
    deleted: Option<delete::Receipt>,
    archived: Option<archives::Receipt>,
    busy: Option<&'static str>,
    notice: Option<Result<String, String>>,
    prompt: Option<Prompt>,
    prompt_layout: prompt::Layout,
    document: Option<Document>,
}

struct Document {
    path: String,
    original: String,
    editor: Option<Entity<EditorState>>,
    dirty: bool,
}

enum Prompt {
    Path(Entity<InputState>),
    Mkdir(Entity<InputState>),
    Rename(Entry, Entity<InputState>),
    Delete(delete::Review),
    Transfer(Plan),
    Update(updates::Review),
    Compress {
        entries: archives::Review,
        input: Entity<InputState>,
        format: &'static str,
    },
    Extract(archives::Review),
    Save,
    InPlace,
    Discard,
}

impl Files {
    pub(in crate::panels) fn cancel_bound_review(&mut self) -> bool {
        if self.busy == Some("Comparing…")
            && let Some(running) = &mut self.running
        {
            running.stop();
            return true;
        }
        if !matches!(
            self.prompt,
            Some(Prompt::Compress { .. } | Prompt::Extract(_) | Prompt::Update(_))
        ) {
            return false;
        }
        self.prompt = None;
        true
    }

    pub(super) fn dirty(&self) -> bool {
        self.document.as_ref().is_some_and(|d| d.dirty)
    }

    pub(super) fn invalidate_rows(&mut self) {
        // A filter change must not invalidate an in-flight transfer or picker.
        self.cancel_delete();
        self.cancel_bound_review();
        self.rows_revision = self.rows_revision.wrapping_add(1);
        self.browser.dismiss_menu();
        self.browser.pending = None;
        self.clear_selection();
    }

    fn clear_selection(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.browser.cursor = None;
    }

    fn visible_indices(&self, show_hidden: bool) -> impl Iterator<Item = usize> + '_ {
        self.entries
            .iter()
            .enumerate()
            .filter(move |(_, entry)| show_hidden || !entry.name.starts_with('.'))
            .map(|(i, _)| i)
    }

    fn select_row(&mut self, index: usize, modifiers: gpui::Modifiers, show_hidden: bool) {
        self.browser.cursor = Some(index);
        if modifiers.platform || modifiers.control {
            if !self.selected.remove(&index) {
                self.selected.insert(index);
            }
        } else if modifiers.shift
            && let Some(anchor) = self.anchor
        {
            let range = anchor.min(index)..=anchor.max(index);
            self.selected = self
                .visible_indices(show_hidden)
                .filter(|i| range.contains(i))
                .collect();
            return; // Repeated Shift-clicks extend or shrink from the same row.
        } else {
            self.selected.clear();
            self.selected.insert(index);
        }
        self.anchor = Some(index);
    }

    fn selected_entries(&self) -> impl Iterator<Item = &Entry> {
        self.selected.iter().map(|&index| &self.entries[index])
    }

    fn paths_to_copy(&self) -> String {
        if self.selected.is_empty() {
            return self.location.clone();
        }
        // Both backends return absolute paths in display order. Do not join
        // remote names with the host platform's separator or normalize them.
        self.selected_entries()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn set_wrap(&self, wrap: bool, window: &mut Window, cx: &mut Context<Panels>) {
        if let Some(view) = self.document.as_ref().and_then(|d| d.editor.as_ref()) {
            view.update(cx, |view, cx| view.set_soft_wrap(wrap, window, cx));
        }
    }

    pub(super) fn is_local(&self) -> bool {
        self.session.as_ref().is_some_and(Sftp::is_local)
    }

    fn selected(&self) -> Option<&Entry> {
        if self.selected.len() != 1 {
            return None;
        }
        self.entries.get(*self.selected.first()?)
    }

    fn matches_row(&self, generation: u64, index: usize, path: &str, is_dir: bool) -> bool {
        self.generation == generation
            && self
                .entries
                .get(index)
                .is_some_and(|e| e.path == path && e.is_dir == is_dir)
    }

    pub(super) fn busy(&self) -> bool {
        self.busy.is_some()
    }

    fn ready(&self) -> bool {
        self.session.is_some() && self.busy.is_none() && self.prompt.is_none()
    }

    fn target(&self, name: &str) -> Result<String, String> {
        if self.location == "." || self.location.is_empty() {
            return Err("Open a directory before writing files.".into());
        }
        let path = paths::child(&self.location, name)?;
        if self.entries.iter().any(|entry| entry.path == path) {
            return Err("That name is already in use. Choose another.".into());
        }
        Ok(path)
    }
}

impl Panels {
    pub(crate) fn revoke_bound_review(&mut self, cx: &mut Context<Self>) {
        if self.files.cancel_bound_review() {
            cx.notify();
        }
    }

    #[cfg(all(test, feature = "ui-tests"))]
    pub(crate) fn listing_directory(&self) -> bool {
        self.files.busy == Some("Loading…")
    }

    pub fn set_sftp(
        &mut self,
        session_id: String,
        sftp: Option<Sftp>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.files.id == session_id && self.files.session.is_some() == sftp.is_some() {
            return true;
        }
        if self.files.busy() {
            return false;
        }
        if self.files.dirty() {
            self.request_discard(cx);
            return false;
        }
        self.files = Files {
            generation: self.files.generation.wrapping_add(1),
            id: session_id,
            session: sftp,
            location: ".".into(),
            browser: views::Browser::load(cx),
            ..Default::default()
        };
        if self.files.session.is_some() {
            self.list(".".into(), cx);
        }
        cx.notify();
        true
    }

    pub(super) fn request_discard(&mut self, cx: &mut Context<Self>) {
        if self.files.busy.is_none() && self.files.dirty() {
            self.files.prompt = Some(Prompt::Discard);
            cx.notify();
        }
    }

    fn fail(&mut self, error: impl Into<String>, cx: &mut Context<Self>) {
        self.files.browser.pending = None;
        self.files.notice = Some(Err(error.into()));
        cx.notify();
    }

    fn request(
        &mut self,
        label: &'static str,
        command: Command,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Response, &mut Context<Self>) + 'static,
    ) {
        if self.files.busy.is_some() {
            return;
        }
        let Some(session) = self.files.session.as_ref() else {
            return;
        };
        let archive = matches!(&command, Command::Compress { .. } | Command::Extract { .. });
        let deadline = command.save_deadline();
        let receiver = match session.request(command) {
            Ok(receiver) => receiver,
            Err(_) if archive => {
                return done(self, Response::Archived(ArchiveOutcome::Skipped), cx);
            }
            Err(error) => return self.fail(error, cx),
        };
        self.files.busy = Some(label);
        self.files.notice = None;
        let generation = self.files.generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            // The native service owns the I/O worker. Never block a GPUI
            // executor on a synchronous receive, especially during transfers.
            let result = loop {
                match receiver.try_recv() {
                    Ok(result) => break result,
                    Err(TryRecvError::Disconnected) if archive => {
                        break Ok(Response::Archived(ArchiveOutcome::Unconfirmed));
                    }
                    Err(TryRecvError::Disconnected) => break Err("File service stopped.".into()),
                    Err(TryRecvError::Empty) => {
                        if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
                            break Err(
                                "SFTP save timeout. Verify the file before retrying; edits kept."
                                    .into(),
                            );
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(40))
                            .await;
                        if !this
                            .read_with(cx, |this, _| this.files.generation == generation)
                            .unwrap_or(false)
                        {
                            return;
                        }
                    }
                }
            };
            let _ = this.update(cx, |this, cx| {
                if this.files.generation != generation {
                    return;
                }
                this.files.busy = None;
                match result {
                    Ok(response) => done(this, response, cx),
                    // Pre-submit queue/session errors cannot have sent an exec.
                    Err(_) if archive => {
                        done(this, Response::Archived(ArchiveOutcome::Skipped), cx)
                    }
                    Err(error) => this.fail(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn list(&mut self, path: String, cx: &mut Context<Self>) {
        self.files.dismiss_menu();
        self.list_selecting(path, None, cx);
    }

    fn list_selecting(&mut self, path: String, target: Option<Entry>, cx: &mut Context<Self>) {
        self.files.cancel_delete();
        self.files.cancel_bound_review();
        self.files.archived = None;
        self.files.deleted = None;
        let revision = self.files.rows_revision;
        let expected_parent = target.as_ref().map(|_| path.clone());
        self.files.clear_selection();
        self.request(
            "Loading…",
            Command::List(path),
            cx,
            move |this, response, cx| {
                let Response::Entries(entries) = response else {
                    return this.fail("Unexpected listing response.", cx);
                };
                let Some(cwd) = this.files.session.as_ref().and_then(Sftp::cwd) else {
                    return this.fail("Could not resolve directory.", cx);
                };
                let unchanged = revision == this.files.rows_revision;
                let same_parent = expected_parent.as_ref().is_none_or(|path| path == &cwd);
                let pending = this.files.browser.pending.take();
                this.files.install_listing(cwd, entries);
                this.files.prompt = None;
                // An ancestor column is a snapshot. Re-establish the queue's
                // cwd and find the exact visible entry, never its old index.
                if unchanged
                    && this.files.browser.viewport.is_some()
                    && let Some(target) = target
                {
                    let index = this.files.visible_indices(this.show_hidden).find(|&i| {
                        let entry = &this.files.entries[i];
                        same_parent && entry.path == target.path && entry.is_dir == target.is_dir
                    });
                    if let Some(index) = index {
                        this.files
                            .select_row(index, gpui::Modifiers::none(), this.show_hidden);
                        this.files.reveal_cursor(this.show_hidden);
                        if let Some(click) = pending {
                            if let Some(origin) = click.menu {
                                this.files.present_menu(origin);
                            } else if let Some(handle) = click.open {
                                this.open_relisted_file(handle, target.path, cx);
                            } else {
                                this.files.rebind_click(&target.path);
                            }
                        }
                    } else {
                        this.fail(tr(cx, "The entry changed. Select it again."), cx);
                    }
                }
            },
        );
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.list(self.files.location.clone(), cx);
    }

    fn rename_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.files.selected().cloned() {
            let input = self.prompt_input("Name", &entry.name, window, cx);
            self.files.prompt = Some(Prompt::Rename(entry, input));
        }
    }

    fn mkdir_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files.prompt = Some(Prompt::Mkdir(self.prompt_input("Name", "", window, cx)));
    }

    fn mutate(&mut self, command: Command, cx: &mut Context<Self>) {
        self.request("Working…", command, cx, |this, response, cx| {
            if matches!(response, Response::Done) {
                this.files.prompt = None;
                this.refresh(cx);
            } else {
                this.fail("Unexpected file operation response.", cx);
            }
        });
    }

    fn open_file_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(entry), Some(queue)) = (self.files.selected(), self.files.session.clone()) else {
            return;
        };
        if !self.files.ready() || self.files.document.is_some() || entry.is_dir {
            return;
        }
        if FileKind::named(&entry.name) == FileKind::Unsupported {
            return self.fail(FileKind::NO_VIEWER, cx);
        }
        let generation = self.files.generation;
        let revision = self.files.rows_revision;
        let session_id = self.files.id.clone();
        let entry = entry.clone();
        let panel = cx.entity();
        window.defer(cx, move |window, cx| {
            // Refresh clears selection without necessarily changing sessions.
            // Do not apply a deferred click to another row or a new queue.
            let files = &panel.read(cx).files;
            if !files.ready()
                || files.document.is_some()
                || files.generation != generation
                || files.rows_revision != revision
                || files.id != session_id
                || files
                    .selected()
                    .is_none_or(|e| e.is_dir || e.path != entry.path)
            {
                return;
            }
            if let Some(workspace) = window.root::<crate::Workspace>().flatten() {
                workspace.update(cx, |s, cx| {
                    s.open_panel_document(panel, session_id, entry, queue, window, cx)
                });
            }
        });
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.files.ready() || self.files.document.is_some() {
            return;
        }
        let Some(entry) = self.files.selected() else {
            return;
        };
        if entry.is_dir {
            return self.list(entry.path.clone(), cx);
        }
        if FileKind::named(&entry.name) != FileKind::Text
            || entry.size > paths::MAX_EDIT_BYTES as u64
        {
            return self.open_file_tab(window, cx);
        }
        let path = entry.path.clone();
        self.request(
            "Opening…",
            Command::Read(path.clone()),
            cx,
            move |this, response, cx| {
                let Response::Data(data) = response else {
                    return this.fail("Unexpected read response.", cx);
                };
                match paths::text(data) {
                    Ok(original) => {
                        this.files.document = Some(Document {
                            path,
                            original,
                            editor: None,
                            dirty: false,
                        })
                    }
                    Err(error) => this.fail(error, cx),
                }
            },
        );
    }

    /// Re-read before any overwrite. This catches changes since opening, but
    /// isn't a compare-and-swap: SFTP does not provide that guarantee.
    fn save(&mut self, in_place: bool, cx: &mut Context<Self>) {
        let Some(doc) = &self.files.document else {
            return;
        };
        if !doc.dirty || !self.files.ready() {
            return;
        }
        let Some(editor) = &doc.editor else {
            return;
        };
        let edited = editor.read(cx).value().to_string();
        if edited.len() > paths::MAX_EDIT_BYTES || edited.contains('\0') {
            return self.fail(
                "Save requires UTF-8 text up to 4 MiB without NUL bytes.",
                cx,
            );
        }
        let path = doc.path.clone();
        let data = edited.as_bytes().to_vec();
        let saved = move |this: &mut Self, response: Response, cx: &mut Context<Self>| {
            if matches!(response, Response::InPlaceReview) && !in_place {
                if this
                    .files
                    .document
                    .as_ref()
                    .and_then(|d| d.editor.as_ref())
                    .is_some_and(|e| e.read(cx).value().as_ref() == edited)
                {
                    this.files.prompt = Some(Prompt::InPlace);
                } else {
                    this.fail("File unchanged: edits changed during save review.", cx);
                }
                return;
            }
            match response {
                Response::Done => {}
                Response::SaveUnconfirmed(message) => {
                    return this.fail(
                        format!("{message} Inspect the file before reviewing a new save."),
                        cx,
                    );
                }
                _ => return this.fail("Unexpected save response.", cx),
            }
            if let Some(doc) = &mut this.files.document {
                // A user may continue editing while the write is in flight.
                doc.dirty = doc
                    .editor
                    .as_ref()
                    .is_some_and(|e| e.read(cx).value().as_ref() != edited);
                doc.original = edited;
                if let Some(entry) = this.files.entries.iter_mut().find(|e| e.path == doc.path) {
                    entry.size = doc.original.len() as u64;
                }
                this.files.notice = Some(Ok(if doc.dirty {
                    "Saved earlier changes. New edits remain."
                } else {
                    "Saved."
                }
                .into()));
            }
        };
        if !self.files.is_local() {
            // The remote queue performs its own exact re-read on this same
            // request, so expiry starts at confirmation, before waiting in line.
            let command =
                Command::reviewed_document(path, doc.original.as_bytes().to_vec(), data, in_place);
            return self.request("Saving…", command, cx, saved);
        }
        self.request(
            "Checking for changes…",
            Command::Read(path.clone()),
            cx,
            move |this, response, cx| {
                let Some(doc) = &this.files.document else {
                    return;
                };
                let Response::Data(current) = response else {
                    return this.fail("Unexpected read response.", cx);
                };
                if current != doc.original.as_bytes() {
                    return this.fail(
                        "File changed on disk. Your edits are intact. Copy them before reopening.",
                        cx,
                    );
                }
                this.request("Saving…", Command::Write { path, data }, cx, saved);
            },
        );
    }

    fn upload(&mut self, cx: &mut Context<Self>) {
        if !self.files.ready() {
            return;
        }
        let generation = self.files.generation;
        self.files.busy = Some("Selecting a file…");
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr(cx, "Choose files").into()),
        });
        cx.spawn(async move |this, cx| {
            let picked = picker.await;
            let _ = this.update(cx, |this, cx| {
                if this.files.generation != generation {
                    return;
                }
                this.files.busy = None;
                match picked {
                    Ok(Ok(Some(paths))) => this.offer_upload(&paths, cx),
                    Ok(Ok(None)) => (),
                    _ => this.fail("The system file picker is unavailable.", cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn download(&mut self, cx: &mut Context<Self>) {
        if !self.files.ready() {
            return;
        }
        let Some(entry) = self.files.selected() else {
            return;
        };
        let Some(dirs) = UserDirs::new() else {
            return self.fail("Home directory unavailable.", cx);
        };
        let remote = entry.path.clone();
        let generation = self.files.generation;
        let picker = cx.prompt_for_new_path(
            dirs.download_dir().unwrap_or_else(|| dirs.home_dir()),
            Some(paths::download_name(&entry.name)),
        );
        self.files.busy = Some("Selecting a destination…");
        cx.spawn(async move |this, cx| {
            let picked = picker.await;
            let _ = this.update(cx, |this, cx| {
                if this.files.generation != generation {
                    return;
                }
                this.files.busy = None;
                match picked {
                    Ok(Ok(Some(local))) => this.one_download(local, remote, cx),
                    Ok(Ok(None)) => (),
                    _ => this.fail("The system save dialog is unavailable.", cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.files.prompt.as_ref() else {
            return;
        };
        if self.files.busy()
            || self.page != super::Page::Files
            || !self.files.prompt_layout.can_confirm(window)
        {
            return;
        }
        let name = |field: &Entity<InputState>| field.read(cx).value().to_string();
        let operation = match prompt {
            Prompt::Path(input) => {
                let path = name(input);
                if path.is_empty() || path.chars().any(char::is_control) {
                    return self.fail("Enter a valid directory path.", cx);
                }
                return self.list(path, cx);
            }
            Prompt::Rename(entry, input) => {
                self.files.target(&name(input)).map(|to| Command::Rename {
                    from: entry.path.clone(),
                    to,
                })
            }
            Prompt::Mkdir(input) => self.files.target(&name(input)).map(Command::Mkdir),
            // Destructive actions require their own window-bound confirmation.
            Prompt::Delete(_) => return,
            Prompt::Update(_) => return self.confirm_update(window, cx),
            Prompt::Transfer(_) => {
                if let Some(Prompt::Transfer(plan)) = self.files.prompt.take() {
                    self.start_batch(plan, cx);
                }
                return;
            }
            Prompt::Compress { .. } | Prompt::Extract(_) => {
                return self.confirm_archive(window, cx);
            }
            Prompt::Save | Prompt::InPlace => {
                let in_place = matches!(prompt, Prompt::InPlace);
                self.files.prompt = None;
                return self.save(in_place, cx);
            }
            Prompt::Discard => {
                self.files.document = None;
                self.files.prompt = None;
                self.files.notice = None;
                cx.notify();
                return;
            }
        };
        match operation {
            Ok(command) => self.mutate(command, cx),
            Err(error) => self.fail(error, cx),
        }
    }

    fn prompt_input(
        &mut self,
        name: &'static str,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = field(name, initial, false, window, cx);
        window.focus(&input.read(cx).focus_handle(cx), cx);
        self.files.notice = None;
        input
    }

    fn editor_view(&mut self, window: &mut Window, p: Palette, cx: &mut Context<Self>) -> Div {
        let wrap = self.wrap;
        let Some(doc) = self.files.document.as_mut() else {
            return div();
        };
        let editor = doc
            .editor
            .get_or_insert_with(|| {
                let editor = cx.new(|cx| {
                    EditorState::new(window, cx)
                        .default_value(doc.original.clone())
                        .line_number(true)
                        .soft_wrap(wrap)
                        .folding(false)
                        .autocorrect(false)
                });
                cx.subscribe(&editor, |this, editor, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change)
                        && let Some(doc) = &mut this.files.document
                        && doc.editor.as_ref() == Some(&editor)
                    {
                        doc.dirty = editor.read(cx).value().as_ref() != doc.original;
                        this.files.notice = None;
                        // A confirmation references the previous revision. More
                        // typing must invalidate it, especially for discard.
                        this.files.prompt = None;
                        cx.notify();
                    }
                })
                .detach();
                window.focus(&editor.read(cx).focus_handle(cx), cx);
                editor
            })
            .clone();
        let header = div().flex_none().truncate().child(format!(
            "{}{}  ·  {}",
            if doc.dirty { "● " } else { "" },
            doc.path.rsplit('/').next().unwrap_or(&doc.path),
            paths::parent(&doc.path)
        ));
        let dirty = doc.dirty;
        let mut body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(header);
        if self.files.ready() {
            body = body.child(
                row()
                    .when(dirty, |bar| {
                        bar.child(
                            button(cx, p, "Save", |this, _, _| {
                                this.files.prompt = Some(Prompt::Save);
                                this.files.notice = None;
                            })
                            .text_color(p.accent),
                        )
                    })
                    .child(button(cx, p, "Copy text", |this, _, cx| {
                        if let Some(editor) =
                            this.files.document.as_ref().and_then(|d| d.editor.as_ref())
                        {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                editor.read(cx).value().to_string(),
                            ));
                            this.files.notice = Some(Ok("Text copied.".into()));
                        }
                    }))
                    .child(button(cx, p, "Back to files", |this, _, cx| {
                        if this.files.dirty() {
                            this.request_discard(cx);
                        } else {
                            this.files.document = None;
                            this.files.notice = None;
                        }
                    })),
            );
        }
        body.child(
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_hidden()
                .p(px(6.))
                .rounded_md()
                .bg(p.bg_dark)
                .font_family(if cfg!(target_os = "windows") {
                    "Consolas"
                } else if cfg!(target_os = "macos") {
                    "Menlo"
                } else {
                    "monospace"
                })
                .line_height(px(19.))
                .child(Editor::new(&editor)),
        )
    }

    fn select_all_rows(&mut self) {
        self.files.selected = self.files.visible_indices(self.show_hidden).collect();
        self.files.notice = None;
    }

    fn clear_selected_rows(&mut self) {
        self.files.clear_selection();
        self.files.notice = None;
    }

    fn copy_paths(&mut self, cx: &mut Context<Self>) {
        if !self.files.ready() || self.files.document.is_some() {
            return;
        }
        if self.files.location == "." || self.files.location.is_empty() {
            return self.fail(tr(cx, "Open a directory before copying paths."), cx);
        }
        let count = self.files.selected.len();
        cx.write_to_clipboard(ClipboardItem::new_string(self.files.paths_to_copy()));
        self.files.notice = Some(Ok(if count > 1 {
            localized!(cx, "Copied {count} paths.", "已复制 {count} 个路径。")
        } else {
            tr(cx, "Path copied.").into()
        }));
    }

    pub(super) fn owns_file_session(&self, window: &Window, cx: &Context<Self>) -> bool {
        window
            .root::<crate::Workspace>()
            .flatten()
            .is_none_or(|workspace| {
                let ws = workspace.read(cx);
                ws.dialog.is_none()
                    && ws.current().is_some_and(|session| {
                        let session = session.read(cx);
                        session.panel == Some(super::Page::Files)
                            && session.panels == cx.entity()
                            && session.connected.as_ref() == Some(&self.files.id)
                    })
            })
    }

    fn file_browser_active(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.page == super::Page::Files
            && self.files.ready()
            && self.files.document.is_none()
            && !window
                .root::<crate::Workspace>()
                .flatten()
                .is_some_and(|ws| ws.read(cx).dialog.is_some())
    }

    fn file_list_active(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.files.browser.visible_in(window) && self.file_browser_active(window, cx)
    }

    fn go_to_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.files.location.clone();
        self.files.prompt = Some(Prompt::Path(self.prompt_input("Path", &path, window, cx)));
    }

    fn controls(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        row()
            .flex_none()
            .child(button(cx, p, "Home", |this, _, cx| {
                this.list(".".into(), cx)
            }))
            .child(button(cx, p, "Up", |this, _, cx| {
                this.list(paths::parent(&this.files.location), cx)
            }))
            .child(button(cx, p, "Refresh", |this, _, cx| this.refresh(cx)))
            .child(button(cx, p, "Go to…", Self::go_to_prompt))
            .child(button(cx, p, "Copy path", |this, _, cx| {
                this.copy_paths(cx)
            }))
            .child(button(cx, p, "New folder", Self::mkdir_prompt))
            .child(button(cx, p, "Upload", |this, _, cx| this.upload(cx)))
            .when(!self.files.is_local(), |bar| {
                bar.child(button(cx, p, "Upload folder", |this, _, cx| {
                    this.folder_picker(Direction::Upload, cx)
                }))
            })
            .when(!self.files.is_local(), |bar| {
                let label = if self.files.selected().is_some_and(|e| e.is_dir) {
                    "Sync into folder"
                } else {
                    "Sync here"
                };
                bar.child(button(cx, p, label, |this, window, cx| {
                    this.sync_folder_picker(false, window, cx)
                }))
                .child(button(cx, p, "Review updates…", |this, window, cx| {
                    this.sync_folder_picker(true, window, cx)
                }))
            })
    }

    fn selection_controls(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        // Keep primary actions together on the first line at 800 × 600.
        let compact =
            |b: gpui::Stateful<Div>| b.when(self.files.browser.compact(), |b| b.px(px(4.)));
        let mut primary = row()
            .gap(px(4.))
            .child(compact(button(cx, p, "Select all", |this, _, _| {
                this.select_all_rows()
            })))
            .when(!self.files.selected.is_empty(), |bar| {
                bar.child(compact(button(cx, p, "Clear selection", |this, _, _| {
                    this.clear_selected_rows()
                })))
            });
        let files = self.files.selected_entries().filter(|e| !e.is_dir).count();
        let mut secondary = row().when(
            !self.files.selected.is_empty() && !self.files.is_local(),
            |bar| {
                bar.child(button(cx, p, "Compress .tar.gz", |this, window, cx| {
                    this.open_compress_prompt("tar.gz", window, cx)
                }))
                .child(button(cx, p, "Compress .zip", |this, window, cx| {
                    this.open_compress_prompt("zip", window, cx)
                }))
            },
        );
        if self.files.selected.len() > 1 {
            let archives = self
                .files
                .selected_entries()
                .any(|entry| !entry.is_dir && is_archive_name(&entry.name));
            primary = primary
                .when(files > 0, |bar| {
                    bar.child(compact(button(cx, p, "Download files", |this, _, cx| {
                        this.download_selection(cx)
                    })))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(80.))
                        .truncate()
                        .text_size(px(12.))
                        .child(localized!(
                            cx,
                            "{} selected · {files} files",
                            "已选 {} 项 · {files} 个文件",
                            self.files.selected.len()
                        )),
                );
            secondary = secondary.when(archives && !self.files.is_local(), |bar| {
                bar.child(button(cx, p, "Extract archives", Self::extract_prompt))
            });
        } else if let Some(entry) = self.files.selected() {
            let archive = !entry.is_dir && is_archive_name(&entry.name);
            primary = primary
                .when(entry.is_dir && !self.files.is_local(), |bar| {
                    bar.child(button(cx, p, "Download folder", |this, _, cx| {
                        this.folder_picker(Direction::Download, cx)
                    }))
                })
                .when(
                    entry.is_dir || FileKind::named(&entry.name) == FileKind::Text,
                    |bar| {
                        let label = if entry.is_dir { "Open" } else { "Edit" };
                        bar.child(compact(button(cx, p, label, Self::open)).text_color(p.accent))
                    },
                )
                .when(!entry.is_dir, |bar| {
                    bar.child(compact(button(cx, p, "Open in tab", Self::open_file_tab)))
                        .child(compact(button(cx, p, "Download", |this, _, cx| {
                            this.download(cx)
                        })))
                })
                .when(!self.files.is_local() && archive, |bar| {
                    bar.child(compact(button(cx, p, "Extract", Self::extract_prompt)))
                });
            secondary = secondary.child(button(cx, p, "Rename", Self::rename_prompt));
        } else {
            let hint = if self.files.browser.columns_mode() {
                "Click a folder to expand · Double-click a file to open"
            } else {
                "Double-click to open · Ctrl/⌘ to toggle · Shift for range"
            };
            secondary = secondary
                .text_size(px(12.))
                .text_color(p.fg_dark)
                .child(tr(cx, hint));
        }
        if !self.files.selected.is_empty() {
            secondary =
                secondary.child(button(cx, p, "Delete", Self::delete_prompt).text_color(p.red));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(primary)
            .child(secondary)
    }

    pub(super) fn file_view(
        &mut self,
        window: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        self.expire_file_menu(window, cx);
        self.expire_delete(window, cx);
        self.expire_archive(window, cx);
        self.expire_update(window, cx);
        let mut body = div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.));
        if self.files.session.is_none() && !matches!(self.files.prompt, Some(Prompt::Discard)) {
            return body.child(
                div()
                    .text_color(p.fg_dark)
                    .child(tr(cx, "Open a connected session to browse files.")),
            );
        }
        // Allocate the review first. Only show the editor or listing
        // below it when there is room for both.
        if !self.files.busy()
            && let Some(prompt) = &self.files.prompt
        {
            self.files.browser.set_viewport(None);
            if let Prompt::Delete(review) = prompt {
                return body.child(self.delete_view(review, p, cx));
            }
            return body.child(self.prompt_view(p, cx));
        }
        self.files.prompt_layout.reset();
        if self.files.deleted.is_none()
            && self.files.archived.is_none()
            && self.files.report.is_some()
        {
            body = body.child(self.transfer_view(p, cx));
        }
        if let Some(busy) = self.files.busy {
            if self.files.running.is_none() && self.files.browser.pending.is_none() {
                body = body.child(div().flex_none().text_color(p.fg_dark).child(tr(cx, busy)));
            }
        }
        body = if self.files.document.is_some() {
            self.files.browser.set_viewport(None);
            body.child(self.editor_view(window, p, cx))
        } else {
            body.child(self.browser_area(p, cx))
        };
        if let Some(notice) = &self.files.notice
            && (notice.is_err() || self.files.document.is_some())
        {
            let (color, text) = match notice {
                Ok(s) => (p.green, s),
                Err(s) => (p.red, s),
            };
            body = body.child(div().flex_none().text_color(color).child(text.clone()));
        }
        body
    }
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
mod open_tests;

#[cfg(all(test, feature = "ui-tests"))]
mod tests {
    use super::*;
    use crate::panels::{Page, init};

    #[gpui::test]
    fn dirty_document_blocks_switch_and_survives_cancel(cx: &mut gpui::TestAppContext) {
        cx.update(init);
        let panel = cx.add_window(|_, cx| Panels::new(cx));
        panel
            .update(cx, |this, window, cx| {
                this.files.document = Some(Document {
                    path: "/fixture.txt".into(),
                    original: "before\r\n".into(),
                    editor: None,
                    dirty: false,
                });
                let _ = this.editor_view(window, crate::theme::palette("paper-white"), cx);
                let editor = this
                    .files
                    .document
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap()
                    .clone();
                assert_eq!(editor.read(cx).value().as_ref(), "before\r\n");
                editor.update(cx, |editor, cx| {
                    editor.replace_all("修改后\r\n", window, cx)
                });
            })
            .unwrap();
        cx.run_until_parked();
        panel
            .update(cx, |this, _, cx| {
                assert!(this.is_dirty());
                assert!(!this.set_sftp("other".into(), None, cx));
                assert!(matches!(this.files.prompt, Some(Prompt::Discard)));
                this.files.prompt = None; // Cancel
                this.show(Page::Settings, "ink-black", cx);
                this.show(Page::Files, "ink-black", cx);
                let editor = this
                    .files
                    .document
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                assert_eq!(editor.read(cx).value().as_ref(), "修改后\r\n");
                this.close(cx);
                assert!(matches!(this.files.prompt, Some(Prompt::Discard)));
            })
            .unwrap();
        cx.run_until_parked();
        panel
            .update(cx, |this, window, cx| {
                this.confirm(window, cx);
                assert!(!this.is_dirty());
                assert!(this.set_sftp("other".into(), None, cx));
            })
            .unwrap();
    }
}
