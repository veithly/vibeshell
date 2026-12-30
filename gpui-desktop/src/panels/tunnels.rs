//! Per-session forwarding. A saved rule is inert until explicitly reviewed
//! and started. The session, not the visibility of this panel, owns listeners.
use super::{Panels, button, field, input, row};
use crate::i18n::{localized, tr};
use crate::theme::Palette;
use gpui::{App, Context, Div, Entity, FontWeight, Window, div, prelude::*, px};
use gpui_base::input::InputState;
use std::{sync::mpsc::TryRecvError, time::Duration};
use vibeshell_native_core::{
    Backend, TunnelAction as Action, TunnelSnapshot,
    storage::{TunnelConfig, TunnelStatus, TunnelType},
};

#[cfg(all(test, feature = "ui-tests"))]
mod tests;

struct Target {
    backend: Backend,
    session: String,
    server: String,
    name: String,
}

enum Review {
    Start(TunnelConfig),
    Delete(TunnelConfig),
}

#[derive(Default)]
pub(super) struct Tunnels {
    target: Option<Target>,
    local: bool,
    snapshot: TunnelSnapshot,
    busy: Option<&'static str>,
    error: Option<String>,
    review: Option<Review>,
    form: Option<Form>,
}

impl Tunnels {
    pub(super) fn hide(&mut self) {
        self.review = None;
    }
}

struct Form {
    previous: Option<TunnelConfig>,
    kind: TunnelType,
    bind: Entity<InputState>,
    port: Entity<InputState>,
    destination: Entity<InputState>,
    target_port: Entity<InputState>,
}

impl Form {
    fn new(previous: Option<TunnelConfig>, window: &mut Window, cx: &mut Context<Panels>) -> Self {
        let mut make = |name, value: &str| field(name, value, false, window, cx);
        let (bind, port, to, target_port) =
            previous
                .as_ref()
                .map(endpoints)
                .unwrap_or(("127.0.0.1", 0, "127.0.0.1", 80));
        Self {
            kind: previous
                .as_ref()
                .map(|c| c.tunnel_type.clone())
                .unwrap_or(TunnelType::Local),
            bind: make("Listener address", bind),
            port: make("Listener port", &port.to_string()),
            destination: make("Destination host", to),
            target_port: make("Destination port", &target_port.to_string()),
            previous,
        }
    }

    fn save(&self, server_id: &str, cx: &App) -> Result<Action, String> {
        let text = |s: &Entity<InputState>| s.read(cx).value().trim().to_owned();
        let port = |s: &Entity<InputState>| {
            text(s)
                .parse::<u16>()
                .map_err(|_| "Ports must be integers between 0 and 65535.")
        };
        let bind = text(&self.bind);
        let listen = port(&self.port)?;
        let (local_host, local_port, remote_host, remote_port) = match self.kind {
            TunnelType::Local => (
                bind,
                listen,
                Some(text(&self.destination)),
                Some(port(&self.target_port)?),
            ),
            TunnelType::Remote => (
                text(&self.destination),
                port(&self.target_port)?,
                Some(bind),
                Some(listen),
            ),
            TunnelType::Dynamic => (bind, listen, None, None),
        };
        Ok(Action::Save {
            previous: self.previous.clone(),
            config: TunnelConfig {
                id: self
                    .previous
                    .as_ref()
                    .map(|c| c.id.clone())
                    .unwrap_or_default(),
                server_id: server_id.into(),
                tunnel_type: self.kind.clone(),
                local_host,
                local_port,
                remote_host,
                remote_port,
                auto_start: false,
                enabled: true,
            },
        })
    }
}

// Always render listener → destination, not local → remote for reverse mode.
fn endpoints(config: &TunnelConfig) -> (&str, u16, &str, u16) {
    let host = config.remote_host.as_deref().unwrap_or_default();
    let port = config.remote_port.unwrap_or_default();
    if config.tunnel_type == TunnelType::Remote {
        (host, port, &config.local_host, config.local_port)
    } else {
        (&config.local_host, config.local_port, host, port)
    }
}

