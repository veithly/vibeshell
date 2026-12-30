//! Shared settings rows, appearance and terminal controls.
use super::*;
use crate::{
    i18n::{Language, chinese},
    icon::{self, icon},
};

const PALETTE: &str =
    "M12 3a9 9 0 1 0 0 18c2 0 2-2 1-3s-1-4 2-4h2c6 0 5-11-5-11M7 12h.1M9 8h.1M14 7h.1M17 10h.1";
const SUN: &str = "M16 12a4 4 0 1 1-8 0 4 4 0 1 1 8 0M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5";
const MOON: &str = "M20 13A8 8 0 0 1 11 4a9 9 0 1 0 9 9";
pub(super) const CLOUD: &str = "M6 18a5 5 0 0 1-1-10 7 7 0 0 1 13 3 3.5 3.5 0 0 1 0 7H6";

pub(super) fn section(
    p: Palette,
    glyph: &'static str,
    title: &'static str,
    detail: String,
    body: Div,
) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .pt(px(24.))
        .pb(px(4.))
        .child(
            div()
                .flex()
                .items_center()
                .h(px(24.))
                .gap(px(9.))
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(icon(glyph, 20., p.ink()))
                .child(title),
        )
        .child(note(p, detail).mt(px(6.)).mb(px(12.)).line_height(px(19.2)))
        .child(
            body.flex_none()
                .flex()
                .flex_col()
                .py(px(4.))
                .border_y_1()
                .border_color(p.fg.alpha(0.13)),
        )
}

pub(super) fn setting(
    p: Palette,
    title: String,
    description: String,
    control: impl IntoElement,
    last: bool,
) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(16.))
        .py(px(12.))
        .when(!last, |d| d.border_b_1().border_color(p.fg.alpha(0.13)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(px(19.5))
                        .child(title),
                )
                .child(note(p, description).mt(px(4.)).whitespace_normal()),
        )
        .child(control)
}

pub(super) fn action(
    cx: &Context<Panels>,
    id: &'static str,
    label: &'static str,
    p: Palette,
    click: impl Fn(&mut Panels, &mut Window, &mut Context<Panels>) + 'static,
) -> Stateful<Div> {
    action_in(cx, id, label, p, None, click)
}

pub(super) fn action_in(
    cx: &Context<Panels>,
    id: &'static str,
    label: &'static str,
    p: Palette,
    inner: Option<gpui::ScrollHandle>,
    click: impl Fn(&mut Panels, &mut Window, &mut Context<Panels>) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .role(Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(move |d| d.border_2().border_color(p.accent))
        .reveal_in(cx, p, None, inner.clone())
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |d| d.bg(p.fg.alpha(0.08)))
        .on_click(cx.listener(move |s, event: &gpui::ClickEvent, w, cx| {
            cx.stop_propagation();
            // A wheel scroll can leave the focused button outside the viewport.
            // Reveal it first, rather than submitting an unseen action.
            if let gpui::ClickEvent::Keyboard(key) = event
                && (!s.settings.scroll.bounds().contains(&key.bounds.center())
                    || inner
                        .as_ref()
                        .is_some_and(|h| !h.bounds().contains(&key.bounds.center())))
            {
                w.dispatch_action(Box::new(focus::RevealControl), cx);
                return;
            }
            click(s, w, cx);
            cx.notify();
        }))
}

