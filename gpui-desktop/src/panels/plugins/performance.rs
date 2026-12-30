//! Repetition is an explicit, revocable choice for the shipped metrics reader
//! only. Command manifests never inherit this capability.
use super::super::paths::size_label;
use super::{Panels, PluginEntry, PluginRecord, PluginSource, Plugins, Prompt, chip, row};
use super::{PluginExecutionResult, Target, stack};
use crate::i18n::tr;
use crate::theme::Palette;
use gpui::{Context, Div, prelude::*};
use gpui::{FontWeight, div, px, relative};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use vibeshell_native_core::services::session::ServerStatus;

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

pub(super) fn is_status_reader(r: &PluginRecord) -> bool {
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
        let mut control = row().child(tr(cx, "Monitor interval"));
        for (i, choice) in ["manual", "5s", "10s", "30s", "1m", "5m"]
            .into_iter()
            .enumerate()
        {
            control = control.child(chip(
                ("interval", i),
                tr(cx, choice).into(),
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
        let lifetime = review.lifetime();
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
                        s.cancel_review();
                        cx.notify();
                        return false;
                    }
                    if s.busy.is_some() {
                        return true;
                    }
                    // Re-check the grants, exact selected record, identity and
                    // command on every tick, even after a window handoff.
                    match s.prepare(cx) {
                        Ok(review)
                            if review.lifetime() == lifetime
                                && !review.guarded()
                                && review.command() == approved =>
                        {
                            s.prompt = Some(Prompt::Review(review));
                            this.execute_review(cx);
                            cx.notify();
                            true
                        }
                        _ => {
                            s.cancel_review();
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

/// Rates are captured once when a successful read arrives, never during
/// redraw. Session identity and epoch matter even when hostnames coincide.
pub(super) struct Snapshot {
    session: String,
    local: bool,
    generation: u64,
    received: Instant,
    status: ServerStatus,
    rates: BTreeMap<String, (u64, u64)>,
}

impl Plugins {
    pub(super) fn accept_result(
        &mut self,
        value: PluginExecutionResult,
        now: Instant,
    ) -> Result<(), String> {
        self.snapshot = if self.record().is_some_and(is_status_reader) {
            if value.truncated
                || value.plugin_id != "server-performance"
                || value.action_id != "status"
            {
                return Err("Incomplete performance snapshot. Try another read.".into());
            }
            let status = serde_json::from_str(&value.output)
                .map_err(|_| "Could not read the performance snapshot.")?;
            Some(Snapshot::capture(
                self.target.as_ref().ok_or("Session disconnected.")?,
                self.generation,
                now,
                status,
                self.snapshot.as_ref(),
            ))
        } else {
            None
        };
        self.dashboard.load(&value);
        self.result = Some(value);
        Ok(())
    }
}

impl Snapshot {
    fn capture(
        target: &Target,
        generation: u64,
        received: Instant,
        status: ServerStatus,
        previous: Option<&Self>,
    ) -> Self {
        let mut rates = BTreeMap::new();
        if let Some(prev) = previous
            && prev.generation == generation
            && prev.session == target.id
            && prev.local == target.local
            && prev.status.hostname == status.hostname
            && prev.status.uptime_seconds <= status.uptime_seconds
            && let Some(elapsed) = received.checked_duration_since(prev.received)
            && !elapsed.is_zero()
        {
            let before: BTreeMap<_, _> = prev
                .status
                .network
                .iter()
                .map(|n| (n.interface.as_str(), n))
                .collect();
            for link in &status.network {
                let Some(old) = before.get(link.interface.as_str()) else {
                    continue;
                };
                // Reset, wrap or link recreation: start from these counters.
                let (Some(rx), Some(tx)) = (
                    link.rx_bytes.checked_sub(old.rx_bytes),
                    link.tx_bytes.checked_sub(old.tx_bytes),
                ) else {
                    continue;
                };
                let per_second = |delta| (delta as f64 / elapsed.as_secs_f64()).round() as u64;
                rates.insert(link.interface.clone(), (per_second(rx), per_second(tx)));
            }
        }
        Self {
            session: target.id.clone(),
            local: target.local,
            generation,
            received,
            status,
            rates,
        }
    }

    pub(super) fn render(&self, cx: &gpui::App, p: Palette, docked: bool) -> Div {
        let s = &self.status;
        let stamp = s.collected_at.rem_euclid(86400);
        let section = |name: &'static str| {
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg)
                .child(tr(cx, name))
        };
        let card = || {
            stack()
                .when(docked, |e| e.flex_1().min_w(px(210.)))
                .rounded_lg()
                .bg(p.bg_dark)
                .p(px(10.))
                .gap(px(5.))
        };
        let [one, five, quarter] = s.cpu.load_average;
        let mem = &s.memory;
        let mut memory = card()
            .child(section("Memory"))
            .child(meter(mem.usage_percent, p))
            .child(crate::i18n::localized!(
                cx,
                "Used   {} / {}",
                "已用   {} / {}",
                size_label(mem.used),
                size_label(mem.total)
            ));
        if mem.swap_total > 0 {
            memory = memory.child(div().debug_selector(|| "performance-swap".into()).child(
                crate::i18n::localized!(
                    cx,
                    "Swap   {} / {}",
                    "交换区   {} / {}",
                    size_label(mem.swap_used),
                    size_label(mem.swap_total)
                ),
            ));
        }
        let mut disks = card().child(section("Disk"));
        if s.disks.is_empty() {
            disks = disks.child(tr(cx, "No disk data available"));
        }
        for disk in s.disks.iter().take(24) {
            disks = disks
                .child(
                    row()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(disk.mount_point.clone()),
                        )
                        .child(crate::i18n::localized!(
                            cx,
                            "{} / {} used · {} free",
                            "已用 {} / {} · 可用 {}",
                            size_label(disk.used),
                            size_label(disk.total),
                            size_label(disk.available)
                        )),
                )
                .child(meter(disk.usage_percent, p));
        }
        if s.disks.len() > 24 {
            disks = disks.child(tr(cx, "Showing 24 volumes. Copy output for all volumes."));
        }
        let mut network = card().child(section("Network"));
        if s.network.is_empty() {
            network = network.child(tr(cx, "No interface data available"));
        }
        for link in s.network.iter().take(24) {
            let (rx, tx, unit, kind) = match self.rates.get(&link.interface) {
                Some(&(rx, tx)) => (rx, tx, "/s", "Rate"),
                None => (link.rx_bytes, link.tx_bytes, "", "Total"),
            };
            network = network
                .child(
                    row()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(link.interface.clone()),
                        )
                        .child(div().text_color(p.fg_dark).child(tr(cx, kind))),
                )
                .child(
                    row()
                        .debug_selector(|| format!("performance-network-{kind}"))
                        .child(
                            div()
                                .text_color(p.green)
                                .child(format!("↓ RX  {}{unit}", size_label(rx))),
                        )
                        .child(
                            div()
                                .text_color(p.cyan)
                                .child(format!("↑ TX  {}{unit}", size_label(tx))),
                        ),
                );
        }
        if s.network.len() > 24 {
            network = network.child(tr(
                cx,
                "Showing 24 interfaces. Copy output for all counters.",
            ));
        }
        let title = stack().child(
            row()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(s.hostname.clone()),
                )
                .child(crate::i18n::localized!(
                    cx,
                    "Up {}h {}m",
                    "已运行 {} 小时 {} 分",
                    s.uptime_seconds / 3600,
                    s.uptime_seconds / 60 % 60
                ))
                .child(div().text_color(p.fg_dark).child(crate::i18n::localized!(
                    cx,
                    "Updated {:02}:{:02}:{:02} UTC",
                    "更新于 {:02}:{:02}:{:02} UTC",
                    stamp / 3600,
                    stamp / 60 % 60,
                    stamp % 60
                ))),
        );
        let cards = if docked { row().items_start() } else { stack() };
        title.child(
            cards
                .child(
                    card()
                        .child(row().child(section("CPU")).child(crate::i18n::localized!(
                            cx,
                            "{} cores",
                            "{} 核",
                            s.cpu.core_count
                        )))
                        .child(meter(s.cpu.usage_percent, p))
                        .child(div().debug_selector(|| "performance-load".into()).child(
                            crate::i18n::localized!(
                                cx,
                                "Load (1 / 5 / 15m)   {one:.2}   {five:.2}   {quarter:.2}",
                                "负载（1 / 5 / 15 分钟）  {one:.2}   {five:.2}   {quarter:.2}"
                            ),
                        )),
                )
                .child(memory)
                .child(disks)
                .child(network),
        )
    }
}

