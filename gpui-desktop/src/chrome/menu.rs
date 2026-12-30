//! Workspace overflow and page context menus. A menu owns keyboard input,
//! not the underlying PTY. Opening it performs no connection or plugin action.
use crate::{Workspace, i18n::tr, icon, layout::PageId, panels::Page, theme::Palette};
use gpui::{
    Context, Div, KeyDownEvent, MouseButton, Pixels, Point, Role, ScrollHandle, Window, div,
    prelude::*, px,
};
use vibeshell_native_core::{RecordingAction, Target, plugins::PluginSessionType};

/// Only measured top-level controls participate in outside-menu clicks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    New,
    Files,
    Performance,
    History,
    More,
}

enum Action {
    Panel(Page),
    Recording(Option<String>),
    SessionPlugins,
    Plugin(String),
    Files,
    Performance,
    Changes,
    Launch,
    Drafts,
    Services,
    Container,
    OpenFiles,
    Migration,
    Detach(PageId),
    Reconnect(PageId),
    Login(PageId),
    ClosePlugin(PageId),
}

struct Item {
    action: Action,
    label: String,
    selector: String,
    glyph: &'static str,
    enabled: bool,
}

pub(crate) struct Menu {
    items: Vec<Item>,
    position: Option<Point<Pixels>>,
    selected: usize,
    scroll: ScrollHandle,
    origin: Option<PageId>,
    active: Option<PageId>,
    target: Option<(gpui::EntityId, Option<String>)>,
    heading: Option<String>,
    keyboard: bool,
    generation: usize,
    pressed: Option<Tool>,
    dock_open: bool,
    restore_focus: Option<gpui::FocusHandle>,
}

impl Menu {
    pub(crate) fn for_tab(&self, id: PageId) -> bool {
        self.position.is_some() && self.origin == Some(id)
    }

    pub(super) fn overflow(&self) -> bool {
        self.position.is_none() && self.heading.is_none()
    }

    pub(crate) fn valid(&self, workspace: &Workspace, cx: &gpui::App) -> bool {
        self.active == workspace.active
            && self
                .origin
                .is_none_or(|id| workspace.page_order.contains(&id))
            && self.target
                == workspace.chrome_target(self.origin, cx).map(|tab| {
                    (
                        tab.session.entity_id(),
                        tab.session.read(cx).connected.clone(),
                    )
                })
    }

