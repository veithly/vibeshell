use super::{
    Panels, PluginEntry, PluginRecord, Plugins, Prompt, button, chip, field, input, row, stack,
};
use crate::i18n::tr;
use crate::theme::Palette;
use gpui::{ClipboardItem, Context, Div, FontWeight, Window, div, prelude::*, px};
use serde_json::Value;
use std::{collections::BTreeMap, sync::mpsc::TryRecvError, time::Duration};
use vibeshell_native_core::{
    PluginReview,
    plugins::{PluginAction, PluginInputKind, PluginOutputKind},
};

impl Plugins {
    pub(super) fn prepare(&self, cx: &Context<Panels>) -> Result<PluginReview, String> {
        let target = self.target.as_ref().ok_or("Session disconnected.")?;
        if let Some(profile) = &self.restored_profile {
            self.host()?
                .check_plugin_route(profile)
                .map_err(|_| tr(cx, "The original SSH route changed."))?;
        }
        let record = self.record().ok_or("Choose a plugin.")?;
        let mut inputs = BTreeMap::new();
        let id = match &record.manifest.entry {
            PluginEntry::Native { .. } => "status",
            PluginEntry::Commands { actions } => {
                let action = actions
                    .get(self.action.ok_or("Select an action.")?)
                    .ok_or("Action unavailable.")?;
                for (definition, value) in action.inputs.iter().zip(&self.fields) {
                    let text = value.read(cx).value().to_string();
                    if text.trim().is_empty() {
                        if definition.required {
                            return Err(crate::i18n::localized!(
                                cx,
                                "{} is required.",
                                "请填写 {}。",
                                definition.label
                            ));
                        }
                        continue;
                    }
                    let input = match definition.kind {
                        PluginInputKind::Boolean => {
                            Value::Bool(text.parse().map_err(|_| "Choose true or false.")?)
                        }
                        _ => Value::String(text),
                    };
                    inputs.insert(definition.id.clone(), input);
                }
                action.id.as_str()
            }
        };
        self.host()?
            .review_plugin(record, &target.id, target.local, id, inputs)
    }
}

impl Panels {
    pub(super) fn pick_action(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = &mut self.plugins;
        let Some(record) = s.record() else {
            return;
        };
        let fields = match &record.manifest.entry {
            PluginEntry::Native { .. } => Vec::new(),
            PluginEntry::Commands { actions } => {
                let Some(action) = actions.get(index) else {
                    return;
                };
                action
                    .inputs
                    .iter()
                    .map(|_| field("Action input", "", false, window, cx))
                    .collect()
            }
        };
        s.dashboard = super::dashboards::Dashboard::new(record, window, cx);
        s.snapshot = None;
        s.action = Some(index);
        s.fields = fields;
        s.result = None;
        s.prompt = None;
        s.notice = None;
    }

