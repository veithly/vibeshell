use crate::{
    Dialog, Session, Tab, Theme, Workspace, chrome,
    layout::{Layout, Node, PageId},
    panels::{Page, PanelEvent, Panels},
    snapshot::{self, DetachedWindow, SavedTab, Snapshot, WindowGeometry},
    theme::palette,
};
use gpui::{
    App, Context, Entity, Focusable, KeyDownEvent, WeakEntity, Window, div, prelude::*, px,
};
use gpui_base::input::{InputEvent, InputState};
use std::time::Duration;
use vibeshell_native_core::{Backend, Target, session::manager::PostLogin};
gpui::actions!(settings, [OpenRecordings, OpenGateway]);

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
        // Like the release, draw exactly one caption. Keep the native
        // resizable window and its close callback for OS-initiated closes.
        #[cfg(target_os = "macos")]
        window.set_native_titlebar_visibility(false);
        crate::material::observe(window, cx);
        let panels = cx.new(|cx| {
            let mut panels = Panels::with_settings_backend(backend.as_ref().ok(), cx);
            panels.settings_gateway = owner.is_none() && backend.is_ok();
            panels
        });
        cx.on_focus_lost(window, |s, w, cx| {
            if s.dialog == Some(Dialog::Settings)
                && s.panels.read(cx).page_title().is_some()
                && let Some(target) = w.focus_lost_restore_target(cx)
            {
                target.focus(w, cx);
            }
        })
        .detach();
        cx.observe_global_in::<crate::terminal::Preferences>(window, |this, window, cx| {
            this.search.update(cx, |input, cx| {
                input.set_placeholder(crate::i18n::tr(cx, "Search servers and shells"), window, cx)
            });
            this.documents
                .set_wrap(cx.global::<crate::terminal::Preferences>().wrap, window, cx);
            this.changed(cx);
        })
        .detach();
        cx.observe_window_appearance(window, |_, window, cx| {
            crate::apply_appearance(window.appearance(), cx);
        })
        .detach();
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::i18n::tr(cx, "Search servers and shells"))
        });
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.launcher.restart_cards();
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
                this.chrome_menu = None;
                if let Some(dock) = &this.session_dock {
                    dock.suspend(cx);
                }
                #[cfg(target_os = "macos")]
                this.stop_movie();
                this.services.reset_review();
                // Keep the link usable from a separate client, not the review gesture.
                if let Some(tab) = this.current() {
                    let panel = tab.read(cx).panels.clone();
                    panel.update(cx, |p, cx| p.reset_agent_review(cx));
                }
                this.cancel_remote_checks();
                this.cancel_gesture(cx);
                cx.notify();
            } else {
                this.resume_services(cx);
                this.focus_returned(window, cx);
            }
        })
        .detach();
        cx.observe_window_visibility(window, |this, visibility, _, cx| {
            if visibility.is_visible() {
                this.resume_services(cx);
            } else {
                #[cfg(target_os = "macos")]
                this.stop_movie();
                this.services.reset_review();
                if this.dialog == Some(Dialog::SignIn) {
                    this.sign_in = None;
                    this.dialog = None;
                }
                if this.dialog == Some(Dialog::Containers) {
                    this.containers = None;
                    this.dialog = None;
                }
                if this.dialog == Some(Dialog::Migration) && !this.migration.importing {
                    this.migration.cancel_review();
                }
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
                        p.hide_direct_import();
                        cx.notify();
                    });
                }
            }
        })
        .detach();
        cx.observe_window_bounds(window, |this, window, cx| {
            this.remember_window_geometry(window, cx);
        })
        .detach();
        let handle = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            handle
                .update(cx, |this, cx| this.allow_close(window, cx))
                .unwrap_or(true)
        });
        let (restore, notice) = match snapshot {
            Ok(mut s) => {
                if let Some(saved) = &mut s {
                    let prefs = cx.global::<crate::terminal::Preferences>();
                    if !prefs.remember_local_files {
                        saved.retain_files(|_| false);
                    }
                    if !prefs.remember_remote_files {
                        saved.retain_remote_files(|_| false);
                    }
                }
                (s.filter(|s| s.all_tabs().next().is_some()), None)
            }
            Err(message) => (
                None,
                Some(format!("Could not read the previous workspace: {message}")),
            ),
        };
        let launcher = crate::launcher::Launcher::new(cx);
        Self {
            focus,
            window_drag: Default::default(),
            chrome_menu: None,
            menu_generation: 0,
            session_dock: None,
            last_dock_plugin: None,
            more_focus: cx.focus_handle(),
            last_terminal: None,
            backend,
            services: Default::default(),
            containers: None,
            coding_agent: None,
            sign_in: None,
            migration: Default::default(),
            panels,
            search,
            profiles: vec![],
            profile_tags: Default::default(),
            grid: launcher.grid(),
            launcher,
            home_tint: None,
            ssh: false,
            dialog: restore.as_ref().map(|_| Dialog::Restore),
            notice,
            page_order: vec![],
            tabs: vec![],
            documents: Default::default(),
            plugin_pages: Default::default(),
            tab_scroll: Default::default(),
            active: None,
            groups: vec![],
            next_id: 1,
            dock: Default::default(),
            owner,
            detached: Default::default(),
            detached_windows: Default::default(),
            detached_window_id: None,
            geometry: None,
            window_handle: window.window_handle(),
            opening_windows: Default::default(),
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

    // Only a registered native receiver can forward events to an owner.
    // An owner alone can also be an autosave-suppression sentinel.
    pub(crate) fn parent_workspace(&self) -> Option<&WeakEntity<Self>> {
        self.detached_window_id?;
        self.owner.as_ref()
    }

    // A child can be rendering (mutably borrowed) when it asks for the
    // original SSH tab. Use self directly and visit only the other windows.
    pub(crate) fn windows<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a Self> {
        let owner = self
            .parent_workspace()
            .and_then(|w| w.upgrade())
            .map(|w| w.read(cx));
        let root = owner.unwrap_or(self);
        std::iter::once(self).chain(owner).chain(
            root.detached_windows
                .iter()
                .filter(|(id, _)| Some(**id) != self.detached_window_id)
                .filter_map(|(_, child)| child.upgrade())
                .map(|child| child.read(cx)),
        )
    }

    pub(crate) fn session_tabs<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a Tab> {
        self.windows(cx).flat_map(|w| &w.tabs)
    }

    fn saved_pages(&self, root: &Self, cx: &App) -> (Vec<SavedTab>, Option<PageId>, Vec<Node>) {
        let tabs = self
            .page_ids()
            .filter_map(|id| {
                if let Some(tab) = self.tabs.iter().find(|t| t.id == id) {
                    Self::saved_tab(tab, cx)
                } else if let Some(page) = self.plugin_pages.get(&id) {
                    Some(page.saved(id, root, cx))
                } else {
                    self.saved_document(id, root, cx)
                }
            })
            .collect::<Vec<_>>();
        // A non-restorable leaf must not invalidate its entire split, or be
        // reopened as a local shell because it lacks a profile identifier.
        let mut groups: Vec<_> = self.groups.iter().map(|g| g.root().clone()).collect();
        for id in self
            .page_ids()
            .filter(|id| !tabs.iter().any(|t| t.id == *id))
        {
            groups = groups
                .into_iter()
                .filter_map(|node| node.remove(id).0)
                .collect();
        }
        let active = self.active.filter(|id| tabs.iter().any(|t| t.id == *id));
        (tabs, active, groups)
    }

    pub(crate) fn snapshot(&self, cx: &App) -> Snapshot {
        let (tabs, active, groups) = self.saved_pages(self, cx);
        let detached = self
            .detached_windows
            .iter()
            .filter_map(|(&id, child)| {
                let child = child.upgrade()?.read(cx);
                let (tabs, active, groups) = child.saved_pages(self, cx);
                (!tabs.is_empty()).then(|| DetachedWindow {
                    id,
                    tabs,
                    active,
                    groups,
                    geometry: child.geometry.clone(),
                })
            })
            .chain(self.opening_windows.values().cloned())
            .collect();
        Snapshot {
            theme: cx.global::<Theme>().0.clone(),
            tabs,
            active,
            groups,
            detached,
        }
    }

    pub(crate) fn remember_window_geometry(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.detached_window_id.is_none() {
            return;
        }
        let bounds = window.bounds();
        let display_uuid = window
            .display(cx)
            .and_then(|display| display.uuid().ok())
            .map(|uuid| uuid.to_string());
        let Some(geometry) = WindowGeometry::from_values(
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            display_uuid,
        ) else {
            return;
        };
        if self.geometry.as_ref() != Some(&geometry) {
            self.geometry = Some(geometry);
            self.changed(cx);
        }
    }

    pub(crate) fn saved_tab(tab: &Tab, cx: &App) -> Option<SavedTab> {
        let session = tab.session.read(cx);
        // The layout can restore a default local shell, never a specific executable.
        // Don't silently substitute the default for another shell or a coding agent.
        if session.container.is_some()
            || session.agent_workspace().is_some()
            || session
                .selected_shell
                .as_ref()
                .is_some_and(|s| !s.is_default)
        {
            return None;
        }
        Some(SavedTab {
            id: tab.id,
            remote_file: None,
            plugin: None,
            local_file: None,
            // Attaching a live session or using a one-time login is not
            // permission to reconnect using the stored credential on restore.
            route_revision: session
                .reviewed_profile()
                .filter(|_| !session.temporary_login && !session.attachment)
                .map(|p| p.revision),
            profile_id: match &session.target {
                Target::Local => None,
                Target::Saved(id) => Some(id.clone()),
            },
        })
    }

    pub(crate) fn changed(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.chrome_target(self.active, cx) {
            self.last_terminal = Some(tab.session.entity_id());
        }
        if self
            .chrome_menu
            .as_ref()
            .is_some_and(|menu| !menu.valid(self, cx))
        {
            self.chrome_menu = None;
        }
        cx.notify();
        if self.owner.is_some() {
            if let Some(owner) = self.parent_workspace()
                && !self.page_order.is_empty()
            {
                let _ = owner.update(cx, |parent, cx| parent.changed(cx));
            }
            return;
        }
        if self.restore.is_some() || !self.opening_windows.is_empty() {
            return;
        }
        // Coalesce pointer-driven ratio changes and flush synchronously before exit.
        self.save_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let Ok((backend, layout)) =
                weak.read_with(cx, |s, cx| (s.backend.clone(), s.snapshot(cx)))
            else {
                return;
            };
            // Deriving the profile key and encoding large layouts must not
            // block input. Only the still-current debounce task may publish.
            let bytes = cx
                .background_spawn(async move {
                    let backend = backend?;
                    snapshot::encode(&layout, Some(&backend))
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if let Err(error) = bytes.and_then(|bytes| {
                    snapshot::store_bytes(
                        this.backend.as_ref().map_err(Clone::clone)?.profile_path(),
                        &bytes,
                    )
                }) {
                    this.notice = Some(format!("Could not save workspace: {error}"));
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn finish_restore(
        &mut self,
        files: crate::documents::RestoredFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(saved) = self.restore.as_ref() else {
            return Ok(());
        };
        let profiles = if saved.all_tabs().any(|t| t.profile_id.is_some()) {
            self.backend.as_ref().map_err(Clone::clone)?.profiles()?
        } else {
            vec![]
        };
        // Restore never treats unknown routes as current launcher approvals.
        let (mut saved, skipped) = saved.reviewed(&profiles);
        let missing = saved.retain_files(|path| files.contains(path));
        // Resolve every profile before opening even the first channel.
        let targets = saved
            .all_tabs()
            .filter(|t| t.is_terminal())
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
            let session = Session::open(
                title,
                target,
                &self.backend,
                PostLogin::Skip,
                reviewed,
                vibeshell_native_core::Login::New,
                window,
                cx,
            )?;
            tabs.push(Self::make_tab(id, session, cx));
        }
        self.tabs = tabs;
        self.install_plugin_pages(&saved, cx);
        files.install(self, saved.all_tabs(), window, cx);
        self.page_order = saved.tabs.iter().map(|tab| tab.id).collect();
        for &id in &self.page_order {
            if !groups.iter().any(|group| group.root().contains(id)) {
                groups.push(single(id));
            }
        }
        self.groups = groups;
        self.cancel_remote_checks();
        self.active = saved.active.or_else(|| self.page_order.first().copied());
        self.reveal_active();
        self.opening_windows = saved.detached.into_iter().map(|w| (w.id, w)).collect();
        self.restore = None;
        if self.page_order.is_empty() && self.opening_windows.is_empty() && skipped > 0 {
            // A legacy-only layout can still be inspected without making a
            // connection or persisting a replacement layout on first open.
            self.show_launcher(true, window, cx);
        } else {
            self.dismiss(window, cx);
            self.changed(cx);
            for id in self.opening_windows.keys().copied().collect::<Vec<_>>() {
                self.open_restored_window(id, window, cx);
            }
        }
        let mut messages = Vec::new();
        if skipped > 0 {
            messages.push(crate::i18n::localized!(cx, "Skipped {skipped} changed, missing or older SSH tabs. Review profiles in the SSH launcher.", "已跳过 {skipped} 个已更改、缺失或旧版的 SSH 标签。请在 SSH 列表中核对。"));
        }
        if missing > 0 {
            messages.push(crate::i18n::localized!(
                cx,
                "Could not reopen {missing} local files. Open them manually to review.",
                "有 {missing} 个本地文件无法恢复，请手动打开并检查。"
            ));
        }
        if !messages.is_empty() {
            self.notice = Some(messages.join(" "));
        }
        Ok(())
    }

    #[cfg(all(test, feature = "ui-tests"))]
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
            vibeshell_native_core::Login::New,
            window,
            cx,
        ) {
            Ok(session) => self.open_tab(session, window, cx),
            Err(message) => {
                self.notice = Some(message);
                cx.notify();
            }
        }
    }

    pub(crate) fn open_tab(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_pending_insertion(cx);
        let id = self.allocate_page();
        self.tabs.push(Self::make_tab(id, session, cx));
        self.insert_new_page(id);
        self.groups.push(single(id));
        self.cancel_remote_checks();
        self.active = Some(id);
        self.reveal_active();
        self.dismiss(window, cx);
        self.changed(cx);
    }

    pub(crate) fn attach_tab(
        &mut self,
        info: &vibeshell_native_core::session::SessionInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.owner.is_some() || self.tabs.len() + self.detached.len() >= 100 {
            return Err(
                "Choose the main window and close a tab before attaching another session.".into(),
            );
        }
        let backend = self.backend.as_ref().map_err(Clone::clone)?;
        let tab = Session::attach(info, backend, window, cx)?;
        self.open_tab(tab, window, cx);
        Ok(())
    }

    pub(crate) fn reconnect(&mut self, id: PageId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        let session = tab.session.read(cx);
        if !session.ended
            || session.dirty(cx)
            || session.container.is_some()
            || session.agent_workspace().is_some()
        {
            return;
        }
        // A live attachment does not prove how the old connection authenticated.
        if session.temporary_login
            || (session.attachment && session.reviewed_profile().is_some_and(|p| !p.teleport))
        {
            self.alternate_login(id, window, cx);
            return;
        }
        let reviewed = session.reviewed_profile().cloned();
        if matches!(session.target, Target::Saved(_)) && reviewed.is_none() {
            self.notice = Some("This was a live attachment. Choose a verified route in the SSH launcher to open a new session.".into());
            cx.notify();
            return;
        }
        let reopened = if let Some(shell) = session.selected_shell.clone() {
            Session::open_shell(&shell, &self.backend, window, cx)
        } else {
            Session::open(
                session.title.clone(),
                session.target.clone(),
                &self.backend,
                session.post_login,
                reviewed.as_ref(),
                vibeshell_native_core::Login::New,
                window,
                cx,
            )
        };
        match reopened {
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
            #[cfg(target_os = "macos")]
            self.stop_movie();
            self.cancel_remote_checks();
            self.cancel_pending_insertion(cx);
        }
        self.active = Some(id);
        self.reveal_active();
        self.refocus(window, cx);
        self.changed(cx);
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

    // Removing a focused editor does not guarantee a Blur event. Keep the
    // dialog and its draft alive until both SSH preferences and folder rules are saved.
    fn can_leave_settings(&self, cx: &mut Context<Self>) -> bool {
        self.dialog != Some(Dialog::Settings)
            || self.panels.update(cx, |panel, cx| panel.flush_settings(cx))
    }

    pub(crate) fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.launcher.removing() || !self.can_leave_settings(cx) {
            return;
        }
        if self.dialog == Some(Dialog::Migration) {
            if self.migration.importing {
                return;
            }
            self.migration.clear();
        }
        self.containers = None;
        self.coding_agent = None;
        self.sign_in = None;
        if self.dialog == Some(Dialog::Services) {
            self.services.dismiss();
        }
        if self.dialog == Some(Dialog::Settings) {
            self.panels.update(cx, |p, _| {
                p.hide_recording_review();
                p.hide_preference_review();
            });
        }
        self.hide_drafts();
        self.launcher.clear_review();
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
        let session = self.take_session(id)?;
        // Observers must see the view leave even if a caller still owns an
        // Entity handle. Moving the tab between windows uses take_session.
        #[cfg(target_os = "macos")]
        gpui::App::notify(cx, session.entity_id());
        self.changed(cx);
        Some(session)
    }

    pub(crate) fn take_session(&mut self, id: PageId) -> Option<Entity<Session>> {
        let index = self.tabs.iter().position(|t| t.id == id)?;
        let tab = self.tabs.remove(index);
        self.page_order.retain(|page| *page != id);
        self.cancel_remote_checks();
        let sibling = self.remove_from_group(id);
        if self.active == Some(id) {
            self.active = sibling
                .or_else(|| {
                    self.tabs
                        .get(index)
                        .or(self.tabs.last())
                        .filter(|tab| self.page_order.contains(&tab.id))
                        .map(|t| t.id)
                })
                .or_else(|| self.page_order.last().copied());
        }
        Some(tab.session)
    }

    pub(crate) fn remove_from_group(&mut self, id: PageId) -> Option<PageId> {
        let index = self.groups.iter().position(|g| g.root().contains(id))?;
        let (next, _) = self.groups.remove(index).root().clone().remove(id);
        if let Some(next) = next {
            let first = self.page_ids().find(|page| next.contains(*page));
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
        if self.plugin_pages.contains_key(&id) {
            if self.dialog.is_none() && self.opening.is_none() {
                self.close_plugin(id, window, cx);
            }
            return;
        }
        if self.owner.is_some() {
            self.request_close(window, cx);
            return;
        }
        if self.opening.is_some() {
            return;
        }
        if let Some(tab) = self.tabs.iter().find(|t| t.id == id) {
            if tab.session.read(cx).dirty(cx)
                || self.pending_document_for(tab.session.read(cx).connected.as_ref())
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

    pub(crate) fn detach_tab(&mut self, id: PageId, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog != Some(Dialog::Close(id)) || self.owner.is_some() {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else {
            return;
        };
        let session = tab.session.read(cx);
        if !matches!(session.target, Target::Saved(_))
            || session.connected.is_none()
            || session.dirty(cx)
            || self.pending_document_for(session.connected.as_ref())
        {
            self.notice =
                Some("The session changed. Finish outstanding work before detaching.".into());
            cx.notify();
            return;
        }
        if let Err(error) = session.detach_view() {
            self.notice = Some(error);
            cx.notify();
            return;
        }
        self.remove_tab(id, cx);
        self.dismiss(window, cx);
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
                    || self.pending_document_for(t.session.read(cx).connected.as_ref()))
        }) {
            self.ask_close(id, window, cx);
            return;
        }
        self.remove_tab(id, cx);
        self.refocus(window, cx);
    }

    fn has_pending_changes(&self, cx: &App) -> bool {
        self.documents.pending().is_some()
            || self.launcher.removing()
            || self.panels.read(cx).is_dirty()
            || self.tabs.iter().any(|t| t.session.read(cx).dirty(cx))
    }

    // Re-evaluate both on the OS close request and on confirmation, including
    // Quit anyway. A child can start work behind either dialog.
    fn quit_blocker(&self, cx: &App) -> Option<String> {
        if self.migration.importing {
            Some("Wait for the new profile to finish saving before quitting.".into())
        } else if self.opening.is_some() || !self.opening_windows.is_empty() {
            Some(crate::i18n::localized!(
                cx,
                "Wait for the detached window to finish opening.",
                "请等待独立窗口打开。"
            ))
        } else if self.documents.pending().is_some() {
            Some(crate::i18n::localized!(
                cx,
                "Save or discard your file edits before quitting.",
                "请先保存或放弃文件更改，再退出。"
            ))
        } else if self.has_pending_changes(cx) {
            Some(crate::i18n::localized!(
                cx,
                "Stop any recordings, finish transfers and resolve edits before quitting.",
                "请先停止录制、完成传输并处理未保存的更改，再退出。"
            ))
        } else if self
            .detached_windows
            .values()
            .filter_map(WeakEntity::upgrade)
            .any(|child| child.read(cx).has_pending_changes(cx))
        {
            Some(crate::i18n::localized!(
                cx,
                "Finish saving, recording or transferring files and resolve edits in separate windows before quitting.",
                "独立窗口仍有未保存的更改或正在保存、录制、传输，请先处理完成再退出。"
            ))
        } else {
            None
        }
    }

    fn allow_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.can_leave_settings(cx) {
            return false;
        }
        self.cancel_gesture(cx);
        if self.owner.is_some() {
            if self
                .owner
                .as_ref()
                .and_then(|owner| owner.upgrade())
                .is_none()
            {
                if self.has_pending_changes(cx) {
                    self.notice = Some(
                        "The main window is closed. Return this window before closing active work."
                            .into(),
                    );
                    cx.notify();
                    return false;
                }
                self.owner = None;
                self.detached_window_id = None;
                return true;
            }
            return self.return_to_owner(cx);
        }
        if let Some(message) = self.quit_blocker(cx) {
            if self.dialog.is_none()
                && let Some(id) = self.documents.pending()
            {
                self.activate(id, window, cx);
            }
            self.notice = Some(message);
            cx.notify();
            return false;
        }
        // Closing can replace Settings with SaveFailed as well as Quit. Revoke
        // pending pickers before either dialog can take over the same window.
        if self.dialog == Some(Dialog::Settings) {
            self.panels.update(cx, |p, _| p.hide_preference_review());
        }
        if self.tabs.is_empty()
            && !self.services.running()
            && self.backend.as_ref().map_or(true, |backend| {
                backend.live_sessions().is_ok_and(|list| list.is_empty())
            })
        {
            if self.restore.is_none()
                && self.backend.is_ok()
                && (self.save_task.is_some()
                    || !self.page_order.is_empty()
                    || !self.detached.is_empty())
            {
                self.save_task = None;
                if let Err(error) = snapshot::save(&self.backend, &self.snapshot(cx)) {
                    self.notice = Some(error);
                    self.dialog = Some(Dialog::SaveFailed);
                    self.focus.focus(window, cx);
                    cx.notify();
                    return false;
                }
            }
            return true;
        } else {
            // Quit replaces (rather than suspends) the profile dialog.
            // Cancel Quit must not resurrect its target, secrets or import queue.
            if self.dialog == Some(Dialog::AddProfile) {
                self.panels.update(cx, |p, _| p.abandon_profile());
            }
            self.cancel_remote_checks();
            self.sign_in = None;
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
        if let Some(message) = self.quit_blocker(cx) {
            self.notice = Some(message);
            cx.notify();
            return;
        }
        self.save_task = None;
        if self.dialog != Some(Dialog::SaveFailed)
            && let Err(error) = snapshot::save(&self.backend, &self.snapshot(cx))
        {
            self.notice = Some(error);
            self.cancel_remote_checks();
            self.dialog = Some(Dialog::SaveFailed);
            cx.notify();
            return;
        }
        self.services.stop();
        window.remove_window();
    }

    pub(crate) fn cancel_pending_insertion(&self, cx: &mut Context<Self>) {
        if let Some(session) = self.current() {
            let panel = session.read(cx).panels.clone();
            panel.update(cx, |p, cx| {
                p.revoke_agent_link(cx);
                p.cancel_snippet_review(cx);
                p.revoke_bound_review(cx);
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
                    session.connected.clone().map(|id| {
                        (
                            id,
                            session.title.clone(),
                            matches!(session.target, Target::Saved(_)),
                        )
                    }),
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
        if self.launcher_key(event, window, cx) || self.chrome_key(event, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let key = event.keystroke.key.as_str();
        let m = event.keystroke.modifiers;
        #[cfg(target_os = "macos")]
        if !m.modified() && !event.prefer_character_input && self.movie_key(key, event.is_held, cx)
        {
            cx.stop_propagation();
            return;
        }
        if self.dialog == Some(Dialog::Settings)
            && self
                .panels
                .update(cx, |p, cx| p.settings_key(event, window, cx))
        {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key == "escape" {
            if self.dock.active() {
                self.cancel_gesture(cx);
            } else if self.dialog == Some(Dialog::AddProfile) {
                self.panels.update(cx, |p, cx| {
                    p.hide_direct_import();
                    cx.notify();
                });
            } else if self.dialog.is_none() && self.opening.take().is_some() {
                cx.notify();
            } else if self.dialog.is_none() && !self.opening_windows.is_empty() {
                for id in self.opening_windows.keys().copied().collect::<Vec<_>>() {
                    self.restore_detached_fallback(id, cx);
                }
                self.refocus(window, cx);
            } else if matches!(
                self.dialog,
                Some(
                    Dialog::Launcher
                        | Dialog::SignIn
                        | Dialog::Drafts
                        | Dialog::Close(_)
                        | Dialog::Quit
                        | Dialog::SaveFailed
                        | Dialog::Services
                        | Dialog::Containers
                        | Dialog::CodingAgent
                        | Dialog::Migration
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
                "h" if m.control && m.shift && !m.platform && !event.is_held => {
                    let Some(current) = self.current().map(|s| s.read(cx)) else {
                        return;
                    };
                    if !matches!(current.target, Target::Saved(_))
                        || current.connected.is_none()
                        || current.panel.is_some()
                        || current.terminal.read(cx).composing()
                    {
                        return;
                    }
                    let panels = current.panels.clone();
                    self.panel(Page::Snippets, window, cx);
                    panels.update(cx, |s, cx| s.open_history(window, cx));
                }
                "t" if app && self.owner.is_none() => self.open_launcher(window, cx),
                "n" if self.owner.is_none() && (app || self.current().is_none()) => {
                    self.panel(Page::Connect, window, cx)
                }
                "w" if self.owner.is_some() && self.has_active_document() => {
                    self.request_close(window, cx)
                }
                "w" if self.has_active_document() => {
                    if !event.is_held {
                        self.close_document(self.active.unwrap(), false, window, cx);
                    }
                }
                "w" if self
                    .active
                    .is_some_and(|id| self.plugin_pages.contains_key(&id)) =>
                {
                    if !event.is_held {
                        self.ask_close(self.active.unwrap(), window, cx);
                    }
                }
                "w" if app && self.active.is_some() => {
                    self.ask_close(self.active.unwrap(), window, cx)
                }
                "s" if !m.shift && self.has_active_document() => self.save_document(cx),
                "," => self.panel(Page::Settings, window, cx),
                "p" if m.shift => self.panel(Page::Plugins, window, cx),
                "o" if self.owner.is_none() && m.shift => self.show_launcher(true, window, cx),
                "o" if !m.shift && (self.owner.is_none() || m.platform) => {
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
        if self
            .chrome_menu
            .as_ref()
            .is_some_and(|menu| !menu.valid(self, cx))
        {
            self.chrome_menu = None;
        }
        if window.is_window_active() {
            self.focus_returned(window, cx);
        }
        let plugin_dock = self.bound_session_dock(window, cx);
        self.suspend_hidden_plugins(!window.is_visible(), cx);
        // A split can still render its inactive session; a modal can render
        // the review behind its backdrop. Neither counts as a visible review.
        self.revoke_obscured_agent_links(!window.is_visible(), cx);
        // Session reviews and first-frame handoffs can settle outside dismiss().
        self.open_launch_documents(window, cx);
        #[cfg(target_os = "macos")]
        self.update_movie(window, cx);
        let mut frame = chrome::frame(cx)
            .track_focus(&self.focus)
            .text_size(px(14.))
            .bg(crate::material::current(cx).root(p))
            .text_color(p.fg)
            .capture_key_down(cx.listener(Self::keys))
            .on_mouse_move(cx.listener(Self::pointer_moved))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(Self::pointer_up))
            .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(Self::pointer_up));
        let page = (self.dialog == Some(Dialog::Settings))
            .then(|| self.panels.read(cx).page_title())
            .flatten();
        if let Some(title) = page {
            self.chrome_menu = None;
            frame = frame
                .on_action(cx.listener(|s, _: &OpenRecordings, w, cx| {
                    if s.dialog == Some(Dialog::Settings) && s.backend.is_ok() {
                        s.dismiss(w, cx);
                        if s.dialog.is_none() {
                            s.panel(Page::Recordings, w, cx);
                        }
                    }
                }))
                .on_action(cx.listener(|s, _: &OpenGateway, w, cx| {
                    if s.dialog == Some(Dialog::Settings) && s.owner.is_none() && s.backend.is_ok()
                    {
                        s.dismiss(w, cx);
                        if s.dialog.is_none() {
                            s.show_services(w, cx);
                        }
                    }
                }))
                .child(self.page_header(title, window, p, cx))
                .child(div().flex_1().min_h_0().child(self.panels.clone()));
        } else {
            frame = frame.child(self.toolbar(window, p, cx)).child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.content(p, cx))
                            .children(plugin_dock),
                    )
                    .when(self.history_visible(), |d| {
                        d.child(self.history_sidebar(p, cx))
                    }),
            );
            frame = self.menu_actions(frame, cx);
            if self.dialog.is_some() {
                self.chrome_menu = None;
            } else if let Some(menu) = &self.chrome_menu {
                frame = frame.child(menu.view(window, p, cx));
            }
            if let Some(dialog) = self.dialog {
                frame = frame.child(self.modal(dialog, p, window, cx));
            }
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
        #[cfg(target_os = "macos")]
        if let Some(cancel) = self.movie_progress(p, cx) {
            frame = frame.child(cancel);
        }
        frame.children(chrome::resize_handles(window))
    }
}
