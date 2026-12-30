//! Transfer the original editor, not a re-read copy. Only the receiving
//! workspace may handle editor events or present a new save confirmation.
use super::{Document, InputEvent, Remote, Workspace};
use crate::{DetachedPage, i18n::tr, layout::PageId};
use gpui::Context;
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
};

pub(crate) struct Reservation {
    path: PathBuf,
    session: Option<String>,
    retained: Rc<Cell<usize>>,
}

impl Reservation {
    pub(super) fn local_path(&self) -> Option<&Path> {
        self.session.is_none().then_some(self.path.as_path())
    }

    pub(super) fn remote_file(&self, remote: &Remote) -> bool {
        self.session.as_ref() == Some(&remote.id) && self.path.as_os_str() == remote.path.as_str()
    }
}

impl Document {
    pub(super) fn bind(&mut self, _workspace: &Workspace, cx: &mut Context<Workspace>) {
        self.bindings.clear();
        let id = self.id;
        self.bindings.push(cx.subscribe(
            &self.editor,
            move |this, editor, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(doc) = this.documents.tabs.iter_mut().find(|d| d.id == id)
                    && !doc.preview.read_only()
                {
                    doc.dirty = editor.read(cx).value().as_ref() != doc.original;
                    doc.discard = false;
                    doc.confirm_remote = None;
                    cx.notify();
                }
            },
        ));
        #[cfg(target_os = "macos")]
        if let super::preview::Preview::Movie(movie) = &self.preview
            && let Some(origin) = movie.origin.as_ref().and_then(|o| o.upgrade())
        {
            self.bindings
                .extend(_workspace.observe_movie_origin(&origin, cx));
        }
        if let Some(filter) = &self.filter {
            self.bindings
                .push(cx.subscribe(filter, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                }));
        }
    }

    pub(super) fn update_charge(&self) {
        if let Some(charge) = &self.detached_charge {
            charge.set(self.retained());
        }
    }

    pub(crate) fn reservation(&mut self) -> Reservation {
        let retained = Rc::new(Cell::new(self.retained()));
        self.detached_charge = Some(retained.clone());
        Reservation {
            path: self.path.clone(),
            session: self.remote.as_ref().map(|r| r.id.clone()),
            retained,
        }
    }
}

impl Workspace {
    pub(super) fn reservations(&self) -> impl Iterator<Item = &Reservation> {
        self.detached.values().filter_map(|page| match page {
            DetachedPage::Document(r) => Some(r),
            _ => None,
        })
    }

    pub(super) fn document_count(&self) -> usize {
        self.documents.tabs.len()
            + self.documents.bookmarks.len()
            + self
                .detached
                .values()
                .filter(|p| matches!(p, DetachedPage::Document(_) | DetachedPage::Bookmark))
                .count()
    }

    pub(super) fn document_bytes(&self) -> usize {
        self.documents
            .tabs
            .iter()
            .map(Document::retained)
            .sum::<usize>()
            + self.reservations().map(|r| r.retained.get()).sum::<usize>()
    }

    pub(crate) fn pending_document_for(&self, session: Option<&String>) -> bool {
        self.documents.pending_for(session)
            || session.is_some_and(|id| self.reservations().any(|r| r.session.as_ref() == Some(id)))
    }

    pub(crate) fn can_handoff_file(&self, id: PageId) -> bool {
        self.documents.bookmarks.contains_key(&id)
            || self.documents.tabs.iter().any(|d| d.id == id && !d.saving)
    }

    pub(crate) fn can_move_document(&mut self, id: PageId, cx: &mut Context<Self>) -> bool {
        if self.documents.bookmarks.contains_key(&id) {
            self.notice = Some(
                tr(
                    cx,
                    "Open the remote file before moving it to a separate window.",
                )
                .into(),
            );
            cx.notify();
            return false;
        }
        let Some(doc) = self.documents.tabs.iter().find(|d| d.id == id) else {
            return false;
        };
        if doc.saving {
            self.notice =
                Some(tr(cx, "Wait for the file to finish saving before moving it.").into());
            cx.notify();
            return false;
        }
        true
    }

    pub(crate) fn take_document(&mut self, id: PageId) -> Document {
        #[cfg(target_os = "macos")]
        if self.active == Some(id) {
            self.stop_movie();
        }
        let index = self
            .documents
            .tabs
            .iter()
            .position(|d| d.id == id)
            .expect("admitted page");
        let mut doc = self.documents.tabs.remove(index);
        doc.bindings.clear();
        doc.preview.suspend();
        doc.confirm_remote = None;
        doc.discard = false;
        if let Some(attempt) = &mut doc.remote_attempt {
            attempt.checking = None;
        }
        self.page_order.retain(|page| *page != id);
        let sibling = self.remove_from_group(id);
        if self.active == Some(id) {
            self.active = sibling.or_else(|| self.page_order.last().copied());
        }
        doc
    }

    pub(crate) fn receive_document(&mut self, mut doc: Document, cx: &mut Context<Self>) {
        if self.owner.is_none() {
            doc.detached_charge = None;
        }
        doc.bind(self, cx);
        self.documents.tabs.push(doc);
    }
}