pub(super) fn meter(usage: f64, p: Palette) -> Div {
    let color = if usage >= 90. {
        p.red
    } else if usage >= 75. {
        p.orange
    } else {
        p.green
    };
    row()
        .child(
            div().flex_1().h(px(6.)).bg(p.bg_hl).rounded_md().child(
                div()
                    .h_full()
                    .w(relative((usage / 100.).clamp(0., 1.) as f32))
                    .bg(color)
                    .rounded_md(),
            ),
        )
        .child(format!("{usage:.1}%"))
}

#[cfg(test)]
mod rate_tests {
    use super::*;
    use vibeshell_native_core::services::session::{CpuInfo, MemoryInfo, NetworkInfo};

    fn sample(rx: u64, tx: u64) -> ServerStatus {
        ServerStatus {
            hostname: "same-hostname".into(),
            uptime_seconds: 500,
            cpu: CpuInfo {
                usage_percent: 0.,
                core_count: 2,
                load_average: [0.; 3],
            },
            memory: MemoryInfo {
                total: 0,
                used: 0,
                free: 0,
                available: 0,
                usage_percent: 0.,
                swap_total: 0,
                swap_used: 0,
            },
            network: vec![NetworkInfo {
                interface: "eth0".into(),
                rx_bytes: rx,
                tx_bytes: tx,
                rx_packets: 0,
                tx_packets: 0,
            }],
            disks: vec![],
            collected_at: 1000,
        }
    }

