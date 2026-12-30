//! The last column is the only live listing. Ancestors provide navigation,
//! never a second source of selection, working directory or transfer targets.
use super::*;
use crate::{icon, terminal::PreferenceStore};
use gpui::{
    AnyWindowHandle, App, ClickEvent, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
    Point, ScrollHandle, ScrollStrategy, UniformListScrollHandle,
};
use std::{io::Write, mem};

mod menu;
mod render;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Details,
    Columns,
    Icons,
}

#[derive(Default)]
pub(super) struct Browser {
    mode: Mode,
    width: usize,
    // The listing can disappear inside a split without a window resize.
    pub(super) viewport: Option<(gpui::Size<Pixels>, gpui::Bounds<Pixels>)>,
    layout_revision: u64,
    pub(super) cursor: Option<usize>,
    scroll: [UniformListScrollHandle; 3],
    ancestors: Vec<Column>,
    horizontal: ScrollHandle,
    first_click: Option<RowClick>,
    click_focus: Option<(AnyWindowHandle, [gpui::Subscription; 2])>,
    menu: Option<menu::FileMenu>,
    // Rebinding a parent file to the live queue can take longer than
    // the double-click interval. Accept only its own second click.
    pub(super) pending: Option<ParentClick>,
}

pub(super) struct ParentClick {
    path: String,
    pub(super) open: Option<AnyWindowHandle>,
    pub(super) menu: Option<menu::Origin>,
}

// The OS supplies the double-click interval. Keep the identity of the first
// hit until the next press, even if a relist moves a different row under it.
struct RowClick {
    window: Option<AnyWindowHandle>,
    position: Point<Pixels>,
    listing: ListingId,
    path: String,
    is_dir: bool,
    pressed: bool,
}

impl RowClick {
    fn near(&self, position: Point<Pixels>) -> bool {
        let delta = position - self.position;
        delta.x.abs() <= px(5.) && delta.y.abs() <= px(5.)
    }
}

struct Column {
    path: String,
    entries: Vec<Entry>,
    scroll: UniformListScrollHandle,
}

impl Browser {
    // Like the web client's localStorage key, this is independent of the
    // reviewed terminal settings. Never persist directory names or rows.
    const PREFERENCE: &str = "gpui-file-view-v1";

    pub(super) fn load(cx: &App) -> Self {
        let mode = cx
            .try_global::<PreferenceStore>()
            .and_then(|store| store.0.as_ref().ok())
            .and_then(|dir| {
                let path = dir.join(Self::PREFERENCE);
                let meta = path.symlink_metadata().ok()?;
                if !meta.is_file() || meta.len() > 8 {
                    return None;
                }
                std::fs::read(path).ok()
            });
        Self {
            mode: match mode.as_deref() {
                Some(b"columns") => Mode::Columns,
                Some(b"icons") => Mode::Icons,
                _ => Mode::Details,
            },
            ..Self::default()
        }
    }

    fn remember(&self, cx: &App) -> std::io::Result<()> {
        let dir = cx
            .try_global::<PreferenceStore>()
            .and_then(|store| store.0.as_ref().ok())
            .ok_or_else(|| std::io::Error::other("No settings directory"))?;
        let value = match self.mode {
            Mode::Details => "details",
            Mode::Columns => "columns",
            Mode::Icons => "icons",
        };
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(value.as_bytes())?;
        temp.persist(dir.join(Self::PREFERENCE))?;
        Ok(())
    }

    pub(super) fn columns_mode(&self) -> bool {
        self.mode == Mode::Columns
    }

    pub(super) fn compact(&self) -> bool {
        self.width < 420
    }

    pub(super) fn visible_in(&self, window: &Window) -> bool {
        self.viewport
            .is_some_and(|(size, _)| window.viewport_size() == size)
    }

    fn cancel_click(&mut self) {
        // Keep a cancelled first hit long enough to swallow the second
        // press. A relist error can move a replacement under the pointer.
        if let Some(first) = &mut self.first_click {
            first.window = None;
        }
        if let Some(click) = &mut self.pending {
            click.open = None;
        }
    }

    pub(super) fn set_viewport(
        &mut self,
        viewport: Option<(gpui::Size<Pixels>, gpui::Bounds<Pixels>)>,
    ) {
        if self.viewport != viewport {
            // Invalidate the entire pressed subtree even if the pointer is
            // released after the divider has returned to its original place.
            self.layout_revision = self.layout_revision.wrapping_add(1);
            self.viewport = viewport;
            self.cancel_click();
        }
        if viewport.is_none() {
            self.dismiss_menu();
        }
    }