fn description(config: &TunnelConfig, cx: &App) -> String {
    let (bind, port, host, target) = endpoints(config);
    let address = |v: &str| {
        if v.contains(':') {
            format!("[{v}]")
        } else {
            v.to_string()
        }
    };
    let bind = address(bind);
    let port = if port == 0 {
        localized!(cx, "auto", "自动")
    } else {
        port.to_string()
    };
    let host = address(host);
    match config.tunnel_type {
        TunnelType::Local => localized!(
            cx,
            "Local {bind}:{port} → remote {host}:{target}",
            "本地 {bind}:{port} → 远程 {host}:{target}"
        ),
        TunnelType::Remote => localized!(
            cx,
            "Remote {bind}:{port} → local {host}:{target}",
            "远程 {bind}:{port} → 本地 {host}:{target}"
        ),
        TunnelType::Dynamic => localized!(
            cx,
            "SOCKS5 · local {bind}:{port}",
            "SOCKS5 · 本地 {bind}:{port}"
        ),
    }
}

fn stack() -> Div {
    div().flex().flex_none().min_w_0().flex_col().gap(px(8.))
}

impl Panels {
    pub fn set_tunnels(
        &mut self,
        backend: Backend,
        session: String,
        server: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if self
            .tunnels
            .target
            .as_ref()
            .is_none_or(|t| t.session != session)
        {
            self.tunnels = Tunnels {
                target: Some(Target {
                    backend,
                    session,
                    server,
                    name,
                }),
                ..Default::default()
            };
        }
        self.tunnels.hide();
        self.tunnel_request(Action::Refresh, cx);
    }

    // An unbound panel has no request target. Never borrow another
    // live SSH connection, including one with the same profile name.
    pub(crate) fn unbound_tunnels(&mut self, local: bool, cx: &mut Context<Self>) {
        self.tunnels = Tunnels {
            local,
            ..Default::default()
        };
        cx.notify();
    }

    pub fn tunnel_disconnected(&mut self, cx: &mut Context<Self>) {
        if self.tunnels.target.is_some() {
            self.tunnels = Tunnels::default();
            cx.notify();
        }
    }

