//! A secondary click is a request against one live listing, not permission to
//! run an action against whatever happens to be selected on mouse-up.
use super::*;
use gpui::{KeyDownEvent, MouseMoveEvent, anchored, deferred, point};
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(in crate::panels::files) struct Origin {
    window: AnyWindowHandle,
    position: Point<Pixels>,
    tabs: bool,
}

struct Target {
    origin: Origin,
    listing: ListingId,
    directory: String,
    entries: Vec<(String, bool)>,
    actions: Vec<Action>,
}

pub(super) struct FileMenu {
    target: Rc<Target>,
    cursor: usize,
    scroll: ScrollHandle,
    pointer: Point<Pixels>,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Copy,
    OpenTab,
    Open,
    Edit,
    Download,
    DownloadFolder,
    Rename,
    Tar,
    Zip,
    Extract,
    Delete,
    SelectAll,
    Clear,
    NewFolder,
    Upload,
    UploadFolder,
    Sync,
    SyncHere,
    Updates,
    Refresh,
}

impl Action {
    fn item(self, count: usize, files: usize, cx: &App) -> (&'static str, String, &'static str) {
        use Action::*;
        let archive = "M3 5h18v4H3zM5 9v11h14V9M10 13h4";
        let download = "M12 3v12m-5-5 5 5 5-5M4 15v5h16v-5";
        let upload = "M12 15V3m-5 5 5-5 5 5M4 15v5h16v-5";
        let pencil = "M4 16L16 4l4 4L8 20H4zM13 7l4 4";
        let (id, label, glyph) = match self {
            Copy => (
                "copy",
                if count == 0 {
                    "Copy current path"
                } else {
                    "Copy path"
                },
                "M8 8h12v13H8zM4 15H3V3h12v1",
            ),
            OpenTab => ("open-tab", "Open in tab", icon::OUT),
            Open => ("open", "Open", icon::FILES),
            Edit => ("edit", "Edit", pencil),
            Download => ("download", "Download", download),
            DownloadFolder => ("download-folder", "Download folder", download),
            Rename => ("rename", "Rename", pencil),
            Tar => ("tar", "Compress .tar.gz", archive),
            Zip => ("zip", "Compress .zip", archive),
            Extract => ("extract", "Extract here", icon::FILES),
            Delete => (
                "delete",
                "Delete",
                "M4 6h16M9 6V3h6v3M6 6l1 15h10l1-15M10 10v7m4-7v7",
            ),
            SelectAll => ("select-all", "Select all", "M3 3h18v18H3zM7 12l3 3 7-7"),
            Clear => ("clear", "Clear selection", icon::CLOSE),
            NewFolder => (
                "new-folder",
                "New folder",
                "M3 5h7l2 3h9v11H3zM12 10v6M9 13h6",
            ),
            Upload => ("upload", "Upload files", upload),
            UploadFolder => ("upload-folder", "Upload folder", upload),
            Sync => ("sync", "Sync into folder", icon::TUNNELS),
            SyncHere => ("sync-here", "Sync here", icon::TUNNELS),
            Updates => ("updates", "Review updates…", icon::TUNNELS),
            Refresh => ("refresh", "Refresh", "M20 11a8 8 0 1 0-2 7M20 4v7h-7"),
        };
        let label = match self {
            Copy if count > 1 => localized!(cx, "Copy {count} paths", "复制 {count} 个路径"),
            Download if count > 1 => {
                localized!(cx, "Download files ({files})", "下载文件（{files}）")
            }
            Tar | Zip | Delete if count > 1 => format!("{} ({count})", tr(cx, label)),
            _ => tr(cx, label).to_owned(),
        };
        (id, label, glyph)
    }
}

impl Browser {
    pub(super) fn menu_visible(&self) -> bool {
        self.menu.is_some()
            || self
                .pending
                .as_ref()
                .is_some_and(|click| click.menu.is_some())
    }

    pub(in crate::panels::files) fn dismiss_menu(&mut self) -> bool {
        let visible = self.menu_visible();
        self.menu = None;
        if let Some(click) = &mut self.pending {
            click.menu = None;
        }
        visible
    }
}

impl Files {
    pub(in crate::panels) fn dismiss_menu(&mut self) {
        self.browser.dismiss_menu();
    }

