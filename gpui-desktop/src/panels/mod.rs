//! Native GPUI pages. The shell owns session lifecycle and persistence;
//! fields and editor selections stay alive when switching between pages.
mod agent;
mod files;
pub(crate) mod paths;
mod plugins;
mod profile;
mod recordings;
mod settings;
mod snippets;
mod tunnels;
use crate::i18n::tr;
use crate::terminal::Preferences;
pub(crate) use plugins::{PluginKey, PluginPage, SessionDock};
pub(crate) use profile::validate_key_content;
pub(crate) use settings::input_colors;

use crate::theme::{Palette, palette};
use files::Files;
use gpui::{
    App, Context, Div, Entity, EventEmitter, FontWeight, Role, Stateful, Window, div, prelude::*,
    px,
};
use gpui_base::input::{Input, InputAccessibility, InputState};
use profile::ProfileForm;
pub(crate) use profile::read_key;
use vibeshell_native_core::AddServerSpec;

pub fn init(cx: &mut App) {
    gpui_base::init(cx);
    cx.set_global(Preferences::default());
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Recordings,
    Snippets,
    Tunnels,
    Agent,
    Plugins,
    Files,
    Settings,
    Connect,
}

// Never derive Debug: AddProfile may carry credentials.
pub enum PanelEvent {
    Close,
    RetainFiles,
    AddProfile(AddServerSpec),
}

pub struct Panels {
    page: Page,
    theme: String,
    files: Files,
    file_list_focus: gpui::FocusHandle,
    recordings: recordings::Recordings,
    snippets: snippets::Snippets,
    tunnels: tunnels::Tunnels,
    agent: agent::Agent,
    plugins: plugins::Plugins,
    profile: Option<ProfileForm>,
    profile_backend: Option<vibeshell_native_core::Backend>,
    show_hidden: bool,
    wrap: bool,
    update_wrap: bool,
    settings: settings::SettingsState,
    pub(crate) settings_gateway: bool,
    settings_focus: gpui::FocusHandle,
}

impl EventEmitter<PanelEvent> for Panels {}

fn button(
    cx: &Context<Panels>,
    p: Palette,
    label: &'static str,
    on_click: impl Fn(&mut Panels, &mut Window, &mut Context<Panels>) + 'static,
) -> Stateful<Div> {
    div()
        .id(label)
        .debug_selector(|| label.into())
        .role(Role::Button)
        .aria_label(tr(cx, label))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .h(px(28.))
        .px(px(9.))
        .rounded_md()
        .bg(p.bg_dark)
        .text_size(px(12.))
        .text_color(p.fg)
        .cursor_pointer()
        .hover(move |b| b.bg(p.bg_hl).text_color(p.fg))
        .child(tr(cx, label))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            on_click(this, window, cx);
            cx.notify();
        }))
}

pub(crate) fn field<V: 'static>(
    label: &'static str,
    value: &str,
    secret: bool,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<InputState> {
    cx.new(|cx| {
        let mut state = InputState::new(window, cx)
            .default_value(value.to_string())
            .masked(secret)
            .autocorrect(false);
        state.set_accessibility(
            InputAccessibility::new(Some(Role::TextInput))
                .with_label(Some(tr(cx, label).into()))
                .with_value_exposed(!secret),
        );
        state
    })
}

pub(crate) fn input(field: &Entity<InputState>, p: Palette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(32.))
        .py(px(5.))
        .px(px(8.))
        .border_1()
        .border_color(p.bg_hl)
        .rounded_md()
        .bg(p.bg_dark)
        .line_height(px(20.))
        .child(Input::new(field))
}

fn row() -> Div {
    div().flex().items_center().flex_wrap().gap(px(6.))
}

impl Panels {
    pub fn new(cx: &mut Context<Self>) -> Self {
        plugins::watch_revocations(cx);
        Self::watch_prediction(cx);
        cx.observe_global::<Preferences>(|this, cx| {
            let prefs = cx.global::<Preferences>();
            if this.show_hidden != prefs.show_hidden {
                this.files.invalidate_rows();
                this.show_hidden = prefs.show_hidden;
            }
            if this.wrap != prefs.wrap {
                this.wrap = prefs.wrap;
                this.update_wrap = true;
            }
            this.settings.refresh = true;
            cx.notify();
        })
        .detach();
        cx.observe_global::<crate::Theme>(|this, cx| {
            this.theme = cx.global::<crate::Theme>().0.clone();
            cx.notify();
        })
        .detach();
        let prefs = cx.global::<Preferences>();
        Self {
            page: Page::Files,
            theme: "paper-white".into(),
            files: Files::default(),
            file_list_focus: cx.focus_handle(),
            recordings: Default::default(),
            snippets: Default::default(),
            tunnels: Default::default(),
            agent: agent::Agent::default(),
            plugins: plugins::Plugins::default(),
            profile: None,
            profile_backend: None,
            show_hidden: prefs.show_hidden,
            wrap: prefs.wrap,
            update_wrap: false,
            settings: Default::default(),
            settings_gateway: false,
            settings_focus: cx.focus_handle(),
        }
    }