    pub(super) fn execute_review(&mut self, cx: &mut Context<Self>) {
        let s = &mut self.plugins;
        let Some(Prompt::Review(review)) = s.prompt.take() else {
            return;
        };
        if s.busy.is_some() || s.target.is_none() {
            return;
        }
        // The original form can survive a remount. Reject stale fields,
        // changed installations and revoked grants before dispatch, in
        // addition to the backend's final check on the actual transport.
        if !s.prepare(cx).is_ok_and(|current| {
            current.lifetime() == review.lifetime()
                && current.command() == review.command()
                && current.guarded() == review.guarded()
        }) {
            s.cancel_review();
            s.snapshot = None;
            s.result = None;
            s.notice = Some(Err(
                "Plugin, permissions or inputs changed. Refresh and review again.".into(),
            ));
            return;
        }
        let rx = match s.host().and_then(|backend| review.run(backend)) {
            Ok(rx) => rx,
            Err(error) => {
                s.cancel_review();
                s.snapshot = None;
                s.result = None;
                s.notice = Some(Err(error));
                return;
            }
        };
        let generation = s.generation;
        s.busy = Some("Running the reviewed action…");
        s.notice = None;
        // Stop can arrive between dispatch and completion. Keep the last
        // metrics frame and its matching copy buffer until a new one arrives.
        if s.monitor.is_none() {
            s.result = None;
        }
        cx.spawn(async move |this, cx| {
            let result = loop {
                match rx.try_recv() {
                    Ok(result) => break result,
                    Err(TryRecvError::Disconnected) => break Err("Plugin worker stopped.".into()),
                    Err(TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(40))
                            .await;
                        if !this
                            .read_with(cx, |this, _| this.plugins.generation == generation)
                            .unwrap_or(false)
                        {
                            return;
                        }
                    }
                }
            };
            let _ = this.update(cx, |this, cx| {
                let s = &mut this.plugins;
                if generation != s.generation {
                    return;
                }
                s.busy = None;
                if s.target.is_some() {
                    let now = cx.background_executor().now();
                    if let Err(e) = result.and_then(|value| s.accept_result(value, now)) {
                        s.cancel_review();
                        s.snapshot = None;
                        s.result = None;
                        s.notice = Some(Err(e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn action_inputs(&self, action: &PluginAction, p: Palette, cx: &Context<Self>) -> Div {
        let mut form = stack().child(action.description.clone());
        for (index, (spec, editor)) in action.inputs.iter().zip(&self.plugins.fields).enumerate() {
            form = form.child(format!(
                "{}{}",
                spec.label,
                if spec.required { " *" } else { "" }
            ));
            if !spec.description.is_empty() {
                form = form.child(div().text_color(p.fg_dark).child(spec.description.clone()));
            }
            let mut options = match spec.kind {
                PluginInputKind::Boolean => vec!["true".into(), "false".into()],
                PluginInputKind::Select => spec.options.clone(),
                _ => {
                    if !spec.placeholder.is_empty() {
                        form =
                            form.child(div().text_color(p.fg_dark).child(crate::i18n::localized!(
                                cx,
                                "Example: {}",
                                "示例：{}",
                                spec.placeholder
                            )));
                    }
                    form = form.child(
                        row()
                            .debug_selector(|| format!("plugin-input-{index}"))
                            .child(input(editor, p)),
                    );
                    continue;
                }
            };
            if !spec.required {
                options.insert(0, String::new());
            }
            let mut choices = row();
            for (i, value) in options.into_iter().enumerate() {
                let active = editor.read(cx).value().as_ref() == value.as_str();
                let label = if value.is_empty() {
                    tr(cx, "Default").into()
                } else {
                    value.clone()
                };
                choices = choices.child(chip(
                    ("option", index * 34 + i),
                    label,
                    active,
                    p,
                    cx,
                    move |this, w, cx| {
                        if let Some(editor) = this.plugins.fields.get(index) {
                            editor.update(cx, |input, cx| input.set_value(value.clone(), w, cx));
                        }
                    },
                ));
            }
            form = form.child(choices);
        }
        form
    }

    pub(super) fn action_view(
        &self,
        r: &PluginRecord,
        index: usize,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let s = &self.plugins;
        let action = match &r.manifest.entry {
            PluginEntry::Commands { actions } => actions.get(index),
            PluginEntry::Native { .. } => None,
        };
        let mut pane = stack()
            .child(
                row()
                    .child(button(cx, p, "‹ Actions", |this, _, _| {
                        let selected = this.plugins.selected;
                        this.plugins.select(selected);
                        this.plugins.advanced = this.plugins.session_dock;
                    }))
                    .child(
                        crate::i18n::plugin_name(cx, &r.manifest.id, &r.manifest.name).to_owned(),
                    ),
            )
            .child(
                div().font_weight(FontWeight::SEMIBOLD).child(
                    action
                        .map(|a| a.name.clone())
                        .unwrap_or_else(|| tr(cx, "Performance snapshot").into()),
                ),
            );
        if s.target.is_none() {
            return pane.child(tr(cx, "Session disconnected."));
        }
        if let Some(Prompt::Review(review)) = &s.prompt {
            let description = if review.guarded() {
                "Approval required. Review this operation carefully."
            } else {
                "Review the action for this host."
            };
            // A separate confirmation screen prevents editing after preview.
            // Escape invisible/control characters in untrusted argument text.
            if let Some(delay) = s.monitor_delay()
                && !review.guarded()
            {
                pane = pane.child(crate::i18n::localized!(
                    cx,
                    "Optional: repeat this read every {} seconds while visible, until stopped.",
                    "可选：在此页面可见时每 {} 秒读取一次，直到手动停止。",
                    delay.as_secs()
                ));
            }
            return pane
                .child(div().text_color(p.orange).child(tr(cx, description)))
                .child(
                    div()
                        .p(px(10.))
                        .rounded_md()
                        .bg(p.bg_dark)
                        .child(visible_command(review.command())),
                )
                .child(tr(
                    cx,
                    "Commands are recorded in activity history. Never include passwords or tokens.",
                ))
                .child(
                    row()
                        .child(button(cx, p, "Cancel", |this, _, _| {
                            this.plugins.cancel_review()
                        }))
                        .child(
                            button(cx, p, "Run once", |this, _, cx| this.execute_review(cx))
                                .bg(if review.guarded() { p.red } else { p.accent })
                                .text_color(p.on_accent),
                        )
                        .when(s.monitor_delay().is_some() && !review.guarded(), |bar| {
                            bar.child(
                                button(cx, p, "Start monitoring", |this, _, cx| {
                                    this.start_monitor(cx)
                                })
                                .text_color(p.accent),
                            )
                        }),
                );
        }
        if !s.standalone && !s.session_dock && super::performance::is_status_reader(r) {
            pane = pane.child(
                row().child(button(cx, p, "Dock below terminal", |this, _, _| {
                    this.plugins.dock.attached = true
                })),
            );
        }
        if (!s.session_dock || s.result.is_some())
            && let Some(bar) = s.dashboard.controls(r, index, p, cx)
        {
            pane = pane.child(bar);
        }
        if let Some(action) = action {
            pane = pane.child(self.action_inputs(action, p, cx));
        }
        if s.monitor.is_none() {
            pane = pane.child(
                row().child(
                    button(cx, p, "Review action", |this, _, cx| {
                        let s = &mut this.plugins;
                        s.review_action(cx);
                    })
                    .bg(p.accent)
                    .text_color(p.on_accent),
                ),
            );
        }
        if let Some(result) = &s.result {
            pane = pane.child(
                row()
                    .child(format!("{} ms", result.duration_ms))
                    .child(button(cx, p, "Copy output", |this, _, cx| {
                        if let Some(r) = &this.plugins.result {
                            cx.write_to_clipboard(ClipboardItem::new_string(r.output.clone()));
                        }
                    })),
            );
            if result.truncated {
                pane = pane.child(
                    div()
                        .debug_selector(|| "plugin-truncation".into())
                        .text_color(p.orange)
                        .child(tr(
                            cx,
                            "Output truncated. Copy output includes only the part received.",
                        )),
                );
            }
            let data = &result.output;
            if let Some(snapshot) = &s.snapshot {
                pane = pane.child(snapshot.render(cx, p, false));
            } else if let Some(dashboard) = s.dashboard.render(result.truncated, p, cx) {
                pane = pane.child(dashboard);
            } else if let Some(action) = action.filter(|a| a.output.kind == PluginOutputKind::Table)
            {
                pane = pane.child(table(cx, action, data, result.truncated, p));
            } else {
                let text = if data.is_empty() {
                    tr(cx, "Completed without output.").into()
                } else {
                    data.chars().take(16000).collect::<String>()
                };
                if text.len() < data.len() && !result.truncated {
                    pane = pane.child(tr(cx, "Preview limited. Copy output for the full result."));
                }
                pane = pane.child(div().p(px(8.)).rounded_md().bg(p.bg_dark).child(text));
            }
        }
        pane
    }
}

fn visible_command(command: &str) -> String {
    let mut display = String::new();
    for c in command.chars() {
        if c == '\n' {
            display.push_str("\\n\n");
        } else if c.is_control()
            || matches!(c,'\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            display.extend(c.escape_default());
        } else {
            display.push(c);
        }
    }
    display
}

fn table(cx: &gpui::App, action: &PluginAction, data: &str, truncated: bool, p: Palette) -> Div {
    let columns = &action.output.columns;
    let cells = |row: usize, values: Vec<String>| {
        let mut line = div().flex().flex_none().gap(px(10.));
        for (column, value) in values.into_iter().enumerate() {
            let preview: String = value.chars().take(500).collect();
            line = line.child(
                div()
                    .debug_selector(|| format!("plugin-cell-{row}-{column}"))
                    .w(px(132.))
                    .flex_none()
                    .truncate()
                    .child(preview),
            );
        }
        line
    };
    let mut rows = stack().child(
        cells(0, columns.clone())
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.accent),
    );
    for (i, line) in data.lines().filter(|s| !s.trim().is_empty()).enumerate() {
        if i >= 100 {
            rows = rows.child(tr(
                cx,
                if truncated {
                    "Showing the first 100 rows."
                } else {
                    "Showing 100 rows. Copy output for the rest."
                },
            ));
            break;
        }
        rows = rows.child(cells(
            i + 1,
            line.splitn(columns.len(), action.output.delimiter.as_str())
                .map(str::to_owned)
                .collect(),
        ));
    }
    div().child(
        div()
            .id("plugin-table")
            .w_full()
            .overflow_x_scroll()
            .child(rows),
    )
}
