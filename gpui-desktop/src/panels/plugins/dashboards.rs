//! The native dashboards consume reviewed built-in results. A row can open a
//! pre-filled form, never an approval or a shell. The unmodified result stays
//! available via the raw runner, including when an unfamiliar format arrives.
mod grid;
mod parse;

use super::{
    Panels, PluginEntry, PluginRecord, PluginSource, button, chip, field, input, row, stack,
};
use crate::i18n::tr;
use crate::theme::Palette;
use gpui::{Context, Div, Entity, FontWeight, Window, div, prelude::*, px};
use gpui_base::input::{InputEvent, InputState};
use vibeshell_native_core::plugins::PluginExecutionResult;

const PAGE: usize = 20;
const LIMIT: usize = 2_000;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tone {
    #[default]
    Plain,
    Good,
    Caution,
    Error,
}

struct Destination {
    action: &'static str,
    label: &'static str,
    values: Vec<(&'static str, String)>,
}

struct Item {
    title: String,
    detail: String,
    tone: Tone,
    usage: Option<u32>,
    next: Option<Destination>,
}

impl Item {
    fn new(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            detail: detail.into(),
            tone: Tone::Plain,
            usage: None,
            next: None,
        }
    }

    fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    fn form(
        mut self,
        action: &'static str,
        label: &'static str,
        fields: &[(&'static str, &str)],
    ) -> Self {
        // Only unambiguous identifiers, not free text or command fragments,
        // may be offered as suggestions. Other rows remain viewable.
        if fields.iter().all(|(_, value)| {
            !value.is_empty()
                && value.len() <= 255
                && !value.starts_with('-')
                && value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-.@:".contains(&c))
        }) {
            self.next = Some(Destination {
                action,
                label,
                values: fields
                    .iter()
                    .map(|(key, value)| (*key, value.to_string()))
                    .collect(),
            });
        }
        self
    }

    fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || self.title.to_lowercase().contains(query)
            || self.detail.to_lowercase().contains(query)
    }
}

#[derive(Default)]
pub(super) struct Dashboard {
    filter: Option<Entity<InputState>>,
    items: Vec<Item>,
    grid: Option<grid::Grid>,
    page: usize,
    raw: bool,
}

/// Expose a small task-oriented toolbar; uncommon actions stay in Actions.
/// Do not infer native privileges or a dashboard from a third party's id.
pub(super) fn tabs(r: &PluginRecord) -> &'static [(&'static str, &'static str)] {
    if r.source != PluginSource::Builtin {
        return &[];
    }
    match r.manifest.id.as_str() {
        "disk-usage" => &[
            ("filesystems", "Volumes"),
            ("current-directory", "Directories"),
        ],
        "system-logs" => &[("recent", "Journal"), ("service", "By service")],
        "git-workspace" => &[
            ("status", "Changes"),
            ("branches", "Branches"),
            ("history", "History"),
        ],
        "process-explorer" => &[("top-cpu", "By CPU"), ("top-memory", "By memory")],
        "systemd-services" => &[("list", "Units"), ("status", "Status")],
        "cron-scheduler" => &[
            ("crontab-list", "My jobs"),
            ("timers", "Timers"),
            ("cron-d", "Drop-ins"),
            ("crontab-file", "System"),
        ],
        "network-inspector" => &[
            ("sockets", "Sockets"),
            ("routes", "Routes"),
            ("addresses", "Interfaces"),
            ("dns", "DNS"),
        ],
        "docker-containers" => &[
            ("running-containers", "Running"),
            ("exited-containers", "Exited"),
            ("stats", "Stats"),
            ("images", "Images"),
            ("volumes", "Volumes"),
            ("networks", "Networks"),
        ],
        "kubernetes-pods" => &[
            ("contexts", "Contexts"),
            ("pods", "Pods"),
            ("deployments", "Deployments"),
            ("events", "Events"),
        ],
        "redis-inspector" => &[
            ("info", "Info"),
            ("keyspace", "Keyspace"),
            ("scan-keys", "Keys"),
            ("clients", "Clients"),
        ],
        "database-inspector" => &[
            ("postgres-databases", "PostgreSQL"),
            ("mysql-databases", "MySQL"),
            ("sqlite-files", "SQLite"),
            ("postgres-query-csv", "PG query"),
            ("mysql-query-batch", "MySQL query"),
            ("sqlite-query-csv", "SQLite query"),
        ],
        _ => &[],
    }
}