    #[test]
    fn two_samples_use_elapsed_time_and_reset_on_boundary() {
        let a = Target {
            id: "a".into(),
            local: false,
            title: "A".into(),
        };
        let b = Target {
            id: "b".into(),
            local: false,
            title: "B".into(),
        };
        let start = Instant::now();
        let first = Snapshot::capture(&a, 1, start, sample(1_000_000, 2_000_000), None);
        let next = sample(1_040_000, 2_010_000);
        let observe = |target, generation, seconds, status| {
            Snapshot::capture(
                target,
                generation,
                start + Duration::from_secs(seconds),
                status,
                Some(&first),
            )
        };
        assert!(first.rates.is_empty());
        assert_eq!(
            observe(&a, 1, 5, next.clone()).rates["eth0"],
            (8_000, 2_000)
        );
        assert_eq!(
            observe(&a, 1, 8, next.clone()).rates["eth0"],
            (5_000, 1_250)
        );
        assert!(observe(&a, 1, 0, next.clone()).rates.is_empty());
        assert!(observe(&b, 1, 5, next.clone()).rates.is_empty());
        assert!(observe(&a, 2, 5, next.clone()).rates.is_empty());
        assert!(observe(&a, 1, 5, sample(2, 2_010_000)).rates.is_empty());
        assert!(observe(&a, 1, 5, sample(1_040_000, 3)).rates.is_empty());
        let mut gone = next.clone();
        gone.network.clear();
        let missing = observe(&a, 1, 5, gone);
        assert!(
            Snapshot::capture(
                &a,
                1,
                start + Duration::from_secs(10),
                next.clone(),
                Some(&missing)
            )
            .rates
            .is_empty()
        );
        let mut reboot = next;
        reboot.uptime_seconds = 30;
        assert!(observe(&a, 1, 5, reboot).rates.is_empty());
    }
}
