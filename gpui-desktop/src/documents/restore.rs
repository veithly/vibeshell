//! Restoring a local page reads today's file, never a serialized editor buffer.
//! SFTP tabs stay inert until a read is requested on the exact restored SSH page.
use super::{FileKind, Remote, Workspace, io, preview};
use crate::{
    Dialog, Session, button,
    i18n::tr,
    layout::PageId,
    snapshot::{SavedRemote, SavedTab},
    terminal::Preferences,
    theme::Palette,
};
use gpui::{App, Context, Div, WeakEntity, Window, div, prelude::*, px};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Default)]
pub(crate) struct RestoredFiles(BTreeMap<PathBuf, preview::Loaded>);

impl RestoredFiles {
    pub(crate) fn contains(&self, path: &std::path::Path) -> bool {
        self.0.contains_key(path)
    }

    pub(crate) fn install<'a>(
        mut self,
        workspace: &mut Workspace,
        pages: impl Iterator<Item = &'a SavedTab>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        for page in pages {
            if let Some(file) = &page.remote_file {
                let origin = workspace
                    .tabs
                    .iter()
                    .find(|t| t.id == file.origin)
                    .expect("validated SSH origin");
                let bookmark = Bookmark {
                    file: file.clone(),
                    origin: origin.session.downgrade(),
                    host: origin.session.read(cx).title.clone(),
                    observation: None,
                };
                workspace.receive_bookmark(page.id, bookmark, cx);
            } else if let Some(path) = &page.local_file
                && let Some(loaded) = self.0.remove(path)
            {
                workspace.install_document(page.id, path.clone(), loaded, None, window, cx);
            }
        }
    }
}

pub(crate) struct Bookmark {
    pub(super) file: SavedRemote,
    pub(super) origin: WeakEntity<Session>,
    host: String,
    observation: Option<gpui::Subscription>,
}

impl Bookmark {
    fn matches(&self, tab: &crate::Tab) -> bool {
        tab.id == self.file.origin && tab.session.entity_id() == self.origin.entity_id()
    }

    fn tab<'a>(&self, workspace: &'a Workspace, cx: &'a App) -> Option<&'a crate::Tab> {
        workspace.session_tabs(cx).find(|t| self.matches(t))
    }

    pub(super) fn title(&self) -> String {
        format!(
            "{} · {}",
            self.host,
            self.file.path.rsplit('/').next().unwrap_or_default()
        )
    }
}

impl Workspace {
    pub(crate) fn take_bookmark(&mut self, id: PageId) -> Option<Bookmark> {
        self.documents.bookmarks.remove(&id)
    }

    pub(crate) fn receive_bookmark(
        &mut self,
        id: PageId,
        mut bookmark: Bookmark,
        cx: &mut Context<Self>,
    ) {
        // The SSH tab may be in another window. Redraw this prompt when its
        // exact original Session connects or ends, without retaining the PTY.
        bookmark.observation = bookmark
            .origin
            .upgrade()
            .map(|session| cx.observe(&session, |_, _, cx| cx.notify()));
        self.documents.bookmarks.insert(id, bookmark);
    }

    pub(crate) fn saved_document(
        &self,
        id: PageId,
        root: &Workspace,
        cx: &App,
    ) -> Option<SavedTab> {
        let prefs = cx.global::<Preferences>();
        let mut page = SavedTab {
            id,
            remote_file: None,
            plugin: None,
            local_file: None,
            profile_id: None,
            route_revision: None,
        };
        if let Some(bookmark) = self.documents.bookmarks.get(&id) {
            let tab = bookmark.tab(root, cx)?;
            if !prefs.remember_remote_files || Self::saved_tab(tab, cx)?.route_revision.is_none() {
                return None;
            }
            page.remote_file = Some(bookmark.file.clone());
            return Some(page);
        }
        let doc = self.documents.tabs.iter().find(|d| d.id == id)?;
        let path = doc.path.as_path();
        if let Some(remote) = &doc.remote {
            if !prefs.remember_remote_files {
                return None;
            }
            let tab = root
                .session_tabs(cx)
                .find(|t| t.session.read(cx).connected.as_ref() == Some(&remote.id))?;
            Self::saved_tab(tab, cx)?.route_revision?;
            page.remote_file = Some(SavedRemote {
                origin: tab.id,
                path: path.to_str()?.to_owned(),
            });
        } else if prefs.remember_local_files {
            page.local_file = Some(path.to_str()?.into());
        } else {
            return None;
        }
        Some(page)
    }