    fn tunnel_request(&mut self, action: Action, cx: &mut Context<Self>) {
        let s = &mut self.tunnels;
        if s.busy.is_some() {
            return;
        }
        let Some(target) = &s.target else { return };
        let label = match &action {
            Action::Refresh => "Refreshing…",
            Action::Save { .. } => "Saving…",
            Action::Delete(_) => "Removing…",
            Action::Start(_) => "Starting listener…",
            Action::Stop(_) => "Stopping listener…",
        };
        let saving = matches!(action, Action::Save { .. });
        let receiver = match target
            .backend
            .tunnel_request(&target.session, &target.server, action)
        {
            Ok(r) => r,
            Err(e) => {
                s.error = Some(e);
                return;
            }
        };
        s.error = None;
        s.busy = Some(label);
        let session = target.session.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = loop {
                match receiver.try_recv() {
                    Ok(result) => break result,
                    Err(TryRecvError::Disconnected) => break Err("Tunnel service stopped.".into()),
                    Err(TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(25))
                            .await;
                    }
                }
            };
            let _ = this.update(cx, |this, cx| {
                let s = &mut this.tunnels;
                if !s.target.as_ref().is_some_and(|t| t.session == session) {
                    return;
                }
                s.busy = None;
                match result {
                    Ok(snapshot) => {
                        s.snapshot = snapshot;
                        if saving {
                            s.form = None;
                        }
                    }
                    Err(e) => s.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn tunnel_form(&self, form: &Form, p: Palette, cx: &Context<Self>) -> Div {
        let mut kinds = row();
        for (label, kind) in [
            ("Local", TunnelType::Local),
            ("Remote", TunnelType::Remote),
            ("SOCKS5", TunnelType::Dynamic),
        ] {
            let selected = form.kind == kind;
            kinds = kinds.child(
                button(cx, p, label, move |this, _, _| {
                    if let Some(f) = &mut this.tunnels.form {
                        f.kind = kind.clone();
                        this.tunnels.error = None;
                    }
                })
                .when(selected, |d| d.bg(p.accent).text_color(p.on_accent)),
            );
        }
        let reverse = form.kind == TunnelType::Remote;
        let pair = |host, port, selector: &'static str| {
            div()
                .flex()
                .gap(px(6.))
                .min_w_0()
                .child(input(host, p))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .w(px(82.))
                        .id(selector)
                        .debug_selector(move || selector.into())
                        .child(input(port, p)),
                )
        };
        let mut view = stack()
            .child(kinds)
            .child(if reverse {
                tr(cx, "Remote listener")
            } else {
                tr(cx, "Local listener")
            })
            .child(pair(&form.bind, &form.port, "tunnel-listener-port"))
            .child(
                div()
                    .text_color(p.fg_dark)
                    .child(tr(cx, "Loopback IP only. Port 0 selects a free port.")),
            );
        if form.kind != TunnelType::Dynamic {
            view = view
                .child(if reverse {
                    tr(cx, "Local destination")
                } else {
                    tr(cx, "Remote destination")
                })
                .child(pair(
                    &form.destination,
                    &form.target_port,
                    "tunnel-target-port",
                ));
        }
        view.child(tr(cx, "Save for this server. Start manually after review."))
            .child(
                row()
                    .child(button(cx, p, "Cancel", |this, _, _| {
                        this.tunnels.form = None;
                        this.tunnels.error = None;
                    }))
                    .child(
                        button(cx, p, "Save config", |this, _, cx| {
                            let s = &this.tunnels;
                            if let (Some(target), Some(form)) = (&s.target, &s.form) {
                                match form.save(&target.server, cx) {
                                    Ok(action) => this.tunnel_request(action, cx),
                                    Err(e) => this.tunnels.error = Some(e),
                                }
                            }
                        })
                        .bg(p.accent)
                        .text_color(p.on_accent),
                    ),
            )
    }

    fn tunnel_review(&self, review: &Review, p: Palette, cx: &Context<Self>) -> Div {
        let (config, label, message) = match review {
            Review::Start(config) => (
                config,
                "Start tunnel",
                match config.tunnel_type {
                    TunnelType::Local => {
                        "Local applications can access the remote service through this SSH session."
                    }
                    TunnelType::Dynamic => {
                        "This local SOCKS5 listener has no authentication. Other users on this computer may use it."
                    }
                    TunnelType::Remote => {
                        "This exposes a local service to the SSH server. Server policy may widen the requested loopback bind."
                    }
                },
            ),
            Review::Delete(config) => (
                config,
                "Delete config",
                "Remove this saved rule for all tabs of this profile?",
            ),
        };
        stack()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(description(config, cx)),
            )
            .child(tr(cx, message))
            .child(
                row()
                    .child(button(cx, p, "Cancel", |this, _, _| this.tunnels.hide()))
                    .child(
                        button(cx, p, label, |this, _, cx| {
                            let action = match this.tunnels.review.take() {
                                Some(Review::Start(c)) => Action::Start(c),
                                Some(Review::Delete(c)) => Action::Delete(c),
                                None => return,
                            };
                            this.tunnel_request(action, cx);
                        })
                        .bg(if matches!(review, Review::Delete(_)) {
                            p.red
                        } else {
                            p.accent
                        })
                        .text_color(p.on_accent),
                    ),
            )
    }

