//! The main workspace owns one grant per desktop lifetime. Closing a panel
//! hides the request; only an explicit, current, visible review can accept it.
use crate::i18n::tr;
use crate::{Dialog, Palette, Workspace, button};
use gpui::{
    ClipboardItem, Context, Div, FocusHandle, FontWeight, Task, Window, div, prelude::*, px,
};
use std::time::Duration;
use vibeshell_native_core::{
    AgentServices, mcp::server::AgentActivityStatus, session::SessionInfo,
    storage::database::StoredAgentActivity,
};

#[derive(Default)]
pub(crate) struct Services {
    host: Option<AgentServices>,
    poll: Option<Task<()>>,
    starting: bool,
    pending: Option<String>,
    reviewed: Option<String>,
    visible: Option<FocusHandle>,
    pub(crate) sessions: Vec<SessionInfo>,
    history: Vec<StoredAgentActivity>,
    before: Option<i64>,
    older: Option<i64>,
    history_open: bool,
    sidebar: bool,
    activity_poll: Option<Task<()>>,
    cli_command: Option<String>,
    expanded: Option<i64>,
    error: Option<String>,
}

impl Services {
    pub(crate) fn running(&self) -> bool {
        self.host.is_some() || self.starting
    }
    pub(crate) fn reset_review(&mut self) {
        self.reviewed = None;
    }
    pub(crate) fn dismiss(&mut self) {
        self.reset_review();
        self.history.clear();
        self.history_open = false;
        self.sidebar = false;
        self.activity_poll = None;
        self.before = None;
        self.older = None;
        self.expanded = None;
        self.cli_command = None;
        self.visible = None;
        self.error = None;
    }
    pub(crate) fn stop(&mut self) {
        self.host = None;
        self.poll = None;
        self.starting = false;
        self.pending = None;
        self.reset_review();
    }
}

// Make terminal controls and bidi overrides visible, not active in a command review.
pub(crate) fn visible(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control()
            || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        {
            result.extend(c.escape_default());
        } else {
            result.push(c);
        }
    }
    result
}

fn cli_command(home: &std::path::Path) -> Option<String> {
    let exe = std::env::current_exe().ok()?.with_file_name(format!(
        "vibeshell-gpui-cli{}",
        std::env::consts::EXE_SUFFIX
    ));
    if !exe.symlink_metadata().ok()?.is_file() {
        return None;
    }
    vibeshell_native_core::cli_prefix(exe.to_str()?, home.to_str()?, cfg!(windows))
        .map(|prefix| format!("{prefix} sessions"))
}

impl Workspace {
    pub(crate) fn pending_review(&self) -> bool {
        self.services.pending.is_some()
    }

    pub(crate) fn history_visible(&self) -> bool {
        self.services.sidebar
    }

