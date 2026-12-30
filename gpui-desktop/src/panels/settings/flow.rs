//! Settings is one document. An anchor moves the viewport, but only an
//! explicit editor action may construct a credential form or probe tools.
use super::*;
use crate::{i18n::chinese, icon};
use common::{action, section, setting};

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum Section {
    #[default]
    Overview,
    Appearance,
    Terminal,
    CloudSync,
    Prediction,
    Ssh,
    Files,
    Security,
    Network,
    Recording,
    Guard,
    Gateway,
    Skills,
    Import,
    About,
}

impl Section {
    const ORDER: [Self; 15] = [
        Self::Overview,
        Self::Appearance,
        Self::Terminal,
        Self::CloudSync,
        Self::Prediction,
        Self::Ssh,
        Self::Files,
        Self::Security,
        Self::Network,
        Self::Recording,
        Self::Guard,
        Self::Gateway,
        Self::Skills,
        Self::Import,
        Self::About,
    ];

    pub(super) fn index(self) -> usize {
        Self::ORDER
            .iter()
            .position(|s| *s == self)
            .expect("settings anchor")
    }
}

/// Show the backend's stored policy, without persisting changes or keeping
/// user-authored command patterns in the view.
pub(super) struct GuardSummary {
    enabled: bool,
    exec: bool,
    custom: usize,
    exceptions: usize,
}

impl GuardSummary {
    fn read(backend: &Backend) -> Option<Self> {
        use vibeshell_native_core::mcp::guard::{GUARD_CONFIG_KEY, GuardConfig};
        let stored = backend.database().get_setting(GUARD_CONFIG_KEY).ok()?;
        let config = GuardConfig::from_stored_json(stored.as_deref());
        Some(Self {
            enabled: config.enabled,
            exec: config.require_for_exec,
            custom: config.custom_patterns.len(),
            exceptions: config.allow_patterns.len(),
        })
    }

    fn view(summary: Option<&Self>, p: Palette, cx: &App) -> Div {
        let Some(guard) = summary else {
            return note(
                p,
                localized!(
                    cx,
                    "Could not read the local command policy.",
                    "无法读取本地命令审批规则。"
                ),
            );
        };
        let flag = |value| tr(cx, if value { "On" } else { "Off" });
        let item = |label: String, value: String| {
            row()
                .py(px(8.))
                .child(div().flex_1().child(label))
                .child(value)
        };
        div()
            .child(item(
                localized!(
                    cx,
                    "Require approval for risky commands",
                    "高风险命令需要审批"
                ),
                flag(guard.enabled).to_owned(),
            ))
            .child(item(
                localized!(
                    cx,
                    "Also gate isolated exec commands",
                    "独立执行的命令也需要审批"
                ),
                flag(guard.enabled && guard.exec).to_owned(),
            ))
            .child(item(
                localized!(cx, "Custom danger keywords", "自定义危险关键词"),
                guard.custom.to_string(),
            ))
            .child(item(
                localized!(cx, "Always-allow keywords", "始终允许的关键词"),
                guard.exceptions.to_string(),
            ))
    }
}

impl Panels {
    pub(super) fn navigate(&mut self, target: Section, w: &mut Window, cx: &mut Context<Self>) {
        self.go_to(target, target != Section::Security, w, cx);
    }

    pub(super) fn go_to(
        &mut self,
        target: Section,
        expand: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.flush_settings(cx) {
            return;
        }
        self.hide_preference_review();
        let s = &mut self.settings;
        s.hosts.clear();
        s.skills.clear();
        s.section = if expand { target } else { Section::Overview };
        s.guard = if s.section == Section::Guard {
            self.profile_backend.as_ref().and_then(GuardSummary::read)
        } else {
            None
        };
        s.confirm = false;
        s.error = None;
        s.saved = false;
        let index = target.index();
        s.anchors[index].focus(w, cx);
        s.scroll.scroll_to_top_of_item(index);
        cx.notify();
    }

