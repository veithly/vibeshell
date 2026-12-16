//! The browser and editor share the same session-bound queue. No fallback
//! to a local file operation is ever attempted on a remote error.
use super::{Panels, button, field, input, paths, row};
use crate::{documents::FileKind, theme::Palette};
use directories::UserDirs;
use gpui::{
    ClipboardItem, Context, Div, Entity, ExternalPaths, Focusable, PathPromptOptions, Role, Window,
    div, prelude::*, px, uniform_list,
};
use gpui_base::input::{Editor, EditorState, InputEvent, InputState};
use std::{path::PathBuf, sync::mpsc::TryRecvError, time::Duration};
use vibeshell_native_core::{
    Sftp, SftpCommand as Command, SftpEntry as Entry, SftpResponse as Response,
};

mod transfers;
use transfers::{Direction, Plan};

#[derive(Default)]
pub(super) struct Files {
    generation: u64,
    id: String,
    session: Option<Sftp>,
    location: String,
    entries: Vec<Entry>,
    selected: std::collections::BTreeSet<usize>,
    running: Option<transfers::Running>,
    report: Option<transfers::Report>,
    busy: Option<&'static str>,
    notice: Option<Result<String, String>>,
    prompt: Option<Prompt>,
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
    Delete(Entry),
    Transfer(Plan),
    Save,
    InPlace,
    Discard,
}