    pub(crate) fn show_activity_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_some() || self.owner.is_some() {
            return;
        }
        if self.history_visible() {
            self.services.dismiss();
        } else {
            if let Some(session) = self
                .chrome_target(self.active, cx)
                .map(|t| t.session.read(cx))
                && session.panel == Some(crate::panels::Page::Files)
            {
                let panel = session.panels.clone();
                panel.update(cx, |p, cx| p.close(cx));
                if panel.read(cx).is_dirty() {
                    return;
                }
            }
            self.services.sidebar = true;
            if let Err(e) = &self.backend {
                self.services.error = Some(e.clone());
            } else {
                self.watch_activity(window, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn history_sidebar(&self, p: Palette, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let state = &self.services;
        let mut list = div()
            .id("activity-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .text_size(px(13.))
            .text_color(p.fg_dark);
        if let Some(error) = &state.error {
            list = list.child(div().p_3().text_color(p.red).child(error.clone()));
        } else if state.history.is_empty() {
            list = list.child(div().px_3().py_6().child(crate::i18n::localized!(
                cx,
                "No history yet",
                "暂无历史记录"
            )));
        }
        for (i, item) in state.history.iter().enumerate() {
            let color = match item.event.status {
                AgentActivityStatus::Failed => p.red,
                AgentActivityStatus::Started => p.fg_dark,
                AgentActivityStatus::Succeeded => p.fg,
            };
            let origin = match item.origin.as_deref() {
                Some("user") => tr(cx, "User"),
                Some("cli") => "Agent (CLI)",
                Some(other) => other,
                None => "Agent (MCP)",
            };
            let time = chrono::DateTime::from_timestamp_millis(item.event.timestamp)
                .map(|dt| {
                    dt.with_timezone(&chrono::Local)
                        .format("%H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default();
            let mut row = div()
                .px_3()
                .py(px(10.))
                .border_b_1()
                .border_color(p.fg.alpha(0.13))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(visible(origin))
                        .child(time),
                )
                .child(
                    div()
                        .my_1()
                        .whitespace_normal()
                        .font_family("monospace")
                        .text_size(px(12.))
                        .text_color(color)
                        .child(visible(&item.event.summary)),
                );
            if let Some(target) = item.event.session_id.clone() {
                let short = target.chars().take(8).collect::<String>();
                if let Some(tab) = self
                    .tabs
                    .iter()
                    .find(|t| t.session.read(cx).connected.as_ref() == Some(&target))
                {
                    let id = tab.id;
                    let title = format!("{} · {}", tab.session.read(cx).title, short);
                    row = row.child(
                        div()
                            .id(("activity-target", i))
                            .role(gpui::Role::Button)
                            .aria_label(title.clone())
                            .truncate()
                            .cursor_pointer()
                            .underline()
                            .child(title)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.tabs.iter().any(|t| {
                                    t.id == id
                                        && t.session.read(cx).connected.as_ref() == Some(&target)
                                }) {
                                    s.activate(id, w, cx);
                                }
                            })),
                    );
                } else {
                    row = row.child(visible(&short));
                }
            }
            list = list.child(row);
        }
        if let Some(before) = state.older {
            list = list.child(
                button(cx, "Older activity", p, false)
                    .on_click(cx.listener(move |s, _, _, cx| s.show_activity(Some(before), cx))),
            );
        }
        if state.before.is_some() {
            list = list.child(
                button(cx, "Latest", p, false)
                    .on_click(cx.listener(|s, _, _, cx| s.show_activity(None, cx))),
            );
        }
        div()
            .id("workspace-history")
            .debug_selector(|| "history-sidebar".into())
            .flex_none()
            .w(px(320.))
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(p.fg.alpha(0.13))
            .bg(crate::material::current(cx).panel(p))
            .child(
                div()
                    .h(px(40.))
                    .flex_none()
                    .px_3()
                    .flex()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(p.fg.alpha(0.13))
                    .bg(p.fg.alpha(0.06))
                    .child(crate::icon::icon(crate::icon::HISTORY, 16., p.fg))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(if p.is_light() {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::LIGHT
                            })
                            .child(crate::i18n::localized!(cx, "History", "历史记录")),
                    )
                    .child(
                        crate::launcher::tool_icon(
                            cx,
                            "Close history",
                            crate::icon::CLOSE,
                            p,
                            14.,
                            p.fg_dark,
                        )
                        .size(px(28.))
                        .hover(move |d| d.bg(p.fg.alpha(0.06)))
                        .debug_selector(|| "close-history".into())
                        .on_click(cx.listener(|s, _, w, cx| s.show_activity_history(w, cx))),
                    ),
            )
            .child(list)
    }

    pub(crate) fn show_services(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.owner.is_some() || self.dialog.is_some() {
            return;
        }
        self.cancel_remote_checks();
        self.cancel_gesture(cx);
        if self.history_visible() {
            self.services.dismiss();
        }
        self.dialog = Some(Dialog::Services);
        self.services.visible = Some(cx.focus_handle());
        self.services.cli_command = self
            .backend
            .as_ref()
            .ok()
            .and_then(|b| cli_command(b.cli_home()));
        self.focus.focus(window, cx);
        self.refresh_services(cx);
    }

    pub(crate) fn resume_services(&mut self, cx: &mut Context<Self>) {
        self.services.reset_review();
        if let Some(host) = &self.services.host {
            self.services.pending = host.pending().first().map(|r| r.id.clone());
            cx.notify();
        }
        if self.dialog == Some(Dialog::Services) {
            self.refresh_services(cx);
            if self.services.history_open && self.services.before.is_none() {
                self.show_activity(None, cx);
            }
        }
    }

    fn refresh_services(&mut self, cx: &mut Context<Self>) {
        let Ok(backend) = &self.backend else {
            return;
        };
        match backend.live_sessions() {
            Ok(list) => self.services.sessions = list,
            Err(error) => {
                self.services.sessions.clear();
                self.services.error = Some(error);
            }
        }
        cx.notify();
    }

    fn watch_activity(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.show_activity(None, cx);
        if self.services.activity_poll.is_some() {
            return;
        }
        self.services.activity_poll = Some(cx.spawn_in(w, async move |weak, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let Ok(()) = weak.update_in(cx, |s, w, cx| {
                    let history_visible =
                        s.history_visible() && s.dialog.is_none() && w.is_visible();
                    if !(s.service_panel_visible(w) || history_visible)
                        || s.services.before.is_some()
                    {
                        return;
                    }
                    let after = s
                        .services
                        .history
                        .first()
                        .map(|row| row.sequence)
                        .unwrap_or(0);
                    if let Ok(backend) = &s.backend
                        && backend
                            .database()
                            .activity_page(Some(after), None, 1, false)
                            .is_ok_and(|rows| !rows.is_empty())
                    {
                        let expanded = s.services.expanded;
                        s.show_activity(None, cx);
                        s.services.expanded = expanded;
                    }
                }) else {
                    break;
                };
            }
        }));
    }

