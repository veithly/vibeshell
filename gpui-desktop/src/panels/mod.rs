//! Native GPUI pages. The shell owns session lifecycle and persistence;
//! fields and editor selections stay alive when switching between pages.
mod files;
mod paths;
mod profile;

use crate::theme::{Palette, palette};
use files::Files;
use gpui::{
    App, Context, Div, Entity, EventEmitter, FontWeight, Role, Stateful, Window, div, prelude::*,
    px,
};
use gpui_base::input::{Input, InputAccessibility, InputState};
use profile::ProfileForm;
use vibeshell_native_core::AddServerSpec;

pub fn init(cx: &mut App) {
    gpui_base::init(cx);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Files,
    Settings,
    Connect,
}

// Never derive Debug: AddProfile may carry credentials.
pub enum PanelEvent {
    Close,
    Theme(String),
    AddProfile(AddServerSpec),
}

pub struct Panels {
    page: Page,
    theme: String,
    files: Files,
    profile: Option<ProfileForm>,
    show_hidden: bool,
    wrap: bool,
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
        .role(Role::Button)
        .aria_label(label)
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
        .hover(move |b| b.bg(p.bg_hl))
        .child(label)
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            on_click(this, window, cx);
            cx.notify();
        }))
}

fn field(
    label: &'static str,
    value: &str,
    secret: bool,
    window: &mut Window,
    cx: &mut Context<Panels>,
) -> Entity<InputState> {
    cx.new(|cx| {
        let mut state = InputState::new(window, cx)
            .default_value(value.to_string())
            .masked(secret)
            .autocorrect(false);
        state.set_accessibility(
            InputAccessibility::new(Some(Role::TextInput))
                .with_label(Some(label.into()))
                .with_value_exposed(!secret),
        );
        state
    })
}

fn input(field: &Entity<InputState>, p: Palette) -> Div {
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
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            page: Page::Files,
            theme: "paper-white".into(),
            files: Files::default(),
            profile: None,
            show_hidden: true,
            wrap: false,
        }
    }

    pub fn show(&mut self, page: Page, theme: &str, cx: &mut Context<Self>) {
        if self.page == Page::Connect && page != Page::Connect && !self.saving_profile() {
            // Do not retain abandoned secrets behind another page.
            self.profile = None;
        }
        self.page = page;
        self.theme = theme.to_string();
        cx.notify();
    }

    pub fn is_dirty(&self) -> bool {
        self.files.dirty() || self.saving_profile()
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.saving_profile() {
            return;
        }
        if self.files.dirty() {
            self.page = Page::Files;
            self.request_discard(cx);
            return;
        }
        self.profile = None;
        cx.emit(PanelEvent::Close);
    }

    fn settings(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut pane = div()
            .id("preferences")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Appearance"));
        for (id, label) in [
            ("paper-white", "Day Glass"),
            ("warm-ivory", "Warm Ivory"),
            ("ink-black", "Night Glass"),
            ("violet-black", "Violet Black"),
            ("cyan-black", "Cyan Black"),
        ] {
            let swatch = palette(id);
            let active = id == self.theme;
            pane = pane.child(
                row()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(label)
                    .cursor_pointer()
                    .flex_none()
                    .p(px(10.))
                    .rounded_lg()
                    .bg(swatch.bg)
                    .border_1()
                    .border_color(if active { p.accent } else { p.bg_hl })
                    .child(div().size(px(16.)).rounded_full().bg(swatch.accent))
                    .child(div().flex_1().text_color(swatch.fg).child(label))
                    .when(active, |row| {
                        row.child(div().text_color(swatch.fg).child("Selected"))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.theme = id.into();
                        cx.emit(PanelEvent::Theme(id.into()));
                        cx.notify();
                    })),
            );
        }
        pane.child(
            div()
                .mt(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("Files · this window"),
        )
        .child(
            row()
                .child(button(
                    cx,
                    p,
                    if self.show_hidden {
                        "Hide dotfiles"
                    } else {
                        "Show dotfiles"
                    },
                    |this, _, _| {
                        this.show_hidden = !this.show_hidden;
                        this.files.clear_selection();
                    },
                ))
                .child(button(
                    cx,
                    p,
                    if self.wrap {
                        "Disable word wrap"
                    } else {
                        "Enable word wrap"
                    },
                    |this, window, cx| {
                        this.wrap = !this.wrap;
                        this.files.set_wrap(this.wrap, window, cx);
                    },
                )),
        )
    }
}

impl Render for Panels {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(&self.theme);
        let (title, body) = match self.page {
            Page::Files => (
                if self.files.is_local() {
                    "Local files"
                } else {
                    "SFTP"
                },
                self.file_view(window, p, cx).into_any_element(),
            ),
            Page::Connect => (
                "Add server",
                self.profile_view(window, p, cx).into_any_element(),
            ),
            Page::Settings => ("Settings", self.settings(p, cx).into_any_element()),
        };
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .text_size(px(13.))
            .bg(p.bg)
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
                            .child(title),
                    )
                    .child(button(cx, p, "Close", |this, _, cx| this.close(cx))),
            )
            .child(div().flex_1().min_h_0().min_w_0().child(body))
    }
}
