//! A restored tab is a bookmark, not a runner. Only a fresh choice can
//! mount the action list; the normal per-action review still follows.
use super::super::Target as PluginTarget;
use super::{PluginKey, PluginPage, PluginView, Plugins};
use crate::{
    Session, Workspace, button,
    i18n::tr,
    icon,
    layout::PageId,
    snapshot::{SavedPlugin, SavedTab, Snapshot},
    theme::Palette,
};
use gpui::{App, Context, Div, Entity, FontWeight, div, prelude::*, px};
use vibeshell_native_core::{
    Backend, Target,
    plugins::{PluginRecord, PluginSessionType},
};

const NO_PLUGIN: &str =
    "This plugin is missing, disabled or has changed. Open it again from Plugins.";
const NO_SESSION: &str =
    "The original terminal is unavailable. Open the plugin from a connected terminal.";

impl PluginKey {
    fn session(&self, root: &Workspace, cx: &App) -> Option<Entity<Session>> {
        let (page, weak) = self.origin.as_ref()?;
        let tab = root
            .session_tabs(cx)
            .find(|tab| tab.id == *page && tab.session.entity_id() == weak.entity_id())?;
        let session = tab.session.read(cx);
        if session.ended
            || session.temporary_login
            || session.attachment
            || session.container.is_some()
            || (session.target != Target::Local && session.reviewed_profile().is_none())
        {
            return None;
        }
        Some(tab.session.clone())
    }
}

impl PluginPage {
    pub(crate) fn saved(&self, id: PageId, root: &Workspace, cx: &App) -> SavedTab {
        let origin = self
            .key
            .origin
            .as_ref()
            .filter(|_| self.key.session(root, cx).is_some())
            .map(|(page, _)| *page);
        SavedTab {
            id,
            local_file: None,
            remote_file: None,
            profile_id: None,
            route_revision: None,
            plugin: Some(SavedPlugin {
                id: self.key.manifest.clone(),
                revision: self.revision,
                origin,
            }),
        }
    }

    fn runner_for_restore(
        &self,
        root: &Workspace,
        cx: &mut Context<Workspace>,
    ) -> Result<PluginView, &'static str> {
        let origin = self.key.session(root, cx).ok_or(NO_SESSION)?;
        let session = origin.read(cx);
        let backend = root.backend.as_ref().map_err(|_| NO_PLUGIN)?;
        let local = session.target == Target::Local;
        let kind = if local {
            PluginSessionType::Local
        } else {
            PluginSessionType::Ssh
        };
        let profile = session.reviewed_profile();
        if let Some(profile) = profile {
            backend
                .check_plugin_route(profile)
                .map_err(|_| "The original SSH route changed.")?;
        }
        let record = backend
            .plugins()
            .map_err(|_| NO_PLUGIN)?
            .into_iter()
            .find(|r| {
                r.manifest.id == self.key.manifest
                    && available(r, self.revision)
                    && r.manifest.session_types.contains(&kind)
            })
            .ok_or(NO_PLUGIN)?;
        let runner = Plugins {
            standalone: true,
            host: Some(backend.clone()),
            target: Some(PluginTarget {
                id: session.connected.clone().ok_or(NO_SESSION)?,
                local,
                title: session.title.clone(),
            }),
            restored_profile: profile.cloned(),
            records: vec![record],
            selected: Some(0),
            ..Default::default()
        };
        Ok(Self::runner(&origin, runner, cx))
    }
}

fn available(record: &PluginRecord, revision: [u8; 32]) -> bool {
    record.installed
        && record.enabled
        && record
            .manifest
            .permissions
            .iter()
            .all(|p| record.granted_permissions.contains(p))
        && Backend::matches_plugin_revision(record, revision)
}