    fn menu_actions(&self, tabs: bool) -> Vec<Action> {
        use Action::*;
        let mut actions = vec![Copy];
        let remote = !self.is_local();
        let single = self.selected();
        if let Some(entry) = single {
            if entry.is_dir {
                actions.push(Open);
                if remote {
                    actions.push(DownloadFolder);
                }
            } else {
                let kind = FileKind::named(&entry.name);
                if tabs && kind != FileKind::Unsupported {
                    actions.push(OpenTab);
                }
                if kind == FileKind::Text && entry.size <= paths::MAX_EDIT_BYTES as u64 {
                    actions.push(Edit);
                }
            }
        }
        if self.selected_entries().any(|entry| !entry.is_dir) {
            actions.push(Download);
        }
        if single.is_some() {
            actions.push(Rename);
        }
        if remote && !self.selected.is_empty() {
            actions.extend([Tar, Zip]);
            if self
                .selected_entries()
                .any(|e| !e.is_dir && is_archive_name(&e.name))
            {
                actions.push(Extract);
            }
        }
        if !self.selected.is_empty() {
            actions.push(Delete);
        }
        actions.push(SelectAll);
        if !self.selected.is_empty() {
            actions.push(Clear);
        }
        actions.extend([NewFolder, Upload]);
        if remote {
            actions.push(UploadFolder);
            if single.is_some_and(|entry| entry.is_dir) {
                actions.extend([Sync, Updates]);
            } else if self.selected.is_empty() {
                actions.extend([SyncHere, Updates]);
            }
        }
        actions.push(Refresh);
        actions
    }

    pub(in crate::panels::files) fn present_menu(&mut self, origin: Origin) {
        self.browser.menu = Some(FileMenu {
            target: Rc::new(Target {
                origin,
                listing: self.listing_id(),
                directory: self.location.clone(),
                entries: self
                    .selected_entries()
                    .map(|entry| (entry.path.clone(), entry.is_dir))
                    .collect(),
                actions: self.menu_actions(origin.tabs),
            }),
            cursor: 0,
            scroll: ScrollHandle::new(),
            pointer: origin.position,
        });
    }
}

impl Panels {
    pub(super) fn show_file_menu(
        &mut self,
        hit: Option<(Option<usize>, usize)>,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.files.browser.first_click = None;
        if self.files.location == "." || self.files.location.is_empty() {
            return;
        }
        // A secondary click in the inactive half of a split also identifies
        // the session. Never borrow the previously active pane's queue.
        let workspace = window.root::<crate::Workspace>().flatten();
        if let Some(workspace) = &workspace {
            let state = workspace.read(cx);
            let Some(tab) = state
                .tabs
                .iter()
                .find(|tab| tab.session.read(cx).panels == cx.entity())
            else {
                return;
            };
            let id = tab.id;
            let session = tab.session.read(cx);
            if session.connected.as_ref() != Some(&self.files.id)
                || session.panel != Some(crate::panels::Page::Files)
            {
                return;
            }
            if state.active != Some(id) {
                workspace.update(cx, |ws, cx| ws.activate(id, window, cx));
            }
        }
        self.file_list_focus.focus(window, cx);
        self.watch_click_focus(window, cx);
        let origin = Origin {
            window: window.window_handle(),
            position: event.position(),
            tabs: workspace.is_some_and(|ws| ws.read(cx).owner.is_none()),
        };
        if let Some((column, index)) = hit {
            if let Some(i) = column {
                let parent = &self.files.browser.ancestors[i];
                let path = parent.path.clone();
                let entry = parent.entries[index].clone();
                self.files.browser.pending = Some(ParentClick {
                    path: entry.path.clone(),
                    open: None,
                    menu: Some(origin),
                });
                return self.list_selecting(path, Some(entry), cx);
            }
            if !self.files.selected.contains(&index) {
                self.files
                    .select_row(index, Modifiers::none(), self.show_hidden);
            }
        }
        self.files.notice = None;
        self.files.present_menu(origin);
        cx.notify();
    }

