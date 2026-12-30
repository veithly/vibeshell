use super::*;
use crate::{
    i18n::localized,
    panels::{
        row,
        settings::{button, common, group, heading, note},
    },
    theme::Palette,
};
use gpui::{App, Div, Role, div, px};

fn file_receipt(report: &CloudSyncFileReport, cx: &App) -> String {
    match report.operation {
        CloudSyncFileOperation::Export => localized!(
            cx,
            "Records exported: {}",
            "已导出 {} 条记录",
            report.exported
        ),
        CloudSyncFileOperation::Import => localized!(
            cx,
            "Imported: {} applied · {} ignored · {} conflicts",
            "已导入：应用 {} 条 · 忽略 {} 条 · 冲突 {} 条",
            report.applied,
            report.ignored,
            report.conflicts
        ),
    }
}

impl State {
    pub(in crate::panels::settings) fn feedback(&self, p: Palette, cx: &App) -> Div {
        let text = if let Some(message) = self.error {
            tr(cx, message).to_owned()
        } else if let Some(report) = &self.file_report {
            file_receipt(report, cx)
        } else {
            tr(cx, "Saved credentials, trusted keys, activity, recordings and live sessions stay on this device.").to_owned()
        };
        let mut feedback = group().flex_1().min_w_0().gap(px(2.)).child(
            note(p, text.clone())
                .text_color(if self.error.is_some() { p.red } else { p.fg })
                .id("sync-feedback")
                .role(Role::Status)
                .aria_label(text),
        );
        if self.error.is_none()
            && self.busy.is_none()
            && let Some(report) = &self.file_report
        {
            feedback = feedback.child(note(p, report.path.clone()).truncate());
        }
        feedback
    }

