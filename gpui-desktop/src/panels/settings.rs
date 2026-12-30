use super::{Panels, row};
use crate::i18n::localized;
use crate::i18n::tr;
use crate::{
    terminal::{PreferenceStore, Preferences},
    theme::{Palette, palette},
};
use focus::{SettingTarget, button, field, input};
use gpui::{
    App, Context, Div, Entity, FocusHandle, FontWeight, MouseButton, Role, Stateful, Window, div,
    prelude::*, px,
};
use gpui_base::{
    Theme, ThemeAppearance,
    input::InputState,
    slider::{Slider, SliderEvent, SliderIndicator, SliderState, SliderTrack},
};
use vibeshell_native_core::{Backend, DownloadedUpdate, UpdateInfo};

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

mod cloud_sync;
mod common;
mod flow;
mod focus;
mod folders;
mod history;
mod migration;
mod network;
mod prediction;
mod security;
mod skills;
mod ssh;

use flow::Section;

#[derive(Default)]
pub(super) struct SettingsState {
    section: Section,
    scroll: gpui::ScrollHandle,
    anchors: Vec<FocusHandle>,
    guard: Option<flow::GuardSummary>,
    license: bool,
    license_scroll: gpui::ScrollHandle,
    choices: Option<(common::Select, usize)>,
    ssh: Option<ssh::Form>,
    ssh_error: Option<String>,
    ssh_save: Option<gpui::Task<()>>,
    sliders: Vec<Control>,
    hosts: security::HostKeys,
    history: history::History,
    network: Option<network::Form>,
    prediction: Option<prediction::Form>,
    folders: Option<folders::Form>,
    migration: migration::State,
    cloud: cloud_sync::State,
    skills: skills::State,
    pub(super) updater_backend: Option<Backend>,
    updater_info: Option<UpdateInfo>,
    updater_download: Option<DownloadedUpdate>,
    updater_checking: bool,
    updater_downloading: bool,
    updater_checked: bool,
    updater_error: Option<String>,
    pub(super) refresh: bool,
    confirm: bool,
    error: Option<String>,
    saved: bool,
}

impl SettingsState {
    pub(super) fn open(&mut self) {
        self.choices = None;
        // Keep the scroll handle across Back and reopen, but never remount
        // an authorization, secret editor or tool scanner implicitly.
        self.section = Section::Overview;
        self.guard = None;
        self.license = false;
        self.confirm = false;
        self.saved = false;
        self.error = None;
        self.ssh = None;
        self.ssh_error = None;
        self.ssh_save = None;
        self.network = None;
        self.prediction = None;
        self.folders = None;
        self.hosts.clear();
        self.hosts.count = None;
        if !self.history.deleting {
            self.history = Default::default();
        }
        self.migration.clear();
        self.cloud.clear();
        self.skills.clear();
        self.refresh = true;
    }