    fn stride(&self) -> usize {
        if self.mode == Mode::Icons {
            (self.width / 96).max(1)
        } else {
            1
        }
    }
}

impl Files {
    pub(super) fn install_listing(&mut self, cwd: String, entries: Vec<Entry>) {
        let view = &mut self.browser;
        if cwd != self.location {
            let mut previous = mem::take(&mut view.scroll);
            let trail = &mut view.ancestors;
            if let Some(index) = trail.iter().position(|column| column.path == cwd) {
                view.scroll[Mode::Columns as usize] = trail.remove(index).scroll;
                trail.truncate(index);
            } else if view.mode == Mode::Columns && paths::parent(&cwd) == self.location {
                trail.push(Column {
                    path: mem::take(&mut self.location),
                    entries: mem::take(&mut self.entries),
                    scroll: mem::take(&mut previous[Mode::Columns as usize]),
                });
            } else {
                // Branching from a previous column drops only its descendants.
                let parent = paths::parent(&cwd);
                let keep = trail.iter().position(|column| column.path == parent);
                trail.truncate(keep.map_or(0, |index| index + 1));
            }
        }
        if view.columns_mode() {
            view.horizontal.scroll_to_item(view.ancestors.len());
        }
        self.location = cwd;
        self.queue_revision = self.session.as_ref().map_or(0, Sftp::listing_revision);
        self.entries = entries;
        self.invalidate_rows();
    }

    fn column_entries(&self, ancestor: Option<usize>) -> &[Entry] {
        match ancestor {
            Some(i) => &self.browser.ancestors[i].entries,
            None => &self.entries,
        }
    }

    pub(super) fn reveal_cursor(&self, show_hidden: bool) {
        let view = &self.browser;
        if view.columns_mode() {
            view.horizontal.scroll_to_item(view.ancestors.len());
        }
        if let Some(index) = view.cursor
            && let Some(pos) = self.visible_indices(show_hidden).position(|i| i == index)
        {
            view.scroll[view.mode as usize]
                .scroll_to_item(pos / view.stride(), ScrollStrategy::Nearest);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ListingId {
    session: u64,
    revision: u64,
}

impl Files {
    fn listing_id(&self) -> ListingId {
        ListingId {
            session: self.generation,
            revision: self.rows_revision,
        }
    }

    // Only a successful rebind of this exact parent file can carry a click
    // into the new listing. Other revisions invalidate it, including filters.
    pub(super) fn rebind_click(&mut self, path: &str) {
        let id = self.listing_id();
        if let Some(first) = &mut self.browser.first_click
            && !first.is_dir
            && first.path == path
            && first.listing.session == id.session
            && first.listing.revision.wrapping_add(1) == id.revision
        {
            first.listing = id;
        }
    }
}

impl Panels {
    pub(in crate::panels) fn file_view_switcher(&self, p: Palette, cx: &Context<Self>) -> Div {
        if !self.files.busy()
            && matches!(&self.files.prompt, Some(prompt) if !matches!(prompt, Prompt::Delete(_)))
        {
            return self.prompt_header(p, cx);
        }
        let mut switcher = div().flex().gap(px(2.)).rounded_md().bg(p.bg_dark);
        if !self.files.ready() || self.files.document.is_some() {
            return div();
        }
        let listing = self.files.listing_id();
        for (mode, label, glyph) in [
            (Mode::Details, "Details view", icon::LIST),
            (Mode::Columns, "Column view", "M3 4h18v16H3zM9 4v16M15 4v16"),
            (Mode::Icons, "Icon view", icon::GRID),
        ] {
            let selected = self.files.browser.mode == mode;
            switcher = switcher.child(
                crate::launcher::tool(cx, label, glyph, p)
                    .size(px(28.))
                    .aria_selected(selected)
                    .when(selected, |b| {
                        b.bg(p.bg_hl).border_1().border_color(p.accent)
                    })
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if !event.standard_click()
                            || this.files.listing_id() != listing
                            || !this.file_browser_active(window, cx)
                        {
                            return;
                        }
                        this.file_list_focus.focus(window, cx);
                        if this.files.browser.mode != mode {
                            // Keep the selection and the Shift anchor, but cancel
                            // presses and deferred opens from the old layout.
                            this.files.rows_revision = this.files.rows_revision.wrapping_add(1);
                            this.files.browser.mode = mode;
                            this.files.reveal_cursor(this.show_hidden);
                            this.files.notice = this.files.browser.remember(cx).err().map(|_| {
                                Err(tr(cx, "View changed for this session only.").to_owned())
                            });
                        }
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        }
        // At the divider's 10% limit even the padded body may be zero
        // pixels tall. Keep the resize hint alongside the Close button.
        div()
            .flex_none()
            .w(px(88.))
            .h(px(28.))
            .child(gpui::container_query(move |_, window, cx| {
                if window.content_mask().bounds.size.height < px(90.) {
                    return div()
                        .size_full()
                        .flex()
                        .items_center()
                        .text_size(px(12.))
                        .debug_selector(|| "files-enlarge-header".into())
                        .child(localized!(cx, "Enlarge pane", "请放大窗格"));
                }
                switcher
            }))
    }

    fn active_listing(&self, id: ListingId, window: &Window, cx: &Context<Self>) -> bool {
        self.files.listing_id() == id && self.file_list_active(window, cx)
    }

    pub(super) fn watch_click_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        let watch = &mut self.files.browser.click_focus;
        if watch.as_ref().is_some_and(|(w, _)| *w == handle) {
            return;
        }
        // A focus loss (including window deactivation) cancels either half
        // of the gesture, even if the list regains focus before the reply.
        let blur = cx.on_blur(&self.file_list_focus, window, |this, _, cx| {
            this.revoke_delete(cx);
            let view = &mut this.files.browser;
            if view.dismiss_menu() {
                cx.notify();
            }
            view.cancel_click();
        });
        // A deactivated window may not draw another frame until reactivated.
        // Revoke the popover now, not on a later focus-tree comparison.
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.revoke_delete(cx);
                this.revoke_bound_review(cx);
                if this.files.browser.dismiss_menu() {
                    cx.notify();
                }
            }
        });
        *watch = Some((handle, [blur, activation]));
    }

