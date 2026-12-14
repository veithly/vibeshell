#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod chrome;
mod docking;
mod icon;
mod launcher;
mod layout;
mod panels;
mod session;
mod snapshot;
mod terminal;
pub mod theme;
mod workspace;

#[cfg(all(test, feature = "ui-tests"))]
mod ui_tests;
#[cfg(all(test, feature = "ui-tests"))]
mod visual_tests;

use gpui::{
    App, Context, Div, Entity, FocusHandle, Global, Role, Stateful, Subscription, Task, WeakEntity,
    Window, div, prelude::*, px,
};
use gpui_base::input::InputState;
use gpui_platform::application;
use std::collections::BTreeMap;
use vibeshell_native_core::Backend;

use layout::{Layout, PageId};
use panels::Panels;
use session::Session;
use snapshot::{SavedTab, Snapshot};
use theme::Palette;

struct Theme(String);
impl Global for Theme {}

struct Tab {
    id: PageId,
    session: Entity<Session>,
    _observation: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dialog {
    Launcher,
    AddProfile,
    Settings,
    Restore,
    Close(PageId),
    Quit,
    SaveFailed,
}

struct Workspace {
    focus: FocusHandle,
    window_drag: chrome::WindowDrag,
    backend: Result<Backend, String>,
    panels: Entity<Panels>,
    search: Entity<InputState>,
    profiles: Vec<vibeshell_native_core::Profile>,
    grid: bool,
    ssh: bool,
    dialog: Option<Dialog>,
    notice: Option<String>,
    tabs: Vec<Tab>,
    active: Option<PageId>,
    groups: Vec<Layout>,
    next_id: PageId,
    dock: docking::Dock,
    owner: Option<WeakEntity<Workspace>>,
    detached: BTreeMap<PageId, SavedTab>,
    opening: Option<PageId>,
    restore: Option<Snapshot>,
    save_task: Option<Task<()>>,
}

fn button(label: &'static str, p: Palette, primary: bool) -> Stateful<Div> {
    div()
        .id(label)
        .aria_label(label)
        .role(Role::Button)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(32.))
        .px(px(12.))
        .rounded_md()
        .text_size(px(13.))
        .cursor_pointer()
        .bg(if primary { p.accent } else { p.bg_dark })
        .text_color(if primary { p.on_accent } else { p.fg })
        .hover(move |s| {
            if primary {
                s.opacity(0.85)
            } else {
                s.bg(p.bg_hl)
            }
        })
        .child(label)
}

fn configure_panel(panels: &Entity<Panels>, cx: &mut App) {
    let settings = cx.global::<terminal::Preferences>().clone();
    panels.update(cx, |panel, cx| {
        panel.set_terminal_settings(
            &settings.font_family,
            settings.font_size,
            &settings.cursor_style,
            settings.scrollback,
            cx,
        )
    });
}

fn preferences(event: &panels::PanelEvent, cx: &mut App) -> Option<String> {
    let panels::PanelEvent::TerminalSettings {
        font_family,
        font_size,
        cursor_style,
        scrollback,
    } = event
    else {
        return None;
    };
    let settings = terminal::Preferences {
        font_family: font_family.clone(),
        font_size: *font_size,
        cursor_style: cursor_style.clone(),
        scrollback: *scrollback,
    };
    let error = settings.save().err();
    cx.set_global(settings);
    error.map(|e| format!("Could not save terminal preferences: {e}"))
}

fn main() {
    application().run(|cx: &mut App| {
        panels::init(cx);
        cx.set_global(terminal::Preferences::load());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        // The experimental desktop must not migrate the production Tauri
        // profile or restore a connection without an explicit user action.
        let backend = Backend::open();
        let snapshot = snapshot::load();
        let name = snapshot
            .as_ref()
            .ok()
            .and_then(|s| s.as_ref())
            .map(|s| s.theme.clone())
            .unwrap_or_else(|| "paper-white".to_owned());
        cx.set_global(Theme(name));
        let open = cx.open_window(chrome::options(cx), move |window, cx| {
            cx.activate(true);
            cx.new(|cx| Workspace::new(backend, None, snapshot, window, cx))
        });
        cx.spawn(async move |cx| {
            if let Err(error) = open.await {
                eprintln!("VibeShell could not open a window: {error}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}