    fn tunnel_list(&self, p: Palette, cx: &Context<Self>) -> Div {
        let snap = &self.tunnels.snapshot;
        let mut list = stack()
            .child(
                row()
                    .child(button(cx, p, "Refresh", |this, _, cx| {
                        this.tunnel_request(Action::Refresh, cx)
                    }))
                    .child(
                        button(cx, p, "Add tunnel", |this, w, cx| {
                            this.tunnels.error = None;
                            this.tunnels.form = Some(Form::new(None, w, cx));
                        })
                        .bg(p.accent)
                        .text_color(p.on_accent),
                    ),
            )
            .child(localized!(
                cx,
                "{} saved  ·  {} running here",
                "已保存 {} 条  ·  本会话运行 {} 条",
                snap.configs.len(),
                snap.active.len()
            ));
        if !snap.active.is_empty() {
            list = list.child(div().text_color(p.fg_dark).child(tr(cx, "Closing this panel keeps tunnels open. Disconnecting this SSH session stops its tunnels.")));
        }
        for (i, running) in snap.active.iter().enumerate() {
            let id = running.id.clone();
            list = list.child(
                stack()
                    .rounded_md()
                    .p_2()
                    .border_1()
                    .border_color(p.bg_hl)
                    .child(description(&running.config, cx))
                    .child(
                        div()
                            .text_color(if running.status == TunnelStatus::Active {
                                p.green
                            } else {
                                p.red
                            })
                            .child({
                                let status = match running.status {
                                    TunnelStatus::Active => localized!(cx, "Active", "运行中"),
                                    TunnelStatus::Starting => localized!(cx, "Starting", "启动中"),
                                    TunnelStatus::Stopped => localized!(cx, "Stopped", "已停止"),
                                    TunnelStatus::Error => localized!(cx, "Error", "出错"),
                                };
                                localized!(
                                    cx,
                                    "{status} · {} connections · in {} B / out {} B",
                                    "{status} · {} 个连接 · 收 {} B / 发 {} B",
                                    running.active_connections,
                                    running.bytes_in,
                                    running.bytes_out
                                )
                            }),
                    )
                    .child(
                        row().child(
                            button(cx, p, "Stop", move |this, _, cx| {
                                this.tunnel_request(Action::Stop(id.clone()), cx)
                            })
                            .id(("stop-tunnel", i))
                            .debug_selector(move || format!("tunnel-stop-{i}")),
                        ),
                    ),
            );
        }
        for (i, config) in snap.configs.iter().enumerate() {
            if snap.active.iter().any(|info| info.config.id == config.id) {
                continue;
            }
            let start = config.clone();
            let edit = config.clone();
            let delete = config.clone();
            list = list.child(
                stack()
                    .rounded_md()
                    .p_2()
                    .border_1()
                    .border_color(p.bg_hl)
                    .child(description(config, cx))
                    .child(
                        row()
                            .child(
                                button(cx, p, "Start", move |this, _, _| {
                                    this.tunnels.error = None;
                                    this.tunnels.review = Some(Review::Start(start.clone()));
                                })
                                .id(("start-tunnel", i))
                                .debug_selector(move || format!("tunnel-start-{i}")),
                            )
                            .child(
                                button(cx, p, "Edit", move |this, w, cx| {
                                    this.tunnels.error = None;
                                    this.tunnels.form = Some(Form::new(Some(edit.clone()), w, cx));
                                })
                                .id(("edit-tunnel", i))
                                .debug_selector(move || format!("tunnel-edit-{i}")),
                            )
                            .child(
                                button(cx, p, "Delete", move |this, _, _| {
                                    this.tunnels.error = None;
                                    this.tunnels.review = Some(Review::Delete(delete.clone()));
                                })
                                .id(("delete-tunnel", i))
                                .debug_selector(move || format!("tunnel-delete-{i}")),
                            ),
                    ),
            );
        }
        list
    }

    pub(super) fn tunnel_view(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let s = &self.tunnels;
        let mut view = stack().p_3();
        if let Some(target) = &s.target {
            view = view.child(
                div()
                    .text_color(p.fg_dark)
                    .child(format!("SSH · {}", target.name)),
            );
            if let Some(error) = &s.error {
                view = view.child(div().text_color(p.red).child(error.clone()));
            }
            if let Some(busy) = s.busy {
                view = view.child(busy);
            } else if let Some(review) = &s.review {
                view = view.child(self.tunnel_review(review, p, cx));
            } else if let Some(form) = &s.form {
                view = view.child(self.tunnel_form(form, p, cx));
            } else {
                view = view.child(self.tunnel_list(p, cx));
            }
        } else {
            view = view.child(div().debug_selector(|| "tunnels-unbound".into()).child(tr(
                cx,
                if s.local {
                    "Select a connected SSH tab to manage tunnels."
                } else {
                    "Session closed. Reconnect to manage tunnels."
                },
            )));
        }
        div()
            .id("ssh-tunnels")
            .size_full()
            .overflow_y_scroll()
            .child(view)
    }
}
