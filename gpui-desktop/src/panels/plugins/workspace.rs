//! A plugin page owns only its controls. Its connection belongs to the
//! original Session, including when either page moves to another window.
use super::{Panels, Plugins};
use crate::{
    DetachedPage, Session, Theme, Workspace, i18n::tr, layout::PageId, panels::Page,
    workspace::single,
};
use gpui::{Context, Entity, WeakEntity, Window, prelude::*};
use vibeshell_native_core::Backend;

mod restore;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PluginKey {
    origin: Option<(PageId, WeakEntity<Session>)>,
    manifest: String,
}

pub(crate) struct PluginPage {
    pub(crate) key: PluginKey,
    revision: [u8; 32],
    view: PluginView,
    name: String,
    pub(crate) glyph: &'static str,
}

enum PluginView {
    Paused(Option<gpui::Subscription>),
    Unavailable(&'static str),
    Open(Entity<Panels>),
}

impl PluginPage {
    pub(crate) fn origin(&self) -> Option<gpui::EntityId> {
        self.key.origin.as_ref()?.1.upgrade().map(|s| s.entity_id())
    }

    pub(crate) fn title(&self, cx: &gpui::App) -> String {
        let name = crate::i18n::plugin_name(cx, &self.key.manifest, &self.name);
        let Some(origin) = self.key.origin.as_ref().and_then(|(_, s)| s.upgrade()) else {
            return name.to_owned();
        };
        let session = origin.read(cx);
        let label = if session.target == vibeshell_native_core::Target::Local
            && session.title == "Local Shell"
        {
            tr(cx, "Local Shell")
        } else {
            &session.title
        };
        format!("{name} · {label}")
    }

    pub(crate) fn panel(&self) -> Option<&Entity<Panels>> {
        match &self.view {
            PluginView::Open(panel) => Some(panel),
            _ => None,
        }
    }

    fn runner(
        origin: &Entity<Session>,
        runner: Plugins,
        cx: &mut Context<Workspace>,
    ) -> PluginView {
        PluginView::Open(cx.new(|cx| {
            let mut p = Panels::new(cx);
            p.plugins = runner;
            p.page = Page::Plugins;
            p.theme = cx.global::<Theme>().0.clone();
            // Neither observer keeps the PTY alive. A reconnect, even to the
            // same host, must never inherit this page's command authority.
            cx.observe(origin, |p, origin, cx| {
                let session = origin.read(cx);
                if session.ended
                    || session.connected.as_ref() != p.plugins.target.as_ref().map(|t| &t.id)
                {
                    p.plugin_disconnected(cx);
                }
            })
            .detach();
            cx.observe_release(origin, |p, _, cx| p.plugin_disconnected(cx))
                .detach();
            p
        }))
    }
}

impl Panels {
    pub(super) fn tab_key(&self) -> Option<(String, String)> {
        let s = &self.plugins;
        let record = s.record()?;
        if self.page != Page::Plugins
            || s.standalone
            || !self.can_run(record)
            || s.busy.is_some()
            || s.prompt.is_some()
            || s.monitor.is_some()
            || s.preferences.is_some()
            || s.db_profiles.open
        {
            return None;
        }
        Some((s.target.as_ref()?.id.clone(), record.manifest.id.clone()))
    }

    pub(super) fn open_plugin_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.tab_key() else { return };
        let panel = cx.entity();
        window.defer(cx, move |window, cx| {
            if let Some(root) = window.root::<Workspace>().flatten() {
                root.update(cx, |s, cx| s.pin_plugin(panel, key, window, cx));
            }
        });
    }

    fn take_runner(&mut self) -> Plugins {
        let s = &mut self.plugins;
        // Move only the selected action and its typed inputs, not the
        // marketplace, a review, a timer or a database credential editor.
        let runner = Plugins {
            standalone: true,
            generation: s.generation,
            host: s.host.clone(),
            target: s.target.take(),
            restored_profile: s.restored_profile.take(),
            records: vec![s.record().expect("validated selection").clone()],
            selected: Some(0),
            action: s.action.take(),
            fields: std::mem::take(&mut s.fields),
            dashboard: std::mem::take(&mut s.dashboard),
            result: s.result.take(),
            snapshot: s.snapshot.take(),
            ..Default::default()
        };
        s.select(None);
        runner
    }
}