    fn file_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut first) = self.files.browser.first_click.take() else {
            return;
        };
        if event.button != MouseButton::Left
            || event.click_count != 2
            || event.modifiers.modified()
            || !first.near(event.position)
        {
            return;
        }
        // Capture before the newly exposed row, blank space or button gets
        // focus or starts a press. Even a stale pair must not retarget it.
        cx.stop_propagation();
        window.prevent_default();
        if first.window == Some(window.window_handle())
            && !event.first_mouse
            && self.file_list_focus.is_focused(window)
            && self.files.listing_id() == first.listing
        {
            first.pressed = true;
            self.files.browser.first_click = Some(first);
        }
    }

    fn file_mouse_up(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(first) = self
            .files
            .browser
            .first_click
            .take_if(|first| first.pressed)
        else {
            return;
        };
        cx.stop_propagation();
        if event.button != MouseButton::Left
            || event.click_count != 2
            || event.modifiers.modified()
            || !first.near(event.position)
            || first.window != Some(window.window_handle())
            || !self.file_list_focus.is_focused(window)
            || self.files.listing_id() != first.listing
        {
            return;
        }
        if let Some(pending) = &mut self.files.browser.pending {
            if !first.is_dir && first.path == pending.path {
                pending.open = first.window;
            }
        } else if self.file_list_active(window, cx)
            && self
                .files
                .selected()
                .is_some_and(|e| e.path == first.path && e.is_dir == first.is_dir)
        {
            self.activate_file_item(window, cx);
        }
    }

    fn click_file_row(
        &mut self,
        ancestor: Option<usize>,
        index: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.is_secondary() {
            return self.show_file_menu(Some((ancestor, index)), event, window, cx);
        }
        if !event.standard_click() {
            return;
        }
        let modifiers = event.modifiers();
        let plain = !modifiers.modified();
        if plain
            && event.click_count() == 1
            && let Some(position) = event.mouse_position()
        {
            self.watch_click_focus(window, cx);
            let entry = &self.files.column_entries(ancestor)[index];
            self.files.browser.first_click = Some(RowClick {
                window: Some(window.window_handle()),
                position,
                listing: self.files.listing_id(),
                path: entry.path.clone(),
                is_dir: entry.is_dir,
                pressed: false,
            });
        }
        let entry = &self.files.column_entries(ancestor)[index];
        // The second press of a folder double-click may hit an entirely
        // different row after the child has appeared. Never expand it too.
        if plain && self.files.browser.columns_mode() && entry.is_dir {
            if event.click_count() == 1 {
                self.list(entry.path.clone(), cx);
            }
            return;
        }
        if let Some(i) = ancestor {
            let path = self.files.browser.ancestors[i].path.clone();
            let entry = entry.clone();
            if plain && event.click_count() == 1 && !entry.is_dir {
                self.files.browser.pending = Some(ParentClick {
                    path: entry.path.clone(),
                    open: None,
                    menu: None,
                });
            }
            return self.list_selecting(path, Some(entry), cx);
        }
        let open = plain
            && event.mouse_position().is_none()
            && event.click_count() == 2
            && self.files.selected.len() == 1
            && self.files.selected.contains(&index);
        self.files.select_row(index, modifiers, self.show_hidden);
        self.files.notice = None;
        if open {
            self.activate_file_item(window, cx);
        }
        cx.notify();
    }

    pub(super) fn open_relisted_file(
        &self,
        handle: gpui::AnyWindowHandle,
        path: String,
        cx: &mut Context<Self>,
    ) {
        let panel = cx.weak_entity();
        let id = self.files.listing_id();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = panel.update(cx, |this, cx| {
                    if this.active_listing(id, window, cx)
                        && this.file_list_focus.is_focused(window)
                        && this
                            .files
                            .selected()
                            .is_some_and(|e| !e.is_dir && e.path == path)
                    {
                        this.activate_file_item(window, cx);
                    }
                });
            });
        });
    }

    fn activate_file_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // As in the web workspace, a file activation opens or reselects its
        // tab. The separate Edit action keeps the small inline editor. A
        // detached session cannot own document tabs, but can still edit text.
        if self.files.selected().is_some_and(|entry| !entry.is_dir)
            && window
                .root::<crate::Workspace>()
                .flatten()
                .is_some_and(|w| w.read(cx).owner.is_none())
        {
            self.open_file_tab(window, cx);
        } else {
            self.open(window, cx);
        }
    }

    fn file_list_keys(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.files.browser.menu_visible() {
            return self.file_menu_key(event, window, cx);
        }
        let m = event.keystroke.modifiers;
        if !self.file_list_focus.is_focused(window)
            || !self.file_list_active(window, cx)
            || event.prefer_character_input
            || m.alt
            || m.function
        {
            return;
        }
        let key = event.keystroke.key.as_str();
        let shortcut = !m.shift && (m.control != m.platform);
        let view = &self.files.browser;
        match key {
            "a" if shortcut => self.select_all_rows(),
            "c" if shortcut => self.copy_paths(cx),
            _ if m.control || m.platform => return,
            "escape" if !m.shift => self.clear_selected_rows(),
            "enter" if !m.shift && !event.is_held => self.activate_file_item(window, cx),
            "backspace" | "left" if !m.shift && (key == "backspace" || view.columns_mode()) => {
                if !event.is_held {
                    self.list(paths::parent(&self.files.location), cx);
                }
            }
            "right" if view.columns_mode() && !m.shift => {
                if !event.is_held && self.files.selected().is_some_and(|e| e.is_dir) {
                    self.open(window, cx);
                }
            }
            "up" | "down" | "home" | "end" | "left" | "right" => {
                if matches!(key, "left" | "right") && view.mode != Mode::Icons {
                    return;
                }
                let visible: Vec<_> = self.files.visible_indices(self.show_hidden).collect();
                if visible.is_empty() {
                    return;
                }
                let last = visible.len() - 1;
                let current = view.cursor.and_then(|i| visible.binary_search(&i).ok());
                let next = match (key, current) {
                    ("home", _) => 0,
                    ("end", _) => last,
                    ("left" | "up", None) => last,
                    (_, None) => 0,
                    ("up", Some(i)) => i.saturating_sub(view.stride()),
                    ("down", Some(i)) => (i + view.stride()).min(last),
                    ("left", Some(i)) => i.saturating_sub(1),
                    (_, Some(i)) => (i + 1).min(last),
                };
                self.files.select_row(visible[next], m, self.show_hidden);
                self.files.reveal_cursor(self.show_hidden);
                self.files.notice = None;
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }
}

#[cfg(all(
    test,
    feature = "ui-tests",
    debug_assertions,
    any(target_os = "macos", target_os = "linux")
))]
mod frames;