pub(super) fn entry(r: &PluginRecord) -> Option<usize> {
    let PluginEntry::Commands { actions } = &r.manifest.entry else {
        return None;
    };
    let id = tabs(r).first()?.0;
    actions.iter().position(|a| a.id == id)
}

impl Dashboard {
    pub(super) fn new(r: &PluginRecord, window: &mut Window, cx: &mut Context<Panels>) -> Self {
        if tabs(r).is_empty() {
            return Self::default();
        }
        let filter = field("Filter these results", "", false, window, cx);
        cx.subscribe(&filter, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.plugins.dashboard.page = 0;
                cx.notify();
            }
        })
        .detach();
        Self {
            filter: Some(filter),
            ..Default::default()
        }
    }

    pub(super) fn load(&mut self, result: &PluginExecutionResult) {
        if self.filter.is_some() {
            self.grid = grid::Grid::for_result(result);
            self.items = if self.grid.is_some() {
                Vec::new()
            } else {
                parse::items(&result.plugin_id, &result.action_id, &result.output)
            };
            if result.truncated {
                // A truncated protocol record must not become a suggested input.
                for item in &mut self.items {
                    item.next = None;
                }
            }
            self.page = 0;
        }
    }

    pub(super) fn controls(
        &self,
        r: &PluginRecord,
        active: usize,
        p: Palette,
        cx: &Context<Panels>,
    ) -> Option<Div> {
        self.filter.as_ref()?;
        let PluginEntry::Commands { actions } = &r.manifest.entry else {
            return None;
        };
        let mut bar = row();
        if !self.raw {
            for &(id, name) in tabs(r) {
                if let Some(index) = actions.iter().position(|a| a.id == id) {
                    bar = bar.child(chip(
                        ("view", index),
                        tr(cx, name).to_owned(),
                        active == index,
                        p,
                        cx,
                        move |this, window, cx| {
                            if this.plugins.action != Some(index) {
                                this.pick_action(index, window, cx);
                            }
                        },
                    ));
                }
            }
        }
        Some(bar.child(button(
            cx,
            p,
            if self.raw {
                "Show dashboard"
            } else {
                "Raw mode"
            },
            |this, _, _| {
                let d = &mut this.plugins.dashboard;
                d.raw = !d.raw;
            },
        )))
    }

    pub(super) fn render(&self, truncated: bool, p: Palette, cx: &Context<Panels>) -> Option<Div> {
        let filter = self.filter.as_ref()?;
        if self.raw {
            return None;
        }
        if let Some(grid) = &self.grid {
            return Some(grid.render(filter, self.page, p, cx));
        }
        let query = filter.read(cx).value().trim().to_lowercase();
        let matches = self
            .items
            .iter()
            .take(LIMIT)
            .enumerate()
            .filter(|(_, item)| item.matches(&query))
            .collect::<Vec<_>>();
        let count = matches.len();
        let start = self.page * PAGE;
        let mut pane = stack().child(filter_bar(filter, count, self.items.len().min(LIMIT), p));
        if self.items.len() > LIMIT {
            let message = if truncated {
                tr(cx, "Filtering the first 2,000 entries received.")
            } else {
                tr(
                    cx,
                    "Filtering the first 2,000 entries. Copy output for the rest.",
                )
            };
            pane = pane.child(div().debug_selector(|| message.into()).child(message));
        }
        if count == 0 {
            return Some(pane.child(tr(
                cx,
                if query.is_empty() {
                    "No rows returned."
                } else {
                    "No matching entries."
                },
            )));
        }
        if let Some(nav) = pager(self.page, count, p, cx) {
            pane = pane.child(nav);
        }
        for (index, item) in matches.into_iter().skip(start).take(PAGE) {
            let color = match item.tone {
                Tone::Good => p.green,
                Tone::Caution => p.orange,
                Tone::Error => p.red,
                Tone::Plain => p.fg,
            };
            let mut card = stack()
                .p(px(9.))
                .gap(px(4.))
                .rounded_md()
                .bg(p.bg_dark)
                .debug_selector(|| format!("dashboard-row-{index}"))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(preview(&item.title)),
                );
            if !item.detail.is_empty() {
                card = card.child(div().text_color(p.fg_dark).child(preview(&item.detail)));
            }
            if let Some(usage) = item.usage {
                card = card.child(super::performance::meter(usage as f64, p));
            }
            if let Some(next) = &item.next {
                card = card.child(row().child(chip(
                    ("row-action", index),
                    tr(cx, next.label).to_string(),
                    false,
                    p,
                    cx,
                    move |this, w, cx| {
                        this.open_dashboard_row(index, w, cx);
                    },
                )));
            }
            pane = pane.child(card);
        }
        Some(pane)
    }
}