impl Files {
    pub(super) fn dirty(&self) -> bool {
        self.document.as_ref().is_some_and(|d| d.dirty)
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected.clear();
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
        let deadline = command.save_deadline();
        let receiver = match session.request(command) {
            Ok(receiver) => receiver,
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
                    Err(error) => this.fail(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn list(&mut self, path: String, cx: &mut Context<Self>) {
        self.request(
            "Loading…",
            Command::List(path),
            cx,
            |this, response, cx| {
                let Response::Entries(entries) = response else {
                    return this.fail("Unexpected listing response.", cx);
                };
                let Some(cwd) = this.files.session.as_ref().and_then(Sftp::cwd) else {
                    return this.fail("Could not resolve directory.", cx);
                };
                this.files.location = cwd;
                this.files.entries = entries;
                this.files.clear_selection();
                this.files.prompt = None;
            },
        );
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.list(self.files.location.clone(), cx);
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
        if FileKind::named(&entry.name) != FileKind::Text {
            return self.open_file_tab(window, cx);
        }
        if entry.size > paths::MAX_EDIT_BYTES as u64 {
            return self.fail("Editor limit: 1 MiB. Download this file instead.", cx);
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
                "Save requires UTF-8 text up to 1 MiB without NUL bytes.",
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
            prompt: Some("Choose files".into()),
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

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.files.prompt.as_ref() else {
            return;
        };
        if self.files.busy.is_some() {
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
            Prompt::Delete(entry) => Ok(if entry.is_dir {
                Command::Rmdir(entry.path.clone())
            } else {
                Command::RemoveFile(entry.path.clone())
            }),
            Prompt::Transfer(_) => {
                if let Some(Prompt::Transfer(plan)) = self.files.prompt.take() {
                    self.start_batch(plan, cx);
                }
                return;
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
        cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            let text = match &this.files.prompt {
                Some(Prompt::Path(field) | Prompt::Mkdir(field) | Prompt::Rename(_, field)) => {
                    field
                }
                _ => return,
            };
            if text == &input && matches!(event, InputEvent::PressEnter { .. }) {
                this.confirm(cx);
            }
        })
        .detach();
        window.focus(&input.read(cx).focus_handle(cx), cx);
        self.files.notice = None;
        input
    }

    fn prompt_view(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let Some(prompt) = &self.files.prompt else {
            return div();
        };
        let (title, action, text) = match prompt {
            Prompt::Delete(entry) => (
                format!("Delete {}? This cannot be undone.", entry.path),
                "Confirm delete",
                None,
            ),
            Prompt::InPlace => (
                "Atomic replacement unavailable. Nothing was written. In-place overwrite can damage the original if interrupted. Cancel to keep editing.".into(),
                "Overwrite in place",
                None,
            ),
            Prompt::Save => (
                if self.files.is_local() { "Replace the file on disk with your edited text?" } else {
                    "Stage and replace this remote file? Owner and mode are checked. ACLs, hard links and extended attributes may change. Avoid concurrent saves."
                }.into(),
                "Confirm save",
                None,
            ),
            Prompt::Discard => ("Discard unsaved changes?".into(), "Discard", None),
            Prompt::Path(field) => ("Go to directory".into(), "Go", Some(field)),
            Prompt::Mkdir(field) => ("Folder name".into(), "Create", Some(field)),
            Prompt::Rename(_, field) => ("New name".into(), "Apply", Some(field)),
            Prompt::Transfer(plan) => (
                plan.review(),
                if plan.direction == Direction::Upload {
                    "Confirm upload"
                } else {
                    "Confirm download"
                },
                None,
            ),
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(6.))
            .p(px(10.))
            .rounded_md()
            .border_1()
            .border_color(p.bg_hl)
            .child(
                div()
                    .id("file-confirmation-details")
                    .max_h(px(126.))
                    .overflow_y_scroll()
                    .child(title),
            )
            .when_some(text, |pane, text| pane.child(row().child(input(text, p))))
            .child(
                row()
                    .child(
                        button(cx, p, action, |this, _, cx| this.confirm(cx)).text_color(
                            if matches!(
                                prompt,
                                Prompt::Delete(_) | Prompt::Discard | Prompt::InPlace
                            ) {
                                p.red
                            } else {
                                p.accent
                            },
                        ),
                    )
                    .child(button(cx, p, "Cancel", |this, _, _| {
                        this.files.prompt = None;
                        this.files.notice = None;
                    })),
            )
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
            .child(button(cx, p, "Go to…", |this, w, cx| {
                let path = this.files.location.clone();
                this.files.prompt = Some(Prompt::Path(this.prompt_input("Path", &path, w, cx)));
            }))
            .child(button(cx, p, "Copy path", |this, _, cx| {
                let path = this
                    .files
                    .selected()
                    .map(|entry| &entry.path)
                    .unwrap_or(&this.files.location);
                cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                this.files.notice = Some(Ok("Path copied.".into()));
            }))
            .child(button(cx, p, "New folder", |this, w, cx| {
                this.files.prompt = Some(Prompt::Mkdir(this.prompt_input("Name", "", w, cx)));
            }))
            .child(button(cx, p, "Upload", |this, _, cx| this.upload(cx)))
            .when(!self.files.is_local(), |bar| {
                bar.child(button(cx, p, "Upload folder", |this, _, cx| {
                    this.folder_picker(Direction::Upload, cx)
                }))
            })
    }

    // Never insert controls above the list after selecting a row: that can
    // put a different file under the pointer between two clicks.
    fn selection_controls(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let mut controls = row().flex_none().min_h(px(28.));
        if self.files.selected.len() > 1 {
            let files = self
                .files
                .selected
                .iter()
                .filter(|&&i| !self.files.entries[i].is_dir)
                .count();
            return controls
                .child(format!(
                    "{} selected · {files} files",
                    self.files.selected.len()
                ))
                .when(files > 0, |bar| {
                    bar.child(button(cx, p, "Download files", |this, _, cx| {
                        this.download_selection(cx)
                    }))
                })
                .child(button(cx, p, "Clear selection", |this, _, _| {
                    this.files.clear_selection()
                }));
        }
        if let Some(entry) = self.files.selected() {
            controls = controls
                .when(entry.is_dir && !self.files.is_local(), |bar| {
                    bar.child(button(cx, p, "Download folder", |this, _, cx| {
                        this.folder_picker(Direction::Download, cx)
                    }))
                })
                .when(
                    entry.is_dir || FileKind::named(&entry.name) == FileKind::Text,
                    |bar| {
                        let label = if entry.is_dir { "Open" } else { "Edit" };
                        bar.child(button(cx, p, label, Self::open).text_color(p.accent))
                    },
                )
                .when(!entry.is_dir, |bar| {
                    bar.child(button(cx, p, "Open in tab", Self::open_file_tab))
                        .child(button(cx, p, "Download", |this, _, cx| this.download(cx)))
                })
                .child(button(cx, p, "Rename", |this, w, cx| {
                    if let Some(entry) = this.files.selected().cloned() {
                        let input = this.prompt_input("Name", &entry.name, w, cx);
                        this.files.prompt = Some(Prompt::Rename(entry, input));
                    }
                }))
                .child(
                    button(cx, p, "Delete", |this, _, _| {
                        this.files.prompt = this.files.selected().cloned().map(Prompt::Delete);
                        this.files.notice = None;
                    })
                    .text_color(p.red),
                );
        } else {
            controls = controls
                .text_size(px(12.))
                .text_color(p.fg_dark)
                .child("Double-click to open · Ctrl/⌘-click to select files");
        }
        controls
    }

    fn directory_view(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let visible: Vec<usize> = self
            .files
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| self.show_hidden || !entry.name.starts_with('.'))
            .map(|(i, _)| i)
            .collect();
        let count = visible.len();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.offer_upload(paths.paths(), cx)
            }))
            .child(
                div()
                    .flex_none()
                    .truncate()
                    .text_color(p.fg_dark)
                    .child(self.files.location.clone()),
            )
            .when(self.files.ready(), |pane| pane.child(self.controls(p, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(p.fg_dark)
                    .border_b_1()
                    .border_color(p.bg_hl)
                    .px(px(8.))
                    .pb(px(6.))
                    .child(div().flex_1().child(format!("Name ({count})")))
                    .child(div().w(px(78.)).child("Size"))
                    .child(div().w(px(48.)).child("Mode")),
            )
            .when(
                count == 0 && self.files.busy.is_none() && self.files.notice.is_none(),
                |pane| {
                    pane.child(
                        div()
                            .p(px(16.))
                            .text_color(p.fg_dark)
                            .child("No visible files. Drop a file here to upload."),
                    )
                },
            )
            .child(
                uniform_list(
                    "file-list",
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|row| {
                                let index = *visible.get(row)?;
                                let entry = this.files.entries.get(index)?;
                                let generation = this.files.generation;
                                let path = entry.path.clone();
                                let is_dir = entry.is_dir;
                                let mode = entry
                                    .permissions
                                    .map(|mode| format!("{:04o}", mode & 0o7777))
                                    .unwrap_or_else(|| "–".into());
                                let size = if entry.is_dir {
                                    "–".into()
                                } else {
                                    paths::size_label(entry.size)
                                };
                                Some(
                                    div()
                                        .id(format!("file-{generation}-{index}-{is_dir}-{path}"))
                                        .debug_selector(move || format!("files-row-{index}"))
                                        .w_full()
                                        .h(px(29.))
                                        .px(px(8.))
                                        .role(Role::ListItem)
                                        .aria_label(entry.name.clone())
                                        .flex()
                                        .items_center()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .when(this.files.selected.contains(&index), |r| {
                                            r.bg(p.bg_hl)
                                        })
                                        .hover(move |r| r.bg(p.bg_hl))
                                        .child(
                                            div()
                                                .w(px(16.))
                                                .text_color(p.accent)
                                                .child(if entry.is_dir { "▸" } else { " " }),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .child(entry.name.clone()),
                                        )
                                        .child(div().w(px(78.)).text_color(p.fg_dark).child(size))
                                        .child(div().w(px(48.)).text_color(p.fg_dark).child(mode))
                                        .on_click(cx.listener(
                                            move |this, event: &gpui::ClickEvent, window, cx| {
                                                if this.files.ready()
                                                    && this.files.matches_row(
                                                        generation, index, &path, is_dir,
                                                    )
                                                {
                                                    let modifiers = event.modifiers();
                                                    let toggle =
                                                        modifiers.platform || modifiers.control;
                                                    let same = !toggle
                                                        && this.files.selected.len() == 1
                                                        && this.files.selected.contains(&index);
                                                    if toggle
                                                        && this.files.selected.contains(&index)
                                                    {
                                                        this.files.selected.remove(&index);
                                                    } else {
                                                        if !toggle {
                                                            this.files.clear_selection();
                                                        }
                                                        this.files.selected.insert(index);
                                                    }
                                                    this.files.notice = None;
                                                    if same && event.click_count() == 2 {
                                                        this.open(window, cx);
                                                    }
                                                    cx.notify();
                                                }
                                            },
                                        )),
                                )
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            )
            .when(self.files.ready(), |pane| {
                pane.child(self.selection_controls(p, cx))
            })
    }

    pub(super) fn file_view(
        &mut self,
        window: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut body = div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.));
        if self.files.session.is_none() {
            return body.child(
                div()
                    .text_color(p.fg_dark)
                    .child("Open a connected session to browse files."),
            );
        }
        if self.files.report.is_some() {
            body = body.child(self.transfer_view(p, cx));
        }
        if let Some(busy) = self.files.busy {
            if self.files.running.is_none() {
                body = body.child(div().flex_none().text_color(p.fg_dark).child(busy));
            }
        } else if self.files.prompt.is_some() {
            body = body.child(self.prompt_view(p, cx));
        }
        body = if self.files.document.is_some() {
            body.child(self.editor_view(window, p, cx))
        } else {
            body.child(self.directory_view(p, cx))
        };
        if let Some(notice) = &self.files.notice {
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
                this.confirm(cx);
                assert!(!this.is_dirty());
                assert!(this.set_sftp("other".into(), None, cx));
            })
            .unwrap();
    }
}
