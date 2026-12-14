use super::{PanelEvent, Panels, button, row};
use crate::theme::{Palette, palette};
use gpui::{App, Context, Div, FontWeight, Global, Role, Stateful, div, prelude::*, px};
use gpui_base::{Theme, ThemeAppearance};

#[derive(Clone, Copy)]
pub(super) struct FilePreferences {
    pub show_hidden: bool,
    pub wrap: bool,
}

impl Global for FilePreferences {}

pub(super) struct TerminalPreferences {
    family: String,
    size: f32,
    cursor: String,
    scrollback: usize,
}

impl Default for TerminalPreferences {
    fn default() -> Self {
        Self {
            family: "JetBrains Mono".into(),
            size: 14.,
            cursor: "block".into(),
            scrollback: 10000,
        }
    }
}

pub(super) fn input_colors(name: &str, cx: &mut App) {
    let p = palette(name);
    let theme = Theme::global_mut(cx);
    theme.appearance = if matches!(name, "paper-white" | "warm-ivory") {
        ThemeAppearance::Light
    } else {
        ThemeAppearance::Dark
    };
    let colors = &mut theme.tokens.colors;
    colors.background = p.bg.into();
    colors.surface = p.bg_dark.into();
    colors.foreground = p.fg.into();
    colors.surface_foreground = p.fg.into();
    colors.input = p.bg_dark.into();
    colors.muted_foreground = p.fg_dark.into();
    colors.accent = p.accent.into();
    colors.primary = p.accent.into();
    colors.ring = p.accent.into();
    colors.border = p.bg_hl.into();
}

fn choice(
    cx: &Context<Panels>,
    p: Palette,
    label: &'static str,
    active: bool,
    apply: impl Fn(&mut TerminalPreferences) + 'static,
) -> Stateful<Div> {
    button(cx, p, label, move |this, _, cx| {
        let current = &mut this.terminal;
        apply(current);
        cx.emit(PanelEvent::TerminalSettings {
            font_family: current.family.clone(),
            font_size: current.size,
            cursor_style: current.cursor.clone(),
            scrollback: current.scrollback,
        });
    })
    .when(active, |button| {
        button
            .bg(p.accent)
            .text_color(p.on_accent)
            .hover(move |b| b.bg(p.accent))
    })
}

impl Panels {
    pub fn set_terminal_settings(
        &mut self,
        font_family: &str,
        font_size: f32,
        cursor_style: &str,
        scrollback: usize,
        cx: &mut Context<Self>,
    ) {
        self.terminal = TerminalPreferences {
            family: font_family.into(),
            size: if font_size.is_finite() {
                font_size.clamp(10., 24.)
            } else {
                14.
            },
            cursor: cursor_style.into(),
            scrollback: scrollback.clamp(1_000, 100_000),
        };
        cx.notify();
    }

    fn terminal_settings(&self, p: Palette, cx: &Context<Self>) -> Div {
        let current = &self.terminal;
        let mut fonts = row();
        for family in ["JetBrains Mono", "Fira Code", "Consolas", "Monaco"] {
            fonts = fonts.child(choice(
                cx,
                p,
                family,
                family == current.family,
                move |prefs| prefs.family = family.into(),
            ));
        }
        let mut cursor = row().child("Cursor");
        for (name, label) in [
            ("block", "Block"),
            ("bar", "Bar"),
            ("underline", "Underline"),
        ] {
            cursor = cursor.child(choice(cx, p, label, name == current.cursor, move |prefs| {
                prefs.cursor = name.into()
            }));
        }
        let mut history = row();
        for (n, label) in [
            (1000, "1,000"),
            (5000, "5,000"),
            (10000, "10,000"),
            (50000, "50,000"),
            (100000, "100,000"),
        ] {
            history = history.child(choice(
                cx,
                p,
                label,
                n == current.scrollback,
                move |prefs| prefs.scrollback = n,
            ));
        }
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Terminal"))
            .child(fonts)
            .child(
                row()
                    .child("Font size")
                    .child(choice(cx, p, "−", false, |prefs| {
                        prefs.size = (prefs.size - 1.).max(10.)
                    }))
                    .child(format!("{} px", current.size))
                    .child(choice(cx, p, "+", false, |prefs| {
                        prefs.size = (prefs.size + 1.).min(24.)
                    })),
            )
            .child(cursor)
            .child(
                div()
                    .text_color(p.fg_dark)
                    .child("Scrollback lines · new sessions"),
            )
            .child(history)
    }
    pub(super) fn settings(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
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
                        input_colors(id, cx);
                        cx.emit(PanelEvent::Theme(id.into()));
                        cx.notify();
                    })),
            );
        }
        pane.child(self.terminal_settings(p, cx))
            .child(
                div()
                    .mt(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Files · until restart"),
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
                        |this, _, cx| {
                            cx.set_global(FilePreferences {
                                show_hidden: !this.show_hidden,
                                wrap: this.wrap,
                            });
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
                        |this, _, cx| {
                            cx.set_global(FilePreferences {
                                show_hidden: this.show_hidden,
                                wrap: !this.wrap,
                            });
                        },
                    )),
            )
    }
}