impl Workspace {
    fn pin_plugin(
        &mut self,
        panel: Entity<Panels>,
        selection: (String, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(origin_id), Some(origin)) = (self.active, self.current().cloned()) else {
            return;
        };
        let source = origin.read(cx);
        let source_dock = self
            .session_dock
            .as_mut()
            .filter(|d| d.page == origin_id && d.panel == panel);
        if self.owner.is_some()
            || self.dialog.is_some()
            || self.opening.is_some()
            || source.ended
            || source.connected.as_ref() != Some(&selection.0)
            || (source_dock.is_none()
                && (source.panel != Some(Page::Plugins) || source.panels != panel))
            || panel.read(cx).tab_key().as_ref() != Some(&selection)
        {
            return;
        }
        let key = PluginKey {
            origin: Some((origin_id, origin.downgrade())),
            manifest: selection.1,
        };
        if let Some((&id, _)) = self.plugin_pages.iter().find(|(_, p)| p.key == key) {
            self.activate(id, window, cx);
            return;
        }
        if self
            .detached
            .values()
            .any(|p| matches!(p, DetachedPage::Plugin(k) if *k == key))
        {
            self.notice = Some(tr(cx, "This plugin is already open in a separate window.").into());
            cx.notify();
            return;
        }

        if self.plugin_pages.len()
            + self
                .detached
                .values()
                .filter(|p| matches!(p, DetachedPage::Plugin(_)))
                .count()
            >= crate::snapshot::MAX_PLUGINS
        {
            self.notice = Some(tr(cx, "Close a plugin tab before opening another.").into());
            cx.notify();
            return;
        }
        let record = panel
            .read(cx)
            .plugins
            .record()
            .expect("validated selection");
        let revision = Backend::plugin_revision(record);
        let name = record.manifest.name.clone();
        let glyph = crate::icon::plugin(&record.manifest.id, &record.manifest.icon);
        let runner = panel.update(cx, |p, _| p.take_runner());
        if let Some(dock) = source_dock {
            dock.return_plugin = Some(key.manifest.clone());
        } else {
            origin.update(cx, |s, cx| {
                s.panel = None;
                cx.notify();
            });
        }
        let view = PluginPage::runner(&origin, runner, cx);
        let id = self.allocate_page();
        self.plugin_pages.insert(
            id,
            PluginPage {
                key,
                revision,
                view,
                name,
                glyph,
            },
        );
        self.page_order.push(id);
        self.groups.push(single(id));
        self.activate(id, window, cx);
    }

    pub(crate) fn take_plugin(&mut self, id: PageId, cx: &mut Context<Self>) -> Option<PluginPage> {
        let page = self.plugin_pages.remove(&id)?;
        if let Some(panel) = page.panel() {
            panel.update(cx, |p, cx| p.suspend_plugins_for_handoff(cx));
        }
        self.page_order.retain(|page| *page != id);
        let sibling = self.remove_from_group(id);
        if self.active == Some(id) {
            self.active = sibling.or_else(|| self.page_order.last().copied());
        }
        Some(page)
    }

    // Closing a tab is different from closing its native window (Return).
    // Release only this child's reservation; leave siblings and the PTY alone.
    pub(crate) fn close_plugin(&mut self, id: PageId, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.page_order.len() == 1 && self.detached_window_id.is_some();
        if let Some(window_id) = self.detached_window_id
            && let Some(parent) = self.parent_workspace().and_then(WeakEntity::upgrade)
        {
            let source = cx.entity_id();
            let key = &self.plugin_pages[&id].key;
            if !parent.update(cx, |s, cx| {
                if s.detached_windows
                    .get(&window_id)
                    .map(|child| child.entity_id())
                    != Some(source)
                    || !matches!(s.detached.get(&id), Some(DetachedPage::Plugin(k)) if k == key)
                {
                    return false;
                }
                s.detached.remove(&id);
                if last {
                    s.detached_windows.remove(&window_id);
                    s.changed(cx);
                }
                true
            }) {
                return;
            }
        }
        self.take_plugin(id, cx);
        if last {
            window.remove_window();
        } else {
            self.reveal_active();
            self.refocus(window, cx);
            self.changed(cx);
        }
    }
}