    fn check_update(&mut self, cx: &mut Context<Panels>) {
        if self.updater_checking || self.updater_downloading {
            return;
        }
        let Some(backend) = self.updater_backend.clone() else {
            self.updater_error = Some(
                tr(
                    cx,
                    "The signed updater is unavailable without a native backend.",
                )
                .into(),
            );
            return;
        };
        self.updater_checking = true;
        self.updater_checked = false;
        self.updater_info = None;
        self.updater_download = None;
        self.updater_error = None;
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_spawn(async move { backend.check_update() })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.settings.updater_checking = false;
                this.settings.updater_checked = true;
                match result {
                    Ok(Some(info)) => {
                        this.settings.updater_info = Some(info);
                        this.settings.updater_download = None;
                    }
                    Ok(None) => {
                        this.settings.updater_info = None;
                        this.settings.updater_download = None;
                    }
                    Err(error) => this.settings.updater_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn download_update(&mut self, cx: &mut Context<Panels>) {
        if self.updater_checking || self.updater_downloading {
            return;
        }
        let (Some(backend), Some(info)) = (self.updater_backend.clone(), self.updater_info.clone())
        else {
            self.updater_error =
                Some(tr(cx, "Check for a signed update before downloading it.").into());
            return;
        };
        self.updater_downloading = true;
        self.updater_error = None;
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_spawn(async move { backend.download_update(&info) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.settings.updater_downloading = false;
                match result {
                    Ok(download) => {
                        this.settings.updater_download = Some(download);
                        this.settings.updater_error = None;
                    }
                    Err(error) => this.settings.updater_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn reveal_update(&mut self, cx: &mut Context<Panels>) {
        if self.updater_downloading || self.updater_checking {
            return;
        }
        let (Some(backend), Some(download)) =
            (self.updater_backend.clone(), self.updater_download.clone())
        else {
            self.updater_error = Some(tr(cx, "Download and verify a signed update first.").into());
            cx.notify();
            return;
        };
        self.updater_error = None;
        self.updater_downloading = true;
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_spawn(async move { backend.reveal_update(&download) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.settings.updater_downloading = false;
                this.settings.updater_error = result.err();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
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
            focus: cx.focus_handle().tab_stop(true),
        }
    }

    fn render(&self, p: Palette, cx: &Context<Panels>) -> Div {
        let slider = self.state.read(cx);
        let value = slider.value().end();
        let offset = px(slider.percentage().end * 112.);
        let label = self.scale.label();
        let display = match self.scale {
            Scale::Window | Scale::Background => format!("{value:.0}%"),
            Scale::Size => format!("{value:.0}px"),
            Scale::History => format!("{},{:03}", value as usize / 1000, value as usize % 1000),
        };
        let focus = self.focus.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .w(px(128.))
                    .reveal_on_tab(cx, p, Some(self.focus.clone()))
                    .debug_selector(move || label.to_owned())
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        focus.focus(window, cx)
                    })
                    .child(
                        Slider::new(&self.state)
                            .track_focus(&self.focus)
                            .accessibility_label(tr(cx, label))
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
                                            .h(px(8.))
                                            .rounded_full()
                                            .bg(p.fg.alpha(0.10))
                                            .relative()
                                            .child(
                                                div()
                                                    .absolute()
                                                    .left(offset)
                                                    .top(px(-4.))
                                                    .size(px(16.))
                                                    .rounded_full()
                                                    .bg(p.ink()),
                                            ),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .w(px(64.))
                    .font_family("Menlo")
                    .text_size(px(14.))
                    .text_right()
                    .child(display),
            )
    }
}

fn heading(cx: &gpui::App, label: &'static str) -> Div {
    div()
        .flex_none()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(15.))
        .child(tr(cx, label))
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
    #[cfg(all(
        test,
        feature = "ui-tests",
        any(target_os = "macos", target_os = "linux")
    ))]
    pub(crate) fn settings_scroll(&self) -> &gpui::ScrollHandle {
        &self.settings.scroll
    }

    fn updater_view(&mut self, p: Palette, cx: &mut Context<Panels>) -> Div {
        let s = &self.settings;
        let busy = s.updater_checking || s.updater_downloading;
        let label = if s.updater_checking {
            "Checking…"
        } else {
            "Check for signed GPUI updates"
        };
        use crate::icon::{self, icon};
        let check = common::action(cx, "check-updates", tr(cx, label), p, |this, _, cx| {
            this.settings.check_update(cx)
        })
        .h(px(36.))
        .px(px(12.))
        .rounded(px(8.))
        .bg(p.fg.alpha(0.08))
        .gap(px(8.))
        .text_size(px(14.))
        .child(icon(icon::HISTORY, 16., p.fg))
        .child(if s.updater_checking {
            tr(cx, label)
        } else {
            tr(cx, "Check for updates")
        })
        .when(busy, |b| b.opacity(0.6));
        let mut buttons = row().gap(px(8.)).child(check);
        let mut info = div()
            .flex_1()
            .min_w_0()
            .text_size(px(14.))
            .line_height(px(20.))
            .child(div().font_weight(FontWeight::MEDIUM).child(localized!(
                cx,
                "Updates",
                "版本更新"
            )));
        if let Some(error) = &s.updater_error {
            info = info.child(div().mt(px(4.)).text_color(p.red).child(error.clone()));
        } else if !s.updater_checked {
            info = info.child(div().mt(px(4.)).text_color(p.fg_dark).child(if busy {
                tr(cx, "Checking…")
            } else {
                tr(cx, "Not checked yet.")
            }));
        }
        if s.updater_info.is_none() {
            info = info.child(
                note(p, tr(cx, "Signed updates"))
                    .mt(px(4.))
                    .line_height(px(16.)),
            );
            let latest = tr(cx, "Latest release");
            buttons = buttons.child(
                common::action(cx, "latest-release", latest, p, |_, _, cx| {
                    cx.open_url("https://github.com/veithly/vibeshell/releases/latest")
                })
                .h(px(36.))
                .px(px(12.))
                .rounded(px(8.))
                .gap(px(8.))
                .text_size(px(14.))
                .bg(p.ink())
                .text_color(p.bg)
                .child(icon(icon::OUT, 16., p.bg))
                .child(latest),
            );
        }
        let mut body = group().child(
            row()
                .justify_between()
                .gap(px(12.))
                .child(info)
                .child(buttons),
        );
        match (&s.updater_info, &s.updater_download) {
            (Some(info), None) => {
                body = body.child(note(
                    p,
                    format!(
                        "VibeShell GPUI {}{}",
                        info.version,
                        info.date
                            .as_deref()
                            .map(|d| format!(" · {d}"))
                            .unwrap_or_default()
                    ),
                ));
                let download = if s.updater_downloading {
                    "Downloading…"
                } else {
                    "Download and verify"
                };
                body = body.child(
                    row().child(
                        button(cx, p, download, |this, _, cx| {
                            this.settings.download_update(cx)
                        })
                        .debug_selector(|| "download-update".into())
                        .when(busy, |b| b.opacity(0.6)),
                    ),
                );
            }
            (Some(info), Some(download)) => {
                body = body.child(note(
                    p,
                    crate::i18n::localized!(
                        cx,
                        "Verified GPUI {} · {} bytes",
                        "已验证 GPUI {} · {} 字节",
                        info.version,
                        download.bytes
                    ),
                ));
                body = body.child(note(p, info.artifact_name.clone()));
                let show = if s.updater_downloading {
                    "Verifying…"
                } else {
                    "Show in folder"
                };
                body = body.child(
                    row().child(
                        button(cx, p, show, |this, _, cx| this.settings.reveal_update(cx))
                            .debug_selector(|| "show-update".into())
                            .when(busy, |b| b.opacity(0.6)),
                    ),
                );
            }
            _ if s.updater_checked && s.updater_error.is_none() => {
                body = body.child(note(p, tr(cx, "VibeShell GPUI is up to date.")))
            }
            _ => {}
        }
        body.when(s.updater_info.is_some(), |d| d.child(note(p, tr(cx, "Downloads are verified before you open them. Install manually and keep the previous version for rollback."))))
    }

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
            if !prefs.suggestions {
                cx.set_global(crate::terminal::PredictionSession::default());
            }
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

    fn file_extras(&self, p: Palette, cx: &Context<Self>) -> Div {
        let prefs = cx.global::<Preferences>();
        group()
            .child(heading(cx, "Local files & SFTP"))
            .child(
                row()
                    .child(tr(cx, "Dotfiles"))
                    .child(choice(cx, p, "Show hidden", prefs.show_hidden, |s| {
                        s.show_hidden = true
                    }))
                    .child(choice(cx, p, "Hide hidden", !prefs.show_hidden, |s| {
                        s.show_hidden = false
                    })),
            )
            .child(
                row()
                    .child(tr(cx, "Editor"))
                    .child(choice(cx, p, "Wrap lines", prefs.wrap, |s| s.wrap = true))
                    .child(choice(cx, p, "No wrap", !prefs.wrap, |s| s.wrap = false)),
            )
            .child(note(
                p,
                tr(cx, "Applies to all open file panels. Wrapping only changes how lines are displayed."),
            ))
            .child(
                row().id("restore-local-files")
                    .child(tr(cx, "Restore local files"))
                    .child(choice(cx, p, "On", prefs.remember_local_files, |s| s.remember_local_files = true))
                    .child(choice(cx, p, "Off", !prefs.remember_local_files, |s| s.remember_local_files = false)),
            )
            .child(note(p, tr(cx, "Encrypt local paths on this device. Restore reads files from disk, not unsaved edits.")))
            .child(
                row().id("restore-sftp-files")
                    .child(tr(cx, "Restore SFTP tabs"))
                    .child(choice(cx, p, "On", prefs.remember_remote_files, |s| s.remember_remote_files = true))
                    .child(choice(cx, p, "Off", !prefs.remember_remote_files, |s| s.remember_remote_files = false)),
            )
            .child(note(p, tr(cx, "Encrypt remote paths on this device. After restoring the SSH session, choose which files to read.")))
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
        self.settings_document(window, p, cx)
    }
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
#[track_caller]
pub(in crate::panels) fn click_setting(cx: &mut gpui::VisualTestContext, label: &'static str) {
    let mut point = cx
        .debug_bounds(label)
        .unwrap_or_else(|| panic!("Missing {label}"))
        .center();
    if let Some(view) = cx.debug_bounds("settings-scroll")
        && label != "Close"
        && !view.contains(&point)
    {
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(view.left() + px(10.), view.center().y),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), view.center().y - point.y)),
            ..Default::default()
        });
        cx.run_until_parked();
        point = cx.debug_bounds(label).unwrap().center();
        assert!(view.contains(&point), "{label}: {point:?} not in {view:?}");
    }
    cx.simulate_click(point, Default::default());
    cx.run_until_parked();
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
mod tests {
    use super::*;
    use crate::{Dialog, Workspace, panels};
    use gpui::{TestAppContext, VisualTestContext, size};