    pub(crate) fn view(&self, window: &Window, p: Palette, cx: &Context<Workspace>) -> Div {
        let bounds = window.viewport_size();
        let context = self.position.is_some();
        let width = if context && self.items.len() <= 2 {
            px(if crate::i18n::chinese(cx) { 180. } else { 186. })
        } else {
            px(240.)
        };
        let header = if self.heading.is_some() { 35. } else { 0. };
        let separator = self
            .items
            .iter()
            .any(|i| matches!(i.action, Action::Container))
            && !matches!(self.items[0].action, Action::Container);
        let height = (bounds.height - px(60.)).min(px(480.)).min(px(12.
            + header
            + self.items.len() as f32 * 34.
            + if separator { 9. } else { 0. }));
        let right = if cfg!(target_os = "windows") {
            140.
        } else if cfg!(target_os = "linux")
            && !matches!(window.window_decorations(), gpui::Decorations::Server)
        {
            108.
        } else {
            8.
        };
        let left = self
            .position
            .map(|pos| pos.x)
            .unwrap_or(bounds.width - width - px(right))
            .clamp(px(8.), (bounds.width - width - px(8.)).max(px(8.)));
        let top = self
            .position
            .map(|pos| pos.y)
            .unwrap_or(px(49.))
            .clamp(px(8.), (bounds.height - height - px(8.)).max(px(8.)));
        let edge = p.fg.alpha(0.13);
        let shadow = if p.is_light() {
            edge
        } else {
            p.bg_dark.alpha(0.55)
        };
        let mut list = div()
            // A newly opened menu must not inherit a held row's click state.
            .id(("chrome-menu", self.generation))
            .role(Role::Menu)
            .aria_label(
                self.heading
                    .clone()
                    .unwrap_or_else(|| tr(cx, "More actions").to_string()),
            )
            .debug_selector(|| "chrome-menu".into())
            .absolute()
            .top(top)
            .left(left)
            .w(width)
            .h(height)
            .occlude()
            .bg(p.bg)
            .border_1()
            .border_color(p.fg.alpha(0.13))
            .rounded(px(16.))
            .shadow(vec![gpui::BoxShadow {
                color: shadow.into(),
                offset: gpui::point(px(0.), px(16.)),
                blur_radius: px(48.),
                spread_radius: px(0.),
                inset: false,
            }])
            .p(px(5.))
            .flex()
            .flex_col()
            .track_scroll(&self.scroll)
            .overflow_y_scroll();
        if let Some(heading) = &self.heading {
            list = list.child(
                div()
                    .h(px(31.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .mx(px(4.))
                    .mb(px(4.))
                    .px(px(6.))
                    .border_b_1()
                    .border_color(edge)
                    .text_size(px(11.))
                    .text_color(p.fg_dark)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(div().truncate().child(heading.clone())),
            );
        }
        for (i, item) in self.items.iter().enumerate() {
            if separator && matches!(item.action, Action::Container) {
                list = list.child(div().h(px(1.)).flex_none().my(px(4.)).mx(px(6.)).bg(edge));
            }
            let selector = item.selector.clone();
            let session_plugins = matches!(item.action, Action::SessionPlugins);
            let checked = session_plugins && self.dock_open;
            let stopping = matches!(item.action, Action::Recording(Some(_)));
            let ink = if stopping { p.red } else { p.ink() };
            list = list.child(
                div()
                    .id(("chrome-menu-item", i))
                    .role(Role::MenuItem)
                    .aria_label(item.label.clone())
                    .aria_selected(i == self.selected)
                    .h(px(34.))
                    .flex_none()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .px(px(9.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::LIGHT)
                    .text_color(ink)
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(18.))
                            .child(icon::stroke(
                                item.glyph,
                                if context { 14. } else { 15. },
                                ink,
                                1.65,
                            ))
                            .when(stopping, |d| {
                                d.child(div().absolute().size(px(11.)).rounded_full().bg(ink))
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(item.label.clone()),
                    )
                    .when(session_plugins, |d| d.aria_toggled(checked.into()))
                    .when(checked, |d| {
                        d.bg(p.ink().alpha(0.14))
                            .border_color(p.ink().alpha(0.32))
                            .child(
                                div()
                                    .debug_selector(|| "session-plugins-check".into())
                                    .flex_none()
                                    .child(icon::stroke(icon::CHECK, 15., ink, 1.8)),
                            )
                    })
                    .when(!item.enabled, |d| d.opacity(0.42))
                    .when(item.enabled, |d| {
                        d.debug_selector(move || selector.clone())
                            .cursor_pointer()
                            .when(!checked, |d| {
                                d.hover(move |s| s.bg(p.ink().alpha(0.09)).border_color(edge))
                            })
                            .when(self.keyboard && i == self.selected && !checked, |d| {
                                d.bg(p.ink().alpha(0.09)).border_color(edge)
                            })
                            .on_click(
                                cx.listener(move |s, _, w, cx| s.select_chrome_item(i, w, cx)),
                            )
                    }),
            );
        }
        div()
            .absolute()
            .inset_0()
            .occlude()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .on_mouse_down(MouseButton::Left, cx.listener(Workspace::outside_left))
                    .on_mouse_up(MouseButton::Left, cx.listener(Workspace::release_tool))
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|s, _, _, _| {
                            if let Some(menu) = &mut s.chrome_menu {
                                menu.pressed = None;
                            }
                        }),
                    )
                    .on_mouse_down(MouseButton::Right, cx.listener(Workspace::outside_right)),
            )
            .child(list)
    }
}

impl Workspace {
    fn visible_tab_at(&self, pos: Point<Pixels>) -> Option<PageId> {
        if !self.tab_scroll.bounds().contains(&pos) {
            return None;
        }
        self.dock.tab_at(pos)
    }

    fn visible_tool_at(&self, pos: Point<Pixels>) -> Option<Tool> {
        self.dock
            .tool_at(pos)
            .filter(|tool| *tool != Tool::New || self.tab_scroll.bounds().contains(&pos))
    }

    fn outside_left(&mut self, e: &gpui::MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if self.chrome_menu.as_ref().is_some_and(|m| m.valid(self, cx)) {
            if let Some(id) = self.visible_tab_at(e.position) {
                self.chrome_menu = None;
                self.activate(id, w, cx);
                return;
            }
            if let Some(tool) = self.visible_tool_at(e.position) {
                // Keep the original session binding until the matching release.
                if let Some(menu) = &mut self.chrome_menu {
                    menu.pressed = Some(tool);
                }
                return;
            }
        }
        self.close_chrome_menu(w, cx);
    }