    pub(in crate::panels::files) fn expire_file_menu(
        &mut self,
        window: &Window,
        cx: &Context<Self>,
    ) {
        let view = &self.files.browser;
        let origin = if let Some(menu) = &view.menu {
            let target = &menu.target;
            if !self.files.ready()
                || self.files.listing_id() != target.listing
                || self.files.location != target.directory
                || !self
                    .files
                    .selected_entries()
                    .map(|e| (&e.path, e.is_dir))
                    .eq(target.entries.iter().map(|(path, dir)| (path, *dir)))
            {
                return self.files.dismiss_menu();
            }
            target.origin
        } else if let Some(origin) = view.pending.as_ref().and_then(|click| click.menu) {
            origin
        } else {
            return;
        };
        if origin.window != window.window_handle()
            || !self.file_list_focus.is_focused(window)
            || window
                .root::<crate::Workspace>()
                .flatten()
                .is_some_and(|ws| {
                    let ws = ws.read(cx);
                    ws.dialog.is_some()
                        || ws.current().is_none_or(|current| {
                            let session = current.read(cx);
                            session.panels != cx.entity()
                                || session.connected.as_ref() != Some(&self.files.id)
                                || session.panel != Some(crate::panels::Page::Files)
                        })
                })
        {
            self.files.dismiss_menu();
        }
    }

    fn run_menu_action(
        &mut self,
        target: &Rc<Target>,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        self.expire_file_menu(window, cx);
        let Some(menu) = &self.files.browser.menu else {
            return;
        };
        if !Rc::ptr_eq(target, &menu.target) || !self.active_listing(target.listing, window, cx) {
            return;
        }
        self.files.dismiss_menu();
        if self.files.session.as_ref().and_then(Sftp::cwd).as_deref() != Some(&target.directory) {
            return self.fail(tr(cx, "The entry changed. Select it again."), cx);
        }
        use Action::*;
        match action {
            Copy => self.copy_paths(cx),
            OpenTab => self.open_file_tab(window, cx),
            Edit | Open => self.open(window, cx),
            Download if self.files.selected.len() == 1 => self.download(cx),
            Download => self.download_selection(cx),
            DownloadFolder => self.folder_picker(Direction::Download, cx),
            Rename => self.rename_prompt(window, cx),
            Tar => self.open_compress_prompt("tar.gz", window, cx),
            Zip => self.open_compress_prompt("zip", window, cx),
            Extract => self.extract_prompt(window, cx),
            Delete => self.delete_prompt(window, cx),
            SelectAll => self.select_all_rows(),
            Clear => self.clear_selected_rows(),
            NewFolder => self.mkdir_prompt(window, cx),
            Upload => self.upload(cx),
            UploadFolder => self.folder_picker(Direction::Upload, cx),
            Sync | SyncHere => self.sync_folder_picker(false, window, cx),
            Updates => self.sync_folder_picker(true, window, cx),
            Refresh => self.refresh(cx),
        }
    }

