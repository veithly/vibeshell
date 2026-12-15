//! The unit of ownership is a live session entity, not an OS window.
//! Moving a tab never creates a second channel, changes a PTY or resends input.
use crate::{
    Theme, button,
    panels::{Page, PanelEvent, Panels},
    terminal::{Terminal, TerminalEvent},
    theme::palette,
};
use gpui::Focusable;
use gpui::{
    App, Context, Entity, FocusHandle, FontWeight, Task, Window, div, prelude::*, px, relative,
};
use std::{sync::mpsc::TryRecvError, time::Duration};
use vibeshell_native_core::{
    Backend, BackendEvent, Target, Terminal as Transport, session::manager::PostLogin,
};

pub struct Session {
    pub target: Target,
    pub title: String,
    pub terminal: Entity<Terminal>,
    pub panels: Entity<Panels>,
    pub panel: Option<Page>,
    pub connected: Option<String>,
    pub ended: bool,
    pub challenge: Option<String>,
    notice: Option<String>,
    skipped_chunks: u64,
    focus: FocusHandle,
    transport: Transport,
    pub(crate) post_login: PostLogin,
    _poll: Task<()>,
}

impl Session {
    pub fn open(
        title: String,
        target: Target,
        backend: &Result<Backend, String>,
        post_login: PostLogin,
        reviewed: Option<&vibeshell_native_core::Profile>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>, String> {
        let terminal = cx.new(Terminal::new);
        let (cols, rows) = terminal.read(cx).dimensions();
        let transport = match backend {
            Ok(backend) => {
                backend.launch_reviewed(target.clone(), reviewed, cols, rows, post_login)?
            }
            Err(_) if target == Target::Local => Transport::local(cols, rows)?,
            Err(err) => return Err(err.clone()),
        };
        let panels = cx.new(Panels::new);
        Ok(cx.new(|cx: &mut Context<Self>| {
            cx.subscribe(&terminal, |this, _, event: &TerminalEvent, cx| {
                if this.ended {
                    return;
                }
                let result = match event {
                    TerminalEvent::Input(data) if this.connected.is_some() => {
                        this.transport.send(data.clone())
                    }
                    TerminalEvent::Input(_) => return, // Never queue keystrokes during host verification.
                    TerminalEvent::Resize(cols, rows) => this.transport.resize(*cols, *rows),
                };
                if let Err(error) = result {
                    this.notice = Some(error);
                    cx.notify();
                }
            })
            .detach();
            cx.subscribe_in(
                &panels,
                window,
                |this, _, event: &PanelEvent, window, cx| {
                    match event {
                        PanelEvent::RetainFiles => this.panel = Some(Page::Files),
                        PanelEvent::Close => {
                            this.panel = None;
                            this.focus_terminal(window, cx);
                        }
                        // Add-server forms are mounted in the workspace launcher only.
                        PanelEvent::AddProfile(_) => return,
                    }
                    cx.notify();
                },
            )
            .detach();
            let mut previous = None;
            cx.observe(&panels, move |_, panel, cx| {
                let panel = panel.read(cx);
                let geometry = Some((panel.performance_geometry(), panel.is_recording()));
                if previous != geometry {
                    previous = geometry;
                    cx.notify();
                }
            })
            .detach();
            cx.observe_global::<Theme>(|this, cx| this.apply_theme(cx))
                .detach();
            // Store the task on Session, not Workspace. It lives across handoffs,
            // and dropping the last owner also shuts down the underlying PTY.
            let poll = cx.spawn(async move |weak, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    if !matches!(weak.update(cx, |session, cx| session.drain(cx)), Ok(true)) {
                        break;
                    }
                }
            });
            cx.observe_global::<crate::terminal::Preferences>(|this, cx| this.configure(cx))
                .detach();
            let mut session = Self {
                title,
                target,
                terminal,
                transport,
                post_login,
                panels,
                connected: None,
                ended: false,
                challenge: None,
                notice: None,
                skipped_chunks: 0,
                focus: cx.focus_handle(),
                panel: None,
                _poll: poll,
            };
            session.apply_theme(cx);
            session.configure(cx);
            session
        }))
    }

    pub(crate) fn reviewed_profile(&self) -> Option<&vibeshell_native_core::Profile> {
        self.transport.reviewed_profile()
    }

    fn configure(&self, cx: &mut Context<Self>) {
        let settings = cx.global::<crate::terminal::Preferences>().clone();
        self.terminal.update(cx, |terminal, cx| {
            terminal.set_settings(
                &settings.font_family,
                settings.font_size,
                &settings.cursor_style,
                settings.scrollback,
                cx,
            )
        });
        cx.notify();
    }

    fn apply_theme(&mut self, cx: &mut Context<Self>) {
        let name = cx.global::<Theme>().0.clone();
        self.terminal.update(cx, |t, cx| t.set_theme(&name, cx));
        if let Some(page) = self.panel {
            self.panels.update(cx, |p, cx| p.show(page, &name, cx));
        }
        cx.notify();
    }

    pub fn focus_terminal(&self, window: &mut Window, cx: &mut App) {
        if self.challenge.is_some() {
            self.focus.focus(window, cx);
        } else {
            self.terminal.focus_handle(cx).focus(window, cx);
        }
    }

    pub fn show(&mut self, page: Page, backend: &Result<Backend, String>, cx: &mut Context<Self>) {
        if page == Page::Recordings {
            let Ok(host) = backend else {
                return;
            };
            let (owner, label) = match (&self.connected, &self.target) {
                (Some(id), Target::Saved(server)) => {
                    (Some((id.clone(), server.clone())), self.title.clone())
                }
                _ => (None, "Local recording history".into()),
            };
            self.panels
                .update(cx, |p, cx| p.set_recordings(host.clone(), owner, label, cx));
        }
        if page == Page::Tunnels {
            let (Some(session), Target::Saved(server), Ok(host)) =
                (&self.connected, &self.target, backend)
            else {
                return;
            };
            self.panels.update(cx, |panels, cx| {
                panels.set_tunnels(
                    host.clone(),
                    session.clone(),
                    server.clone(),
                    self.title.clone(),
                    cx,
                );
            });
        }
        if page == Page::Agent {
            let (Some(id), Target::Saved(_), Ok(host)) = (&self.connected, &self.target, backend)
            else {
                return;
            };
            self.panels.update(cx, |panels, _| {
                panels.set_agent(host.clone(), id.clone());
            });
        }
        if page == Page::Plugins {
            let target = self
                .connected
                .clone()
                .map(|id| (id, self.target == Target::Local, self.title.clone()));
            self.panels
                .update(cx, |p, _| p.set_plugins(backend, target));
        }
        if page == Page::Files {
            let Some(id) = self.connected.clone() else {
                return;
            };
            let result = backend
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|b| b.sftp(&id));
            match result {
                Ok(sftp) => {
                    if !self
                        .panels
                        .update(cx, |p, cx| p.set_sftp(id, Some(sftp), cx))
                    {
                        return;
                    }
                }
                Err(error) => {
                    self.notice = Some(error);
                    cx.notify();
                    return;
                }
            }
        }
        self.panel = Some(page);
        let name = cx.global::<Theme>().0.clone();
        self.panels.update(cx, |p, cx| p.show(page, &name, cx));
        cx.notify();
    }

    pub(crate) fn hide_recordings_for_handoff(&mut self, cx: &mut Context<Self>) {
        if self.panel == Some(Page::Recordings) {
            // Never transfer a transcript or pending start/delete confirmation.
            // The capture itself and its REC indicator remain session-owned.
            self.panels.update(cx, |p, _| p.hide_recording_review());
            self.panel = None;
            cx.notify();
        }
    }

    pub(crate) fn suspend_plugins_for_handoff(&mut self, cx: &mut Context<Self>) {
        if self.panel == Some(Page::Plugins) {
            self.panels
                .update(cx, |p, cx| p.suspend_plugins_for_handoff(cx));
        }
    }

    // The owner and its PTY move intact, but review state belongs to the
    // presenting window. Never carry its approval buttons across a handoff.
    pub(crate) fn stop_agent_for_handoff(&mut self, cx: &mut Context<Self>) {
        if self.panel == Some(Page::Snippets) {
            self.panels
                .update(cx, |panels, cx| panels.snippet_disconnected(cx));
            self.panel = None;
            cx.notify();
        }
        if self.panel == Some(Page::Agent) {
            self.panels.update(cx, |panels, _| panels.stop_agent());
            self.panel = None;
            cx.notify();
        }
    }

    /// Sends only the reviewed printable line. Never append Enter, paste
    /// control bytes, reconnect, or queue input during host verification.
    pub(crate) fn insert_snippet(
        &mut self,
        id: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.ended
            || self.challenge.is_some()
            || self.panel != Some(Page::Snippets)
            || self.connected.as_deref() != Some(id)
        {
            return Err("Session changed. Reopen snippets on a connected terminal.".into());
        }
        if text.trim().is_empty()
            || text.len() > 4096
            || text.chars().any(|c| {
                c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            return Err("Insert requires a single printable line up to 4096 bytes.".into());
        }
        self.transport.send(text.as_bytes().to_vec())?;
        self.panel = None;
        self.focus_terminal(window, cx);
        cx.notify();
        Ok(())
    }

    #[cfg(all(test, feature = "ui-tests"))]
    pub(crate) fn disconnect_for_test(&self) {
        self.transport.close().unwrap();
    }

    pub fn dirty(&self, cx: &App) -> bool {
        self.panels.read(cx).is_dirty()
    }

    fn drain(&mut self, cx: &mut Context<Self>) -> bool {
        // Bound each UI turn, even if a busy remote never stops printing.
        let mut bytes = Vec::new();
        for _ in 0..64 {
            match self.transport.events.try_recv() {
                Ok(BackendEvent::Connected { id }) => {
                    self.connected = Some(id);
                    self.challenge = None;
                    cx.notify();
                }
                Ok(BackendEvent::Output(data)) => {
                    bytes.extend_from_slice(&data);
                    if bytes.len() >= 256 * 1024 {
                        break;
                    }
                }
                Ok(BackendEvent::OutputLagged(count)) => {
                    self.skipped_chunks = self.skipped_chunks.saturating_add(count);
                    cx.notify();
                }
                Ok(BackendEvent::HostKey {
                    host,
                    port,
                    algorithm,
                    fingerprint,
                }) => {
                    self.challenge = Some(format!("{host}:{port}\n{algorithm}  {fingerprint}"));
                    cx.notify();
                }
                Ok(BackendEvent::Error(message)) => {
                    self.notice = Some(message);
                    cx.notify();
                }
                Ok(BackendEvent::Closed) | Err(TryRecvError::Disconnected) => {
                    self.panels.update(cx, |p, cx| {
                        p.stop_agent();
                        p.snippet_disconnected(cx);
                        p.plugin_disconnected(cx);
                        p.recording_disconnected(cx);
                        p.tunnel_disconnected(cx);
                    });
                    self.connected = None;
                    self.ended = true;
                    self.challenge = None;
                    cx.notify();
                    break;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        if !bytes.is_empty() {
            self.terminal
                .update(cx, |terminal, cx| terminal.feed(&bytes, cx));
        }
        !self.ended
    }

    fn trust(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.challenge.take().is_none() {
            return;
        }
        if let Err(error) = self.transport.trust(accept) {
            self.notice = Some(error);
        }
        self.focus_terminal(window, cx);
        cx.notify();
    }
}

impl Render for Session {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(&cx.global::<Theme>().0);
        let status = self.notice.clone().or_else(|| {
            if self.ended {
                Some("Session closed".into())
            } else if self.connected.is_none() {
                Some("Connecting…".into())
            } else if self.skipped_chunks > 0 {
                Some(format!(
                    "Output skipped ({} chunks). Display may be incomplete.",
                    self.skipped_chunks
                ))
            } else {
                None
            }
        });
        let mut view = div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden();
        if let Some(text) = status {
            view = view.child(
                div()
                    .flex_none()
                    .p_2()
                    .bg(p.bg_dark)
                    .text_color(if self.notice.is_some() {
                        p.red
                    } else {
                        p.fg_dark
                    })
                    .child(text),
            );
        }
        let dock = self
            .panels
            .read(cx)
            .performance_geometry()
            .filter(|_| self.panel == Some(Page::Plugins));
        view = view.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .overflow_hidden()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .bg(crate::material::current(cx).terminal(p))
                        .p(px(8.))
                        .overflow_hidden()
                        .child(self.terminal.clone()),
                )
                .when(self.panel.is_some() && dock.is_none(), |d| {
                    d.child(
                        div()
                            .w(relative(0.48))
                            .max_w(px(560.))
                            .h_full()
                            .overflow_hidden()
                            .border_l_1()
                            .border_color(p.bg_hl)
                            .child(self.panels.clone()),
                    )
                }),
        );
        if let Some((height, dragging)) = dock {
            view = view.child(
                div()
                    .flex_none()
                    .h(height)
                    .max_h(relative(0.70))
                    .w_full()
                    .overflow_hidden()
                    .child(self.panels.clone()),
            );
            if dragging {
                let overlay = self.panels.update(cx, |_, cx| Panels::performance_drag(cx));
                view = view.child(overlay);
            }
        }
        if let Some(challenge) = self.challenge.clone() {
            view = view.child(
                div()
                    .id("verify-host")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(p.bg)
                    .p_5()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Verify SSH host key"),
                    )
                    .child(
                        "Check this fingerprint with the server owner before trusting this host.",
                    )
                    .child(
                        div()
                            .id("host-fingerprint")
                            .role(gpui::Role::Label)
                            .aria_label(challenge.clone())
                            .p_3()
                            .bg(p.bg_dark)
                            .rounded_md()
                            .child(challenge),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                button("Cancel", p, false)
                                    .on_click(cx.listener(|s, _, w, cx| s.trust(false, w, cx))),
                            )
                            .child(
                                button("Trust and connect", p, true)
                                    .debug_selector(|| "trust-and-connect".into())
                                    .on_click(cx.listener(|s, _, w, cx| s.trust(true, w, cx))),
                            ),
                    ),
            );
        }
        view
    }
}