impl Workspace {
    pub(crate) fn install_plugin_pages(&mut self, saved: &Snapshot, cx: &mut Context<Self>) {
        let mut plugins = saved
            .all_tabs()
            .filter_map(|t| Some((t.id, t.plugin.as_ref()?)))
            .peekable();
        if plugins.peek().is_none() {
            return;
        }
        // The catalog is local metadata only. Failure must not drop the tab
        // or abort the restoration of unrelated windows.
        let catalog = self
            .backend
            .as_ref()
            .ok()
            .and_then(|b| b.plugins().ok())
            .unwrap_or_default();
        for (id, plugin) in plugins {
            let source = self.tabs.iter().find(|t| Some(t.id) == plugin.origin);
            let key = PluginKey {
                origin: source.map(|t| (t.id, t.session.downgrade())),
                manifest: plugin.id.clone(),
            };
            let record = catalog
                .iter()
                .find(|r| r.manifest.id == plugin.id && available(r, plugin.revision));
            let name = record.map_or(&plugin.id, |r| &r.manifest.name);
            let view = if source.is_none() {
                PluginView::Unavailable(NO_SESSION)
            } else if record.is_none() {
                PluginView::Unavailable(NO_PLUGIN)
            } else {
                PluginView::Paused(None)
            };
            self.receive_plugin(
                id,
                PluginPage {
                    key,
                    name: name.clone(),
                    glyph: icon::plugin(&plugin.id, record.map_or("", |r| &r.manifest.icon)),
                    view,
                    revision: record.map_or(plugin.revision, Backend::plugin_revision),
                },
                cx,
            );
        }
    }

    pub(crate) fn receive_plugin(
        &mut self,
        id: PageId,
        mut page: PluginPage,
        cx: &mut Context<Self>,
    ) {
        if let PluginView::Paused(observer) = &mut page.view {
            // Replace the previous workspace's observer when either page moves.
            *observer = page
                .key
                .origin
                .as_ref()
                .and_then(|(_, session)| session.upgrade())
                .map(|session| cx.observe(&session, |_, _, cx| cx.notify()));
        }
        self.plugin_pages.insert(id, page);
    }

    fn choose_plugin_action(&mut self, id: PageId, key: &PluginKey, cx: &mut Context<Self>) {
        if self.active != Some(id) || self.dialog.is_some() || self.opening.is_some() {
            return;
        }
        let Some(page) = self.plugin_pages.get(&id) else {
            return;
        };
        if &page.key != key || !matches!(page.view, PluginView::Paused(_)) {
            return;
        }
        let view = page
            .runner_for_restore(self, cx)
            .unwrap_or_else(PluginView::Unavailable);
        self.plugin_pages.get_mut(&id).unwrap().view = view;
        cx.notify();
    }

    pub(crate) fn paused_plugin(
        &self,
        id: PageId,
        page: &PluginPage,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let origin = page.key.session(self, cx);
        let title = page.title(cx);
        let (message, action) =
            match (&page.view, origin) {
                (PluginView::Unavailable(reason), _) => (*reason, None),
                (_, None) => (NO_SESSION, None),
                (_, Some(session)) if session.read(cx).connected.is_none() => {
                    let origin_id = page.key.origin.as_ref().unwrap().0;
                    let entity = session.entity_id();
                    (
                        "Finish connecting in the original terminal first.",
                        Some(
                            button(cx, "Show terminal", p, true)
                                .debug_selector(move || format!("plugin-terminal-{id}"))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.show_session_page(origin_id, entity, w, cx)
                                })),
                        ),
                    )
                }
                _ => {
                    let key = page.key.clone();
                    (
                        "Actions and monitoring are off.",
                        Some(
                            button(cx, "Choose an action", p, true)
                                .debug_selector(move || format!("plugin-choose-{id}"))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.choose_plugin_action(id, &key, cx)
                                })),
                        ),
                    )
                }
            };
        let action = action.unwrap_or_else(|| {
            button(cx, "Close plugin", p, false)
                .debug_selector(move || format!("plugin-dismiss-{id}"))
                .on_click(cx.listener(move |s, _, w, cx| s.ask_close(id, w, cx)))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(crate::material::current(cx).panel(p))
            .text_color(p.fg)
            .text_size(px(13.))
            .child(
                div()
                    .id(("plugin-paused", id))
                    .debug_selector(move || format!("plugin-paused-{id}"))
                    .aria_label(title.clone())
                    .aria_description(tr(cx, message))
                    .w_full()
                    .max_w(px(372.))
                    .max_h_full()
                    .overflow_y_scroll()
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .child(icon::icon(icon::PLUGINS, 26., p.accent))
                    .child(
                        div()
                            .flex_none()
                            .max_w_full()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w_full()
                            .text_center()
                            .text_color(p.fg_dark)
                            .child(tr(cx, message)),
                    )
                    .child(action),
            )
    }
}
