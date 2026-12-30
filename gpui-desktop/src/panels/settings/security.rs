//! Enumerate only the trust records of this GPUI instance. Displayed
//! fingerprints are not private keys and must never be used for auto-trust.
use super::{Panels, button, group, heading, note, row};
use crate::i18n::tr;
use crate::theme::Palette;
use gpui::{Context, Div, div, prelude::*, px};
use vibeshell_native_core::{Backend, ssh::StoredFingerprint};

#[derive(Default)]
pub(super) struct HostKeys {
    backend: Option<Backend>,
    pub(super) count: Option<usize>,
    records: Option<Result<Vec<StoredFingerprint>, String>>,
    confirming: Option<String>,
    busy: bool,
}

impl HostKeys {
    pub(super) fn clear(&mut self) {
        self.records = None;
        self.confirming = None;
    }
}

impl Panels {
    pub(crate) fn with_settings_backend(backend: Option<&Backend>, cx: &mut Context<Self>) -> Self {
        let mut panels = Self::new(cx);
        panels.settings.hosts.backend = backend.cloned();
        panels.profile_backend = backend.cloned();
        panels.set_cloud_sync_backend(backend);
        panels.set_skills_backend(backend);
        panels.settings.updater_backend = backend.cloned();
        panels
    }

    fn update_hosts(&mut self, forget: Option<String>, cx: &mut Context<Self>) {
        let hosts = &mut self.settings.hosts;
        if hosts.busy {
            return;
        }
        hosts.clear();
        let Some(backend) = hosts.backend.clone() else {
            hosts.records = Some(Err("The SSH trust store is unavailable.".into()));
            return;
        };
        hosts.busy = true;
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    if let Some(id) = forget
                        && !backend.forget_trusted_host(&id)?
                    {
                        return Err(
                            "This key has changed or was already removed. Refresh the list."
                                .to_string(),
                        );
                    }
                    backend.trusted_hosts()
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                let hosts = &mut this.settings.hosts;
                hosts.busy = false;
                hosts.count = result.as_ref().ok().map(Vec::len);
                hosts.records = Some(result);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn security_view(&mut self, p: Palette, cx: &mut Context<Self>) -> Div {
        if self.settings.hosts.records.is_none() && !self.settings.hosts.busy {
            self.update_hosts(None, cx);
        }
        let hosts = &self.settings.hosts;
        let panel = group()
            .child(
                row()
                    .child(heading(cx, "SSH host keys"))
                    .when(!hosts.busy, |row| {
                        row.child(button(cx, p, "Refresh keys", |this, _, cx| {
                            this.update_hosts(None, cx)
                        }))
                    }),
            )
            .child(note(
                p,
                tr(
                    cx,
                    "Verify keys against a trusted source. A changed key blocks the connection.",
                ),
            ));
        let records = match &hosts.records {
            None => return panel.child(note(p, tr(cx, "Reading trusted keys…"))),
            Some(Err(error)) => return panel.child(note(p, error.clone()).text_color(p.red)),
            Some(Ok(records)) if records.is_empty() => {
                return panel.child(note(p, tr(cx, "No trusted hosts yet.")));
            }
            Some(Ok(records)) => records,
        };
        let mut panel = panel.child(note(
            p,
            crate::i18n::localized!(cx, "Trusted keys: {}", "受信任的密钥：{}", records.len()),
        ));
        for (i, record) in records.iter().enumerate() {
            let key_id = record.id.clone();
            let pending = hosts.confirming.as_deref() == Some(key_id.as_str());
            let mut card = group()
                .gap(px(6.))
                .border_1()
                .border_color(p.bg_hl)
                .rounded_md()
                .p(px(12.))
                .child(format!(
                    "{}:{} · {}",
                    record.host, record.port, record.algorithm
                ))
                .child(
                    div()
                        .text_color(p.fg_dark)
                        .text_size(px(12.))
                        .child(record.fingerprint.clone()),
                );
            if pending {
                let cancel = button(cx, p, "Keep key", |this, _, _| {
                    this.settings.hosts.confirming = None;
                })
                .debug_selector(|| "keep-host".into());
                let confirm = button(cx, p, "Confirm forget", move |this, _, cx| {
                    if this.settings.hosts.confirming.as_deref() == Some(key_id.as_str()) {
                        this.update_hosts(Some(key_id.clone()), cx);
                    }
                })
                .debug_selector(|| "forget-host-confirm".into())
                .text_color(p.red);
                let warning = "Forget this key? The next connection will require verification. Open sessions stay connected.";
                card = card
                    .child(note(p, tr(cx, warning)))
                    .child(row().child(cancel).child(confirm));
            } else {
                card = card.child(
                    row().child(
                        button(cx, p, "Forget key", move |this, _, _| {
                            this.settings.hosts.confirming = Some(key_id.clone());
                        })
                        .debug_selector(move || format!("forget-host-{i}"))
                        .text_color(p.red),
                    ),
                );
            }
            panel = panel.child(card.id(("trusted-key", i)));
        }
        panel
    }
}
