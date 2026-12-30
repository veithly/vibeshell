#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod agent_services;
mod chrome;
mod coding_agent;
mod containers;
mod docking;
mod documents;
mod i18n;
mod icon;
mod launcher;
mod layout;
mod material;
mod migration;
mod native;
mod panels;
mod session;
mod sign_in;
mod snapshot;
mod terminal;
pub mod theme;
mod workspace;

#[cfg(all(test, feature = "ui-tests"))]
mod ui_tests;
#[cfg(all(test, feature = "ui-tests"))]
mod visual_tests;
#[cfg(all(test, feature = "ui-tests"))]
mod window_tests;

use crate::i18n::tr;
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
use snapshot::{DetachedWindow, Snapshot, WindowGeometry};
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
    SignIn,
    Settings,
    Services,
    Containers,
    CodingAgent,
    Migration,
    Restore,
    Close(PageId),
    Quit,
    SaveFailed,
}

enum DetachedPage {
    Session,
    Bookmark,
    Document(documents::Reservation),
    Plugin(panels::PluginKey),
}

struct Workspace {
    focus: FocusHandle,
    window_drag: chrome::WindowDrag,
    chrome_menu: Option<chrome::Menu>,
    menu_generation: usize,
    session_dock: Option<panels::SessionDock>,
    last_dock_plugin: Option<String>,
    more_focus: FocusHandle,
    // A local document has no connection of its own. Remember the explicit
    // selection, not a tab index or a saved profile shared by several PTYs.
    last_terminal: Option<gpui::EntityId>,
    backend: Result<Backend, String>,
    services: agent_services::Services,
    containers: Option<containers::Picker>,
    coding_agent: Option<coding_agent::Picker>,
    sign_in: Option<sign_in::SignIn>,
    migration: migration::Migration,
    panels: Entity<Panels>,
    search: Entity<InputState>,
    profiles: Vec<vibeshell_native_core::Profile>,
    profile_tags: vibeshell_native_core::LauncherTags,
    launcher: launcher::Launcher,
    home_tint: Option<(gpui::Rgba, std::sync::Arc<gpui::RenderImage>)>,
    grid: bool,
    ssh: bool,
    dialog: Option<Dialog>,
    notice: Option<String>,
    // Visual order is independent of session ownership and split topology.
    page_order: Vec<PageId>,
    tabs: Vec<Tab>,
    documents: documents::Documents,
    plugin_pages: BTreeMap<PageId, panels::PluginPage>,
    tab_scroll: gpui::ScrollHandle,
    active: Option<PageId>,
    groups: Vec<Layout>,
    next_id: PageId,
    dock: docking::Dock,
    owner: Option<WeakEntity<Workspace>>,
    detached: BTreeMap<PageId, DetachedPage>,
    // Until the receiver acknowledges its first frame the pages still belong
    // to this workspace. After that, read the live child, not a layout cache.
    opening_windows: BTreeMap<u64, DetachedWindow>,
    detached_windows: BTreeMap<u64, WeakEntity<Workspace>>,
    detached_window_id: Option<u64>,
    geometry: Option<WindowGeometry>,
    window_handle: gpui::AnyWindowHandle,
    opening: Option<PageId>,
    restore: Option<Snapshot>,
    save_task: Option<Task<()>>,
}

fn button(cx: &gpui::App, label: &'static str, p: Palette, primary: bool) -> Stateful<Div> {
    div()
        .id(label)
        .aria_label(tr(cx, label))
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
        .child(tr(cx, label))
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
    #[cfg(all(target_os = "macos", feature = "media-qa", debug_assertions))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--verify-mp4")) {
        Workspace::verify_mp4();
        return;
    }
    #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
    documents::pdf_worker::run_if_requested();
    let app = application();
    // AppKit can deliver the first open event before didFinishLaunching.
    let (on_open, incoming) = native::file_events();
    app.on_open_urls(on_open);
    app.run(move |cx: &mut App| {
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
        let store = terminal::PreferenceStore(
            backend
                .as_ref()
                .map(|b| b.profile_path().to_owned())
                .map_err(Clone::clone),
        );
        let snapshot = store
            .0
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|dir| snapshot::load_from(dir, backend.as_ref().ok()));
        let legacy_theme = snapshot
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map(|s| s.theme.as_str());
        cx.set_global(terminal::Preferences::load(&store, legacy_theme));
        cx.set_global(store);
        native::init_menus(cx);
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
        cx.spawn(async move |cx| match open.await {
            Ok(main) => native::receive_files(main, incoming, cx).await,
            Err(error) => {
                eprintln!("VibeShell could not open a window: {error}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}
