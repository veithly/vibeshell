//! Explicit recovery only. Never reconnect, read the old path, or write a
//! source document because of metadata recovered from a local draft.
use super::{Workspace, draft};
use crate::i18n::tr;
use crate::{Dialog, button, theme::Palette};
use gpui::{Context, Div, Window, div, prelude::*, px};

#[derive(Default)]
pub(super) struct Shelf {
    generation: u64,
    busy: bool,
    confirm: bool,
    index: usize,
    count: usize,
    item: Option<draft::Reviewed>,
}

impl Workspace {
    pub(crate) fn hide_drafts(&mut self) {
        let generation = self.documents.shelf.generation.wrapping_add(1);
        self.documents.shelf = Shelf {
            generation,
            ..Default::default()
        };
    }

    pub(super) fn keep_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = draft::root(cx) else { return };
        let Some(doc) = self
            .documents
            .tabs
            .iter_mut()
            .find(|d| Some(d.id) == self.active)
        else {
            return;
        };
        if doc.saving || !doc.dirty || !doc.discard {
            return;
        }
        let draft = match draft::Draft::capture(doc, cx) {
            Ok(d) => d,
            Err(e) => {
                doc.error = Some(e);
                cx.notify();
                return;
            }
        };
        doc.saving = true;
        doc.error = None;
        let id = doc.id;
        cx.spawn_in(window, async move |weak, cx| {
            let (result, text) = cx
                .background_spawn(async move { (draft::keep(&root, &draft), draft.text) })
                .await;
            let _ = weak.update_in(cx, |s, w, cx| {
                let Some(tab) = s.documents.tabs.iter_mut().find(|t| t.id == id) else {
                    return;
                };
                tab.saving = false;
                match result {
                    Err(e) => tab.error = Some(e),
                    Ok(_) => {
                        if s.active == Some(id)
                            && tab.discard
                            && tab.editor.read(cx).value().as_ref() == text
                        {
                            s.close_document(id, true, w, cx);
                            s.notice = Some(
                                "Encrypted draft kept on this device. Use Drafts to recover it."
                                    .into(),
                            );
                        } else {
                            s.notice =
                                Some("Earlier draft kept. Newer edits are still open.".into());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn show_drafts(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = draft::root(cx) else { return };
        if self.owner.is_some()
            || self.dialog.is_some_and(|d| d != Dialog::Drafts)
            || self.documents.shelf.busy
        {
            return;
        }
        self.cancel_remote_checks();
        self.cancel_gesture(cx);
        self.hide_drafts();
        self.dialog = Some(Dialog::Drafts);
        self.focus.focus(window, cx);
        self.notice = None;
        self.documents.shelf.busy = true;
        let generation = self.documents.shelf.generation;
        cx.spawn(async move |weak, cx| {
            let (index, count, loaded) = cx
                .background_spawn(async move {
                    match draft::list(&root) {
                        Ok(list) if list.is_empty() => (0, 0, Ok(None)),
                        Ok(list) => {
                            let idx = index.min(list.len() - 1);
                            (
                                idx,
                                list.len(),
                                draft::load(&root, list[idx].clone()).map(Some),
                            )
                        }
                        Err(e) => (0, 0, Err(e)),
                    }
                })
                .await;
            let _ = weak.update(cx, |s, cx| {
                let shelf = &mut s.documents.shelf;
                if s.dialog != Some(Dialog::Drafts) || shelf.generation != generation {
                    return;
                }
                shelf.busy = false;
                shelf.index = index;
                shelf.count = count;
                match loaded {
                    Ok(item) => shelf.item = item,
                    Err(e) => s.notice = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = &self.documents.shelf.item else {
            return;
        };
        // Apply only to a currently opened, unchanged original chosen by the
        // user. A matching session title alone never identifies a server.
        let Some(tab) = self
            .documents
            .tabs
            .iter_mut()
            .find(|t| Some(t.id) == self.active && item.draft.can_apply(t, cx))
        else {
            self.notice = Some(
                "Open and select the unchanged original in a tab first, or save a new copy.".into(),
            );
            cx.notify();
            return;
        };
        tab.editor.update(cx, |editor, cx| {
            editor.replace_all(item.draft.text.clone(), w, cx)
        });
        tab.dirty = tab.editor.read(cx).value().as_ref() != tab.original;
        tab.confirm_remote = None;
        tab.discard = false;
        tab.error = None;
        self.dismiss(w, cx);
        self.notice = Some("Draft restored into the editor only. Review and save when ready; the draft is retained.".into());
        cx.notify();
    }

    fn export_draft(&mut self, cx: &mut Context<Self>) {
        let Some(item) = &self.documents.shelf.item else {
            return;
        };
        let Some(dirs) = directories::UserDirs::new() else {
            self.notice = Some("No home directory available.".into());
            return;
        };
        let text = item.draft.text.clone();
        let picker = cx.prompt_for_new_path(dirs.home_dir(), Some("recovered.txt"));
        self.documents.shelf.busy = true;
        let generation = self.documents.shelf.generation;
        cx.spawn(async move |weak, cx| {
            let picked = picker.await;
            let ready = weak
                .read_with(cx, |s, _| {
                    s.dialog == Some(Dialog::Drafts) && s.documents.shelf.generation == generation
                })
                .unwrap_or(false);
            if !ready {
                return;
            }
            let result = match picked {
                Ok(Ok(Some(path))) => Some(
                    cx.background_spawn(async move { draft::export(&path, &text) })
                        .await,
                ),
                Ok(Ok(None)) => None,
                _ => Some(Err("File picker unavailable.".to_string())),
            };
            let _ = weak.update(cx, |s, cx| {
                if s.dialog != Some(Dialog::Drafts) || s.documents.shelf.generation != generation {
                    return;
                }
                s.documents.shelf.busy = false;
                s.notice = result.map(|answer| match answer {
                    Ok(()) => {
                        "Saved a new local copy. Original and encrypted draft unchanged.".into()
                    }
                    Err(e) => format!("Could not save a new copy: {e}"),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn delete_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = draft::root(cx) else { return };
        let shelf = &mut self.documents.shelf;
        if !shelf.confirm || shelf.busy {
            return;
        }
        let Some(item) = shelf.item.take() else {
            return;
        };
        shelf.busy = true;
        let generation = shelf.generation;
        cx.spawn_in(window, async move |weak, cx| {
            let result = cx.background_spawn(async move { item.delete(&root) }).await;
            let _ = weak.update_in(cx, |s, w, cx| {
                let shelf = &mut s.documents.shelf;
                if s.dialog != Some(Dialog::Drafts) || shelf.generation != generation {
                    return;
                }
                shelf.busy = false;
                let i = shelf.index;
                s.show_drafts(i, w, cx);
                if let Err(e) = result {
                    s.notice = Some(e);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn draft_view(&self, p: Palette, cx: &Context<Self>) -> Div {
        let shelf = &self.documents.shelf;
        let mut view = div().size_full().flex().flex_col().gap_3().p_4();
        let mut row = div().flex().gap_2().flex_none().items_center().child(
            div()
                .flex_1()
                .text_size(px(16.))
                .child(tr(cx, "Encrypted drafts · this device")),
        );
        if !shelf.busy && shelf.count > 1 {
            let i = shelf.index;
            let n = shelf.count;
            row = row
                .child(button(cx, "Previous", p, false).on_click(
                    cx.listener(move |s, _, w, cx| s.show_drafts((i + n - 1) % n, w, cx)),
                ))
                .child(format!("{} / {n}", i + 1))
                .child(
                    button(cx, "Next", p, false).on_click(
                        cx.listener(move |s, _, w, cx| s.show_drafts((i + 1) % n, w, cx)),
                    ),
                );
        }
        view = view.child(
            row.child(
                button(cx, "Close", p, false)
                    .debug_selector(|| "close-drafts".into())
                    .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
            ),
        );
        if shelf.busy {
            return view.child(tr(cx, "Working…"));
        }
        let Some(item) = &shelf.item else {
            return view.child(if shelf.count == 0 {
                "No saved drafts."
            } else {
                "Unable to open this draft."
            });
        };
        let sample: String = item.draft.text.chars().take(8192).collect();
        let more = sample.len() != item.draft.text.len();
        let actions = div().flex().flex_none().gap_2().flex_wrap();
        let actions = if shelf.confirm {
            actions
                .child(tr(cx, "Delete this draft permanently?"))
                .child(
                    button(cx, "Cancel", p, false).on_click(cx.listener(|s, _, _, cx| {
                        s.documents.shelf.confirm = false;
                        cx.notify();
                    })),
                )
                .child(
                    button(cx, "Confirm deletion", p, false)
                        .text_color(p.red)
                        .debug_selector(|| "confirm-draft-delete".into())
                        .on_click(cx.listener(|s, _, w, cx| s.delete_draft(w, cx))),
                )
        } else {
            actions
                .child(
                    button(cx, "Restore into selected tab", p, true)
                        .debug_selector(|| "apply-draft".into())
                        .on_click(cx.listener(|s, _, w, cx| s.apply_draft(w, cx))),
                )
                .child(
                    button(cx, "Save a copy…", p, false)
                        .debug_selector(|| "export-draft".into())
                        .on_click(cx.listener(|s, _, _, cx| s.export_draft(cx))),
                )
                .child(
                    button(cx, "Delete draft", p, false)
                        .debug_selector(|| "delete-draft".into())
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.documents.shelf.confirm = true;
                            cx.notify();
                        })),
                )
        };
        view.child(div().flex_none().overflow_hidden().child(item.draft.title()))
            .child(div().flex_none().text_color(p.fg_dark).child(tr(cx, "Select the unchanged original before restoring. This does not save the file or reconnect.")))
            .child(div().id("draft-text").flex_1().min_h_0().overflow_y_scroll().bg(p.bg_dark).rounded_md().p_2().child(sample))
            .when(more,|v|v.child(tr(cx, "Preview limited to the first 8,192 characters.")))
            .child(actions)
    }
}