    pub(super) fn settings_document(
        &mut self,
        w: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.settings.anchors.is_empty() {
            self.settings.anchors = Section::ORDER.map(|_| cx.focus_handle()).into();
        }
        let mut scroll = div()
            .id("preferences")
            .debug_selector(|| "settings-scroll".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.settings.scroll)
            .on_scroll(cx.listener(|s, _, _, cx| {
                s.dismiss_setting_choices(cx);
            }));
        for (index, area) in Section::ORDER.into_iter().enumerate() {
            let body = match area {
                Section::Overview => self.navigation(p, cx),
                Section::Appearance => self.appearance(p, cx),
                Section::Terminal => self.terminal_settings(p, cx),
                Section::Ssh => section(
                    p,
                    icon::MONITOR,
                    if chinese(cx) {
                        "SSH 默认设置"
                    } else {
                        "SSH Defaults"
                    },
                    localized!(
                        cx,
                        "Default values for new SSH connections.",
                        "新 SSH 连接的默认值。"
                    ),
                    self.ssh_defaults(w, p, cx),
                ),
                Section::Files => section(
                    p,
                    icon::FILES,
                    if chinese(cx) {
                        "文件传输"
                    } else {
                        "File Transfer"
                    },
                    localized!(
                        cx,
                        "Configure recursive SFTP upload and sync behavior.",
                        "配置递归 SFTP 上传和同步行为。"
                    ),
                    self.folder_settings(w, p, cx),
                ),
                Section::Recording => self.recording_settings(p, cx),
                Section::Gateway => self.gateway_link(p, cx),
                Section::About => self.about(p, cx),
                _ => self.editor_section(area, w, p, cx),
            };
            scroll = scroll.child(
                div()
                    .id(("settings-section", index))
                    .debug_selector(move || format!("section-{area:?}"))
                    .track_focus(&self.settings.anchors[index])
                    .focus_visible(move |d| d.border_l_2().border_color(p.accent))
                    .child(body),
            );
        }
        let column = div()
            .size_full()
            .max_w(px(896.))
            .px(px(24.))
            .flex()
            .flex_col()
            .track_focus(&self.settings_focus)
            .child(scroll)
            .when_some(
                self.settings
                    .ssh_error
                    .clone()
                    .or_else(|| self.settings.error.clone()),
                |column, error| {
                    column.child(
                        note(p, error)
                            .id("settings-error")
                            .role(Role::Status)
                            .py(px(8.))
                            .text_color(p.red),
                    )
                },
            );
        let track = self.settings.scroll.clone();
        div()
            .size_full()
            .flex()
            .justify_center()
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, _, w, _| {
                        let view = track.bounds();
                        let max = track.max_offset().y;
                        if max > px(0.) && track.offset().y < px(0.) {
                            let height = view.size.height;
                            let thumb = (height * (height / (height + max))).max(px(24.));
                            let top = view.top() + (height - thumb) * (-track.offset().y / max);
                            let bounds = gpui::Bounds::new(
                                gpui::point(view.right() + px(12.), top),
                                gpui::size(px(4.), thumb),
                            );
                            w.paint_quad(gpui::fill(bounds, p.fg.alpha(0.22)).corner_radii(px(2.)));
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .text_size(px(13.))
            .text_color(p.fg)
            .bg(crate::material::current(cx).panel(p))
            .child(column)
    }

    fn editor_section(
        &mut self,
        area: Section,
        w: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = |en, zh| if chinese(cx) { zh } else { en };
        let (glyph, title, detail, id, label, hint, cta) = match area {
            Section::CloudSync => (
                common::CLOUD,
                lang("Cloud Sync", "云同步"),
                localized!(
                    cx,
                    "Sync workspace data through GitHub Gist, WebDAV, or a portable file.",
                    "通过 GitHub Gist、WebDAV 或便携文件同步工作区数据。"
                ),
                "Cloud sync",
                localized!(cx, "Encrypted cloud sync", "加密云同步"),
                localized!(
                    cx,
                    "Connect a vault, pair a device or transfer a workspace file.",
                    "连接保险库、配对设备或传输工作区文件。"
                ),
                lang("Manage sync", "管理同步"),
            ),
            Section::Prediction => (
                icon::BOT,
                lang("AI Command Prediction", "AI 指令预测"),
                localized!(
                    cx,
                    "Use your own OpenAI-compatible or Claude-compatible API key to predict inline command ghost text.",
                    "使用你自己的 OpenAI 或 Claude 兼容 API 密钥预测行内指令。"
                ),
                "AI prediction",
                localized!(cx, "Prediction provider", "预测服务"),
                if crate::terminal::PredictionSession::active(cx).is_some() {
                    tr(cx, "On for all terminals").to_owned()
                } else {
                    tr(cx, "Prediction settings are kept in memory only.").to_owned()
                },
                lang("Configure", "配置"),
            ),
            Section::Security => (
                "M12 2l8 3v6c0 5-4 9-8 11-4-2-8-6-8-11V5z",
                tr(cx, "Security"),
                localized!(
                    cx,
                    "Manage SSH host key verification and security settings.",
                    "管理 SSH 主机密钥验证和安全设置。"
                ),
                "manage-hosts",
                localized!(cx, "SSH Host Key Fingerprints", "SSH 主机密钥指纹"),
                match self.settings.hosts.count {
                    Some(count) => localized!(
                        cx,
                        "{count} trusted host(s) stored. Manage the list of trusted SSH server fingerprints.",
                        "已存储 {count} 个受信主机。管理受信 SSH 服务器指纹列表。"
                    ),
                    None => localized!(
                        cx,
                        "Manage the list of trusted SSH server fingerprints.",
                        "管理受信 SSH 服务器指纹列表。"
                    ),
                },
                lang("Manage Host Keys", "管理主机密钥"),
            ),
            Section::Network => (
                icon::AGENT,
                tr(cx, "Outbound proxy"),
                localized!(
                    cx,
                    "Choose the route for VibeShell's native network traffic.",
                    "选择 VibeShell 原生网络流量的路由。"
                ),
                "Network",
                localized!(cx, "Network route", "网络路由"),
                localized!(
                    cx,
                    "Direct, environment or custom proxy. Changes apply to new connections.",
                    "可选直连、环境变量或自定义代理。更改仅用于新连接。"
                ),
                lang("Edit route", "编辑路由"),
            ),
            Section::Guard => (
                icon::AGENT,
                lang("Agent command guard", "智能体命令审批"),
                localized!(
                    cx,
                    "Review approval rules for shared sessions and isolated commands.",
                    "查看共享会话和独立执行命令的审批规则。"
                ),
                "guard-summary",
                localized!(cx, "Local command policy", "本地命令审批规则"),
                localized!(
                    cx,
                    "Read-only snapshot. Keyword lists stay private.",
                    "只读快照，不显示关键词内容。"
                ),
                lang("View policy", "查看规则"),
            ),
            Section::Skills => (
                icon::BLOCKS,
                tr(cx, "Skills"),
                localized!(
                    cx,
                    "Manage the VibeShell skill for local AI tools.",
                    "管理本地 AI 工具的 VibeShell 技能。"
                ),
                "Skills",
                tr(cx, "VibeShell skill").to_owned(),
                localized!(
                    cx,
                    "Check which supported tools are installed on this device.",
                    "检查本机已安装的受支持工具。"
                ),
                lang("Detect tools", "检测工具"),
            ),
            Section::Import => (
                icon::OUT,
                tr(cx, "Import preferences"),
                localized!(
                    cx,
                    "Review terminal and appearance preferences before importing.",
                    "先审阅终端和外观偏好，再导入。"
                ),
                "Import preferences",
                tr(cx, "Import Tauri UI preferences").to_owned(),
                localized!(
                    cx,
                    "Use a closed database. Credentials and SSH profiles stay separate.",
                    "使用已关闭的数据库，凭据和 SSH 档案不会导入。"
                ),
                lang("Review import", "审阅导入"),
            ),
            _ => unreachable!(),
        };
        let expanded = self.settings.section == area;
        let mut body = if expanded {
            let form = match area {
                Section::CloudSync => self
                    .cloud_sync_view(w, p, cx)
                    .child(self.settings.cloud.feedback(p, cx)),
                Section::Prediction => self.prediction_view(w, p, cx),
                Section::Network => self.network_view(w, p, cx),
                Section::Security => self.security_view(p, cx),
                Section::Guard => GuardSummary::view(self.settings.guard.as_ref(), p, cx),
                Section::Import => self.preference_migration(p, cx),
                Section::Skills => self.skills_view(p, cx),
                _ => unreachable!(),
            };
            group().py(px(8.)).child(form).child(
                row().justify_end().child(
                    button(cx, p, "Done", move |s, w, cx| s.go_to(area, false, w, cx))
                        .debug_selector(|| "settings-done".into()),
                ),
            )
        } else {
            let open = action(cx, id, cta, p, move |s, w, cx| s.go_to(area, true, w, cx))
                .px(px(16.))
                .h(px(36.))
                .rounded(px(8.))
                .text_size(px(14.))
                .bg(p.fg.alpha(0.06))
                .when(area == Section::Security, |d| {
                    d.gap(px(8.)).child(icon::icon(
                        "M14 2a6 6 0 1 1-2 11L8 17H5v3H2v-5l7-7a6 6 0 0 1 5-6M17 7h.01",
                        16.,
                        p.fg,
                    ))
                })
                .child(cta);
            div().child(setting(p, label, hint, open, true))
        };
        if area == Section::Prediction {
            body = body.child(self.terminal_extras(p, cx));
        }
        section(p, glyph, title, detail, body)
    }

    fn gateway_link(&self, p: Palette, cx: &Context<Self>) -> Div {
        let mut body = row()
            .py(px(12.))
            .child(div().flex_1().child(tr(cx, "Agent review")));
        if self.settings_gateway {
            body = body.child(button(cx, p, "CLI & MCP", |_, w, cx| {
                w.dispatch_action(Box::new(crate::workspace::OpenGateway), cx)
            }));
        } else {
            body = body.child(note(
                p,
                localized!(
                    cx,
                    "Available in the main window with a native backend.",
                    "请在已连接原生后端的主窗口中管理。"
                ),
            ));
        }
        section(
            p,
            icon::BOT,
            if chinese(cx) {
                "智能体网关"
            } else {
                "Agent Gateway"
            },
            localized!(
                cx,
                "Manage local CLI and MCP access, approvals and activity.",
                "管理本地 CLI 和 MCP 访问权限、审批和活动记录。"
            ),
            div().child(body),
        )
    }

    fn about(&mut self, p: Palette, cx: &mut Context<Self>) -> Div {
        let license = self.settings.license;
        let scroll = self.settings.license_scroll.clone();
        let title = "GPL-3.0-only · License / 许可证";
        let disclosure = div().mt(px(16.)).rounded(px(8.)).border_1().border_color(p.fg.alpha(0.13))
            .child(action(cx, "settings-license", title, p, |s, _, _| {
                s.settings.license = !s.settings.license;
            })
            .aria_expanded(license)
            .h(px(44.)).px(px(12.)).rounded(px(8.))
            .text_size(px(14.)).font_weight(FontWeight::MEDIUM)
            .justify_start()
            .child(if license { "▼  " } else { "▶  " })
            .child(title))
            .when(license, |body| {
                body.child(div().px(px(12.)).pb(px(12.)).mt(px(-4.))
                    .child(div().text_size(px(14.)).line_height(px(20.)).text_color(p.fg_dark)
                        .child("Copyright © 2026 Rick (veithly) and contributors. No warranty. Redistribution and modification are permitted under GPLv3."))
                    .child(div().mt(px(12.)).font_family("Menlo")
                    .text_size(px(12.)).line_height(px(16.)).whitespace_normal()
                    .child(concat!(include_str!("../../../../NOTICE"), "\n", include_str!("../../../../LICENSE")))
                    .id("license-text")
                    .debug_selector(|| "license-text".into())
                    .track_scroll(&self.settings.license_scroll)
                    .on_key_down(move |event, w, cx| {
                        let mut offset = scroll.offset();
                        let page = scroll.bounds().size.height - px(18.);
                        match event.keystroke.key.as_str() {
                            "up" => offset.y += px(18.),
                            "down" => offset.y -= px(18.),
                            "pageup" => offset.y += page,
                            "pagedown" | "space" => offset.y -= page,
                            "home" => offset.y = px(0.),
                            "end" => offset.y = -scroll.max_offset().y,
                            _ => return,
                        }
                        scroll.set_offset(offset);
                        w.refresh();
                        cx.stop_propagation();
                    })
                    .focusable()
                    .tab_stop(true)
                    .reveal_on_tab(cx, p, None)
                    .focus_visible(move |s| s.border_1().border_color(p.accent))
                    .max_h(px(256.))
                    .overflow_y_scroll()))
            });
        let details = div().flex().flex_col().flex_1().min_w_0()
            .child(div().text_size(px(20.)).line_height(px(28.)).font_weight(FontWeight::BOLD).child("VibeShell"))
            .child(div().mt(px(4.)).text_color(p.fg_dark).text_size(px(16.)).line_height(px(24.))
                .child(localized!(cx, "Modern SSH & SFTP Terminal", "现代 SSH & SFTP 终端")))
            .child(row().mt(px(16.)).gap(px(8.)).text_size(px(14.)).line_height(px(20.))
                .child(div().text_color(p.fg_dark).child(localized!(cx, "Version:", "版本:")))
                .child(div().font_family("Menlo").child(env!("CARGO_PKG_VERSION"))))
            .child(row().mt(px(8.)).gap(px(8.)).text_size(px(14.)).line_height(px(20.))
                .child(div().text_color(p.fg_dark).child(localized!(cx, "Built with:", "技术栈:")))
                .child("GPUI + Rust"))
            .child(disclosure)
            .child(
                self.updater_view(p, cx)
                    .mt(px(16.))
                    .pt(px(16.))
                    .border_t_1()
                    .border_color(p.bg_hl),
            )
            .child(row().mt(px(24.)).child(action(cx,"GitHub","GitHub",p, |_, _, cx| {
                cx.open_url("https://github.com/veithly/vibeshell")
            }).h(px(36.)).rounded(px(8.)).gap(px(8.)).px(px(16.)).bg(p.fg.alpha(0.08))
            .text_size(px(14.))
            .child(icon::icon("M9 22v-4c-4 1-5-2-6-3m12 7v-4l-1-2c5-1 6-3 6-7l-1-3V2l-4 1h-6L5 2v4L4 9c0 4 1 6 6 7l-1 2",16.,p.fg))
            .child("GitHub").child(icon::icon(icon::OUT,12.,p.fg))));
        let card = div()
            .flex()
            .gap(px(16.))
            .p(px(24.))
            .border_1()
            .border_color(p.bg_hl)
            .rounded(px(8.))
            .bg(p.bg.alpha(0.56))
            .child(
                div()
                    .w(px(45.))
                    .text_color(p.ink())
                    .text_size(px(36.))
                    .line_height(px(40.))
                    .font_weight(FontWeight::BOLD)
                    .child(">_"),
            )
            .child(details);
        let mut reset = row()
            .mt(px(12.))
            .border_t_1()
            .border_color(p.bg_hl)
            .pt(px(24.))
            .pb(px(12.));
        if self.settings.confirm {
            let message = tr(
                cx,
                "Reset preferences and folder rules? Servers, keys, plugins and sessions will be kept.",
            );
            let confirm = button(cx, p, "Confirm reset", |s, w, cx| {
                if !s.settings.confirm || !s.flush_settings(cx) {
                    return;
                }
                s.change(w, cx, |prefs| *prefs = Preferences::default());
                if s.settings.saved {
                    s.settings.ssh = None;
                    cx.set_global(crate::terminal::PredictionSession::default());
                    s.reset_folder_rules(cx);
                }
            })
            .debug_selector(|| "reset-confirm".into())
            .text_color(p.red);
            reset = reset
                .child(div().flex_1().child(message))
                .child(
                    button(cx, p, "Cancel", |s, _, _| s.settings.confirm = false)
                        .debug_selector(|| "reset-cancel".into()),
                )
                .child(confirm);
        } else {
            reset = reset
                .child(
                    div()
                        .flex_1()
                        .child(
                            div()
                                .text_size(px(16.))
                                .line_height(px(24.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(localized!(cx, "Reset Settings", "重置设置")),
                        )
                        .child(
                            note(
                                p,
                                localized!(
                                    cx,
                                    "Restore all settings to their default values.",
                                    "将所有设置恢复为默认值。"
                                ),
                            )
                            .mt(px(2.))
                            .text_size(px(14.))
                            .line_height(px(20.)),
                        ),
                )
                .child(
                    action(
                        cx,
                        "reset-settings",
                        tr(cx, "Reset settings"),
                        p,
                        |s, w, cx| {
                            if !s.flush_settings(cx) {
                                return;
                            }
                            s.navigate(Section::About, w, cx);
                            s.settings.confirm = s.settings.section == Section::About;
                            if s.settings.confirm {
                                s.settings.scroll.scroll_to_bottom();
                            }
                        },
                    )
                    .h(px(38.))
                    .px(px(12.))
                    .rounded(px(8.))
                    .gap(px(8.))
                    .text_size(px(14.))
                    .child(icon::icon(icon::HISTORY, 16., p.red))
                    .child(localized!(cx, "Reset All", "全部重置"))
                    .text_color(p.red)
                    .border_1()
                    .border_color(p.red.alpha(0.5)),
                );
        }
        section(
            p,
            "M12 11v6M12 7h.01M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0",
            tr(cx, "About"),
            localized!(
                cx,
                "Information about VibeShell.",
                "关于 VibeShell 的信息。"
            ),
            div().child(card.my(px(12.))).child(reset.mb(px(36.))),
        )
    }
}