pub(super) fn switch(
    cx: &Context<Panels>,
    p: Palette,
    id: &'static str,
    label: &'static str,
    enabled: bool,
    toggle: impl Fn(&mut Panels, &mut Window, &mut Context<Panels>) + 'static,
) -> Stateful<Div> {
    action(cx, id, tr(cx, label), p, toggle)
        .role(Role::Switch)
        .aria_toggled(if enabled {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .w(px(44.))
        .h(px(24.))
        .rounded_full()
        .bg(if enabled { p.ink() } else { p.bg_hl })
        .child(
            div()
                .absolute()
                .left(px(if enabled { 24. } else { 4. }))
                .size(px(16.))
                .rounded_full()
                .bg(if enabled { p.on_accent } else { p.fg }),
        )
}

pub(super) fn editor(
    control: &Entity<InputState>,
    width: f32,
    p: Palette,
    cx: &Context<Panels>,
) -> Div {
    input(control, p, cx)
        .flex_none()
        .w(px(width))
        .h(px(38.))
        .py(px(8.))
        .px(px(12.))
        .rounded(px(8.))
        .bg(p.bg.alpha(0.42))
        .border_color(p.fg.alpha(0.24))
        .text_size(px(14.))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Select {
    Language,
    Font,
    Cursor,
}

impl Select {
    fn options(self) -> &'static [&'static str] {
        match self {
            Self::Language => &["English", "简体中文", "System language"],
            Self::Font => &["JetBrains Mono", "Fira Code", "Consolas", "Monaco"],
            Self::Cursor => &["Block", "Underline", "Bar"],
        }
    }
    fn value(self, prefs: &Preferences) -> &str {
        match self {
            Self::Language => match prefs.language {
                Language::En => "English",
                Language::Zh => "简体中文",
                Language::System => "System language",
            },
            Self::Font => &prefs.font_family,
            Self::Cursor => match prefs.cursor_style.as_str() {
                "bar" => "Bar",
                "underline" => "Underline",
                _ => "Block",
            },
        }
    }
    fn apply(self, prefs: &mut Preferences, option: &str) {
        match self {
            Self::Language => {
                prefs.language = match option {
                    "English" => Language::En,
                    "简体中文" => Language::Zh,
                    _ => Language::System,
                }
            }
            Self::Font => prefs.font_family = option.into(),
            Self::Cursor => prefs.cursor_style = option.to_ascii_lowercase(),
        }
    }
}

impl Panels {
    pub(crate) fn dismiss_setting_choices(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.settings.choices.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    pub(super) fn setting_choice_key(
        &mut self,
        key: &str,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((kind, index)) = self.settings.choices else {
            return false;
        };
        let options = kind.options();
        match key {
            "up" | "down" => {
                let step = if key == "up" { options.len() - 1 } else { 1 };
                self.settings.choices = Some((kind, (index + step) % options.len()));
            }
            "enter" | "space" => {
                self.settings.choices = None;
                self.change(w, cx, |v| kind.apply(v, options[index]));
            }
            "escape" => self.settings.choices = None,
            _ => return false,
        }
        cx.notify();
        true
    }

    fn select(&self, kind: Select, p: Palette, cx: &Context<Self>) -> Div {
        let value = kind.value(cx.global::<Preferences>());
        let label = |v: &str| {
            if v == "System language" {
                tr(cx, "System language").to_string()
            } else {
                v.to_string()
            }
        };
        let (id, name, width) = match kind {
            Select::Language => (
                "settings-language",
                "Language",
                if value == "System language" {
                    158.
                } else {
                    102.
                },
            ),
            Select::Font => ("settings-font", "Terminal font", 147.),
            Select::Cursor => ("settings-cursor", "Cursor", 109.),
        };
        let cursor = self
            .settings
            .choices
            .filter(|(which, _)| *which == kind)
            .map(|(_, index)| index);
        let open = cursor.is_some();
        let selected = kind.options().iter().position(|v| *v == value).unwrap_or(0);
        let field = action(cx, id, tr(cx, name), p, move |s, _, _| {
            s.settings.choices = (!open).then_some((kind, selected))
        })
        .aria_expanded(open)
        .w(px(width))
        .h(px(37.))
        .px(px(9.))
        .pl(px(16.))
        .border_1()
        .border_color(p.fg.alpha(0.24))
        .bg(p.bg_dark.alpha(0.4))
        .rounded(px(8.))
        .text_color(p.ink())
        .text_size(px(14.))
        .child(div().flex_1().truncate().child(label(value)))
        .child(icon(icon::CHEVRON_DOWN, 13., p.ink()));
        div().flex_none().relative().child(field).when(open, |d| {
            let mut list = div()
                .id("settings-options")
                .occlude()
                .w(px(165.))
                .p(px(4.))
                .rounded(px(9.))
                .border_1()
                .border_color(p.fg.alpha(0.18))
                .shadow_lg()
                .bg(p.bg)
                .on_mouse_down_out(cx.listener(|s, _, _, cx| {
                    s.dismiss_setting_choices(cx);
                }));
            for (index, &option) in kind.options().iter().enumerate() {
                list = list.child(
                    action(cx, option, tr(cx, option), p, move |s, w, cx| {
                        if s.settings.choices.take().is_some_and(|(k, _)| k == kind) {
                            s.change(w, cx, |v| kind.apply(v, option));
                        }
                    })
                    // Keep traversal on the selector when its popup disappears.
                    .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                    .tab_stop(false)
                    .h(px(32.))
                    .when(cursor == Some(index), |d| d.bg(p.fg.alpha(0.08)))
                    .rounded(px(6.))
                    .px(px(8.))
                    .child(div().flex_1().child(label(option)))
                    .when(value == option, |d| d.child(icon(icon::CHECK, 14., p.fg))),
                );
            }
            d.child(
                div().absolute().right_0().bottom_0().child(
                    gpui::deferred(gpui::anchored().anchor(gpui::Anchor::TopRight).child(list))
                        .with_priority(1),
                ),
            )
        })
    }

    pub(super) fn navigation(&self, p: Palette, cx: &Context<Self>) -> Div {
        let mut nav = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .pb(px(12.))
            .pt(px(24.))
            .border_b_1()
            .border_color(p.fg.alpha(0.13))
            .text_color(p.fg_dark);
        for (section, id) in [
            (Section::Appearance, "Appearance"),
            (Section::Terminal, "Terminal"),
            (Section::Ssh, "SSH defaults"),
            (Section::Security, "Security"),
            (Section::About, "About"),
        ] {
            let title = if section == Section::Ssh {
                if chinese(cx) {
                    "SSH 默认设置"
                } else {
                    "SSH Defaults"
                }
            } else {
                tr(cx, id)
            };
            nav = nav.child(
                action(cx, id, title, p, move |s, w, cx| s.navigate(section, w, cx))
                    .px(px(12.))
                    .h(px(34.))
                    .rounded(px(7.))
                    .child(title),
            );
        }
        nav
    }

    fn modes(&self, p: Palette, cx: &Context<Self>) -> Div {
        let prefs = cx.global::<Preferences>();
        let mut row = div()
            .flex_none()
            .flex()
            .gap(px(3.))
            .p(px(3.))
            .bg(p.fg.alpha(0.06))
            .rounded(px(10.));
        let light = palette(prefs.theme.as_deref().unwrap_or_default()).is_light();
        for (id, zh, en, path, mode, wen, wzh) in [
            (
                "Day mode",
                "日间模式",
                "Day mode",
                SUN,
                Some(true),
                108.,
                98.6,
            ),
            (
                "Night mode",
                "夜间模式",
                "Night mode",
                MOON,
                Some(false),
                117.5,
                98.6,
            ),
            (
                "Follow system",
                "跟随系统（自动切换）",
                "Follow system (auto switch)",
                icon::MONITOR,
                None,
                215.,
                176.,
            ),
        ] {
            let title = if chinese(cx) { zh } else { en };
            let selected = if prefs.follow_system {
                mode.is_none()
            } else {
                mode == Some(light)
            };
            row = row.child(
                action(cx, id, title, p, move |s, w, cx| {
                    s.change(w, cx, |prefs| {
                        prefs.follow_system = mode.is_none();
                        if let Some(day) = mode {
                            prefs.theme = Some(if day {
                                prefs.light_theme.clone()
                            } else {
                                prefs.dark_theme.clone()
                            });
                        }
                    })
                })
                .aria_selected(selected)
                .w(px(if chinese(cx) { wzh } else { wen }))
                .h(px(35.5))
                .gap(px(6.))
                .rounded(px(7.))
                .when(selected, |d| {
                    d.border_1()
                        .border_color(p.fg.alpha(0.15))
                        .bg(p.bg.alpha(0.5))
                        .text_color(p.fg)
                })
                .text_color(if selected { p.fg } else { p.fg_dark })
                .child(icon(path, 16., if selected { p.fg } else { p.fg_dark }))
                .child(title),
            );
        }
        row
    }

    fn themes(&self, p: Palette, cx: &Context<Self>) -> Div {
        let prefs = cx.global::<Preferences>();
        let mut themes = div().flex().flex_none().flex_col().gap(px(12.));
        let filters: &[Option<bool>] = if prefs.follow_system {
            &[Some(true), Some(false)]
        } else {
            &[None]
        };
        for &filter in filters {
            if let Some(light) = filter {
                let heading = if light {
                    localized!(cx, "LIGHT THEME", "浅色主题")
                } else {
                    localized!(cx, "DARK THEME", "深色主题")
                };
                themes = themes.child(note(p, heading));
            }
            let mut strip = div().flex().gap(px(12.));
            for (id, name) in [
                ("paper-white", "Day Glass"),
                ("warm-ivory", "Warm Ivory"),
                ("ink-black", "Night Glass"),
                ("violet-black", "Violet Black"),
                ("cyan-black", "Cyan Black"),
            ] {
                let sw = palette(id);
                let light = sw.is_light();
                if filter.is_some_and(|want| want != light) {
                    continue;
                }
                let selected = match filter {
                    None => prefs.theme.as_deref() == Some(id),
                    Some(true) => prefs.light_theme == id,
                    Some(false) => prefs.dark_theme == id,
                };
                let preview = div()
                    .w(px(80.))
                    .h(px(56.))
                    .rounded(px(6.))
                    .overflow_hidden()
                    .bg(sw.bg_dark)
                    .child(
                        div()
                            .h(px(12.))
                            .flex()
                            .items_center()
                            .pl(px(6.))
                            .gap(px(4.))
                            .children(crate::theme::TRAFFIC_LIGHTS.map(|color| {
                                div().size(px(6.)).rounded_full().bg(gpui::rgb(color))
                            })),
                    )
                    .child(
                        div()
                            .p(px(6.))
                            .bg(sw.bg)
                            .child(
                                div()
                                    .flex()
                                    .gap(px(4.))
                                    .items_center()
                                    .h(px(9.))
                                    .text_size(px(6.))
                                    .text_color(sw.accent)
                                    .child("$")
                                    .child(div().w(px(24.)).h(px(4.)).rounded_full().bg(sw.fg)),
                            )
                            .child(
                                div()
                                    .mt(px(2.))
                                    .w(px(40.))
                                    .h(px(4.))
                                    .rounded_full()
                                    .bg(sw.fg_dark),
                            ),
                    );
                strip = strip.child(
                    action(cx, id, name, p, move |s, w, cx| {
                        s.change(w, cx, |prefs| match filter {
                            Some(true) => prefs.light_theme = id.into(),
                            Some(false) => prefs.dark_theme = id.into(),
                            None => prefs.theme = Some(id.into()),
                        })
                    })
                    .aria_selected(selected)
                    .relative()
                    .flex_col()
                    .w(px(88.))
                    .h(px(84.))
                    .rounded(px(8.))
                    .gap(px(4.))
                    .when(selected, |d| {
                        d.child(
                            div()
                                .absolute()
                                .inset(px(-4.))
                                .border_2()
                                .rounded(px(12.))
                                .border_color(p.ink()),
                        )
                    })
                    .child(preview)
                    .child(div().text_size(px(12.)).line_height(px(16.)).child(name)),
                );
            }
            themes = themes.child(strip);
        }
        themes
    }

    pub(super) fn appearance(&self, p: Palette, cx: &Context<Self>) -> Div {
        let prefs = cx.global::<Preferences>();
        let material = div()
            .flex_none()
            .flex()
            .gap(px(6.))
            .items_center()
            .h(px(60.))
            .child(div().flex_1().child(tr(cx, "Window material")))
            .child(choice(cx, p, "Glass", prefs.glass_enabled, |s| {
                s.glass_enabled = true
            }))
            .child(choice(cx, p, "Opaque", !prefs.glass_enabled, |s| {
                s.glass_enabled = false
            }));
        let body=div()
            .child(setting(p,localized!(cx,"Theme Mode","主题模式"),localized!(cx,"Choose a theme manually or follow the system light/dark mode automatically.","可手动选择主题，或跟随系统的日夜模式自动切换。"),self.modes(p,cx),false))
            .child(setting(p,localized!(cx,"Theme","主题"),localized!(cx,"Color scheme for the application","应用程序的配色方案"),self.themes(p,cx),false))
            .child(setting(p,localized!(cx,"Terminal color mask","终端底色遮罩"),localized!(cx,"Changes only the terminal background, never text opacity. Lower values reveal more of the frosted-glass window; 60% balances translucency with readability.","只调整终端底色，不影响文字清晰度。降低数值可更明显地看到窗后的毛玻璃；60% 平衡通透与可读性。"),self.slider(Scale::Background,p,cx),false))
            .child(setting(p,localized!(cx,"Window material tint","窗体底色浓度"),localized!(cx,"Adjusts the tint of toolbars, panels and dialogs. Lower values show more of the background; 100% is solid. Dialogs keep a base tint for readability. Supported macOS and Windows systems can show the desktop through the glass.","调节顶栏、面板和弹窗的底色。数值越低越通透，100% 为实色；弹窗始终保留一层底色，方便阅读。支持原生材质的 macOS 和 Windows 可透出桌面。"),self.slider(Scale::Window,p,cx),false))
            .child(material)
            .when(!crate::material::supported(),|d|d.child(note(p,tr(cx,"Native blur is unavailable on this system. Windows use an opaque fallback."))))
            .child(setting(p,localized!(cx,"Language","语言"),localized!(cx,"Interface language","界面语言"),self.select(Select::Language,p,cx),true));
        section(
            p,
            PALETTE,
            tr(cx, "Appearance"),
            localized!(
                cx,
                "Customize the look and feel of VibeShell.",
                "自定义 VibeShell 的外观。"
            ),
            body,
        )
    }

    pub(super) fn terminal_settings(&self, p: Palette, cx: &Context<Self>) -> Div {
        let prefs = cx.global::<Preferences>();
        let blink = prefs.cursor_blink;
        let toggle = switch(cx, p, "cursor-blink", "Cursor blink", blink, |s, w, cx| {
            s.change(w, cx, |v| v.cursor_blink = !v.cursor_blink)
        })
        .debug_selector(move || {
            if blink {
                "Steady".into()
            } else {
                "Blink".into()
            }
        });
        let body = div()
            .child(setting(
                p,
                localized!(cx, "Font Size", "字体大小"),
                localized!(
                    cx,
                    "Size of text in the terminal (10-24px)",
                    "终端文字大小 (10-24px)"
                ),
                self.slider(Scale::Size, p, cx),
                false,
            ))
            .child(setting(
                p,
                localized!(cx, "Font Family", "字体"),
                localized!(
                    cx,
                    "Monospace font used in the terminal",
                    "终端使用的等宽字体"
                ),
                self.select(Select::Font, p, cx),
                false,
            ))
            .child(setting(
                p,
                localized!(cx, "Cursor Style", "光标样式"),
                localized!(cx, "Shape of the terminal cursor", "光标的形状"),
                self.select(Select::Cursor, p, cx),
                false,
            ))
            .child(setting(
                p,
                localized!(cx, "Cursor Blink", "光标闪烁"),
                localized!(cx, "Enable blinking cursor animation", "启用光标闪烁动画"),
                toggle,
                false,
            ))
            .child(setting(
                p,
                localized!(cx, "Scrollback Lines", "回滚行数"),
                localized!(
                    cx,
                    "Number of lines to keep in history (1,000-100,000)",
                    "历史记录保留的行数 (1,000-100,000)"
                ),
                self.slider(Scale::History, p, cx),
                true,
            ));
        section(
            p,
            icon::SNIPPETS,
            tr(cx, "Terminal"),
            localized!(
                cx,
                "Customize the terminal appearance and behavior.",
                "自定义终端外观和行为。"
            ),
            body,
        )
    }

    pub(super) fn terminal_extras(&self, p: Palette, cx: &Context<Self>) -> Div {
        let prefs = cx.global::<Preferences>();
        let available = cx
            .text_system()
            .all_font_names()
            .iter()
            .any(|name| name == &prefs.font_family);
        group().pt(px(16.)).pb(px(8.))
            .child(row().flex_none().child(heading(cx,"Command suggestions"))
                .child(choice(cx,p,"On",prefs.suggestions,|s|s.suggestions=true))
                .child(choice(cx,p,"Off",!prefs.suggestions,|s|s.suggestions=false)))
            .child(note(p,tr(cx,"Ctrl+Space shows suggestions. Use ↑ ↓ to choose, Tab or → to insert, Esc to dismiss.")))
            .child(div().flex_none().rounded_md().p(px(12.)).bg(p.bg_dark)
                .font_family(prefs.font_family.clone()).text_size(px(prefs.font_size)).text_color(p.green)
                .child("user@host:~$ echo VibeShell"))
            .when(!available,|d|d.child(note(p,tr(cx,"Font not installed. This computer uses a monospace fallback."))))
            .child(note(p,tr(cx,"Font and cursor changes affect open terminals. Existing history stays intact.")))
    }
}
