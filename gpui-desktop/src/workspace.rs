use crate::{
    Dialog, Session, Tab, Theme, Workspace, chrome,
    layout::{Layout, Node, PageId},
    panels::{Page, PanelEvent, Panels},
    snapshot::{self, SavedTab, Snapshot},
    theme::palette,
};
use gpui::{
    App, Context, Entity, Focusable, KeyDownEvent, WeakEntity, Window, div, prelude::*, px,
};
use gpui_base::input::{InputEvent, InputState};
use std::time::Duration;
use vibeshell_native_core::{Backend, Target, session::manager::PostLogin};

impl Workspace {
    pub(crate) fn new(
        backend: Result<Backend, String>,
        owner: Option<WeakEntity<Self>>,
        snapshot: Result<Option<Snapshot>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        crate::material::observe(window, cx);
        let panels = cx.new(|cx| Panels::with_settings_backend(backend.as_ref().ok(), cx));
        cx.observe_global_in::<crate::terminal::Preferences>(window, |this, window, cx| {
            this.documents
                .set_wrap(cx.global::<crate::terminal::Preferences>().wrap, window, cx);
            cx.notify();
        })
        .detach();
        cx.observe_window_appearance(window, |_, window, cx| {
            crate::apply_appearance(window.appearance(), cx);
        })
        .detach();
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search servers and shells"));
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(
            &panels,
            window,
            |this, panels, event: &PanelEvent, window, cx| {
                match event {
                    PanelEvent::RetainFiles => return, // Files belong to a session.
                    PanelEvent::Close if this.dialog == Some(Dialog::AddProfile) => {
                        this.show_launcher(true, window, cx)
                    }
                    PanelEvent::Close => this.dismiss(window, cx),
                    PanelEvent::AddProfile(spec) => {
                        let backend = this.backend.clone();
                        let spec = spec.clone();
                        let panels = panels.downgrade();
                        cx.spawn(async move |_, cx| {
                            let result = cx
                                .background_spawn(async move {
                                    backend.and_then(|b| b.add_profile(spec).map(|_| ()))
                                })
                                .await;
                            let _ = panels.update(cx, |p, cx| p.profile_result(result, cx));
                        })
                        .detach();
                    }
                }
                cx.notify();
            },
        )
        .detach();
        cx.observe_global::<Theme>(|this, cx| {
            this.changed(cx);
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.cancel_remote_checks();
                this.cancel_gesture(cx);
                cx.notify();
            } else {
                this.focus_returned(window, cx);
            }
        })
        .detach();
        cx.observe_window_visibility(window, |this, visibility, _, cx| {
            if !visibility.is_visible() {
                this.cancel_remote_checks();
                this.suspend_hidden_plugins(true, cx);
                this.revoke_obscured_agent_links(true, cx);
                if this.dialog == Some(Dialog::Settings) {
                    this.panels.update(cx, |p, cx| {
                        p.hide_preference_review();
                        p.hide_recording_review();
                        cx.notify();
                    });
                } else if this.dialog == Some(Dialog::AddProfile) {
                    this.panels.update(cx, |p, cx| {
                        p.hide_group_import_review();
                        cx.notify();
                    });
                }
            }
        })
        .detach();
        let handle = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            handle
                .update(cx, |this, cx| this.allow_close(window, cx))
                .unwrap_or(true)
        });
        let (restore, notice) = match snapshot {
            Ok(s) => (s.filter(|s| !s.tabs.is_empty()), None),
            Err(message) => (
                None,
                Some(format!("Could not read the previous workspace: {message}")),
            ),
        };
        Self {
            focus,
            window_drag: Default::default(),
            backend,
            panels,
            search,
            profiles: vec![],
            grid: true,
            ssh: false,
            dialog: restore.as_ref().map(|_| Dialog::Restore),
            notice,
            tabs: vec![],
            documents: Default::default(),
            tab_scroll: Default::default(),
            active: None,
            groups: vec![],
            next_id: 1,
            dock: Default::default(),
            owner,
            detached: Default::default(),
            opening: None,
            restore,
            save_task: None,
        }
    }

    pub(crate) fn current(&self) -> Option<&Entity<Session>> {
        self.tabs
            .iter()
            .find(|t| Some(t.id) == self.active)
            .map(|t| &t.session)
    }

    pub(crate) fn make_tab(id: PageId, session: Entity<Session>, cx: &mut Context<Self>) -> Tab {
        let observation = cx.observe(&session, |_, _, cx| cx.notify());
        Tab {
            id,
            session,
            _observation: observation,
        }
    }

    fn snapshot(&self, cx: &App) -> Snapshot {
        let tabs = self
            .tabs
            .iter()
            .map(|t| Self::saved_tab(t, cx))
            .chain(self.detached.values().cloned())
            .collect();
        let mut groups: Vec<_> = self.groups.iter().map(|g| g.root().clone()).collect();
        groups.extend(self.detached.keys().copied().map(Node::Pane));
        Snapshot {
            theme: cx.global::<Theme>().0.clone(),
            tabs,
            active: self
                .active
                .filter(|id| self.tabs.iter().any(|t| t.id == *id)),
            groups,
        }
    }

    pub(crate) fn saved_tab(tab: &Tab, cx: &App) -> SavedTab {
        let session = tab.session.read(cx);
        SavedTab {
            id: tab.id,
            route_revision: session.reviewed_profile().map(|p| p.revision),
            profile_id: match &session.target {
                Target::Local => None,
                Target::Saved(id) => Some(id.clone()),
            },
        }
    }

    pub(crate) fn changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self.owner.is_some() || self.restore.is_some() {
            return;
        }
        // Coalesce pointer-driven ratio changes and flush synchronously before exit.
        self.save_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if let Err(error) = snapshot::save(&this.snapshot(cx)) {
                    this.notice = Some(format!("Could not save workspace: {error}"));
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn restore_tabs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(saved) = self.restore.as_ref() else {
            return Ok(());
        };
        let profiles = if saved.tabs.iter().any(|t| t.profile_id.is_some()) {
            self.backend.as_ref().map_err(Clone::clone)?.profiles()?
        } else {
            vec![]
        };
        // Restore never treats unknown routes as current launcher approvals.
        let (saved, skipped) = saved.reviewed(&profiles);
        // Resolve every profile before opening even the first channel.
        let targets = saved
            .tabs
            .iter()
            .map(|t| {
                let (title, target, reviewed) = if let Some(id) = &t.profile_id {
                    let profile = profiles
                        .iter()
                        .find(|p| p.id == *id)
                        .ok_or("A saved server no longer exists. Start a new workspace instead.")?;
                    (
                        profile.name.clone(),
                        Target::Saved(id.clone()),
                        Some(profile),
                    )
                } else {
                    ("Local Shell".to_owned(), Target::Local, None)
                };
                Ok::<_, String>((t.id, title, target, reviewed))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut tabs = vec![];
        let mut groups = saved
            .groups
            .iter()
            .cloned()
            .map(Layout::new)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "Invalid layout")?;
        for (id, title, target, reviewed) in targets {
            if !groups.iter().any(|g| g.root().contains(id)) {
                groups.push(single(id));
            }
            let session = Session::open(
                title,
                target,
                &self.backend,
                PostLogin::Skip,
                reviewed,
                window,
                cx,
            )?;
            tabs.push(Self::make_tab(id, session, cx));
        }
        self.tabs = tabs;
        self.groups = groups;
        self.cancel_remote_checks();
        self.active = saved.active.or_else(|| self.tabs.first().map(|t| t.id));
        self.restore = None;
        if self.tabs.is_empty() && skipped > 0 {
            // A legacy-only layout can still be inspected without making a
            // connection or persisting a replacement layout on first open.
            self.show_launcher(true, window, cx);
        } else {
            self.dismiss(window, cx);
            self.changed(cx);
        }
        if skipped > 0 {
            self.notice = Some(format!(
                "Skipped {skipped} changed, missing or older SSH tabs. Review profiles in the SSH launcher."
            ));
        }
        Ok(())
    }

    pub(crate) fn launch(
        &mut self,
        title: String,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.len() + self.detached.len() >= 100 {
            self.notice = Some("Close a tab before opening another session (100 maximum).".into());
            cx.notify();
            return;
        }
        let reviewed = match &target {
            Target::Saved(id) => self.profiles.iter().find(|p| &p.id == id),
            Target::Local => None,
        };
        match Session::open(
            title,
            target,
            &self.backend,
            PostLogin::RunConfigured,
            reviewed,
            window,
            cx,
        ) {
            Ok(session) => {
                self.cancel_pending_insertion(cx);
                let id = self.allocate_page();
                self.tabs.push(Self::make_tab(id, session, cx));
                self.groups.push(single(id));
                self.cancel_remote_checks();
                self.active = Some(id);
                self.reveal_active();
                self.dismiss(window, cx);
                self.changed(cx);
            }
            Err(message) => {
                self.notice = Some(message);
                cx.notify();
            }
        }
    }

    pub(crate) fn reconnect(&mut self, id: PageId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        let session = tab.session.read(cx);
        if !session.ended || session.dirty(cx) {
            return;
        }
        let reviewed = session.reviewed_profile().cloned();
        match Session::open(
            session.title.clone(),
            session.target.clone(),
            &self.backend,
            session.post_login,
            reviewed.as_ref(),
            window,
            cx,
        ) {
            Ok(session) => {
                *tab = Self::make_tab(id, session, cx);
                self.cancel_remote_checks();
                self.activate(id, window, cx);
            }
            Err(message) => {
                self.notice = Some(message);
                cx.notify();
            }
        }
    }

    pub(crate) fn activate(&mut self, id: PageId, window: &mut Window, cx: &mut Context<Self>) {
        if !self.page_ids().any(|page| page == id) {
            return;
        }
        if self.active != Some(id) {
            self.cancel_remote_checks();
            self.cancel_pending_insertion(cx);
        }
        self.active = Some(id);
        self.reveal_active();
        self.refocus(window, cx);
        if self.has_active_document() {
            cx.notify();
        } else {
            self.changed(cx);
        }
    }

    pub(crate) fn refocus(&self, window: &mut Window, cx: &mut App) {
        if let Some(editor) = self.active_editor() {
            editor.focus_handle(cx).focus(window, cx);
        } else if let Some(session) = self.current() {
            session.update(cx, |state, cx| state.focus_terminal(window, cx));
        } else {
            self.focus.focus(window, cx);
        }
    }

    pub(crate) fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog == Some(Dialog::Settings) {
            self.panels.update(cx, |p, _| {
                p.hide_recording_review();
                p.hide_preference_review();
            });
        }
        self.hide_drafts();
        self.dialog = None;
        self.notice = None;
        self.refocus(window, cx);
        self.open_launch_documents(window, cx);
        cx.notify();
    }

    pub(crate) fn remove_tab(
        &mut self,
        id: PageId,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Session>> {
        let index = self.tabs.iter().position(|t| t.id == id)?;
        let tab = self.tabs.remove(index);
        self.cancel_remote_checks();
        let sibling = self.remove_from_group(id);
        if self.active == Some(id) {
            self.active = sibling
                .or_else(|| self.tabs.get(index).or(self.tabs.last()).map(|t| t.id))
                .or_else(|| self.documents.ids().next());
        }
        self.changed(cx);
        Some(tab.session)
    }

    pub(crate) fn remove_from_group(&mut self, id: PageId) -> Option<PageId> {
        let index = self.groups.iter().position(|g| g.root().contains(id))?;
        let (next, _) = self.groups.remove(index).root().clone().remove(id);
        if let Some(next) = next {
            let first = self.tabs.iter().find(|t| next.contains(t.id)).map(|t| t.id);
            self.groups.insert(
                index,
                Layout::new(next).expect("removal preserves layout invariants"),
            );
            first
        } else {
            None
        }
    }

    pub(crate) fn ask_close(&mut self, id: PageId, window: &mut Window, cx: &mut Context<Self>) {
        if self.owner.is_some() {
            self.request_close(window, cx);
            return;
        }
        if self.opening.is_some() {
            return;
        }
        if let Some(tab) = self.tabs.iter().find(|t| t.id == id) {
            if tab.session.read(cx).dirty(cx)
                || self
                    .documents
                    .pending_for(tab.session.read(cx).connected.as_ref())
            {
                self.notice = Some(
                    "Stop any recording, finish transfers and resolve edits before closing this session."
                        .into(),
                );
            } else {
                self.cancel_remote_checks();
                self.dialog = Some(Dialog::Close(id));
                self.focus.focus(window, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn confirm_close(
        &mut self,
        id: PageId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss(window, cx);
        if self.tabs.iter().any(|t| {
            t.id == id
                && (t.session.read(cx).dirty(cx)
                    || self
                        .documents
                        .pending_for(t.session.read(cx).connected.as_ref()))
        }) {
            self.ask_close(id, window, cx);
            return;
        }
        self.remove_tab(id, cx);
        self.refocus(window, cx);
    }

    fn has_pending_changes(&self, cx: &gpui::App) -> bool {
        self.documents.pending().is_some()
            || self.panels.read(cx).is_dirty()
            || self.tabs.iter().any(|t| t.session.read(cx).dirty(cx))
    }

    fn allow_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.cancel_gesture(cx);
        if self.owner.is_some() {
            return self.return_to_owner(cx);
        }
        if !self.detached.is_empty() || self.opening.is_some() {
            self.notice =
                Some("Return all detached windows to this workspace before quitting.".into());
        } else if let Some(id) = self.documents.pending() {
            if self.dialog.is_none() {
                self.activate(id, window, cx);
            }
            self.notice = Some("Save or discard your file edits before quitting.".into());
        } else if self.has_pending_changes(cx) {
            self.notice = Some(
                "Stop any recordings, finish transfers and resolve edits before quitting.".into(),
            );
        } else if self.tabs.is_empty() {
            return true;
        } else {
            // Quit replaces (rather than suspends) the profile dialog.
            // Cancel Quit must not resurrect its target, secrets or import queue.
            if self.dialog == Some(Dialog::AddProfile) {
                self.panels.update(cx, |p, _| p.abandon_profile());
            }
            if self.dialog == Some(Dialog::Settings) {
                self.panels.update(cx, |p, _| p.hide_preference_review());
            }
            self.cancel_remote_checks();
            self.dialog = Some(Dialog::Quit);
            self.focus.focus(window, cx);
        }
        cx.notify();
        false
    }

    pub(crate) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.allow_close(window, cx) {
            window.remove_window();
        }
    }

    pub(crate) fn confirm_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A pending picker or another window can change state after a dialog opens.
        if !self.detached.is_empty() || self.opening.is_some() || self.has_pending_changes(cx) {
            self.dismiss(window, cx);
            self.request_close(window, cx);
            return;
        }
        self.save_task = None;
        if self.dialog != Some(Dialog::SaveFailed)
            && let Err(error) = snapshot::save(&self.snapshot(cx))
        {
            self.notice = Some(error);
            self.cancel_remote_checks();
            self.dialog = Some(Dialog::SaveFailed);
            cx.notify();
            return;
        }
        window.remove_window();
    }

    pub(crate) fn cancel_pending_insertion(&self, cx: &mut Context<Self>) {
        if let Some(session) = self.current() {
            let panel = session.read(cx).panels.clone();
            panel.update(cx, |p, cx| {
                p.revoke_agent_link(cx);
                p.cancel_snippet_review(cx);
            });
        }
    }

    fn revoke_obscured_agent_links(&self, hidden: bool, cx: &mut App) {
        for tab in &self.tabs {
            if !hidden && self.dialog.is_none() && self.active == Some(tab.id) {
                continue;
            }
            let panel = tab.session.read(cx).panels.clone();
            if panel.read(cx).has_agent_link() {
                panel.update(cx, |p, cx| p.revoke_agent_link(cx));
            }
        }
    }

    pub(crate) fn panel(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if page == Page::Snippets {
            let (panel, target) = if let Some(current) = self.current() {
                let session = current.read(cx);
                (
                    session.panels.clone(),
                    session
                        .connected
                        .clone()
                        .map(|id| (id, session.title.clone())),
                )
            } else {
                (self.panels.clone(), None)
            };
            let owner = cx.weak_entity();
            panel.update(cx, |p, _| p.set_snippets(&self.backend, owner, target));
        }
        if !matches!(page, Page::Connect | Page::Settings)
            && let Some(current) = self.current()
        {
            current.update(cx, |s, cx| s.show(page, &self.backend, cx));
            return;
        }
        if page == Page::Recordings
            && let Ok(backend) = &self.backend
        {
            self.panels
                .update(cx, |p, cx| p.set_recording_history(backend.clone(), cx));
        }
        if page == Page::Plugins {
            self.panels
                .update(cx, |panel, _| panel.set_plugins(&self.backend, None));
        }
        self.cancel_remote_checks();
        self.dialog = Some(if page == Page::Connect {
            // Each launcher action starts a fresh form. Edit explicitly
            // populates the new target after this transition.
            self.panels.update(cx, |p, _| p.abandon_profile());
            Dialog::AddProfile
        } else {
            Dialog::Settings
        });
        let theme = cx.global::<Theme>().0.clone();
        self.panels.update(cx, |p, cx| p.show(page, &theme, cx));
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn keys(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let m = event.keystroke.modifiers;
        if key == "escape" {
            if self.dock.active() {
                self.cancel_gesture(cx);
            } else if matches!(
                self.dialog,
                Some(
                    Dialog::Launcher
                        | Dialog::Drafts
                        | Dialog::Close(_)
                        | Dialog::Quit
                        | Dialog::SaveFailed
                        | Dialog::Settings
                )
            ) {
                self.dismiss(window, cx);
            } else {
                return;
            }
        } else if self.dialog.is_some() {
            return;
        } else if event.prefer_character_input || m.alt || m.function {
            return;
        } else if m.control && key == "tab" && !m.platform {
            let pages = self.page_ids().collect::<Vec<_>>();
            if pages.len() < 2 {
                return;
            }
            let active = pages
                .iter()
                .position(|id| Some(*id) == self.active)
                .unwrap_or_default();
            let next = (active + if m.shift { pages.len() - 1 } else { 1 }) % pages.len();
            self.activate(pages[next], window, cx);
        } else if m.platform || m.control {
            // Preserve terminal ^N (readline next), ^W (delete word), and ^S
            // (flow control). Use Shift alongside Ctrl for the app actions.
            let app = m.platform || m.shift;
            match key {
                "t" if app && self.owner.is_none() => self.show_launcher(false, window, cx),
                "n" if self.owner.is_none() && (app || self.current().is_none()) => {
                    self.panel(Page::Connect, window, cx)
                }
                "w" if self.has_active_document() => {
                    if !event.is_held {
                        self.close_document(self.active.unwrap(), false, window, cx);
                    }
                }
                "w" if app && self.active.is_some() => {
                    self.ask_close(self.active.unwrap(), window, cx)
                }
                "s" if !m.shift && self.has_active_document() => self.save_document(cx),
                "," => self.panel(Page::Settings, window, cx),
                "p" if m.shift => self.panel(Page::Plugins, window, cx),
                "o" if self.owner.is_none() && m.shift => self.show_launcher(true, window, cx),
                "o" if self.owner.is_none() => {
                    if !event.is_held {
                        self.pick_documents(window, cx);
                    }
                }
                _ => return,
            }
        } else {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
    }
}

pub(crate) fn single(id: PageId) -> Layout {
    Layout::new(Node::Pane(id)).expect("one leaf is a valid layout")
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(&cx.global::<Theme>().0);
        self.suspend_hidden_plugins(false, cx);
        // A split can still render its inactive session; a modal can render
        // the review behind its backdrop. Neither counts as a visible review.
        self.revoke_obscured_agent_links(!window.is_visible(), cx);
        let mut frame = chrome::frame(cx)
            .track_focus(&self.focus)
            .text_size(px(14.))
            .bg(crate::material::current(cx).root(p))
            .text_color(p.fg)
            .capture_key_down(cx.listener(Self::keys))
            .on_mouse_move(cx.listener(Self::pointer_moved))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(Self::pointer_up))
            .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(Self::pointer_up))
            .child(self.toolbar(window, p, cx))
            .child(self.content(p, cx));
        if let Some(dialog) = self.dialog {
            frame = frame.child(self.modal(dialog, p, cx));
        }
        if let Some(notice) = self.notice.clone() {
            frame = frame.child(
                div()
                    .id("notice")
                    .absolute()
                    .bottom(px(14.))
                    .left(px(14.))
                    .right(px(14.))
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(p.red)
                    .text_color(p.red)
                    .bg(p.bg)
                    .occlude()
                    .cursor_pointer()
                    .child(notice)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.notice = None;
                        cx.notify();
                    })),
            );
        }
        frame.children(chrome::resize_handles(window))
    }
}
