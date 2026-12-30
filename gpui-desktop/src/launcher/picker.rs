use super::tool_icon;
use crate::{
    Dialog, Palette, Workspace,
    coding_agent::Picker,
    i18n::{chinese, tr},
    icon::{self, icon},
    panels::Page,
    terminal::PreferenceStore,
};
use gpui::{
    App, Context, Div, FocusHandle, Focusable, FontWeight, KeyDownEvent, Role, Window, div,
    prelude::*, px,
};
use gpui_base::input::Input;
use serde::{Deserialize, Serialize};
use vibeshell_native_core::local_shell::{ShellInfo, detect_available_shells};

#[derive(Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Mode {
    #[default]
    Local,
    Ssh,
    Agent,
}

// Deliberately separate from both the saved workspace and the agent's form.
// No query, directory, host, shell path, command or approval may be restored here.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Defaults {
    mode: Mode,
    grid: bool,
}

impl Defaults {
    fn path(cx: &App) -> Option<std::path::PathBuf> {
        Some(
            cx.try_global::<PreferenceStore>()?
                .0
                .as_ref()
                .ok()?
                .join("gpui-launcher-v1.json"),
        )
    }

    fn load(cx: &App) -> Option<Self> {
        let path = Self::path(cx)?;
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > 1024 {
            return None;
        }
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    fn save(&self, cx: &App) {
        let Some(path) = Self::path(cx) else { return };
        let Ok(tmp) = tempfile::NamedTempFile::new_in(path.parent().unwrap()) else {
            return;
        };
        if serde_json::to_writer(tmp.as_file(), self).is_ok() {
            let _ = tmp.persist(path);
        }
    }
}

pub(crate) struct Launcher {
    defaults: Defaults,
    pub(crate) plus: FocusHandle,
    scope: FocusHandle,
    close: FocusHandle,
    from_plus: bool,
    embedded: bool,
    pub(super) generation: usize,
    pub(super) marquee: Option<gpui::Entity<super::motion::Marquee>>,
    pub(super) shells: Vec<ShellInfo>,
    pub(super) scroll: gpui::ScrollHandle,
    pub(super) removal: Option<super::removal::Removal>,
}

impl Launcher {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            defaults: Defaults::load(cx).unwrap_or_default(),
            plus: cx.focus_handle().tab_stop(true),
            close: cx.focus_handle().tab_stop(true),
            scope: cx.focus_handle(),
            from_plus: false,
            embedded: false,
            generation: 0,
            marquee: None,
            shells: Vec::new(),
            scroll: Default::default(),
            removal: None,
        }
    }

    pub(crate) fn restart_cards(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub(crate) fn grid(&self) -> bool {
        self.defaults.grid
    }

    pub(crate) fn clear_review(&mut self) {
        self.embedded = false;
        self.from_plus = false;
        self.removal = None;
        self.marquee = None;
    }

    pub(crate) fn reviewing(&self) -> bool {
        self.removal.is_some()
    }

    pub(crate) fn removing(&self) -> bool {
        self.removal.as_ref().is_some_and(|r| r.saving)
    }
}

impl Workspace {
    pub(crate) fn launcher_visible(&self) -> bool {
        self.dialog == Some(Dialog::Launcher)
            || (self.dialog == Some(Dialog::CodingAgent)
                && self.launcher.embedded
                && matches!(self.coding_agent, Some(Picker::Launch(_))))
    }

    // Plus and New Session use the preferred category. Explicit SSH, import
    // and restore-review entry points must always open the requested category.
    pub(crate) fn open_launcher(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_some() || self.owner.is_some() {
            return;
        }
        let mode = match self.launcher.defaults.mode {
            Mode::Agent if self.backend.is_err() => Mode::Local,
            mode => mode,
        };
        let from_plus = self.launcher.plus.is_focused(w);
        self.begin_launcher(mode, w, cx);
        self.launcher.from_plus = from_plus;
    }

    pub(crate) fn show_launcher(&mut self, ssh: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.owner.is_some() {
            return;
        }
        self.begin_launcher(if ssh { Mode::Ssh } else { Mode::Local }, w, cx);
    }