    pub fn show(&mut self, page: Page, theme: &str, cx: &mut Context<Self>) {
        self.files.dismiss_menu();
        self.files.cancel_delete();
        self.files.cancel_bound_review();
        if self.page == Page::Connect && page != Page::Connect && !self.saving_profile() {
            // Do not retain abandoned secrets behind another page.
            self.profile = None;
        }
        if page == Page::Settings {
            self.settings.open();
            self.load_settings_summary(cx);
        } else if self.page == Page::Settings {
            self.hide_preference_review();
        }
        if page != Page::Agent {
            self.stop_agent();
        }
        if page != Page::Plugins {
            self.plugins.suspend();
        }
        if page != Page::Recordings {
            self.recordings.hide();
        }
        if page != Page::Tunnels {
            self.tunnels.hide();
        }
        if page != Page::Snippets {
            self.snippets.hide();
        }
        self.page = page;
        self.theme = theme.to_string();
        settings::input_colors(theme, cx);
        cx.notify();
    }

    // Dialog::Settings also hosts session-independent utilities. Only
    // explicit page routes should replace the workspace.
    pub(crate) fn page_title(&self) -> Option<&'static str> {
        match self.page {
            Page::Settings => Some("Settings"),
            _ => None,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.recording_pending() || self.files.busy() || self.files.dirty() || self.saving_profile()
    }

    pub(crate) fn close(&mut self, cx: &mut Context<Self>) {
        self.files.dismiss_menu();
        self.files.cancel_delete();
        self.files.cancel_bound_review();
        self.stop_agent();
        self.hide_preference_review();
        if self.saving_profile() {
            return;
        }
        if self.page == Page::Connect && self.back_to_profile() {
            cx.notify();
            return;
        }
        if self.files.busy() || self.files.dirty() {
            // A pending picker, transfer or dirty editor owns this panel.
            // Revoke every unrelated review and keep the Session's visible
            // page in sync so a theme change/handoff cannot restore it.
            self.show(Page::Files, &self.theme.clone(), cx);
            cx.emit(PanelEvent::RetainFiles);
            // While a transfer is running the panel owns its cancel button.
            // Don't turn Close into an implicit cancel or lose its result.
            self.request_discard(cx);
            cx.notify();
            return;
        }
        self.profile = None;
        self.plugins.suspend();
        self.recordings.hide();
        self.tunnels.hide();
        self.snippets.hide();
        cx.emit(PanelEvent::Close);
    }
}

impl Render for Panels {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.update_wrap {
            self.files.set_wrap(self.wrap, window, cx);
            self.update_wrap = false;
        }
        let p = palette(&self.theme);
        if self.plugins.session_dock {
            return self.session_dock_view(window, p, cx);
        }
        if self.plugins.standalone {
            return div()
                .size_full()
                .overflow_hidden()
                .bg(crate::material::current(cx).panel(p))
                .text_size(px(13.))
                .text_color(p.fg)
                .child(self.plugin_view(window, p, cx));
        }
        if self.performance_geometry().is_some() {
            return self.performance_dock(p, cx);
        }
        let (title, body) = match self.page {
            Page::Recordings => ("Recordings", self.recordings_view(p, cx).into_any_element()),
            Page::Snippets => (
                "Command snippets",
                self.snippet_view(window, p, cx).into_any_element(),
            ),
            Page::Tunnels => ("SSH Tunnels", self.tunnel_view(p, cx).into_any_element()),
            Page::Agent => (
                "Agent · SSH output",
                self.agent_view(p, cx).into_any_element(),
            ),
            Page::Plugins => (
                "Plugins",
                self.plugin_view(window, p, cx).into_any_element(),
            ),
            Page::Files => (
                if self.files.is_local() {
                    "Local files"
                } else {
                    "SFTP"
                },
                self.file_view(window, p, cx).into_any_element(),
            ),
            Page::Connect => (
                if self.managing_groups() {
                    "Server groups"
                } else if self.editing_profile() {
                    "Edit server"
                } else {
                    "Add server"
                },
                self.profile_view(window, p, cx).into_any_element(),
            ),
            Page::Settings => return self.settings_view(window, p, cx),
        };
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .text_size(px(13.))
            .bg(crate::material::current(cx).panel(p))
            .text_color(p.fg)
            .child(
                row()
                    .p(px(10.))
                    .flex_none()
                    .border_b_1()
                    .border_color(p.bg_hl)
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr(cx, title)),
                    )
                    .when(self.page == Page::Files, |bar| {
                        bar.child(self.file_view_switcher(p, cx))
                    })
                    .child(button(cx, p, "Close", |this, _, cx| this.close(cx))),
            )
            .child(div().flex_1().min_h_0().min_w_0().child(body))
    }
}