    fn release_tool(&mut self, e: &gpui::MouseUpEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tool) = self.chrome_menu.as_mut().and_then(|m| m.pressed.take()) else {
            return;
        };
        cx.stop_propagation();
        let valid = self
            .chrome_menu
            .as_ref()
            .is_some_and(|m| m.valid(self, cx) && !(tool == Tool::More && m.overflow()))
            && self.visible_tool_at(e.position) == Some(tool);
        self.close_chrome_menu(w, cx);
        if !valid || self.dialog.is_some() || self.opening.is_some() {
            return;
        }
        match tool {
            Tool::New => self.open_launcher(w, cx),
            Tool::History => self.show_activity_history(w, cx),
            Tool::More => self.open_chrome_menu(None, w, cx),
            Tool::Files => self.toggle_session_tool(Page::Files, w, cx),
            Tool::Performance => self.toggle_session_tool(Page::Plugins, w, cx),
        }
    }

    fn outside_right(&mut self, e: &gpui::MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let valid = self.chrome_menu.as_ref().is_some_and(|m| m.valid(self, cx));
        self.close_chrome_menu(w, cx);
        if valid {
            if let Some(id) = self.visible_tab_at(e.position) {
                self.open_chrome_menu(Some((id, e.position)), w, cx);
            } else if self.visible_tool_at(e.position) == Some(Tool::More) {
                self.open_workspace_tools(w, cx);
            }
        }
    }

    pub(crate) fn open_chrome_menu(
        &mut self,
        context: Option<(PageId, Point<Pixels>)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.build_chrome_menu(context, false, w, cx)
    }

    pub(super) fn keyboard_menu(&mut self, tools: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.build_chrome_menu(None, tools, w, cx);
        if let Some(menu) = &mut self.chrome_menu {
            menu.keyboard = true;
        }
    }

    pub(crate) fn open_workspace_tools(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.build_chrome_menu(None, true, w, cx)
    }

    fn build_chrome_menu(
        &mut self,
        context: Option<(PageId, Point<Pixels>)>,
        tools: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Action::*;
        if self.dialog.is_some()
            || self.opening.is_some()
            || self.dock.active()
            || self.chrome_menu.is_some()
        {
            return;
        }
        self.menu_generation = self.menu_generation.wrapping_add(1);
        let detached = self.owner.is_some();
        let target = context.map(|c| c.0).or(self.active);
        let tab = self.chrome_target(target, cx);
        let session = tab.map(|t| t.session.read(cx));
        let tools = tools && !detached;
        let overflow = !tools && (context.is_none() || detached);
        let extra = tools || detached;
        let connected = session.is_some_and(|s| s.connected.is_some());
        let container = session.is_some_and(|s| s.container.is_some());
        let ssh = session.is_some_and(|s| matches!(s.target, Target::Saved(_)));
        let mut items = Vec::new();
        if overflow
            && session.is_some()
            && !detached
            && let Ok(backend) = &self.backend
            && let Ok(records) = backend.plugins()
        {
            let kind = if ssh {
                PluginSessionType::Ssh
            } else {
                PluginSessionType::Local
            };
            for r in records {
                if r.installed
                    && r.enabled
                    && r.manifest.id != "server-performance"
                    && r.manifest.session_types.contains(&kind)
                {
                    items.push(Item {
                        selector: format!("chrome-plugin-{}", r.manifest.id),
                        label: crate::i18n::plugin_name(cx, &r.manifest.id, &r.manifest.name)
                            .into(),
                        glyph: icon::plugin(&r.manifest.id, &r.manifest.icon),
                        action: Plugin(r.manifest.id),
                        enabled: true,
                    });
                }
            }
        }
        let mut add = |action, label, selector: &str, glyph, enabled| {
            items.push(Item {
                action,
                label: tr(cx, label).into(),
                selector: selector.into(),
                glyph,
                enabled,
            });
        };
        if let Some(id) = target {
            if let Some(s) = session.filter(|s| {
                s.ended
                    && s.agent_workspace().is_none()
                    && s.container.is_none()
                    && (s.target == Target::Local || s.reviewed_profile().is_some())
            }) {
                if extra || (context.is_some() && ssh) {
                    add(
                        Reconnect(id),
                        "Reconnect",
                        "menu-reconnect",
                        icon::RECONNECT,
                        true,
                    );
                }
                if extra
                    && !s.temporary_login
                    && !s.attachment
                    && s.reviewed_profile().is_some_and(|r| !r.teleport)
                {
                    add(
                        Login(id),
                        "Use another login",
                        "alternate-login",
                        icon::SERVER,
                        true,
                    );
                }
            }
            if !detached && context.is_some() {
                add(
                    Detach(id),
                    "Open in new window",
                    "toolbar-Open in a separate window",
                    icon::OUT,
                    true,
                );
            }
            if detached && self.plugin_pages.contains_key(&id) {
                add(
                    ClosePlugin(id),
                    "Close plugin",
                    "toolbar-Close plugin",
                    icon::CLOSE,
                    true,
                );
            }
        }
        if overflow {
            if detached {
                add(
                    Files,
                    "SFTP",
                    "toolbar-Files",
                    icon::FILES,
                    connected && !container,
                );
                add(
                    Performance,
                    "Performance monitor",
                    "toolbar-Performance monitor",
                    icon::PERFORMANCE,
                    connected,
                );
            }
            if !detached && connected && ssh && !container {
                add(
                    Container,
                    "Container terminals",
                    "toolbar-Container terminals",
                    icon::SNIPPETS,
                    true,
                );
            }
            add(
                Panel(Page::Tunnels),
                "Tunnels",
                "toolbar-SSH Tunnels",
                icon::TUNNELS,
                !container && session.is_none_or(|s| s.ended || connected),
            );
            add(
                Panel(Page::Snippets),
                "Snippets",
                "toolbar-Snippets",
                icon::SNIPPETS,
                true,
            );
            add(
                Changes,
                "Workspace changes",
                "agent-changes",
                icon::CHANGES,
                session.is_some_and(|s| s.agent_workspace().is_some()),
            );
            add(
                SessionPlugins,
                "Session plugins",
                "session-plugins",
                icon::BLOCKS,
                session.is_some(),
            );
            add(
                Panel(Page::Plugins),
                "Plugin Marketplace",
                "plugin-toolbar",
                icon::STORE,
                true,
            );
            add(
                Panel(Page::Settings),
                "Settings",
                "toolbar-Settings",
                icon::SETTINGS,
                true,
            );
        }
        if extra {
            if !detached {
                add(
                    OpenFiles,
                    "Open local files",
                    "toolbar-Open local files",
                    icon::DOCUMENT,
                    true,
                );
                if self.backend.is_ok() {
                    add(
                        Launch,
                        "Coding agent",
                        "coding-agent-launcher",
                        icon::CODE,
                        true,
                    );
                }
                if cx
                    .try_global::<crate::terminal::PreferenceStore>()
                    .is_some_and(|s| s.0.is_ok())
                {
                    add(Drafts, "Drafts", "recover-drafts", icon::DOCUMENT, true);
                }
                if let Some(id) = target {
                    add(
                        Detach(id),
                        "Open in a separate window",
                        "toolbar-Open in a separate window",
                        icon::OUT,
                        true,
                    );
                }
                if self.backend.is_ok() {
                    add(
                        Services,
                        if self.pending_review() {
                            "Review request"
                        } else {
                            "CLI & MCP"
                        },
                        "desktop-services",
                        icon::AGENT,
                        true,
                    );
                }
                add(
                    Migration,
                    if self.backend.is_ok() {
                        "Profiles & migration"
                    } else {
                        "Recover a profile"
                    },
                    "desktop-migration",
                    icon::SERVER,
                    true,
                );
            }
            if ssh && connected {
                add(
                    Panel(Page::Agent),
                    "Agent review",
                    "toolbar-Agent review",
                    icon::AGENT,
                    true,
                );
            }
        }
        if self.backend.is_ok()
            && context.is_some()
            && !detached
            && tab.is_some_and(|t| Some(t.id) == target)
            && let Some(session) = session.filter(|s| !s.ended && connected)
        {
            let panel = session.panels.read(cx);
            let recording = panel.recording_id();
            add(
                Recording(recording.map(str::to_owned)),
                if recording.is_some() {
                    "Stop Recording"
                } else {
                    "Start Recording"
                },
                "toolbar-Recordings",
                icon::CIRCLE,
                !panel.recording_busy(),
            );
        }
        if self.backend.is_ok() && extra {
            add(
                Panel(Page::Recordings),
                "Recordings",
                "toolbar-Recordings",
                icon::RECORDINGS,
                true,
            );
        }
        let Some(selected) = items.iter().position(|i| i.enabled) else {
            return;
        };
        self.chrome_menu = Some(Menu {
            generation: self.menu_generation,
            pressed: None,
            dock_open: self.session_dock.is_some(),
            items,
            position: context.map(|c| c.1),
            selected,
            scroll: ScrollHandle::new(),
            origin: target,
            active: self.active,
            target: tab.map(|t| (t.session.entity_id(), t.session.read(cx).connected.clone())),
            heading: if tools {
                Some(tr(cx, "Workspace tools").to_owned())
            } else {
                context.map(|(id, _)| self.chrome_title(id, cx))
            },
            keyboard: false,
            restore_focus: if context.is_none() && !detached {
                Some(self.more_focus.clone())
            } else {
                w.focused(cx)
            },
        });
        self.focus.focus(w, cx);
        cx.notify();
    }

    fn close_chrome_menu(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = self.chrome_menu.take().and_then(|menu| menu.restore_focus) {
            focus.focus(w, cx);
        } else {
            self.refocus(w, cx);
        }
        cx.notify();
    }

    fn select_chrome_item(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        use Action::*;
        let Some(menu) = self.chrome_menu.take() else {
            return;
        };
        cx.notify();
        if self.dialog.is_some()
            || self.opening.is_some()
            || !menu.items.get(index).is_some_and(|i| i.enabled)
        {
            return;
        }
        if !menu.valid(self, cx) {
            return;
        }
        self.refocus(w, cx);
        let action = menu.items.into_iter().nth(index).unwrap().action;
        let session_action = matches!(
            action,
            Plugin(_)
                | SessionPlugins
                | Changes
                | Container
                | Panel(Page::Tunnels | Page::Agent | Page::Snippets | Page::Recordings)
        );
        let target = if session_action {
            self.chrome_target(menu.origin, cx).map(|t| t.id)
        } else if menu.position.is_some() {
            menu.origin
        } else {
            None
        };
        if let Some(id) = target
            && self.active != Some(id)
        {
            self.activate(id, w, cx);
        }
        match action {
            Recording(recording) => {
                if let (Ok(backend), Some(session)) = (&self.backend, self.current()) {
                    session.update(cx, |s, cx| {
                        let panel = s.panels.read(cx);
                        if s.ended
                            || s.connected.is_none()
                            || panel.recording_busy()
                            || panel.recording_id() != recording.as_deref()
                        {
                            return;
                        }
                        let action =
                            recording.map_or(RecordingAction::Start, RecordingAction::Stop);
                        s.show_recordings(backend, action, cx);
                    });
                }
            }
            Panel(Page::Tunnels) if target.is_none() => {
                self.notice = Some(tr(cx, "Select a connected SSH tab to manage tunnels.").into());
            }
            SessionPlugins => self.toggle_session_dock(w, cx),
            Panel(Page::Plugins) => self.open_plugin_marketplace(w, cx),
            Panel(page) => self.panel(page, w, cx),
            Files => self.toggle_session_tool(Page::Files, w, cx),
            Performance => self.toggle_session_tool(Page::Plugins, w, cx),
            Plugin(id) => {
                self.panel(Page::Plugins, w, cx);
                if let Some(panel) = self.current().map(|s| s.read(cx).panels.clone()) {
                    panel.update(cx, |p, cx| p.plugin_shortcut(&id, w, cx));
                }
            }
            Container => self.show_containers(w, cx),
            Changes => self.show_session_changes(w, cx),
            Launch => self.show_coding_agent(w, cx),
            OpenFiles => self.pick_documents(w, cx),
            Drafts => self.show_drafts(0, w, cx),
            Migration => self.show_migration(w, cx),
            Services => self.show_services(w, cx),
            Detach(id) => self.detach(id, w, cx),
            Reconnect(id) => self.reconnect(id, w, cx),
            Login(id) => self.alternate_login(id, w, cx),
            ClosePlugin(id) => self.ask_close(id, w, cx),
        }
    }

    pub(crate) fn chrome_key(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        let Some(menu) = &mut self.chrome_menu else {
            let mods = event.keystroke.modifiers;
            if matches!(key, "m" | "u")
                && mods.control
                && mods.shift
                && !mods.alt
                && !mods.platform
                && self.dialog.is_none()
                && !event.is_held
                && !event.prefer_character_input
            {
                self.keyboard_menu(key == "u", w, cx);
                return true;
            }
            return false;
        };
        let i = menu.selected;
        match key {
            "escape" => self.close_chrome_menu(w, cx),
            "enter" | "space" if !event.is_held => self.select_chrome_item(i, w, cx),
            "up" | "down" | "tab" | "home" | "end" => {
                let n = menu.items.len();
                let reverse =
                    matches!(key, "up" | "end") || key == "tab" && event.keystroke.modifiers.shift;
                let start = match key {
                    "home" => n - 1,
                    "end" => 0,
                    _ => i,
                };
                for step in 1..=n {
                    let next = if reverse {
                        (start + n - step) % n
                    } else {
                        (start + step) % n
                    };
                    if menu.items[next].enabled {
                        menu.keyboard = true;
                        menu.selected = next;
                        menu.scroll
                            .scroll_to_item(next + usize::from(menu.heading.is_some()));
                        cx.notify();
                        break;
                    }
                }
            }
            _ => {}
        }
        true
    }
}
