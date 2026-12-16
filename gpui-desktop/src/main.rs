#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod chrome;
mod docking;
mod documents;
mod icon;
mod launcher;
mod layout;
mod material;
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
    App, Div, Entity, FocusHandle, Global, Role, Stateful, Subscription, Task, WeakEntity, div,
    prelude::*, px,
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
    Drafts,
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
    documents: documents::Documents,
    tab_scroll: gpui::ScrollHandle,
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

fn apply_appearance(appearance: gpui::WindowAppearance, cx: &mut App) {
    let name = cx
        .global::<terminal::Preferences>()
        .effective_theme(appearance)
        .to_owned();
    if cx.try_global::<Theme>().is_none_or(|theme| theme.0 != name) {
        panels::input_colors(&name, cx);
        cx.set_global(Theme(name));
    }
}

fn main() {
    #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
    documents::pdf_worker::run_if_requested();
    application().run(|cx: &mut App| {
        panels::init(cx);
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
        let store = terminal::PreferenceStore(snapshot::data_dir());
        let legacy_theme = snapshot
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map(|s| s.theme.as_str());
        cx.set_global(terminal::Preferences::load(&store, legacy_theme));
        cx.set_global(store);
        apply_appearance(cx.window_appearance(), cx);
        let open = cx.open_window(chrome::options(cx), move |window, cx| {
            cx.activate(true);
            cx.new(|cx| {
                let mut workspace = Workspace::new(backend, None, snapshot, window, cx);
                if let Ok(cwd) = std::env::current_dir() {
                    workspace.queue_documents(&cwd, std::env::args_os().skip(1), window, cx);
                }
                workspace
            })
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