fn filter_bar(filter: &Entity<InputState>, count: usize, total: usize, p: Palette) -> Div {
    row()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .debug_selector(|| "dashboard-filter".into())
                .child(input(filter, p)),
        )
        .child(format!("{count} / {total}"))
}

fn pager(page: usize, count: usize, p: Palette, cx: &Context<Panels>) -> Option<Div> {
    let start = page * PAGE;
    if count > PAGE {
        let mut nav = row().child(format!(
            "{}–{} of {count}",
            start + 1,
            (start + PAGE).min(count)
        ));
        if start > 0 {
            nav = nav.child(button(cx, p, "Previous", |this, _, _| {
                let page = &mut this.plugins.dashboard.page;
                *page = page.saturating_sub(1)
            }));
        }
        if start + PAGE < count {
            nav = nav.child(button(cx, p, "Next", |this, _, _| {
                this.plugins.dashboard.page += 1
            }));
        }
        return Some(nav);
    }
    None
}

fn preview(text: &str) -> String {
    // A host may send very long individual lines. Bound layout cost; leave
    // raw copy intact for an explicit user action.
    if let Some((end, _)) = text.char_indices().nth(500) {
        format!("{}…", &text[..end])
    } else {
        text.to_owned()
    }
}

impl Panels {
    fn open_dashboard_row(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let s = &self.plugins;
        if s.busy.is_some() || s.prompt.is_some() || s.target.is_none() || s.result.is_none() {
            return;
        }
        let Some(next) = s
            .dashboard
            .items
            .get(row)
            .and_then(|item| item.next.as_ref())
        else {
            return;
        };
        let Some(r) = s.record() else { return };
        let PluginEntry::Commands { actions } = &r.manifest.entry else {
            return;
        };
        let Some((index, action)) = actions
            .iter()
            .enumerate()
            .find(|(_, action)| action.id == next.action)
        else {
            return;
        };
        if tabs(r).is_empty() || action.requires_confirmation || action.elevate {
            return;
        }
        let values = action
            .inputs
            .iter()
            .map(|input| {
                next.values
                    .iter()
                    .find(|(key, _)| *key == input.id)
                    .map(|(_, value)| value.clone())
            })
            .collect::<Option<Vec<_>>>();
        let Some(values) = values else { return };
        self.pick_action(index, window, cx);
        for (field, value) in self.plugins.fields.iter().zip(values) {
            field.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_views_only_link_declared_builtins() {
        let dir = tempfile::tempdir().unwrap();
        let backend = vibeshell_native_core::Backend::open_at(dir.path()).unwrap();
        let mut views = 0;
        for mut r in backend.plugins().unwrap() {
            if let PluginEntry::Commands { actions } = &r.manifest.entry {
                let initial = entry(&r).expect("Missing native command dashboard");
                assert!(!actions[initial].requires_confirmation && !actions[initial].elevate);
                for &(id, _) in tabs(&r) {
                    assert!(
                        actions.iter().any(|a| a.id == id),
                        "{}: {id}",
                        r.manifest.id
                    );
                }
                views += 1;
            } else {
                assert!(entry(&r).is_none());
            }
            r.source = PluginSource::External;
            assert!(tabs(&r).is_empty() && entry(&r).is_none());
        }
        assert_eq!(views, 11);
    }
}