    fn show_activity(&mut self, before: Option<i64>, cx: &mut Context<Self>) {
        const PAGE: usize = 30;
        let Ok(backend) = &self.backend else {
            return;
        };
        let state = &mut self.services;
        state.history_open = true;
        state.before = before;
        state.older = None;
        state.history.clear();
        state.expanded = None;
        match backend
            .database()
            .activity_page(None, before, PAGE as u32 + 1, false)
        {
            Ok(mut entries) => {
                if entries.len() > PAGE {
                    entries.truncate(PAGE);
                    state.older = entries.last().map(|r| r.sequence);
                }
                // Preserve the page cursor even when Started and its completion
                // share a page. Do not remove either from the audit store.
                let mut ids = std::collections::HashSet::new();
                entries.retain(|item| ids.insert(item.event.id.clone()));
                state.history = entries;
            }
            Err(_) => state.error = Some("Cannot read this profile’s activity log.".into()),
        }
        cx.notify();
    }

    fn start_services(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.service_panel_visible(w) || self.services.running() {
            return;
        }
        let Ok(backend) = self.backend.clone() else {
            return;
        };
        self.services.error = None;
        self.services.starting = true;
        cx.notify();
        let result = cx.background_spawn(async move {
            backend.start_agent_services().map_err(|e| format!("{e:#}"))
        });
        self.services.poll = Some(cx.spawn_in(w, async move |weak, cx| {
            let started = result.await;
            let keep = weak.update_in(cx, |s, w, cx| {
                s.services.starting = false;
                cx.notify();
                if !s.service_panel_visible(w) {
                    return false;
                }
                match started {
                    Ok(host) => s.services.host = Some(host),
                    Err(error) => {
                        s.services.error = Some(error);
                        return false;
                    }
                }
                true
            });
            if !matches!(keep, Ok(true)) {
                return;
            }
            let mut ticks = 0;
            loop {
                ticks += 1;
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let keep = weak.update_in(cx, |s, w, cx| {
                    let Some(host) = &s.services.host else {
                        return false;
                    };
                    if !host.running() {
                        s.services.host = None;
                        s.services.pending = None;
                        s.notice = Some(
                            "CLI & MCP stopped. Reopen the panel to start a new connection.".into(),
                        );
                        cx.notify();
                        return false;
                    }
                    let id = host.pending().first().map(|r| r.id.clone());
                    if id != s.services.pending {
                        s.services.pending = id;
                        s.services.reset_review();
                        if s.service_panel_visible(w) {
                            s.refresh_services(cx);
                        }
                        cx.notify();
                    } else if ticks % 7 == 0 && s.service_panel_visible(w) {
                        if let Ok(backend) = &s.backend
                            && let Ok(list) = backend.live_sessions()
                            && list != s.services.sessions
                        {
                            s.services.sessions = list;
                            cx.notify();
                        }
                    }
                    true
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn service_panel_visible(&self, window: &Window) -> bool {
        self.dialog == Some(Dialog::Services)
            && window.is_visible()
            && self
                .services
                .visible
                .as_ref()
                .is_some_and(|h| h.is_rendered(window))
    }

    fn decide(&mut self, id: &str, accept: bool, w: &Window, cx: &mut Context<Self>) {
        if !self.service_panel_visible(w)
            || !w.is_window_active()
            || (accept && self.services.reviewed.as_deref() != Some(id))
        {
            return;
        }
        self.services.reset_review();
        if !self
            .services
            .host
            .as_ref()
            .is_some_and(|h| h.decide(id, accept))
        {
            self.services.error = Some("This request is no longer pending.".into());
        }
        self.services.pending = None;
        cx.notify();
    }

    fn attach_live(&mut self, info: &SessionInfo, w: &mut Window, cx: &mut Context<Self>) {
        if !self.service_panel_visible(w) {
            return;
        }
        if let Some(t) = self
            .tabs
            .iter()
            .find(|t| t.session.read(cx).connected.as_ref() == Some(&info.id))
        {
            let id = t.id;
            self.dismiss(w, cx);
            self.activate(id, w, cx);
            return;
        }
        if let Err(error) = self.attach_tab(info, w, cx) {
            self.services.error = Some(error);
            self.refresh_services(cx);
        }
    }

    pub(crate) fn services_view(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let state = &self.services;
        let row = || div().flex().items_center().gap_2().flex_none();
        let heading = |label: &'static str| {
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(16.))
                .child(tr(cx, label))
        };
        let mut panel = div()
            .size_full()
            .flex()
            .flex_col()
            .when_some(state.visible.as_ref(), |d, h| d.track_focus(h))
            .child(
                row()
                    .px_5()
                    .py_3()
                    .border_b_1()
                    .border_color(p.bg_hl)
                    .child(heading("CLI & MCP"))
                    .child(
                        div()
                            .flex_1()
                            .text_color(if state.host.is_some() {
                                p.green
                            } else {
                                p.fg_dark
                            })
                            .child(if state.host.is_some() {
                                tr(cx, "On for this profile")
                            } else if state.starting {
                                tr(cx, "Starting…")
                            } else {
                                tr(cx, "Off")
                            }),
                    )
                    .when(state.host.is_some(), |d| {
                        d.child(
                            button(cx, "Stop access", p, false)
                                .text_color(p.red)
                                .debug_selector(|| "services-stop".into())
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.services.stop();
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        button(cx, "Done", p, false)
                            .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                    ),
            );
        if let Some(error) = &state.error {
            panel = panel.child(div().px_5().py_2().text_color(p.red).child(error.clone()));
        }
        let mut body = div().flex().flex_none().flex_col().gap_3().p_5();
        if let Some(host) = &state.host {
            if let Some(request) = host.pending().into_iter().next() {
                let deny = request.id.clone();
                let id = request.id.clone();
                let session = request
                    .session_id
                    .as_deref()
                    .unwrap_or(tr(cx, "No session"));
                let target = state
                    .sessions
                    .iter()
                    .find(|s| s.id == session)
                    .map(|s| format!("{} · ", visible(&s.server_name)))
                    .unwrap_or_default();
                let approve = if state.reviewed.as_ref() == Some(&id) {
                    button(cx, "Allow once", p, true)
                        .debug_selector(|| "services-allow".into())
                        .on_click(cx.listener(move |s, _, w, cx| s.decide(&id, true, w, cx)))
                } else {
                    button(cx, "Review command", p, false)
                        .debug_selector(|| "services-review".into())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if s.service_panel_visible(w)
                                && w.is_window_active()
                                && s.services.host.as_ref().is_some_and(|h| {
                                    h.pending().first().is_some_and(|r| r.id == id)
                                })
                            {
                                s.services.reviewed = Some(id.clone());
                                cx.notify();
                            }
                        }))
                };
                body = body
                    .child(heading("Command awaiting approval"))
                    .child(
                        div()
                            .text_color(p.fg_dark)
                            .child(format!("{} · {target}{session}", visible(&request.tool))),
                    )
                    .child(
                        div()
                            .id(format!("cmd-{}", request.id))
                            .max_h(px(150.))
                            .overflow_scroll()
                            .bg(p.bg_dark)
                            .p_3()
                            .rounded_md()
                            .child(div().whitespace_normal().child(visible(&request.command))),
                    )
                    .child(
                        div()
                            .text_color(p.red)
                            .child(visible(&request.reasons.join(" · "))),
                    )
                    .child(
                        row()
                            .id(format!("decision-{}", request.id))
                            .child(
                                div()
                                    .flex_1()
                                    .text_color(p.fg_dark)
                                    .child(tr(cx, "Expires after 60 seconds")),
                            )
                            .child(
                                button(cx, "Deny", p, false)
                                    .debug_selector(|| "services-deny".into())
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.decide(&deny, false, w, cx)
                                    })),
                            )
                            .child(approve),
                    );
            }
            let status = host.status();
            let path = status.manifest_path;
            if let Some(command) = state.cli_command.clone() {
                let label = if cfg!(windows) {
                    "Copy PowerShell command"
                } else {
                    "Copy command"
                };
                body = body.child(
                    row()
                        .child(div().flex_1().child("vibeshell-gpui-cli sessions"))
                        .child(
                            button(cx, label, p, false)
                                .debug_selector(|| "services-copy-cli".into())
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        command.clone(),
                                    ))
                                })),
                        ),
                );
            } else {
                body = body.child(div().text_color(p.fg_dark).child(tr(
                    cx,
                    "No bundled CLI command available. Use the matching GPUI CLI for this profile.",
                )));
            }
            body=body.child(row().child(div().flex_1().child(format!("MCP  {}/mcp",status.endpoint.unwrap_or_default())))
                    .child(button(cx, "Copy manifest path",p,false).on_click(cx.listener(move |_,_,_,cx| cx.write_to_clipboard(ClipboardItem::new_string(path.clone()))))))
                .child(div().text_color(p.fg_dark).child(tr(cx, "Use the manifest with a trusted local client. It contains a private access token. Access ends when you stop it or quit.")));
            if let Ok(backend) = &self.backend {
                body = body.child(div().text_color(p.fg_dark).child(format!(
                    "{}: {}",
                    tr(cx, "File exchange"),
                    backend.agent_exchange().display()
                )));
            }
        } else {
            body=body.child(heading("Connect local tools"))
                .child(tr(cx, "Allow programs running as your user to manage this profile’s saved servers, SSH sessions and files. MCP clients need the local access token."))
                .child(div().text_color(p.fg_dark).child(tr(cx, "Only commands flagged by the guard require approval. For read-only access, use Agent review in a connected tab.")));
            if !state.starting {
                body = body.child(
                    row().child(
                        button(cx, "Enable CLI & MCP", p, true)
                            .debug_selector(|| "services-enable".into())
                            .on_click(cx.listener(|s, _, w, cx| s.start_services(w, cx))),
                    ),
                );
            }
        }
        body = body.child(
            row()
                .pt_3()
                .border_t_1()
                .border_color(p.bg_hl)
                .child(heading("Live sessions"))
                .child(div().flex_1())
                .child(
                    button(cx, "Refresh", p, false)
                        .debug_selector(|| "services-refresh".into())
                        .on_click(cx.listener(|s, _, _, cx| s.refresh_services(cx))),
                ),
        );
        if state.sessions.is_empty() {
            body = body.child(
                div()
                    .text_color(p.fg_dark)
                    .child(tr(cx, "No active SSH sessions in this profile.")),
            );
        }
        for info in &state.sessions {
            let entry = info.clone();
            let open = self
                .tabs
                .iter()
                .any(|t| t.session.read(cx).connected.as_ref() == Some(&entry.id));
            let elsewhere = !open
                && self
                    .backend
                    .as_ref()
                    .is_ok_and(|b| b.is_displayed(&entry.id));
            let label = if open { "Show tab" } else { "Attach" };
            let name = if info.container.is_some() {
                format!("Docker · {}", info.server_name)
            } else {
                info.server_name.clone()
            };
            body = body.child(
                row()
                    .id(format!("live-{}", info.id))
                    .child(
                        div().flex_1().child(visible(&name)).child(
                            div()
                                .text_color(p.fg_dark)
                                .text_size(px(13.))
                                .child(info.id.clone()),
                        ),
                    )
                    .when(elsewhere, |d| {
                        d.child(
                            div()
                                .text_color(p.fg_dark)
                                .child(tr(cx, "In another window")),
                        )
                    })
                    .when(!elsewhere, |d| {
                        d.child(
                            button(cx, label, p, false)
                                .debug_selector(|| "services-attach".into())
                                .on_click(
                                    cx.listener(move |s, _, w, cx| s.attach_live(&entry, w, cx)),
                                ),
                        )
                    }),
            );
        }
        body = body.child(
            row()
                .pt_3()
                .border_t_1()
                .border_color(p.bg_hl)
                .child(heading("Activity"))
                .child(div().flex_1())
                .child(
                    button(
                        cx,
                        if state.history_open {
                            "Latest"
                        } else {
                            "Show activity"
                        },
                        p,
                        false,
                    )
                    .debug_selector(|| "services-history".into())
                    .on_click(cx.listener(|s, _, w, cx| s.watch_activity(w, cx))),
                ),
        );
        if state.history_open {
            if state.history.is_empty() {
                body = body.child(tr(cx, "No recorded activity yet."));
            }
            for (index, item) in state.history.iter().enumerate() {
                let (status, color) = match item.event.status {
                    AgentActivityStatus::Started => ("Started", p.fg_dark),
                    AgentActivityStatus::Failed => ("Failed", p.red),
                    AgentActivityStatus::Succeeded => ("Succeeded", p.green),
                };
                let origin = match item.origin.as_deref() {
                    Some("user") => tr(cx, "User"),
                    Some("cli") => "CLI",
                    Some(other) => other,
                    None => "MCP",
                };
                let target = item.event.session_id.as_deref().unwrap_or("");
                let seq = item.sequence;
                let full = state.expanded == Some(seq);
                let end = item.event.summary.char_indices().nth(512).map(|(i, _)| i);
                let summary = match (end, full) {
                    (Some(end), false) => format!("{}…", visible(&item.event.summary[..end])),
                    _ => visible(&item.event.summary),
                };
                let time = chrono::DateTime::from_timestamp_millis(item.event.timestamp)
                    .map(|dt| {
                        dt.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M:%S")
                            .to_string()
                    })
                    .unwrap_or_default();
                body = body.child(
                    div()
                        .id(("activity", seq as u64))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .border_t_1()
                        .border_color(p.bg_hl)
                        .pt_2()
                        .child(
                            row()
                                .child(div().text_color(color).child(tr(cx, status)))
                                .child(format!(
                                    "{} · {}",
                                    visible(origin),
                                    visible(&item.event.tool)
                                ))
                                .child(div().flex_1())
                                .when_some(
                                    self.tabs.iter().find(|tab| {
                                        tab.session.read(cx).connected.as_deref() == Some(target)
                                    }),
                                    |r, tab| {
                                        let id = tab.id;
                                        let session = target.to_owned();
                                        r.child(
                                            button(cx, "Show tab", p, false)
                                                .debug_selector(move || {
                                                    format!("activity-tab-{index}")
                                                })
                                                .on_click(cx.listener(move |s, _, w, cx| {
                                                    if s.tabs.iter().any(|t| {
                                                        t.id == id
                                                            && t.session.read(cx).connected.as_ref()
                                                                == Some(&session)
                                                    }) {
                                                        s.dismiss(w, cx);
                                                        s.activate(id, w, cx);
                                                    }
                                                })),
                                        )
                                    },
                                )
                                .when(end.is_some(), |r| {
                                    r.child(
                                        button(
                                            cx,
                                            if full { "Collapse" } else { "Show full text" },
                                            p,
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(move |s, _, _, cx| {
                                                s.services.expanded = (!full).then_some(seq);
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_color(p.fg_dark)
                                .text_size(px(13.))
                                .child(format!("{time}  #{}  {}", seq, visible(target))),
                        )
                        .child(div().whitespace_normal().child(summary)),
                );
            }
            if let Some(before) = state.older {
                body = body.child(
                    row().child(
                        button(cx, "Older activity", p, false)
                            .debug_selector(|| "services-older".into())
                            .on_click(
                                cx.listener(move |s, _, _, cx| s.show_activity(Some(before), cx)),
                            ),
                    ),
                );
            }
        }
        panel.child(
            div()
                .id(format!(
                    "services-body-{}-{}",
                    state.before.unwrap_or_default(),
                    state.pending.as_deref().unwrap_or_default()
                ))
                .debug_selector(|| "services-body".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(body),
        )
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod tests {
    use super::*;
    use crate::{Theme, panels};
    use gpui::{TestAppContext, VisualTestContext, size};
    use std::{sync::atomic::Ordering, time::Instant};
    use vibeshell_native_core::{SshFixture, Target, mcp::guard::GUARD_CONFIG_KEY};

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let start = Instant::now();
        loop {
            if let Some(bounds) = cx.debug_bounds(selector) {
                cx.simulate_click(bounds.center(), Default::default());
                cx.run_until_parked();
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "Missing {selector}"
            );
            std::thread::sleep(Duration::from_millis(20));
            cx.executor().advance_clock(Duration::from_millis(180));
            cx.run_until_parked();
        }
    }

    // Use the root-lockfile binary from the extracted package against this
    // GPUI-lockfile owner. An explicit home must outrank even a live default.
    fn check_packaged_cli(
        cli: &std::ffi::OsStr,
        home: &std::path::Path,
        expected_session: Option<&str>,
    ) {
        let other = home.join("other profile");
        for (default, explicit, expected) in [
            (home, None, expected_session),
            (other.as_path(), Some(home), expected_session),
            (home, Some(other.as_path()), None),
        ] {
            let mut command = std::process::Command::new(cli);
            if let Some(path) = explicit {
                command.arg("--gpui-home").arg(path);
            }
            let result = command
                .arg("sessions")
                .env("VIBESHELL_GPUI_DATA_DIR", default)
                .env("VIBESHELL_IPC_NAME", "ignored-legacy-override")
                .env("VIBESHELL_SKIP_SKILL_AUTO_INSTALL", "1")
                .output()
                .unwrap();
            if let Some(sid) = expected {
                assert!(result.status.success());
                let output = String::from_utf8(result.stdout).unwrap();
                let mut lines = output.lines();
                assert_eq!(lines.next(), Some("Active sessions:"));
                assert_eq!(lines.next().unwrap().split_whitespace().next(), Some(sid));
                assert_eq!(lines.next(), None);
            } else {
                assert!(!result.status.success());
                assert!(String::from_utf8_lossy(&result.stderr).contains("GPUI is unavailable"));
            }
            assert!(!other.exists());
        }
    }

    fn connected(
        cx: &mut TestAppContext,
    ) -> (
        SshFixture,
        gpui::Entity<Workspace>,
        &mut VisualTestContext,
        String,
    ) {
        let fixture = SshFixture::new();
        fixture
            .backend
            .database()
            .set_setting(GUARD_CONFIG_KEY, r#"{"customPatterns":["desktop-review"]}"#)
            .unwrap();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(Theme("paper-white".into()));
        });
        let (workspace, cx) = cx.add_window_view(|w, cx| {
            Workspace::new(Ok(fixture.backend.clone()), None, Ok(None), w, cx)
        });
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        assert!(cx.update(|w, _| w.is_window_active()));
        cx.simulate_accessibility_activation();
        cx.simulate_resize(size(px(1200.), px(800.)));
        cx.update(|window, cx| {
            workspace.update(cx, |s, cx| {
                // No autosave outside the fixture.
                s.restore = Some(crate::snapshot::Snapshot {
                    theme: "paper-white".into(),
                    tabs: vec![],
                    active: None,
                    groups: vec![],
                    detached: vec![],
                });
                s.launch(
                    fixture.profile.name.clone(),
                    Target::Saved(fixture.profile.id.clone()),
                    window,
                    cx,
                );
            })
        });
        cx.run_until_parked();
        click(cx, "trust-and-connect");
        crate::ui_tests::wait_for_ssh(cx);
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "toolbar-Agent review");
        let sid = cx.read_entity(&workspace, |s, cx| {
            s.current().unwrap().read(cx).connected.clone().unwrap()
        });
        (fixture, workspace, cx, sid)
    }

    #[gpui::test]
    fn desktop_reviews_one_request_and_reattaches_the_same_shell(cx: &mut TestAppContext) {
        let (fixture, workspace, cx, sid) = connected(cx);
        let cli = std::env::var_os("VIBESHELL_TEST_GPUI_CLI");
        if let Some(cli) = &cli {
            check_packaged_cli(cli, fixture.backend.cli_home(), None);
        }
        enable(cx);
        if let Some(cli) = &cli {
            check_packaged_cli(cli, fixture.backend.cli_home(), Some(&sid));
        }
        let denied = fixture.request_test_input(sid.clone());
        click(cx, "services-review");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "desktop-services");
        assert!(cx.debug_bounds("services-allow").is_none());
        click(cx, "services-deny");
        assert!(!denied.join().unwrap());
        let approved = fixture.request_test_input(sid.clone());
        click(cx, "services-review");
        click(cx, "services-allow");
        assert!(approved.join().unwrap());
        click(cx, "services-history");
        cx.read_entity(&workspace, |s, _| {
            assert!(
                s.services
                    .history
                    .iter()
                    .any(|entry| entry.event.tool == "session_send_input"
                        && entry.event.status == AgentActivityStatus::Succeeded)
            )
        });
        click(cx, "services-stop");
        if let Some(cli) = &cli {
            check_packaged_cli(cli, fixture.backend.cli_home(), None);
        }
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|w, cx| workspace.update(cx, |s, cx| s.ask_close(s.active.unwrap(), w, cx)));
        cx.run_until_parked();
        click(cx, "detach-session");
        cx.read_entity(&workspace, |s, _| assert!(s.tabs.is_empty()));
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "desktop-services");
        click(cx, "services-attach");
        crate::ui_tests::wait_for_ssh(cx);
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "toolbar-Agent review");
        cx.read_entity(&workspace, |s, cx| {
            assert_eq!(s.current().unwrap().read(cx).connected.as_ref(), Some(&sid))
        });
        assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
        if cli.is_some()
            && let Some(receipt) = std::env::var_os("VIBESHELL_TEST_GPUI_RECEIPT")
        {
            use std::io::Write;
            std::fs::File::create_new(receipt)
                .unwrap()
                .write_all(b"owner-session-matched")
                .unwrap();
        }
    }

    fn enable(cx: &mut VisualTestContext) {
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "desktop-services");
        click(cx, "services-enable");
        click(cx, "services-refresh");
        let start = Instant::now();
        while cx.debug_bounds("services-stop").is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "Gateway did not start"
            );
            cx.executor().advance_clock(Duration::from_millis(170));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn advance(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_millis(180));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn review_resets_on_return_and_dies_with_its_session(cx: &mut TestAppContext) {
        let (fixture, workspace, cx, sid) = connected(cx);
        enable(cx);
        let request = fixture.request_test_input(sid.clone());
        click(cx, "services-review");
        assert!(cx.debug_bounds("services-allow").is_some());
        cx.deactivate_window();
        cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
        cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        assert!(cx.debug_bounds("services-allow").is_none());
        click(cx, "services-review");
        let id = cx.read_entity(&workspace, |s, _| s.services.reviewed.clone().unwrap());
        let session = cx.read_entity(&workspace, |s, _| s.current().unwrap().clone());
        cx.read_entity(&session, |s, _| s.disconnect_for_test());
        let deadline = Instant::now() + Duration::from_secs(6);
        while !fixture.backend.live_sessions().unwrap().is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(15));
        }
        // Even before the poller wakes, the reviewed button cannot grant access.
        cx.read_entity(&workspace, |s, _| {
            assert!(!s.services.host.as_ref().unwrap().decide(&id, true))
        });
        assert!(!request.join().unwrap());
        advance(cx);
        assert!(cx.debug_bounds("services-allow").is_none());
        cx.read_entity(&workspace, |s, _| {
            assert!(s.services.pending.is_none() && s.services.reviewed.is_none());
            assert!(s.services.host.as_ref().unwrap().pending().is_empty());
        });
        click(cx, "services-history");
        cx.read_entity(&workspace, |s, _| {
            assert!(
                s.services
                    .history
                    .iter()
                    .any(|e| e.event.tool == "session_send_input"
                        && e.event.status == AgentActivityStatus::Failed)
            );
            assert!(
                !s.services
                    .history
                    .iter()
                    .any(|e| e.event.tool == "mcp.input")
            );
        });
        click(cx, "services-stop");
    }

    #[gpui::test]
    #[ignore = "waits for the production gateway's 60 second approval deadline"]
    fn approval_expires_while_hidden(cx: &mut TestAppContext) {
        let (fixture, workspace, cx, sid) = connected(cx);
        enable(cx);
        let started = Instant::now();
        let request = fixture.request_test_input(sid);
        click(cx, "services-review");
        let id = cx.read_entity(&workspace, |s, _| s.services.reviewed.clone().unwrap());
        cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
        assert!(!request.join().unwrap());
        assert!(started.elapsed() >= Duration::from_secs(59));
        cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
        cx.run_until_parked();
        cx.read_entity(&workspace, |s, _| {
            assert!(!s.services.host.as_ref().unwrap().decide(&id, true));
            assert!(s.services.pending.is_none() && s.services.reviewed.is_none());
        });
        assert!(cx.debug_bounds("services-allow").is_none());
        click(cx, "services-history");
        cx.read_entity(&workspace, |s, _| {
            assert!(
                s.services
                    .history
                    .iter()
                    .any(|e| e.event.tool == "session_send_input"
                        && e.event.status == AgentActivityStatus::Failed)
            );
            assert!(
                !s.services
                    .history
                    .iter()
                    .any(|e| e.event.tool == "mcp.input")
            );
        });
        click(cx, "services-stop");
    }

    #[gpui::test]
    fn activity_origin_older_page_and_foreground_refresh(cx: &mut TestAppContext) {
        let (fixture, workspace, cx, sid) = connected(cx);
        let db = fixture.backend.database();
        for i in 0..31 {
            db.record_history_action("cli", "cli.input", &sid, &format!("example {i}"), true)
                .unwrap();
        }
        enable(cx);
        click(cx, "services-history");
        cx.read_entity(&workspace, |s, _| {
            assert_eq!(s.services.history.len(), 30);
            let item = &s.services.history[0];
            assert_eq!(item.origin.as_deref(), Some("cli"));
            assert_eq!(item.event.session_id.as_deref(), Some(sid.as_str()));
            assert_eq!(item.event.summary, "example 30");
        });
        let position = cx.debug_bounds("services-body").unwrap().center();
        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-6000.))),
            ..Default::default()
        });
        cx.run_until_parked();
        click(cx, "services-older");
        cx.read_entity(&workspace, |s, _| {
            assert_eq!(s.services.history[0].event.summary, "example 0");
            assert!(s.services.older.is_none());
        });
        click(cx, "services-history");
        cx.deactivate_window();
        db.record_history_action("user", "input", &sid, "new while away", true)
            .unwrap();
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        cx.read_entity(&workspace, |s, _| {
            let item = &s.services.history[0];
            assert_eq!(item.origin.as_deref(), Some("user"));
            assert_eq!(item.event.summary, "new while away");
        });
        db.record_history_action("cli", "cli.input", &sid, "arrived live", true)
            .unwrap();
        cx.executor().advance_clock(Duration::from_millis(1100));
        cx.run_until_parked();
        cx.read_entity(&workspace, |s, _| {
            assert_eq!(s.services.history[0].event.summary, "arrived live")
        });
        click(cx, "activity-tab-0");
        cx.read_entity(&workspace, |s, cx| {
            assert!(s.dialog.is_none());
            assert_eq!(s.current().unwrap().read(cx).connected.as_ref(), Some(&sid));
        });
        click(cx, "Close");
        cx.simulate_input("echo review-activity");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let start = Instant::now();
        while !fixture
            .backend
            .recent_commands(&sid)
            .unwrap()
            .iter()
            .any(|c| c == "echo review-activity")
        {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(15));
            advance(cx);
        }
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "desktop-services");
        click(cx, "services-history");
        cx.read_entity(&workspace, |s, _| {
            let item = &s.services.history[0];
            assert_eq!(item.origin.as_deref(), Some("user"));
            assert_eq!(item.event.session_id.as_ref(), Some(&sid));
            assert_eq!(item.event.summary, "echo review-activity");
        });
        click(cx, "services-stop");
    }
}