    fn vault(&self, status: &CloudSyncStatus, p: Palette, cx: &Context<Panels>) -> Div {
        // Identify the destination without showing a potentially sensitive URL path.
        let reviewed = self.authorization;
        let provider = match status.provider {
            Some(SyncProviderKind::WebDav) => status
                .endpoint
                .as_ref()
                .and_then(|endpoint| url::Url::parse(endpoint).ok())
                .map(|url| format!("WebDAV · {}", url.origin().ascii_serialization()))
                .unwrap_or_else(|| "WebDAV".into()),
            Some(SyncProviderKind::GithubGist) => "GitHub Gist".to_owned(),
            None => String::new(),
        };
        let last = status
            .last_success_at
            .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
            .map(|ts| {
                ts.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|| tr(cx, "Never").into());
        let mut pane = group()
            .gap(px(8.))
            .child(
                row()
                    .child(div().text_color(p.green).child(tr(cx, "Unlocked")))
                    .child(div().min_w_0().truncate().child(provider))
                    .child(
                        note(p, status.vault_id.clone().unwrap_or_default())
                            .min_w_0()
                            .flex_shrink(1.)
                            .truncate(),
                    ),
            )
            .child(localized!(
                cx,
                "{} pending · {} conflicts · Last sync: {last}",
                "待同步 {} 条 · 冲突 {} 条 · 上次同步：{last}",
                status.pending_changes,
                status.conflicts
            ))
            .child(
                row()
                    .child(
                        button(cx, p, "Sync now", move |this, _, cx| {
                            if this.settings.cloud.authorization == reviewed {
                                this.cloud_vault(VaultCommand::Sync, cx);
                            }
                        })
                        .bg(p.accent)
                        .text_color(p.on_accent),
                    )
                    .child(button(cx, p, "Lock", move |this, _, cx| {
                        if this.settings.cloud.authorization == reviewed {
                            this.cloud_lock(cx);
                        }
                    })),
            );
        if let Some(report) = &self.report {
            pane = pane.child(note(
                p,
                localized!(
                    cx,
                    "Uploaded {} · Downloaded {} · Applied {} · Ignored {} · Conflicts {}",
                    "上传 {} 条 · 下载 {} 条 · 应用 {} 条 · 忽略 {} 条 · 冲突 {} 条",
                    report.uploaded,
                    report.downloaded,
                    report.applied,
                    report.ignored,
                    report.conflicts
                ),
            ));
        }
        if self.pairing.is_some() {
            pane = pane
                .child(note(p, tr(cx, "Save the pairing code privately before leaving this page. It includes the vault key and provider credentials.")))
                .child(row()
                    .child(button(cx, p, "Copy pairing code", move |this, _, cx| { if this.settings.cloud.authorization == reviewed { this.cloud_copy(cx); } }))
                    .when(self.copied, |row| row.child(note(p, tr(cx, "Copied. Clear your clipboard after pairing.")))));
        }
        pane
    }

    fn setup(&mut self, window: &mut Window, p: Palette, cx: &mut Context<Panels>) -> Div {
        let reviewed = self.authorization;
        let form = self.form.get_or_insert_with(|| Form::new(window, cx));
        let can_join = !form.pairing_code.read(cx).value().trim().is_empty();
        let required = if self.webdav {
            &form.endpoint
        } else {
            &form.token
        };
        let can_create = !required.read(cx).value().trim().is_empty();
        let labeled = |label, f| {
            row()
                .py(px(8.))
                .border_b_1()
                .border_color(p.fg.alpha(0.13))
                .child(div().flex_1().child(tr(cx, label)))
                .child(
                    common::editor(f, 320., p, cx)
                        .id(label)
                        .debug_selector(move || label.into()),
                )
        };
        let mut providers = row().child(div().flex_1().child(localized!(
            cx,
            "Sync provider",
            "同步服务"
        )));
        for (webdav, label) in [(false, "GitHub Gist"), (true, "WebDAV")] {
            let active = self.webdav == webdav;
            providers = providers.child(
                button(cx, p, label, move |this, _, _| {
                    let state = &mut this.settings.cloud;
                    if state.webdav != webdav && state.busy.is_none() {
                        state.webdav = webdav;
                        state.form = None;
                        state.error = None;
                    }
                })
                .aria_selected(active)
                .when(active, |b| b.bg(p.bg_hl).text_color(p.accent)),
            );
        }
        let create = button(cx, p, "Create vault", move |this, _, cx| {
            if can_create && this.settings.cloud.authorization == reviewed {
                this.cloud_connect(false, cx);
            }
        })
        .when(can_create, |b| b.bg(p.accent).text_color(p.on_accent))
        .when(!can_create, |b| b.opacity(0.65).cursor_default());
        let mut setup = group()
            .gap(px(8.))
            .child(providers.child(note(p, tr(cx, "Locked"))))
            .child(scope(p, cx));
        if self.webdav {
            setup = setup
                .child(labeled("WebDAV URL (HTTPS)", &form.endpoint))
                .child(labeled("Username", &form.username))
                .child(labeled("Password", &form.password));
        } else {
            setup = setup
                .child(labeled("Gist ID (optional)", &form.gist_id))
                .child(labeled("GitHub token", &form.token));
        }
        setup
            .child(row().justify_end().child(create))
            .child(labeled("Pairing code", &form.pairing_code))
            .child(
                row().justify_end().child(
                    button(cx, p, "Join vault", move |this, _, cx| {
                        if can_join && this.settings.cloud.authorization == reviewed {
                            this.cloud_connect(true, cx);
                        }
                    })
                    .when(!can_join, |b| b.opacity(0.65).cursor_default()),
                ),
            )
            .child(note(
                p,
                tr(cx, "Use only a pairing code from a device you trust."),
            ))
    }
}

fn scope(p: Palette, cx: &App) -> Div {
    note(
        p,
        tr(
            cx,
            "Servers, groups, snippets and plugin installations are encrypted on this device before upload.",
        ),
    )
}

impl Panels {
    pub(in crate::panels::settings) fn cloud_sync_view(
        &mut self,
        window: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &mut self.settings.cloud;
        if let Some(job) = &state.busy {
            let label = job.operation.label();
            return group()
                .child(
                    heading(cx, label)
                        .id("sync-progress")
                        .role(Role::Status)
                        .aria_label(tr(cx, label)),
                )
                .when(
                    matches!(
                        job.operation,
                        Operation::CreateGist | Operation::CreateWebDav
                    ),
                    |pane| {
                        pane.child(note(
                            p,
                            tr(cx, "Keep this page open to get your pairing code."),
                        ))
                    },
                );
        }
        let Some(status) = state.status() else {
            return group().child(note(p, tr(cx, "Cloud sync is unavailable.")));
        };
        let vault = if status.unlocked {
            state.form = None;
            group()
                .gap(px(8.))
                .child(heading(cx, "Encrypted cloud sync"))
                .child(scope(p, cx))
                .child(state.vault(&status, p, cx))
        } else {
            state.setup(window, p, cx)
        };
        // GPUI carries a pending press across frames by element ID. Scope all
        // vault controls to this authorization, without exposing it in the ID.
        let pane = group()
            .gap(px(8.))
            .child(vault.id(("cloud-vault", state.vault_generation)));
        pane.child(
            group().gap(px(8.)).mt(px(6.)).pt(px(12.)).border_t_1().border_color(p.bg_hl)
                .child(row()
                    .child(heading(cx, "Portable workspace file").mr(px(8.)))
                    .child(button(cx, p, "Import workspace file", |this, w, cx| {
                        this.cloud_file(CloudSyncFileOperation::Import, w, cx)
                    }))
                    .child(button(cx, p, "Export workspace file", |this, w, cx| {
                        this.cloud_file(CloudSyncFileOperation::Export, w, cx)
                    })))
                .child(note(p, tr(cx, "Unencrypted JSON can include hostnames and commands. Import merges records. Use only trusted files."))),
        )
    }
}