    fn begin_launcher(&mut self, mode: Mode, w: &mut Window, cx: &mut Context<Self>) {
        self.cancel_remote_checks();
        self.cancel_gesture(cx);
        self.sign_in = None;
        self.launcher.clear_review();
        self.search.update(cx, |s, cx| s.set_value("", w, cx));
        self.switch_mode(mode, w, cx);
        if mode != Mode::Agent {
            self.search.focus_handle(cx).focus(w, cx);
        }
    }

    fn switch_mode(&mut self, mode: Mode, w: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        self.ssh = mode == Mode::Ssh;
        self.dialog = Some(Dialog::Launcher);
        self.launcher.embedded = mode == Mode::Agent;
        self.coding_agent = None;
        self.launcher.restart_cards();
        self.launcher.scroll = Default::default();
        self.launcher.marquee = None;
        self.profiles.clear();
        self.profile_tags = Default::default();
        self.launcher.shells.clear();
        match mode {
            Mode::Local => {
                self.launcher.shells = detect_available_shells();
                self.launcher.shells.sort_by(|a, b| {
                    b.is_default
                        .cmp(&a.is_default)
                        .then_with(|| a.name.cmp(&b.name))
                });
            }
            Mode::Ssh => {
                match self
                    .backend
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|b| b.launcher_profiles())
                {
                    Ok(list) => {
                        (self.profiles, self.profile_tags) = list;
                        self.refresh_marquee(cx);
                    }
                    Err(error) => self.notice = Some(error),
                }
            }
            Mode::Agent => {
                self.prepare_agent(
                    vibeshell_native_core::coding_agent::listed_agents_without_login(),
                    w,
                    cx,
                );
                self.launcher.close.focus(w, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn refresh_marquee(&mut self, cx: &mut Context<Self>) {
        self.launcher.marquee = (self.profiles.len() > 1)
            .then(|| cx.new(|cx| super::motion::Marquee::new(&self.profiles, cx)));
    }

    fn choose_mode(&mut self, mode: Mode, w: &mut Window, cx: &mut Context<Self>) {
        if self.mode() != mode {
            let agent = self.launcher.embedded;
            self.switch_mode(mode, w, cx);
            if agent {
                self.search.focus_handle(cx).focus(w, cx);
            }
        }
        self.launcher.defaults.mode = mode;
        self.launcher.defaults.save(cx);
    }

    fn mode(&self) -> Mode {
        if self.launcher.embedded {
            Mode::Agent
        } else if self.ssh {
            Mode::Ssh
        } else {
            Mode::Local
        }
    }

    fn choose_view(&mut self, grid: bool, cx: &mut Context<Self>) {
        self.grid = grid;
        self.launcher.defaults.grid = grid;
        self.launcher.defaults.save(cx);
        self.launcher.restart_cards();
        self.launcher.scroll = Default::default();
        cx.notify();
    }

    fn close_launcher(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let plus = self.launcher.from_plus;
        self.dismiss(w, cx);
        if plus && self.dialog.is_none() {
            self.launcher.plus.focus(w, cx);
        }
    }

    pub(crate) fn launcher_key(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke.key;
        if !self.launcher_visible() {
            return false;
        }
        if self.launcher.reviewing() {
            return self.removal_key(key, event.keystroke.modifiers.shift, w, cx);
        }
        if key == "escape" {
            self.close_launcher(w, cx);
            return true;
        }
        if key != "tab" {
            return false;
        }
        // Tab groups in GPUI order controls but do not trap focus. Skip the
        // underlying workspace as a unit, including all terminal/editor inputs.
        let backwards = event.keystroke.modifiers.shift;
        let mut first = None;
        loop {
            if backwards {
                w.focus_prev(cx);
            } else {
                w.focus_next(cx);
            }
            if self.launcher.scope.contains_focused(w, cx) {
                break;
            }
            let current = w.focused(cx);
            if first == current {
                self.launcher.close.focus(w, cx);
                break;
            }
            if first.is_none() {
                first = current;
            }
        }
        true
    }

    pub(super) fn launcher_view(&self, w: &Window, p: Palette, cx: &Context<Self>) -> Div {
        let edge = p.fg.alpha(0.13);
        let shadow = if p.is_light() {
            edge
        } else {
            p.bg_dark.alpha(0.55)
        };
        let width = (f32::from(w.viewport_size().width) - 48.).min(1024.);
        let height = (f32::from(w.viewport_size().height) - 96.).min(720.);
        let header = div()
            .group("launcher-header")
            .rounded_t(px(15.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .h(px(56.))
            .pt(px(1.))
            .px(px(20.))
            .bg(p.fg.alpha(0.06))
            .border_b_1()
            .border_color(edge)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(32.))
                    .rounded(px(6.))
                    .bg(p.fg)
                    .child(icon(icon::ADD, 16., p.bg)),
            )
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(16.))
                    .child(tr(cx, "Open a connection")),
            )
            .when(self.backend.is_ok() && self.mode() != Mode::Agent, |bar| {
                bar.when(self.ssh, |bar| {
                    bar.child(
                        tool_icon(cx, "Groups", icon::FILES, p, 16., p.fg_dark)
                            .size(px(32.))
                            .opacity(0.)
                            .group_hover("launcher-header", |d| d.opacity(1.))
                            .focus_visible(|d| d.opacity(1.))
                            .debug_selector(|| "launcher-groups".into())
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.panel(Page::Connect, w, cx);
                                s.panels.update(cx, |p, cx| p.open_groups(false, w, cx));
                            })),
                    )
                })
                .child(
                    tool_icon(cx, "Profiles & migration", icon::OUT, p, 16., p.fg_dark)
                        .size(px(32.))
                        .opacity(0.)
                        .group_hover("launcher-header", |d| d.opacity(1.))
                        .focus_visible(|d| d.opacity(1.))
                        .on_click(cx.listener(|s, _, w, cx| s.show_migration(w, cx))),
                )
            })
            .child(
                tool_icon(cx, "Close", icon::CLOSE, p, 16., p.fg_dark)
                    .size(px(32.))
                    .track_focus(&self.launcher.close)
                    .hover(move |d| d.bg(p.fg.alpha(0.1)))
                    .on_click(cx.listener(|s, _, w, cx| s.close_launcher(w, cx))),
            );
        let card = div()
            .id("workspace-modal")
            .track_focus(&self.launcher.scope)
            .tab_group()
            .role(Role::Dialog)
            .aria_label(tr(cx, "Open a connection"))
            .debug_selector(|| "launcher".into())
            .occlude()
            .flex()
            .flex_col()
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .bg(p.bg)
            .rounded(px(16.))
            .border_1()
            .border_color(edge)
            .shadow(vec![gpui::BoxShadow {
                color: shadow.into(),
                offset: gpui::point(px(0.), px(16.)),
                blur_radius: px(48.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(header)
            .when_some(self.launcher.marquee.clone(), |d, strip| d.child(strip))
            .child(self.launcher_bar(w, p, cx))
            .map(|d| {
                if self.mode() == Mode::Agent {
                    d.child(self.agent_tab(p, cx))
                } else {
                    d.child(self.connection_cards(width - 42., p, cx))
                }
            });
        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .pt(px(80.))
            .occlude()
            .child(
                div()
                    .id("launcher-scrim")
                    .absolute()
                    .inset_0()
                    .bg(p.bg_dark.alpha(0.36))
                    .on_click(cx.listener(|s, _, w, cx| s.close_launcher(w, cx))),
            )
            .child(card)
            .when_some(self.launcher.removal.as_ref(), |d, r| {
                d.child(self.removal_overlay(r, p, cx))
            })
    }

    fn launcher_bar(&self, w: &Window, p: Palette, cx: &Context<Self>) -> Div {
        let zh = chinese(cx);
        let edge = p.fg.alpha(0.13);
        let mut modes = div()
            .flex()
            .flex_none()
            .p(px(2.))
            .bg(p.bg_dark.alpha(0.14))
            .rounded(px(6.));
        for (mode, label, path, width) in [
            (
                Mode::Local,
                "Local Shell",
                icon::MONITOR,
                if zh { 90. } else { 106. },
            ),
            (Mode::Ssh, "SSH", icon::SERVER, 69.),
            (Mode::Agent, "Coding Agent", icon::BOT, 123.),
        ] {
            let active = self.mode() == mode;
            let enabled = mode != Mode::Agent || self.backend.is_ok();
            let color = if active { p.fg } else { p.fg_dark };
            modes = modes.child(
                div()
                    .id(label)
                    .debug_selector(move || format!("launcher-{label}"))
                    .role(Role::Button)
                    .aria_label(tr(cx, label))
                    .aria_selected(active)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .h(px(32.))
                    .w(px(width))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .text_color(color)
                    .when(active, |d| {
                        d.bg(p.ink().alpha(0.18)).border_color(p.fg.alpha(0.30))
                    })
                    .when(!enabled, |d| d.opacity(0.4))
                    .when(enabled, |d| {
                        d.focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .focus_visible(move |d| d.shadow(super::focus_ring(p, true)))
                            .hover(move |d| d.border_color(p.bg_hl).text_color(p.fg))
                            .on_click(cx.listener(move |s, _, w, cx| s.choose_mode(mode, w, cx)))
                    })
                    .child(icon(path, 16., color))
                    .child(tr(cx, label)),
            );
        }
        let mut bar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(20.))
            .h(px(61.))
            .pt(px(1.))
            .border_b_1()
            .border_color(edge)
            .text_size(px(12.))
            .font_weight(FontWeight::NORMAL)
            .child(modes);
        if self.mode() == Mode::Agent {
            return bar;
        }
        let focused = self.search.focus_handle(cx).is_focused(w);
        let search = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .h(px(36.))
            .gap(px(8.))
            .px(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(if focused { p.ink() } else { p.fg.alpha(0.22) })
            .when(!p.is_light(), |d| d.bg(p.bg_dark.alpha(0.46)))
            .when(focused, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(-4.))
                        .left(px(-4.))
                        .right(px(-4.))
                        .bottom(px(-4.))
                        .rounded(px(11.))
                        .border_2()
                        .border_color(p.ink()),
                )
            })
            .child(icon(icon::SEARCH, 16., p.fg_dark.blend(p.fg.alpha(0.6))))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .debug_selector(|| "launcher-search".into())
                    .font_weight(FontWeight::NORMAL)
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .child(Input::new(&self.search)),
            );
        let mut views = div()
            .flex_none()
            .flex()
            .p(px(2.))
            .border_1()
            .border_color(edge)
            .rounded(px(6.))
            .bg(p.bg_dark.alpha(0.14));
        for (grid, label, path, selector) in [
            (false, "List view", icon::LIST, "toolbar-List"),
            (true, "Icon view", icon::GRID, "toolbar-Grid"),
        ] {
            let active = grid == self.grid;
            views = views.child(
                tool_icon(
                    cx,
                    label,
                    path,
                    p,
                    16.,
                    if active { p.fg } else { p.fg_dark },
                )
                .size(px(28.))
                .debug_selector(move || selector.into())
                .when(active, |d| d.bg(p.ink().alpha(0.18)))
                .hover(move |d| d.bg(p.fg.alpha(0.1)))
                .on_click(cx.listener(move |s, _, _, cx| s.choose_view(grid, cx))),
            );
        }
        bar = bar.child(search).child(views);
        if self.ssh {
            bar = bar.child(
                div()
                    .id("add-server")
                    .debug_selector(|| "launcher-add-server".into())
                    .role(Role::Button)
                    .aria_label(tr(cx, "Add Server"))
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .flex()
                    .flex_none()
                    .gap(px(6.))
                    .items_center()
                    .justify_center()
                    .w(px(if zh { 102. } else { 108. }))
                    .h(px(32.))
                    .bg(p.fg)
                    .text_color(p.bg)
                    .rounded(px(6.))
                    .focus_visible(move |d| d.shadow(super::focus_ring(p, true)))
                    .child(icon(icon::ADD, 16., p.bg))
                    .child(tr(cx, "Add Server"))
                    .on_click(cx.listener(|s, _, w, cx| s.panel(Page::Connect, w, cx))),
            );
        }
        bar
    }
}
