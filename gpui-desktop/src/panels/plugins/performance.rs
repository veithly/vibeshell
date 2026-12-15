//! Repetition is an explicit, revocable choice for the shipped metrics reader
//! only. Command manifests never inherit this capability.
use super::{Panels, PluginEntry, PluginRecord, PluginSource, Plugins, Prompt, chip, row};
use crate::theme::Palette;
use gpui::{Context, Div, prelude::*};
use serde_json::Value;
use std::time::Duration;

fn interval(value: &str) -> Option<Duration> {
    Some(Duration::from_secs(match value {
        "5s" => 5,
        "10s" => 10,
        "30s" => 30,
        "1m" => 60,
        "5m" => 300,
        _ => return None,
    }))
}

fn is_status_reader(r: &PluginRecord) -> bool {
    r.source == PluginSource::Builtin
        && r.manifest.id == "server-performance"
        && matches!(&r.manifest.entry, PluginEntry::Native { view } if view == "server-status")
}

impl Plugins {
    pub(super) fn monitor_delay(&self) -> Option<Duration> {
        let r = self.record()?;
        if !is_status_reader(r) || !r.enabled || self.action != Some(0) {
            return None;
        }
        interval(r.settings.get("refreshInterval")?.as_str()?)
    }

    pub(super) fn status_controls(
        &self,
        r: &PluginRecord,
        p: Palette,
        cx: &Context<Panels>,
    ) -> Option<Div> {
        if !is_status_reader(r) {
            return None;
        }
        let editor = self.preferences.as_ref()?;
        let Ok(prefs) = serde_json::from_str::<Value>(editor.read(cx).value().as_ref()) else {
            return None;
        };
        if !prefs.is_object() {
            return None;
        }
        let active = prefs["refreshInterval"]
            .as_str()
            .unwrap_or("manual")
            .to_string();
        let mut control = row().child("Monitor interval");
        for (i, choice) in ["manual", "5s", "10s", "30s", "1m", "5m"]
            .into_iter()
            .enumerate()
        {
            control = control.child(chip(
                ("interval", i),
                choice.into(),
                active == choice,
                p,
                cx,
                move |this, w, cx| {
                    if let Some(editor) = &this.plugins.preferences {
                        // Preserve any JSON edits made since the last render.
                        let Ok(mut prefs) =
                            serde_json::from_str::<Value>(editor.read(cx).value().as_ref())
                        else {
                            return;
                        };
                        if prefs.is_object() {
                            prefs["refreshInterval"] = Value::String(choice.into());
                            editor.update(cx, |e, cx| e.set_value(prefs.to_string(), w, cx));
                        }
                    }
                },
            ));
        }
        Some(control)
    }
}

impl Panels {
    pub(super) fn start_monitor(&mut self, cx: &mut Context<Self>) {
        let s = &mut self.plugins;
        let Some(delay) = s.monitor_delay() else {
            return;
        };
        let Some(Prompt::Review(review)) = &s.prompt else {
            return;
        };
        if review.guarded() || s.monitor.is_some() || s.busy.is_some() {
            return;
        }
        let approved = review.command().to_string();
        let generation = s.generation;
        s.monitor = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(delay).await;
                let keep = weak.update_in(cx, |this, window, cx| {
                    let s = &mut this.plugins;
                    if s.generation != generation || s.monitor.is_none() {
                        return false;
                    }
                    if !window.is_visible()
                        || !s
                            .visibility
                            .as_ref()
                            .is_some_and(|focus| focus.is_rendered(window))
                        || s.target.is_none()
                        || s.monitor_delay() != Some(delay)
                    {
                        s.monitor = None;
                        cx.notify();
                        return false;
                    }
                    if s.busy.is_some() {
                        return true;
                    }
                    // Re-check the grants, exact selected record, identity and
                    // command on every tick, even after a window handoff.
                    match s.prepare(cx) {
                        Ok(review) if !review.guarded() && review.command() == approved => {
                            s.prompt = Some(Prompt::Review(review));
                            this.execute_review(cx);
                            cx.notify();
                            true
                        }
                        _ => {
                            s.monitor = None;
                            s.notice =
                                Some(Err("Monitoring stopped. Review the plugin again.".into()));
                            cx.notify();
                            false
                        }
                    }
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        }));
        self.execute_review(cx);
    }
}