    pub(super) fn bookmark_view(
        &self,
        id: PageId,
        bookmark: &Bookmark,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let mut body = div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .p(px(18.))
            .bg(crate::material::current(cx).panel(p))
            .child(format!("SFTP · {}", bookmark.host))
            .child(
                div()
                    .max_w_full()
                    .text_color(p.fg_dark)
                    .child(bookmark.file.path.clone()),
            );
        let Some(session) = bookmark
            .tab(self, cx)
            .map(|t| t.session.read(cx))
            .filter(|s| !s.ended)
        else {
            return body.child(tr(
                cx,
                "The original SSH session is unavailable. Open the file from Files.",
            ));
        };
        if session.connected.is_none() {
            body = body.child(tr(
                cx,
                "Return to the original SSH tab to finish connecting.",
            ));
        } else if self.documents.opening {
            body = body.child(tr(cx, "Reading remote file…"));
        } else {
            body = body.child(
                button(cx, "Read from server", p, true)
                    .debug_selector(move || format!("reopen-sftp-{id}"))
                    .on_click(cx.listener(move |s, _, w, cx| s.read_bookmark(id, w, cx))),
            );
        }
        body.child(
            button(cx, "Open SSH tab", p, false)
                .debug_selector(move || format!("bookmark-ssh-{id}"))
                .on_click(cx.listener(move |s, _, w, cx| s.show_bookmark_origin(id, w, cx))),
        )
    }

    fn show_bookmark_origin(&mut self, id: PageId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bookmark) = self.documents.bookmarks.get(&id) else {
            return;
        };
        self.show_session_page(
            bookmark.file.origin,
            bookmark.origin.entity_id(),
            window,
            cx,
        );
    }

    pub(crate) fn show_session_page(
        &mut self,
        origin: PageId,
        entity: gpui::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self
            .windows(cx)
            .find(|s| {
                s.tabs
                    .iter()
                    .any(|t| t.id == origin && t.session.entity_id() == entity)
            })
            .map(|s| s.window_handle)
        else {
            return;
        };
        if target == self.window_handle {
            self.activate(origin, window, cx);
        } else {
            // A different window may notify this one while being activated.
            // Defer until the current workspace is no longer borrowed.
            window.defer(cx, move |_, cx| {
                let _ = target.update(cx, |_, w, cx| {
                    if let Some(root) = w.root::<Self>().flatten() {
                        root.update(cx, |s, cx| {
                            if s.dialog.is_none()
                                && s.tabs
                                    .iter()
                                    .any(|t| t.id == origin && t.session.entity_id() == entity)
                            {
                                s.activate(origin, w, cx);
                                w.activate_window();
                            }
                        });
                    }
                });
            });
        }
    }

    fn read_bookmark(&mut self, id: PageId, window: &mut Window, cx: &mut Context<Self>) {
        if self.active != Some(id)
            || self.dialog.is_some()
            || self.documents.opening
            || self.opening.is_some()
        {
            return;
        }
        let Some(bookmark) = self.documents.bookmarks.get(&id) else {
            return;
        };
        let Some(tab) = bookmark.tab(self, cx) else {
            return;
        };
        let session = tab.session.read(cx);
        let (Some(session_id), Some(profile), Ok(backend)) = (
            &session.connected,
            session.reviewed_profile(),
            &self.backend,
        ) else {
            return;
        };
        if session.ended
            || session.attachment
            || session.temporary_login
            || session.container.is_some()
        {
            return;
        }
        let path = bookmark.file.path.clone();
        let kind = FileKind::for_remote(&path);
        if kind == FileKind::Unsupported {
            self.notice = Some(FileKind::NO_VIEWER.into());
            cx.notify();
            return;
        }
        let queue = match backend.sftp(session_id) {
            Ok(queue) => queue,
            Err(message) => {
                self.notice = Some(message);
                cx.notify();
                return;
            }
        };
        let remote = Remote {
            path,
            queue,
            profile: profile.id.clone(),
            title: bookmark.host.clone(),
            id: session_id.clone(),
            reviewed: Some(profile.clone()),
            endpoint: None,
        };
        self.load_remote(remote, None, Some(id), window, cx);
    }

    pub(crate) fn opening_files(&self) -> bool {
        self.documents.opening
    }

    pub(crate) fn restore_tabs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(saved) = self.restore.as_ref() else {
            return Ok(());
        };
        if self.documents.opening || self.dialog != Some(Dialog::Restore) {
            return Ok(());
        }
        let paths: Vec<_> = saved
            .all_tabs()
            .filter_map(|t| t.local_file.clone())
            .collect();
        if paths.is_empty() {
            return self.finish_restore(RestoredFiles::default(), window, cx);
        }
        self.documents.opening = true;
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let batch = cx.background_spawn(async move { io::reopen(paths) }).await;
            let _ = weak.update_in(cx, |s, window, cx| {
                s.documents.opening = false;
                if s.dialog != Some(Dialog::Restore) || s.restore.is_none() {
                    return;
                }
                let files = RestoredFiles(
                    batch
                        .files
                        .into_iter()
                        .filter_map(|(path, loaded, _)| Some((path, loaded?)))
                        .collect(),
                );
                if let Err(error) = s.finish_restore(files, window, cx) {
                    s.notice = Some(error);
                }
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }
}