    use super::click_setting as click;
    #[gpui::test]
    fn settings_scroll_is_inert_and_links_use_the_existing_reviews(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let backend = Backend::open_at(dir.path()).unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(crate::Theme("paper-white".into()));
            cx.set_global(PreferenceStore(Ok(dir.path().to_path_buf())));
        });
        let (workspace, cx) =
            cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx));
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.run_until_parked();
        let open = |cx: &mut VisualTestContext| {
            crate::ui_tests::open_more(cx);
            click(cx, "toolbar-Settings");
        };
        open(cx);
        let panel = cx.read_entity(&workspace, |ws, _| ws.panels.clone());
        let wheel = |cx: &mut VisualTestContext, delta: f32| {
            cx.simulate_event(gpui::ScrollEvent {
                position: gpui::point(px(300.), px(400.)),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(delta))),
                ..Default::default()
            });
            cx.run_until_parked();
        };
        wheel(cx, -270.);
        assert!(cx.debug_bounds("Terminal").unwrap().bottom() < px(0.));
        assert!(cx.debug_bounds("Close").unwrap().top() > px(0.));
        wheel(cx, -7000.);
        assert!(cx.debug_bounds("reset-settings").unwrap().bottom() <= px(600.));
        for id in [
            "GitHub token",
            "prediction-API key",
            "Refresh tools",
            "Refresh keys",
            "Save route",
            "Choose closed database…",
        ] {
            assert!(cx.debug_bounds(id).is_none(), "{id} opened on scroll");
        }
        assert!(cx.debug_bounds("folder-patterns").is_some());
        click(cx, "settings-license");
        assert!(cx.debug_bounds("license-text").is_some());
        cx.simulate_keystrokes("tab");
        cx.simulate_keystrokes("end");
        assert!(cx.read_entity(&panel, |p, _| p.settings.license_scroll.offset().y < px(0.)));
        cx.simulate_keystrokes("home");
        assert_eq!(
            cx.read_entity(&panel, |p, _| p.settings.license_scroll.offset().y),
            px(0.)
        );
        cx.simulate_keystrokes("pagedown");
        assert!(cx.read_entity(&panel, |p, _| p.settings.license_scroll.offset().y < px(0.)));
        click(cx, "settings-license");
        assert!(cx.debug_bounds("license-text").is_none());
        click(cx, "AI prediction");
        assert!(cx.debug_bounds("Allow until quit").unwrap().bottom() <= px(600.));
        click(cx, "prediction-API key");
        cx.simulate_input("inert");
        click(cx, "Network");
        cx.read_entity(&panel, |p, _| {
            assert!(p.settings.prediction.is_none() && p.settings.network.is_some())
        });
        click(cx, "settings-done");
        assert!(cx.read_entity(&panel, |s, _| s.settings.guard.is_none()));
        click(cx, "guard-summary");
        assert!(cx.read_entity(&panel, |s, _| s.settings.guard.is_some()));
        click(cx, "settings-done");
        assert!(cx.read_entity(&panel, |s, _| s.settings.guard.is_none()));
        click(cx, "Recordings");
        assert!(
            cx.read_entity(&panel, |p, _| p.page == panels::Page::Recordings
                && p.settings.network.is_none())
        );
        cx.simulate_keystrokes("escape");
        open(cx);
        click(cx, "CLI & MCP");
        cx.read_entity(&workspace, |s, _| {
            assert_eq!(s.dialog, Some(Dialog::Services));
            assert!(!s.services.running());
        });
        cx.simulate_keystrokes("escape");
        assert!(cx.read_entity(&workspace, |s, _| s.dialog.is_none()));
    }

    fn activate(cx: &mut VisualTestContext, key: &'static str) {
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
    }

    fn scroll_away(cx: &mut VisualTestContext, id: &'static str) {
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(300.), px(400.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-5000.))),
            ..Default::default()
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds(id).unwrap().bottom()
                < cx.debug_bounds("settings-scroll").unwrap().top()
        );
    }

    fn visible(cx: &mut VisualTestContext, id: &'static str) {
        cx.run_until_parked();
        let bounds = cx.debug_bounds(id).unwrap();
        let view = cx.debug_bounds("settings-scroll").unwrap();
        assert!(
            view.top() <= bounds.top() && view.bottom() >= bounds.bottom(),
            "{id} {bounds:?} {view:?}"
        );
    }

    #[gpui::test]
    fn pointer_choice_keeps_the_keyboard_traversal_position(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(PreferenceStore(Ok(dir.path().to_path_buf())));
            cx.set_global(crate::Theme("paper-white".into()));
            cx.set_global(Preferences {
                language: crate::i18n::Language::En,
                ..Default::default()
            });
        });
        let (_ws, cx) = cx
            .add_window_view(|w, cx| Workspace::new(Err("fixture".into()), None, Ok(None), w, cx));
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.run_until_parked();
        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Settings");
        let focused = |cx: &mut VisualTestContext| cx.update(|w, cx| w.focused(cx).unwrap());
        click(cx, "Terminal");
        cx.simulate_keystrokes("tab tab");
        let font = focused(cx);
        cx.simulate_keystrokes("tab");
        let cursor = focused(cx);
        click(cx, "settings-font");
        click(cx, "Monaco");
        assert_eq!(focused(cx), font);
        cx.simulate_keystrokes("tab");
        assert_eq!(focused(cx), cursor);
        click(cx, "settings-cursor");
        click(cx, "Underline");
        assert_eq!(focused(cx), cursor);
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(focused(cx), font);
        click(cx, "settings-language");
        let language = focused(cx);
        click(cx, "简体中文");
        assert_eq!(focused(cx), language);
        cx.simulate_keystrokes("tab tab");
        assert_eq!(focused(cx), font);
        cx.simulate_keystrokes("shift-tab shift-tab");
        assert_eq!(focused(cx), language);
        cx.update(|_, cx| {
            let saved = Preferences::load(cx.global::<PreferenceStore>(), None);
            assert_eq!(saved.language, crate::i18n::Language::Zh);
            assert_eq!(saved.font_family, "Monaco");
            assert_eq!(saved.cursor_style, "underline");
        });
    }

    #[gpui::test]
    fn ssh_timing_is_saved_as_one_validated_draft(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(PreferenceStore(Ok(dir.path().to_path_buf())));
            cx.set_global(crate::Theme("paper-white".into()));
        });
        let (ws, cx) = cx
            .add_window_view(|w, cx| Workspace::new(Err("fixture".into()), None, Ok(None), w, cx));
        cx.update(|w, _| w.activate_window());
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.run_until_parked();
        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Settings");
        click(cx, "SSH defaults");
        let panel = cx.read_entity(&ws, |s, _| s.panels.clone());
        let type_value = |cx: &mut VisualTestContext, id, value: &str| {
            click(cx, id);
            cx.simulate_keystrokes(if cfg!(target_os = "macos") {
                "cmd-a"
            } else {
                "ctrl-a"
            });
            cx.simulate_input(value);
        };
        type_value(cx, "ssh-timeout", "6");
        cx.simulate_keystrokes("down down");
        type_value(cx, "ssh-keepalive", "299");
        cx.simulate_keystrokes("up up");
        cx.read_entity(&panel, |s, cx| {
            let form = s.settings.ssh.as_ref().unwrap();
            assert_eq!(form.timeout.read(cx).value().as_ref(), "5");
            assert_eq!(form.keepalive.read(cx).value().as_ref(), "300");
        });
        type_value(cx, "ssh-port", "2244");
        type_value(cx, "ssh-username", "alice");
        let saved = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(ssh::EDIT_PAUSE);
            cx.run_until_parked();
            cx.read_entity(&panel, |_, cx| {
                let disk = Preferences::load(cx.global::<PreferenceStore>(), None);
                assert_eq!(&disk, cx.global::<Preferences>());
                disk
            })
        };
        assert_eq!(saved(cx).default_username, "alice");
        assert_eq!(saved(cx).default_port, 2244);
        click(cx, "ssh-timeout");
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-a backspace"
        } else {
            "ctrl-a backspace"
        });
        assert_eq!(saved(cx).ssh_timing.timeout_secs, 5);
        cx.simulate_input("1");
        assert_eq!(saved(cx).ssh_timing.timeout_secs, 5);
        cx.simulate_input("2");
        assert_eq!(saved(cx).ssh_timing.timeout_secs, 12);
        cx.simulate_input("0");
        assert_eq!(saved(cx).ssh_timing.timeout_secs, 120);
        let snapshot = saved(cx);
        for (id, invalid, valid) in [
            ("ssh-port", "0", "2244"),
            ("ssh-port", "65536", "2244"),
            ("ssh-timeout", "4", "120"),
            ("ssh-timeout", "121", "120"),
            ("ssh-keepalive", "301", "300"),
            ("ssh-keepalive", "-1", "300"),
            ("ssh-timeout", "5.5", "120"),
        ] {
            type_value(cx, id, invalid);
            cx.simulate_keystrokes("tab");
            assert_eq!(saved(cx), snapshot);
            assert!(cx.read_entity(&panel, |s, _| s.settings.ssh_error.is_some()));
            cx.simulate_keystrokes("escape");
            assert_eq!(cx.read_entity(&ws, |s, _| s.dialog), Some(Dialog::Settings));
            type_value(cx, id, valid);
            assert_eq!(saved(cx), snapshot);
            assert!(cx.read_entity(&panel, |s, _| s.settings.ssh_error.is_none()));
        }
        type_value(cx, "ssh-port", "0");
        type_value(cx, "ssh-username", "pending");
        assert!(!cx.simulate_close());
        click(cx, "Terminal");
        assert_eq!(cx.read_entity(&ws, |s, _| s.dialog), Some(Dialog::Settings));
        click(cx, "Close");
        assert_eq!(saved(cx), snapshot);
        assert!(cx.read_entity(&panel, |s, cx| {
            s.settings
                .ssh
                .as_ref()
                .unwrap()
                .username
                .read(cx)
                .value()
                .as_ref()
                == "pending"
        }));
        click(cx, "discard-ssh");
        assert_eq!(saved(cx), snapshot);
        cx.update(|_, cx| cx.set_global(PreferenceStore(Err("Read-only fixture".into()))));
        type_value(cx, "ssh-port", "2245");
        assert!(!cx.simulate_close());
        click(cx, "Close");
        cx.read_entity(&panel, |s, cx| {
            assert!(
                s.settings
                    .ssh_error
                    .as_deref()
                    .unwrap()
                    .contains("Read-only")
            );
            assert_eq!(
                s.settings
                    .ssh
                    .as_ref()
                    .unwrap()
                    .port
                    .read(cx)
                    .value()
                    .as_ref(),
                "2245"
            );
            assert_eq!(*cx.global::<Preferences>(), snapshot);
        });
        cx.update(|_, cx| cx.set_global(PreferenceStore(Ok(dir.path().to_path_buf()))));
        assert_eq!(saved(cx), snapshot);
        click(cx, "ssh-port");
        cx.simulate_keystrokes("tab");
        cx.read_entity(&panel, |_, cx| {
            assert_eq!(cx.global::<Preferences>().default_port, 2245)
        });
        assert_eq!(saved(cx).default_port, 2245);
        type_value(cx, "ssh-port", "2244");
        for (timeout, keepalive) in [(120, 300), (5, 0)] {
            type_value(cx, "ssh-timeout", &timeout.to_string());
            type_value(cx, "ssh-keepalive", &keepalive.to_string());
            assert_eq!(saved(cx).ssh_timing.keepalive_secs, keepalive);
            cx.read_entity(&panel, |s, cx| {
                assert!(s.settings.ssh_error.is_none());
                let saved = Preferences::load(cx.global::<PreferenceStore>(), None);
                assert_eq!(saved.default_port, 2244);
                assert_eq!(saved.default_username, "alice");
                assert_eq!(
                    (
                        saved.ssh_timing.timeout_secs,
                        saved.ssh_timing.keepalive_secs
                    ),
                    (timeout, keepalive)
                );
            });
        }
        cx.simulate_keystrokes("escape");
        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Settings");
        cx.read_entity(&panel, |s, cx| {
            let form = s.settings.ssh.as_ref().unwrap();
            assert_eq!(form.timeout.read(cx).value().as_ref(), "5");
            assert_eq!(form.keepalive.read(cx).value().as_ref(), "0");
        });
    }

    #[gpui::test]
    fn settings_activation_never_reaches_an_open_ssh_shell(cx: &mut TestAppContext) {
        use std::time::{Duration, Instant};
        use vibeshell_native_core::{SshFixture, Target};
        let f = SshFixture::with_prompt(true);
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(PreferenceStore(Ok(dir.path().to_path_buf())));
            cx.set_global(crate::Theme("paper-white".into()));
        });
        let (ws, cx) = cx.add_window_view(|w, cx| {
            w.activate_window();
            Workspace::new(Ok(f.backend.clone()), None, Ok(None), w, cx)
        });
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.launch(
                    f.profile.name.clone(),
                    Target::Saved(f.profile.id.clone()),
                    w,
                    cx,
                )
            })
        });
        let wait = |cx: &mut VisualTestContext, ready: &dyn Fn(&mut VisualTestContext) -> bool| {
            let start = Instant::now();
            while !ready(cx) {
                assert!(
                    start.elapsed() < Duration::from_secs(8),
                    "waiting for loopback SSH echo"
                );
                std::thread::sleep(Duration::from_millis(10));
                cx.executor().advance_clock(Duration::from_millis(32));
                cx.run_until_parked();
            }
        };
        wait(cx, &|cx| cx.debug_bounds("trust-and-connect").is_some());
        click(cx, "trust-and-connect");
        crate::ui_tests::wait_for_ssh(cx);
        let terminal = cx.read_entity(&ws, |s, cx| s.current().unwrap().read(cx).terminal.clone());
        let screen = |cx: &mut VisualTestContext| {
            cx.read_entity(&terminal, |t, _| t.visible_text_for_test())
        };
        wait(cx, &|cx| screen(cx).contains("fixture $"));
        cx.simulate_input("before");
        wait(cx, &|cx| screen(cx).ends_with("before"));
        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Settings");
        click(cx, "Terminal");
        cx.simulate_keystrokes("tab");
        cx.simulate_keystrokes("tab");
        activate(cx, "space");
        cx.simulate_keystrokes("down");
        activate(cx, "enter");
        cx.read_entity(&ws, |s, cx| {
            assert_eq!(s.dialog, Some(Dialog::Settings));
            assert_eq!(cx.global::<Preferences>().font_family, "Fira Code");
        });
        cx.simulate_accessibility_activation();
        use gpui::EntityInputHandler;
        click(cx, "SSH defaults");
        click(cx, "ssh-username");
        cx.simulate_input("fixture");
        scroll_away(cx, "ssh-username");
        cx.simulate_input("xx");
        visible(cx, "ssh-username");
        scroll_away(cx, "ssh-username");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("-paste".into()));
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-v"
        } else {
            "ctrl-v"
        });
        visible(cx, "ssh-username");
        cx.executor().advance_clock(ssh::EDIT_PAUSE);
        cx.run_until_parked();
        let user = cx.read_entity(&ws, |s, cx| {
            s.panels
                .read(cx)
                .settings
                .ssh
                .as_ref()
                .unwrap()
                .username
                .clone()
        });
        scroll_away(cx, "ssh-username");
        cx.update(|w, cx| {
            user.update(cx, |field, cx| {
                assert_eq!(field.value().as_ref(), "fixturexx-paste");
                field.replace_and_mark_text_in_range(None, "zhong", None, w, cx);
            })
        });
        visible(cx, "ssh-username");
        scroll_away(cx, "ssh-username");
        cx.update(|w, cx| {
            user.update(cx, |field, cx| {
                assert!(field.is_composing());
                assert_eq!(
                    cx.global::<Preferences>().default_username,
                    "fixturexx-paste"
                );
                field.replace_text_in_range(None, "中", w, cx);
                assert_eq!(field.value().as_ref(), "fixturexx-paste中");
            })
        });
        visible(cx, "ssh-username");
        click(cx, "folder-patterns");
        scroll_away(cx, "folder-patterns");
        cx.simulate_input("*.fixture");
        visible(cx, "folder-patterns");
        click(cx, "AI prediction");
        click(cx, "prediction-API key");
        scroll_away(cx, "prediction-API key");
        cx.simulate_input("inert-masked-fixture");
        visible(cx, "prediction-API key");
        cx.update(|w, cx| {
            assert!(
                !w.debug_a11y_tree_json()
                    .unwrap()
                    .contains("inert-masked-fixture")
            );
            assert_eq!(
                cx.global::<Preferences>().default_username,
                "fixturexx-paste中"
            );
            assert!(crate::terminal::PredictionSession::active(cx).is_none());
        });
        cx.simulate_keystrokes("escape");
        // The second echo is a round trip barrier on the very same channel.
        cx.simulate_input("after");
        wait(cx, &|cx| screen(cx).ends_with("after"));
        assert!(screen(cx).ends_with("beforeafter"));
    }

    #[gpui::test]
    fn settings_keyboard_follows_the_document_and_keeps_editing_local(cx: &mut TestAppContext) {
        use gpui::Focusable;
        let dir = tempfile::tempdir().unwrap();
        let backend = Backend::open_at(dir.path()).unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(PreferenceStore(Ok(dir.path().to_path_buf())));
            cx.set_global(crate::Theme("paper-white".into()));
            cx.set_global(Preferences {
                language: crate::i18n::Language::En,
                ..Default::default()
            });
        });
        let (workspace, cx) =
            cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx));
        cx.update(|w, _| w.activate_window());
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.run_until_parked();
        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Settings");
        let panel = cx.read_entity(&workspace, |ws, _| ws.panels.clone());
        let focused = |cx: &mut VisualTestContext| cx.update(|w, cx| w.focused(cx).unwrap());
        let in_view = |cx: &mut VisualTestContext, id: &'static str| {
            let bounds = cx.debug_bounds(id).unwrap();
            let view = cx.debug_bounds("settings-scroll").unwrap();
            assert!(
                view.top() <= bounds.top() && view.bottom() >= bounds.bottom(),
                "{id} {bounds:?} {view:?}"
            );
        };
        let mut sequence = vec![focused(cx)];
        for n in 1..=25 {
            cx.simulate_keystrokes("tab");
            let current = focused(cx);
            let (offset, workspace_focus) = cx.update(|w, cx| {
                (
                    panel.read(cx).settings.scroll.offset().y,
                    workspace.read(cx).focus.is_focused(w),
                )
            });
            eprintln!("tab {n} focus={current:?} workspace={workspace_focus} offset={offset:?}");
            assert!(!workspace_focus && !sequence.contains(&current));
            sequence.push(current);
        }
        #[cfg(target_os = "macos")]
        in_view(cx, "settings-cursor");
        cx.read_entity(&panel, |s, _| {
            assert!(s.settings.scroll.offset().y < px(0.));
            assert!(
                s.settings.network.is_none()
                    && s.settings.prediction.is_none()
                    && s.settings.folders.is_some()
            );
            assert!(s.settings.section == Section::Overview);
        });
        for previous in sequence[1..25].iter().rev() {
            cx.simulate_keystrokes("shift-tab");
            assert_eq!(&focused(cx), previous);
        }
        // Back, Appearance, Terminal follow the native window controls.
        #[cfg(target_os = "macos")]
        let more = 5;
        #[cfg(not(target_os = "macos"))]
        let more = if cx.debug_bounds("toolbar-Minimize").is_some() {
            5
        } else {
            2
        };
        for _ in 0..more {
            cx.simulate_keystrokes("tab");
        }
        in_view(cx, "Terminal");
        activate(cx, "enter");
        in_view(cx, "Font size");
        assert!(cx.debug_bounds("Appearance").unwrap().bottom() < px(0.));
        cx.simulate_keystrokes("tab");
        let slider = focused(cx);
        assert!(cx.read_entity(&panel, |s, _| {
            s.settings
                .sliders
                .iter()
                .any(|c| c.scale == Scale::Size && c.focus == slider)
        }));
        cx.simulate_keystrokes("right");
        cx.read_entity(&panel, |_, cx| {
            assert_eq!(cx.global::<Preferences>().font_size, 15.)
        });
        cx.simulate_keystrokes("tab");
        let font = focused(cx);
        activate(cx, "space");
        assert!(cx.read_entity(&panel, |s, _| s.settings.choices.is_some()));
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(focused(cx), slider);
        assert!(cx.read_entity(&panel, |s, _| s.settings.choices.is_none()));
        cx.simulate_keystrokes("tab");
        assert_eq!(focused(cx), font);
        activate(cx, "enter");
        cx.simulate_keystrokes("tab");
        assert_ne!(focused(cx), font);
        assert!(cx.read_entity(&panel, |s, _| s.settings.choices.is_none()));
        cx.simulate_keystrokes("shift-tab");
        activate(cx, "space");
        cx.simulate_keystrokes("down");
        activate(cx, "enter");
        cx.read_entity(&panel, |s, cx| {
            assert!(s.settings.choices.is_none());
            assert_eq!(cx.global::<Preferences>().font_family, "Fira Code");
        });
        // Reverse through the document to SSH Defaults, without a pointer.
        let ssh_nav = sequence[more + 2].clone();
        for _ in 0..25 {
            if focused(cx) == ssh_nav {
                break;
            }
            cx.simulate_keystrokes("shift-tab");
        }
        assert_eq!(focused(cx), ssh_nav);
        activate(cx, "enter");
        let ssh::Form {
            username: user,
            port,
            timeout,
            keepalive,
            ..
        } = cx.read_entity(&panel, |p, _| p.settings.ssh.clone().unwrap());
        cx.simulate_keystrokes("tab");
        cx.update(|w, cx| assert!(port.focus_handle(cx).is_focused(w)));
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        });
        cx.simulate_input("2244");
        cx.simulate_keystrokes("tab");
        cx.update(|w, cx| assert!(timeout.focus_handle(cx).is_focused(w)));
        cx.simulate_keystrokes("tab");
        cx.update(|w, cx| assert!(keepalive.focus_handle(cx).is_focused(w)));
        cx.simulate_keystrokes("tab");
        cx.update(|w, cx| assert!(user.focus_handle(cx).is_focused(w)));
        cx.simulate_input("alice test");
        assert!(cx.debug_bounds("save-ssh").is_none());
        cx.simulate_keystrokes("tab");
        in_view(cx, "folder-ignore-off");
        let ignore = focused(cx);
        cx.simulate_keystrokes("shift-tab");
        cx.update(|w, cx| assert!(user.focus_handle(cx).is_focused(w)));
        cx.simulate_keystrokes("tab");
        assert_eq!(focused(cx), ignore);
        scroll_away(cx, "folder-ignore-off");
        activate(cx, "enter");
        in_view(cx, "folder-ignore-off");
        assert!(backend.upload_rules().unwrap().respect_gitignore);
        activate(cx, "space");
        assert!(!backend.upload_rules().unwrap().respect_gitignore);
        cx.simulate_keystrokes("tab");
        in_view(cx, "folder-patterns");
        cx.read_entity(&panel, |_, cx| {
            let saved = Preferences::load(cx.global::<PreferenceStore>(), None);
            assert_eq!(saved.default_port, 2244);
            assert_eq!(saved.default_username, "alice test");
        });
        cx.simulate_keystrokes("escape");
        cx.update(|w, cx| {
            assert!(workspace.read(cx).dialog.is_none() && workspace.read(cx).focus.is_focused(w))
        });
        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Settings");
        in_view(cx, "folder-patterns");
        for _ in 0..more - 1 {
            cx.simulate_keystrokes("tab");
        }
        activate(cx, "space");
        cx.update(|w, cx| {
            assert!(workspace.read(cx).dialog.is_none() && workspace.read(cx).focus.is_focused(w))
        });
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
            assert_eq!(
                cx.read_entity(&panel, |p, _| p.settings.hosts.count),
                Some(1)
            );
            click(cx, "Security");
            click(cx, "manage-hosts");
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
            click(cx, "manage-hosts");
            click(cx, "forget-host-0");
            click(cx, "forget-host-confirm");
            assert!(backend.trusted_hosts().unwrap().is_empty());
            assert_eq!(
                cx.read_entity(&panel, |p, _| p.settings.hosts.count),
                Some(0)
            );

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
        cx.simulate_accessibility_activation();
        cx.run_until_parked();
        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Settings");
        let panel = cx.read_entity(&workspace, |view, _| {
            assert_eq!(view.dialog, Some(Dialog::Settings));
            view.panels.clone()
        });
        assert!(cx.debug_bounds("workspace-tabs").is_none());
        click(cx, "Follow system");
        click(cx, "warm-ivory");
        click(cx, "cyan-black");
        click(cx, "Night mode");
        cx.read_entity(&panel, |_, cx| {
            let prefs = Preferences::load(cx.global::<PreferenceStore>(), None);
            assert_eq!(prefs.light_theme, "warm-ivory");
            assert_eq!(prefs.dark_theme, "cyan-black");
            assert!(!prefs.follow_system);
            assert_eq!(cx.global::<crate::Theme>().0, "cyan-black");
        });
        click(cx, "paper-white");
        let scroll = |cx: &mut VisualTestContext| {
            cx.simulate_event(gpui::ScrollEvent {
                position: gpui::point(px(300.), px(400.)),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-270.))),
                ..Default::default()
            });
            cx.run_until_parked();
        };
        scroll(cx);
        click(cx, "settings-language");
        click(cx, "简体中文");
        cx.read_entity(&panel, |_, cx| {
            assert_eq!(tr(cx, "Local Shell"), "本地终端");
            assert_eq!(tr(cx, "SSH"), "SSH");
            assert_eq!(
                Preferences::load(cx.global::<PreferenceStore>(), None).language,
                crate::i18n::Language::Zh
            );
        });
        click(cx, "About");
        cx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("检查 GPUI 签名更新"));
        });
        click(cx, "check-updates");
        cx.read_entity(&panel, |p, cx| {
            assert!(!p.settings.updater_checked);
            assert_eq!(
                p.settings.updater_error.as_deref(),
                Some(tr(
                    cx,
                    "The signed updater is unavailable without a native backend."
                ))
            );
        });
        click(cx, "Appearance");
        scroll(cx);
        click(cx, "settings-language");
        click(cx, "English");
        cx.read_entity(&panel, |_, cx| {
            assert_eq!(tr(cx, "Local Shell"), "Local Shell")
        });
        click(cx, "Opaque");
        click(cx, "Window material opacity");
        click(cx, "Terminal background opacity");
        click(cx, "Terminal");
        click(cx, "Font size");
        click(cx, "settings-font");
        cx.simulate_keystrokes("down escape");
        cx.run_until_parked();
        cx.read_entity(&panel, |s, cx| {
            assert!(s.settings.choices.is_none());
            assert_eq!(cx.global::<Preferences>().font_family, "JetBrains Mono");
        });
        click(cx, "settings-font");
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        cx.read_entity(&panel, |_, cx| {
            assert_eq!(cx.global::<Preferences>().font_family, "Fira Code");
        });
        click(cx, "settings-font");
        cx.simulate_keystrokes("shift-tab");
        cx.update(|w, cx| {
            let s = panel.read(cx);
            assert!(s.settings.choices.is_none());
            assert!(
                s.settings
                    .sliders
                    .iter()
                    .any(|c| c.scale == Scale::Size && c.focus.is_focused(w))
            );
        });
        click(cx, "settings-font");
        scroll(cx);
        assert!(cx.read_entity(&panel, |s, _| s.settings.choices.is_none()));
        click(cx, "settings-cursor");
        click(cx, "Bar");
        click(cx, "Steady");
        scroll(cx);
        click(cx, "Off");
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
        let ssh::Form { username, port, .. } =
            cx.read_entity(&panel, |this, _| this.settings.ssh.clone().unwrap());
        cx.update(|window, cx| {
            username.update(cx, |field, cx| field.set_value("fixture", window, cx));
            port.update(cx, |field, cx| field.set_value("65536", window, cx));
        });
        click(cx, "Close");
        cx.read_entity(&panel, |this, cx| {
            assert!(this.settings.ssh_error.is_some());
            assert_eq!(cx.global::<Preferences>().default_port, 22);
        });
        cx.update(|window, cx| port.update(cx, |field, cx| field.set_value("2222", window, cx)));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.read_entity(&workspace, |view, _| assert_eq!(view.dialog, None));
        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Settings");
        click(cx, "reset-settings");
        click(cx, "reset-cancel");
        cx.read_entity(&panel, |_, cx| {
            let loaded = Preferences::load(cx.global::<PreferenceStore>(), None);
            assert!(!loaded.suggestions);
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
        scroll(cx);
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