    pub(super) fn file_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.prevent_default();
        cx.stop_propagation();
        let key = event.keystroke.key.as_str();
        if matches!(key, "escape" | "tab") {
            self.files.dismiss_menu();
            cx.notify();
            return;
        }
        let Some(menu) = &mut self.files.browser.menu else {
            return;
        };
        let modifiers = event.keystroke.modifiers;
        let shortcut =
            !modifiers.shift && !modifiers.alt && (modifiers.control != modifiers.platform);
        let n = menu.target.actions.len();
        let action = match key {
            "a" if shortcut => Some(Action::SelectAll),
            "c" if shortcut => Some(Action::Copy),
            _ if modifiers.modified() || event.prefer_character_input => return,
            "enter" | "space" if !event.is_held => {
                // Wheel scrolling is independent of the keyboard cursor. If it
                // moved the highlighted row out of view, reveal before acting.
                let viewport = menu.scroll.bounds();
                let offset = menu.scroll.offset().y;
                if !menu.scroll.bounds_for_item(menu.cursor).is_some_and(|row| {
                    row.top() + offset >= viewport.top()
                        && row.bottom() + offset <= viewport.bottom()
                }) {
                    menu.scroll.scroll_to_item(menu.cursor);
                    cx.notify();
                    return;
                }
                Some(menu.target.actions[menu.cursor])
            }
            _ => None,
        };
        if let Some(action) = action {
            let target = menu.target.clone();
            return self.run_menu_action(&target, action, window, cx);
        }
        menu.cursor = match key {
            "up" => (menu.cursor + n - 1) % n,
            "down" => (menu.cursor + 1) % n,
            "home" => 0,
            "end" => n - 1,
            _ => return,
        };
        menu.scroll.scroll_to_item(menu.cursor);
        cx.notify();
    }

    pub(super) fn file_menu_overlay(
        &self,
        window: &Window,
        p: Palette,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.files.browser.menu_visible() {
            return None;
        }
        // A deferred, window-sized shield also covers neighbouring panes.
        // While an ancestor is resolving, Escape and outside presses still
        // cancel the request to show a menu without forwarding the gesture.
        let viewport = window.viewport_size();
        let mut shield = div()
            .relative()
            .flex_none()
            .w(viewport.width)
            .h(viewport.height)
            .occlude()
            .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
                this.files.dismiss_menu();
                cx.notify();
            }));
        if let Some(menu) = &self.files.browser.menu {
            let count = menu.target.entries.len();
            let files = menu.target.entries.iter().filter(|(_, dir)| !*dir).count();
            let width = px(236.).min((viewport.width - px(16.)).max(px(0.)));
            let height = (px(29.) * menu.target.actions.len() + px(10.))
                .min((viewport.height - px(16.)).max(px(0.)));
            // Prepaint resolves scroll_to_item against the new bounds. Only
            // request it on shrink, not on every redraw after a wheel event.
            if height < menu.scroll.bounds().size.height {
                menu.scroll.scroll_to_item(menu.cursor);
            }
            let position = menu.target.origin.position;
            let left = position.x.min(viewport.width - width - px(8.)).max(px(8.));
            let top = position
                .y
                .min(viewport.height - height - px(8.))
                .max(px(8.));
            let mut popup = div()
                .id(("file-menu", Rc::as_ptr(&menu.target) as usize))
                .debug_selector(|| "file-menu".into())
                .role(Role::Menu)
                .absolute()
                .left(left)
                .top(top)
                .w(width)
                .h(height)
                .flex()
                .flex_col()
                .p(px(4.))
                .overflow_y_scroll()
                .track_scroll(&menu.scroll)
                .occlude()
                .rounded_lg()
                .border_1()
                .border_color(p.bg_hl)
                .shadow_lg()
                .bg(p.bg)
                .text_size(px(13.))
                .text_color(p.fg)
                .on_aux_click(cx.listener(|this, _, _, cx| {
                    this.files.dismiss_menu();
                    cx.stop_propagation();
                    cx.notify();
                }));
            for (index, &action) in menu.target.actions.iter().enumerate() {
                let target = menu.target.clone();
                let (id, label, glyph) = action.item(count, files, cx);
                let active = index == menu.cursor;
                let danger = action == Action::Delete;
                let color = if danger {
                    p.red
                } else if active {
                    p.accent
                } else {
                    p.fg_dark
                };
                let shortcut = match action {
                    Action::Copy => Some(if cfg!(target_os = "macos") {
                        "⌘C"
                    } else {
                        "Ctrl+C"
                    }),
                    Action::SelectAll => Some(if cfg!(target_os = "macos") {
                        "⌘A"
                    } else {
                        "Ctrl+A"
                    }),
                    _ => None,
                };
                popup = popup.child(
                    div()
                        .id(id)
                        .debug_selector(move || format!("file-menu-{id}"))
                        .role(Role::MenuItem)
                        .aria_label(label.clone())
                        .aria_selected(active)
                        .h(px(29.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .px(px(9.))
                        .cursor_pointer()
                        .rounded_md()
                        .when(active, |row| row.bg(p.bg_hl))
                        .when(danger, |row| row.text_color(p.red))
                        .when(
                            !active && matches!(action, Action::SelectAll | Action::NewFolder),
                            |row| row.border_t_1().border_color(p.bg_hl),
                        )
                        .child(icon::icon(glyph, 15., color).flex_none())
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .when_some(shortcut, |row, keys| {
                            row.child(div().text_size(px(11.)).text_color(p.fg_dark).child(keys))
                        })
                        .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                            if let Some(menu) = &mut this.files.browser.menu
                                && e.position != menu.pointer
                            {
                                menu.pointer = e.position;
                                if menu.cursor != index {
                                    menu.cursor = index;
                                    cx.notify();
                                }
                            }
                        }))
                        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            if e.standard_click() {
                                this.run_menu_action(&target, action, window, cx);
                            }
                        })),
                );
            }
            shield = shield.child(popup);
        }
        Some(deferred(anchored().position(point(px(0.), px(0.))).child(shield)).with_priority(2))
    }
}
