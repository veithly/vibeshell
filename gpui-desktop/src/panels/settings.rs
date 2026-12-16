use super::{Panels, button, field, input, row};
use crate::{
    terminal::{PreferenceStore, Preferences},
    theme::{Palette, palette},
};
use gpui::{
    App, Context, Div, Entity, FocusHandle, FontWeight, MouseButton, Role, Stateful, Window, div,
    prelude::*, px, relative,
};
use gpui_base::{
    Theme, ThemeAppearance,
    input::InputState,
    slider::{Slider, SliderEvent, SliderIndicator, SliderState, SliderTrack},
};

pub(crate) fn input_colors(name: &str, cx: &mut App) {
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

mod migration;
mod security;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Section {
    #[default]
    Appearance,
    Terminal,
    Ssh,
    Security,
    Files,
    Import,
    About,
}

#[derive(Default)]
pub(super) struct SettingsState {
    section: Section,
    ssh: Option<(Entity<InputState>, Entity<InputState>)>,
    sliders: Vec<Control>,
    hosts: security::HostKeys,
    migration: migration::State,
    pub(super) refresh: bool,
    confirm: bool,
    error: Option<String>,
    saved: bool,
}

impl SettingsState {
    pub(super) fn open(&mut self) {
        self.confirm = false;
        self.saved = false;
        self.error = None;
        self.ssh = None;
        self.hosts.clear();
        self.migration.clear();
        self.refresh = true;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scale {
    Window,
    Background,
    Size,
    History,
}

impl Scale {
    fn range(self) -> (f32, f32, f32) {
        match self {
            Self::Window => (0., 100., 1.),
            Self::Background => (50., 100., 1.),
            Self::Size => (10., 24., 1.),
            Self::History => (1_000., 100_000., 1_000.),
        }
    }

    fn value(self, prefs: &Preferences) -> f32 {
        match self {
            Self::Window => (prefs.window_material_opacity * 100.).round(),
            Self::Background => (prefs.terminal_background_opacity * 100.).round(),
            Self::Size => prefs.font_size,
            Self::History => prefs.scrollback as f32,
        }
    }

    fn update(self, prefs: &mut Preferences, value: f32) {
        match self {
            Self::Window => prefs.window_material_opacity = value / 100.,
            Self::Background => prefs.terminal_background_opacity = value / 100.,
            Self::Size => prefs.font_size = value,
            Self::History => prefs.scrollback = value as usize,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Window => "Window material opacity",
            Self::Background => "Terminal background opacity",
            Self::Size => "Font size",
            Self::History => "Scrollback · new sessions",
        }
    }
}

struct Control {
    scale: Scale,
    state: Entity<SliderState>,
    focus: FocusHandle,
}

impl Control {
    fn new(scale: Scale, window: &mut Window, cx: &mut Context<Panels>) -> Self {
        let (min, max, step) = scale.range();
        let initial = scale.value(cx.global::<Preferences>());
        let state = cx.new(|_| {
            SliderState::new()
                .min(min)
                .max(max)
                .step(step)
                .default_value(initial)
        });
        // Do not sync to disk for every pixel. The numeric preview follows
        // pointer motion; pointer-up and keyboard steps commit one change.
        cx.subscribe_in(
            &state,
            window,
            move |this, _, event: &SliderEvent, window, cx| {
                if let SliderEvent::Release(value) = event {
                    this.change(window, cx, |prefs| scale.update(prefs, value.end()));
                }
                cx.notify();
            },
        )
        .detach();
        Self {
            scale,
            state,
            focus: cx.focus_handle(),
        }
    }

    fn render(&self, p: Palette, cx: &Context<Panels>) -> Div {
        let slider = self.state.read(cx);
        let value = slider.value().end();
        let fraction = relative(slider.percentage().end);
        let label = self.scale.label();
        let display = match self.scale {
            Scale::Window | Scale::Background => format!("{value:.0}%"),
            Scale::Size => format!("{value:.0} px"),
            Scale::History => format!("{value:.0}"),
        };
        let focus = self.focus.clone();
        row()
            .flex_none()
            .child(div().w(px(196.)).child(label))
            .child(
                div()
                    .min_w(px(135.))
                    .flex_1()
                    .mx(px(10.))
                    .debug_selector(move || label.to_owned())
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        focus.focus(window, cx)
                    })
                    .child(
                        Slider::new(&self.state)
                            .track_focus(&self.focus)
                            .accessibility_label(label)
                            .w_full()
                            .child(
                                SliderTrack::new(&self.state)
                                    .w_full()
                                    .h(px(26.))
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .child(
                                        SliderIndicator::new(&self.state)
                                            .w_full()
                                            .h(px(5.))
                                            .rounded_full()
                                            .bg(p.bg_hl)
                                            .relative()
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(fraction)
                                                    .rounded_full()
                                                    .bg(p.accent),
                                            )
                                            .child(
                                                div()
                                                    .absolute()
                                                    .left(fraction)
                                                    .ml(px(-7.))
                                                    .top(px(-4.5))
                                                    .size(px(14.))
                                                    .rounded_full()
                                                    .bg(p.accent)
                                                    .border_1()
                                                    .border_color(p.bg),
                                            ),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .w(px(60.))
                    .text_right()
                    .text_color(p.accent)
                    .child(display),
            )
    }
}

fn heading(label: &'static str) -> Div {
    div()
        .flex_none()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(15.))
        .child(label)
}

fn note(p: Palette, text: impl Into<String>) -> Div {
    div()
        .flex_none()
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(p.fg_dark)
        .child(text.into())
}

fn group() -> Div {
    div().flex_none().flex().flex_col().gap(px(12.))
}

fn choice(
    cx: &Context<Panels>,
    p: Palette,
    label: &'static str,
    active: bool,
    apply: impl Fn(&mut Preferences) + 'static,
) -> Stateful<Div> {
    button(cx, p, label, move |this, window, cx| {
        this.change(window, cx, &apply)
    })
    .debug_selector(move || label.to_owned())
    .when(active, |b| b.bg(p.accent).text_color(p.on_accent))
}

impl Panels {
    fn change(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Preferences),
    ) {
        let mut prefs = cx.global::<Preferences>().clone();
        apply(&mut prefs);
        self.settings.saved = false;
        self.settings.error = None;
        self.settings.confirm = false;
        let result = cx
            .try_global::<PreferenceStore>()
            .ok_or_else(|| "No settings directory configured".to_owned())
            .and_then(|store| prefs.save(store));
        if let Err(error) = result {
            self.settings.error = Some(format!("Not saved: {error}"));
            self.settings.refresh = true;
        } else {
            self.settings.saved = true;
            cx.set_global(prefs);
            crate::apply_appearance(window.appearance(), cx);
        }
        cx.notify();
    }

    fn slider(&self, scale: Scale, p: Palette, cx: &Context<Self>) -> Div {
        self.settings
            .sliders
            .iter()
            .find(|s| s.scale == scale)
            .expect("configured native slider")
            .render(p, cx)
    }

    fn appearance(&self, p: Palette, cx: &Context<Self>) -> Div {
        let prefs = cx.global::<Preferences>();
        let mut themes = row().flex_none().gap(px(8.));
        for (id, label, light) in [
            ("paper-white", "Day Glass", true),
            ("warm-ivory", "Warm Ivory", true),
            ("ink-black", "Night Glass", false),
            ("violet-black", "Violet Black", false),
            ("cyan-black", "Cyan Black", false),
        ] {
            let swatch = palette(id);
            let active = if prefs.follow_system {
                if light {
                    prefs.light_theme == id
                } else {
                    prefs.dark_theme == id
                }
            } else {
                prefs.theme.as_deref() == Some(id)
            };
            themes = themes.child(
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(label)
                    .debug_selector(move || id.to_owned())
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w(px(124.))
                    .gap(px(6.))
                    .p(px(10.))
                    .rounded_lg()
                    .bg(swatch.bg)
                    .border_2()
                    .border_color(if active { p.accent } else { p.bg_hl })
                    .hover(move |d| d.border_color(p.accent))
                    .child(
                        row().children(
                            [swatch.accent, swatch.green, swatch.orange, swatch.magenta]
                                .map(|color| div().size(px(10.)).rounded_full().bg(color)),
                        ),
                    )
                    .child(div().text_size(px(12.)).text_color(swatch.fg).child(label))
                    .child(div().text_size(px(11.)).text_color(swatch.fg_dark).child(
                        match (light, active) {
                            (true, true) => "Light · selected",
                            (false, true) => "Dark · selected",
                            (true, false) => "Light",
                            (false, false) => "Dark",
                        },
                    ))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.change(window, cx, |prefs| {
                            if !prefs.follow_system {
                                prefs.theme = Some(id.into());
                            } else if light {
                                prefs.light_theme = id.into();
                            } else {
                                prefs.dark_theme = id.into();
                            }
                        });
                    })),
            );
        }
        group()
            .child(
                row()
                    .child(heading("Theme"))
                    .child(choice(cx, p, "Manual", !prefs.follow_system, |s| {
                        s.follow_system = false
                    }))
                    .child(choice(cx, p, "Follow system", prefs.follow_system, |s| {
                        s.follow_system = true
                    })),
            )
            .when(prefs.follow_system, |d| {
                d.child(note(
                    p,
                    "Choose one light and one dark theme. The system switches between them.",
                ))
            })
            .child(themes)
            .child(div().h(px(1.)).bg(p.bg_hl))
            .child(
                row()
                    .child(heading("Window material"))
                    .child(choice(cx, p, "Glass", prefs.glass_enabled, |s| {
                        s.glass_enabled = true
                    }))
                    .child(choice(cx, p, "Opaque", !prefs.glass_enabled, |s| {
                        s.glass_enabled = false
                    })),
            )
            .when(!crate::material::supported(), |d| {
                d.child(note(
                    p,
                    "Native blur is unavailable on this system. Windows use an opaque fallback.",
                ))
            })
            .child(self.slider(Scale::Window, p, cx))
            .child(self.slider(Scale::Background, p, cx))
    }

    fn terminal_settings(&self, p: Palette, cx: &Context<Self>) -> Div {
        let prefs = cx.global::<Preferences>();
        let mut fonts = row().flex_none();
        for family in ["JetBrains Mono", "Fira Code", "Consolas", "Monaco"] {
            fonts = fonts.child(choice(
                cx,
                p,
                family,
                family == prefs.font_family,
                move |s| s.font_family = family.into(),
            ));
        }
        let mut cursor = row().flex_none().child(heading("Cursor"));
        for (name, label) in [
            ("block", "Block"),
            ("bar", "Bar"),
            ("underline", "Underline"),
        ] {
            cursor = cursor.child(choice(cx, p, label, name == prefs.cursor_style, move |s| {
                s.cursor_style = name.into()
            }));
        }
        let available = cx
            .text_system()
            .all_font_names()
            .iter()
            .any(|name| name == &prefs.font_family);
        group()
            .child(heading("Terminal font"))
            .child(fonts)
            .when(!available, |d| {
                d.child(note(
                    p,
                    "Font not installed. This computer uses a monospace fallback.",
                ))
            })
            .child(self.slider(Scale::Size, p, cx))
            .child(
                div()
                    .flex_none()
                    .rounded_md()
                    .p(px(12.))
                    .bg(p.bg_dark)
                    .font_family(prefs.font_family.clone())
                    .text_size(px(prefs.font_size))
                    .text_color(p.green)
                    .child("user@host:~$ echo VibeShell"),
            )
            .child(
                cursor
                    .child(choice(cx, p, "Blink", prefs.cursor_blink, |s| {
                        s.cursor_blink = true
                    }))
                    .child(choice(cx, p, "Steady", !prefs.cursor_blink, |s| {
                        s.cursor_blink = false
                    })),
            )
            .child(self.slider(Scale::History, p, cx))
            .child(note(
                p,
                "Font and cursor changes affect open terminals. Existing history stays intact.",
            ))
    }

    fn save_ssh_defaults(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some((username, port)) = self.settings.ssh.as_ref() else {
            return;
        };
        let user = username.read(cx).value().trim().to_owned();
        let port = port
            .read(cx)
            .value()
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|n| *n > 0);
        self.settings.saved = false;
        let Some(port) = port else {
            self.settings.error = Some("Enter a port between 1 and 65535.".into());
            return;
        };
        if user.len() > 128 || user.chars().any(char::is_control) {
            self.settings.error =
                Some("Enter a username of at most 128 bytes, without control characters.".into());
            return;
        }
        self.change(window, cx, |prefs| {
            prefs.default_port = port;
            prefs.default_username = user;
        });
    }

    fn ssh_defaults(&mut self, window: &mut Window, p: Palette, cx: &mut Context<Self>) -> Div {
        if self.settings.ssh.is_none() {
            let prefs = cx.global::<Preferences>().clone();
            let username = field(
                "Default username",
                &prefs.default_username,
                false,
                window,
                cx,
            );
            let port = field(
                "Default port",
                &prefs.default_port.to_string(),
                false,
                window,
                cx,
            );
            for field in [&username, &port] {
                cx.subscribe(
                    field,
                    |this, _, event: &gpui_base::input::InputEvent, cx| {
                        if matches!(event, gpui_base::input::InputEvent::Change) {
                            this.settings.saved = false;
                            this.settings.error = None;
                            cx.notify();
                        }
                    },
                )
                .detach();
            }
            self.settings.ssh = Some((username, port));
        }
        let (username, port) = self.settings.ssh.as_ref().unwrap();
        let save = button(cx, p, "Save SSH defaults", |this, window, cx| {
            this.save_ssh_defaults(window, cx)
        })
        .debug_selector(|| "save-ssh".into())
        .bg(p.accent)
        .text_color(p.on_accent);
        group()
            .child(heading("New SSH connections"))
            .child(note(
                p,
                "Prefill Add server. Existing profiles and live sessions are not changed.",
            ))
            .child(
                row()
                    .child(div().w(px(148.)).child("Default username"))
                    .child(input(username, p)),
            )
            .child(
                row()
                    .child(div().w(px(148.)).child("Default port"))
                    .child(input(port, p)),
            )
            .child(row().child(save))
    }

    fn file_settings(&self, p: Palette, cx: &Context<Self>) -> Div {
        let prefs = cx.global::<Preferences>();
        group()
            .child(heading("Local files & SFTP"))
            .child(
                row()
                    .child("Dotfiles")
                    .child(choice(cx, p, "Show hidden", prefs.show_hidden, |s| {
                        s.show_hidden = true
                    }))
                    .child(choice(cx, p, "Hide hidden", !prefs.show_hidden, |s| {
                        s.show_hidden = false
                    })),
            )
            .child(
                row()
                    .child("Editor")
                    .child(choice(cx, p, "Wrap lines", prefs.wrap, |s| s.wrap = true))
                    .child(choice(cx, p, "No wrap", !prefs.wrap, |s| s.wrap = false)),
            )
            .child(note(
                p,
                "Applies to all open file panels. Wrapping only changes how lines are displayed.",
            ))
    }

    pub(super) fn settings_view(
        &mut self,
        window: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.settings.sliders.is_empty() {
            self.settings.sliders = [
                Scale::Size,
                Scale::History,
                Scale::Window,
                Scale::Background,
            ]
            .map(|s| Control::new(s, window, cx))
            .into();
        }
        if self.settings.refresh {
            for slider in &self.settings.sliders {
                let value = slider.scale.value(cx.global::<Preferences>());
                if value != slider.state.read(cx).value().end() {
                    slider
                        .state
                        .update(cx, |s, cx| s.set_value(value, window, cx));
                }
            }
            self.settings.refresh = false;
        }
        let mut nav = row()
            .flex_none()
            .px(px(16.))
            .py(px(10.))
            .border_b_1()
            .border_color(p.bg_hl);
        for (section, label) in [
            (Section::Appearance, "Appearance"),
            (Section::Terminal, "Terminal"),
            (Section::Ssh, "SSH defaults"),
            (Section::Security, "Security"),
            (Section::Files, "Files"),
            (Section::Import, "Import preferences"),
            (Section::About, "About"),
        ] {
            let active = self.settings.section == section;
            nav = nav.child(
                button(cx, p, label, move |this, _, _| {
                    this.settings.section = section;
                    this.settings.hosts.clear();
                    this.settings.migration.clear();
                    this.settings.confirm = false;
                    this.settings.error = None;
                    this.settings.saved = false;
                })
                .debug_selector(move || label.to_owned())
                .when(active, |b| b.bg(p.accent).text_color(p.on_accent)),
            );
        }
        let body = match self.settings.section {
            Section::Appearance => self.appearance(p,cx),
            Section::Terminal => self.terminal_settings(p,cx),
            Section::Ssh => self.ssh_defaults(window,p,cx),
            Section::Security => self.security_view(p, cx),
            Section::Files => self.file_settings(p,cx),
            Section::Import => self.preference_migration(p,cx),
            Section::About => group().child(heading("VibeShell"))
                .child(note(p,format!("GPUI desktop {} · {} / {}",env!("CARGO_PKG_VERSION"),std::env::consts::OS,std::env::consts::ARCH)))
                .child(note(p,"Settings, SSH profiles and trusted keys are stored separately from the Tauri app.")),
        };
        let mut footer = row()
            .flex_none()
            .px(px(16.))
            .py(px(10.))
            .border_t_1()
            .border_color(p.bg_hl);
        if self.settings.confirm {
            footer =
                footer
                    .child(div().flex_1().child(
                        "Reset preferences? Servers, keys, plugins and sessions will be kept.",
                    ))
                    .child(
                        button(cx, p, "Cancel", |this, _, _| this.settings.confirm = false)
                            .debug_selector(|| "reset-cancel".into()),
                    )
                    .child(
                        button(cx, p, "Confirm reset", |this, window, cx| {
                            this.change(window, cx, |prefs| *prefs = Preferences::default());
                            if this.settings.saved {
                                this.settings.ssh = None;
                            }
                        })
                        .debug_selector(|| "reset-confirm".into())
                        .text_color(p.red),
                    );
        } else {
            footer = footer
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .text_color(if self.settings.error.is_some() {
                            p.red
                        } else {
                            p.fg_dark
                        })
                        .child(self.settings.error.clone().unwrap_or_else(|| {
                            if self.settings.saved {
                                "Saved".into()
                            } else if self.settings.section == Section::Ssh {
                                "Save to apply SSH defaults.".into()
                            } else {
                                "Changes save automatically.".into()
                            }
                        })),
                )
                .when(self.settings.section != Section::Import, |footer| {
                    footer.child(
                        button(cx, p, "Reset settings", |this, _, _| {
                            this.settings.confirm = true
                        })
                        .debug_selector(|| "reset-settings".into())
                        .text_color(p.red),
                    )
                });
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.settings_focus)
            .child(nav)
            .child(
                div()
                    .id(("preferences", self.settings.section as usize))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(18.))
                    .child(body),
            )
            .child(footer)
    }
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
mod tests {
    use super::*;
    use crate::{Dialog, Workspace, panels};
    use gpui::{TestAppContext, VisualTestContext, size};

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("Missing control: {selector}"));
        cx.simulate_click(bounds.center(), Default::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn settings_review_and_forget_only_the_displayed_key(cx: &mut TestAppContext) {
        use vibeshell_native_core::{Backend, ssh::FingerprintStore};
        let dir = std::env::temp_dir().join(format!(
            "vibeshell-keys-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        {
            let backend = Backend::open_at(&dir).unwrap();
            let store = FingerprintStore::new_at(dir.join("ssh_fingerprints.json")).unwrap();
            let original = store
                .save("fixture.invalid", 22, "test-key-a", "ssh-ed25519", None)
                .unwrap();
            cx.update(|cx| {
                panels::init(cx);
                cx.set_global(crate::Theme("paper-white".into()));
            });
            let (panel, cx) = cx.add_window_view(|_, cx| {
                let mut panel = Panels::with_settings_backend(Some(&backend), cx);
                panel.show(panels::Page::Settings, "paper-white", cx);
                panel
            });
            cx.run_until_parked();
            click(cx, "Security");
            click(cx, "forget-host-0");
            click(cx, "keep-host");
            assert_eq!(backend.trusted_hosts().unwrap()[0].id, original.id);
            click(cx, "forget-host-0");
            // A concurrent approval replaced the displayed key. The stale
            // confirmation must not delete the replacement.
            let replacement = store
                .save("fixture.invalid", 22, "test-key-b", "ssh-ed25519", None)
                .unwrap();
            click(cx, "forget-host-confirm");
            assert_eq!(backend.trusted_hosts().unwrap()[0].id, replacement.id);
            click(cx, "Security");
            click(cx, "forget-host-0");
            click(cx, "forget-host-confirm");
            assert!(backend.trusted_hosts().unwrap().is_empty());

            // Both host keys and profiles retain the fixture's SQLite backend.
            // Drop our handle first so closing the window releases the root
            // panel in the same GPUI effect cycle, before Windows cleanup.
            let weak_panel = panel.downgrade();
            drop(panel);
            cx.update(|window, _| window.remove_window());
            cx.run_until_parked();
            weak_panel.assert_released();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gpui::test]
    fn settings_toolbar_roundtrip(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!(
            "vibeshell-settings-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(PreferenceStore(Ok(dir.clone())));
            cx.set_global(crate::Theme("paper-white".into()));
        });
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(Err("No fixture backend".into()), None, Ok(None), window, cx)
        });
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.run_until_parked();
        click(cx, "toolbar-Settings");
        let panel = cx.read_entity(&workspace, |view, _| {
            assert_eq!(view.dialog, Some(Dialog::Settings));
            view.panels.clone()
        });
        click(cx, "Opaque");
        click(cx, "Window material opacity");
        click(cx, "Terminal background opacity");
        click(cx, "Terminal");
        click(cx, "Font size");
        click(cx, "Bar");
        click(cx, "Steady");
        click(cx, "Files");
        click(cx, "Wrap lines");
        click(cx, "Hide hidden");
        cx.read_entity(&panel, |this, cx| {
            let prefs = cx.global::<Preferences>();
            assert!(!prefs.glass_enabled && !prefs.cursor_blink);
            assert!(this.wrap && !this.show_hidden);
            assert_eq!(prefs.cursor_style, "bar");
            assert_eq!(prefs.font_size, 17.);
            assert_eq!(prefs.window_material_opacity, 0.5);
            assert_eq!(prefs.terminal_background_opacity, 0.75);
            assert_eq!(
                &Preferences::load(cx.global::<PreferenceStore>(), None),
                prefs
            );
        });
        click(cx, "SSH defaults");
        let (username, port) = cx.read_entity(&panel, |this, _| this.settings.ssh.clone().unwrap());
        cx.update(|window, cx| {
            username.update(cx, |field, cx| field.set_value("fixture", window, cx));
            port.update(cx, |field, cx| field.set_value("65536", window, cx));
        });
        click(cx, "save-ssh");
        cx.read_entity(&panel, |this, cx| {
            assert!(this.settings.error.is_some());
            assert_eq!(cx.global::<Preferences>().default_port, 22);
        });
        cx.update(|window, cx| port.update(cx, |field, cx| field.set_value("2222", window, cx)));
        click(cx, "save-ssh");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.read_entity(&workspace, |view, _| assert_eq!(view.dialog, None));
        click(cx, "toolbar-Settings");
        click(cx, "reset-settings");
        click(cx, "reset-cancel");
        cx.read_entity(&panel, |_, cx| {
            let loaded = Preferences::load(cx.global::<PreferenceStore>(), None);
            assert_eq!(loaded.default_port, 2222);
            assert_eq!(loaded.default_username, "fixture");
            assert_eq!(&loaded, cx.global::<Preferences>());
        });
        click(cx, "reset-settings");
        click(cx, "reset-confirm");
        cx.read_entity(&panel, |_, cx| {
            assert_eq!(
                Preferences::load(cx.global::<PreferenceStore>(), None),
                Preferences::default()
            );
            assert_eq!(cx.global::<Preferences>(), &Preferences::default());
        });
        cx.update(|_, cx| cx.set_global(PreferenceStore(Err("Read-only fixture".into()))));
        click(cx, "Appearance");
        click(cx, "Opaque");
        cx.read_entity(&panel, |this, cx| {
            assert!(
                this.settings
                    .error
                    .as_deref()
                    .unwrap()
                    .contains("Read-only")
            );
            assert!(cx.global::<Preferences>().glass_enabled);
        });
        std::fs::remove_dir_all(dir).unwrap();
    }
}
