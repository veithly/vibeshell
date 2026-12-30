//! The unit of ownership is a live session entity, not an OS window.
//! Moving a tab never creates a second channel, changes a PTY or resends input.
use crate::i18n::tr;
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
    Backend, BackendEvent, RecordingAction, RecordingOwner, Target, Terminal as Transport,
    coding_agent::AgentLaunchRequest, session::manager::PostLogin,
};

const EVENTS_PER_TURN: usize = 64;
const BYTES_PER_TURN: usize = 64 * 1024;

#[cfg(all(test, feature = "ui-tests"))]
mod event_tests;

enum Drain {
    Idle,
    More,
    Closed,
}

pub struct Session {
    pub target: Target,
    pub title: String,
    pub(crate) selected_shell: Option<vibeshell_native_core::local_shell::ShellInfo>,
    pub terminal: Entity<Terminal>,
    pub panels: Entity<Panels>,
    pub panel: Option<Page>,
    pub connected: Option<String>,
    pub container: Option<vibeshell_native_core::session::container::ContainerContext>,
    pub ended: bool,
    pub challenge: Option<String>,
    notice: Option<String>,
    skipped_chunks: u64,
    focus: FocusHandle,
    transport: Transport,
    pub(crate) post_login: PostLogin,
    pub(crate) temporary_login: bool,
    pub(crate) attachment: bool,
    pending_output: Option<(Vec<u8>, usize)>,
    _event_task: Task<()>,
    #[cfg(all(test, feature = "ui-tests"))]
    drain_turns: usize,
}

impl Session {
    pub(crate) fn open_shell(
        shell: &vibeshell_native_core::local_shell::ShellInfo,
        backend: &Result<Backend, String>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>, String> {
        let terminal = cx.new(Terminal::new);
        let (cols, rows) = terminal.read(cx).dimensions();
        let transport = Transport::selected_shell(backend.as_ref().ok(), shell, cols, rows)?;
        let tab = Self::mount(
            shell.name.clone(),
            Target::Local,
            PostLogin::Skip,
            terminal,
            transport,
            window,
            cx,
        );
        tab.update(cx, |s, _| s.selected_shell = Some(shell.clone()));
        Ok(tab)
    }

    pub(crate) fn open_coding_agent(
        title: String,
        backend: &Backend,
        request: AgentLaunchRequest,
        executable: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>, String> {
        let terminal = cx.new(Terminal::new);
        let (cols, rows) = terminal.read(cx).dimensions();
        let transport =
            backend.launch_coding_agent_checked(request, Some(executable), cols, rows)?;
        Ok(Self::mount(
            title,
            Target::Local,
            PostLogin::Skip,
            terminal,
            transport,
            window,
            cx,
        ))
    }

    pub fn open(
        title: String,
        target: Target,
        backend: &Result<Backend, String>,
        post_login: PostLogin,
        reviewed: Option<&vibeshell_native_core::Profile>,
        login: vibeshell_native_core::Login,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>, String> {
        let terminal = cx.new(Terminal::new);
        let (cols, rows) = terminal.read(cx).dimensions();
        let temporary = matches!(login, vibeshell_native_core::Login::Once(_));
        let transport = match backend {
            Ok(backend) => backend.launch_with_timing(
                target.clone(),
                reviewed,
                (cols, rows),
                post_login,
                login,
                cx.global::<crate::terminal::Preferences>().ssh_timing,
            )?,
            Err(_) if target == Target::Local => Transport::local(cols, rows)?,
            Err(err) => return Err(err.clone()),
        };
        let tab = Self::mount(title, target, post_login, terminal, transport, window, cx);
        tab.update(cx, |s, _| s.temporary_login = temporary);
        Ok(tab)
    }

    pub(crate) fn attach(
        info: &vibeshell_native_core::session::SessionInfo,
        backend: &Backend,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>, String> {
        let terminal = cx.new(Terminal::new);
        let (cols, rows) = terminal.read(cx).dimensions();
        let transport = backend.attach_existing(info, cols, rows)?;
        let title = if let Some(scope) = &info.container {
            format!(
                "Docker · {} [{}]",
                crate::agent_services::visible(&scope.name),
                scope.container_id.chars().take(12).collect::<String>()
            )
        } else {
            crate::agent_services::visible(&info.server_name)
        };
        let tab = Self::mount(
            title,
            Target::Saved(info.server_id.clone()),
            PostLogin::Skip,
            terminal,
            transport,
            window,
            cx,
        );
        tab.update(cx, |s, _| {
            s.attachment = true;
            s.container = info.container.clone();
        });
        Ok(tab)
    }

    pub(crate) fn detach_view(&self) -> Result<(), String> {
        self.transport.detach()
    }

    fn mount(
        title: String,
        target: Target,
        post_login: PostLogin,
        terminal: Entity<Terminal>,
        transport: Transport,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let panels = cx.new(Panels::new);
        cx.new(|cx: &mut Context<Self>| {
            cx.subscribe(&terminal, |this, _, event: &TerminalEvent, cx| {
                if this.ended {
                    return;
                }
                let result = match event {
                    TerminalEvent::Input(data) if this.connected.is_some() => {
                        this.transport.send(data.clone())
                    }
                    TerminalEvent::Complete(line, suffix) if this.connected.is_some() => {
                        this.transport.complete(line.clone(), suffix.clone())
                    }
                    TerminalEvent::Complete(..) | TerminalEvent::Input(_) => return, // Never queue keystrokes during host verification.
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
            // GPUI's deterministic test scheduler requires explicit opt-in to
            // wake-ups from the real Tokio I/O threads used by PTY/SSH tests.
            #[cfg(all(test, feature = "ui-tests"))]
            if cx.background_executor().is_test() {
                cx.background_executor().allow_parking();
            }
            // Follow the session across windows without retaining it or the PTY.
            let mut ready = transport.event_notifications();
            let event_task = cx.spawn(async move |weak, cx| {
                let mut backlog = false;
                loop {
                    if backlog {
                        // Let input and painting run between batches, even when
                        // the last wake covered more than one batch of output.
                        cx.background_executor()
                            .timer(Duration::from_millis(1))
                            .await;
                        ready.borrow_and_update();
                    } else {
                        // A dropped sender also needs a final drain. Acknowledge
                        // wakes *before* reading so a concurrent send stays visible.
                        let _ = ready.changed().await;
                    }
                    backlog = match weak.update(cx, |session, cx| session.drain(cx)) {
                        Ok(Drain::More) => true,
                        Ok(Drain::Idle) => ready.has_changed().unwrap_or(false),
                        Ok(Drain::Closed) | Err(_) => break,
                    };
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
                selected_shell: None,
                temporary_login: false,
                attachment: false,
                panels,
                connected: None,
                container: None,
                ended: false,
                challenge: None,
                notice: None,
                skipped_chunks: 0,
                focus: cx.focus_handle(),
                panel: None,
                pending_output: None,
                _event_task: event_task,
                #[cfg(all(test, feature = "ui-tests"))]
                drain_turns: 0,
            };
            session.apply_theme(cx);
            session.configure(cx);
            session
        })
    }

    pub(crate) fn failed(&self) -> bool {
        self.ended && self.transport.failed()
    }

    pub(crate) fn reviewed_profile(&self) -> Option<&vibeshell_native_core::Profile> {
        self.transport.reviewed_profile()
    }

    pub(crate) fn agent_workspace(&self) -> Option<&str> {
        self.transport.agent_workspace()
    }

    fn configure(&self, cx: &mut Context<Self>) {
        let settings = cx.global::<crate::terminal::Preferences>().clone();
        self.terminal.update(cx, |terminal, cx| {
            terminal.set_suggestions(settings.suggestions && self.agent_workspace().is_none(), cx);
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

    pub(crate) fn show_recordings(
        &mut self,
        backend: &Backend,
        action: RecordingAction,
        cx: &mut Context<Self>,
    ) {
        let owner = self.connected.as_ref().map(|id| RecordingOwner {
            session: id.clone(),
            target: self.target.clone(),
        });
        let label = if owner.is_none() {
            tr(cx, "Local recording history").to_owned()
        } else if self.target == Target::Local && self.title == "Local Shell" {
            tr(cx, "Local Shell").to_owned()
        } else {
            self.title.clone()
        };
        self.panels.update(cx, |p, cx| {
            p.set_recordings(backend.clone(), owner, label, action, cx)
        });
        self.show_panel(Page::Recordings, cx);
    }

    pub fn show(&mut self, page: Page, backend: &Result<Backend, String>, cx: &mut Context<Self>) {
        if self.container.is_some() && matches!(page, Page::Files | Page::Tunnels) {
            return;
        }
        if page == Page::Recordings {
            let Ok(host) = backend else {
                return;
            };
            return self.show_recordings(host, RecordingAction::List, cx);
        }
        if page == Page::Tunnels {
            self.panels.update(cx, |panels, cx| {
                if let (Some(session), Target::Saved(server), Ok(host)) =
                    (&self.connected, &self.target, backend)
                {
                    panels.set_tunnels(
                        host.clone(),
                        session.clone(),
                        server.clone(),
                        self.title.clone(),
                        cx,
                    );
                } else {
                    panels.unbound_tunnels(self.target == Target::Local, cx);
                }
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
        self.show_panel(page, cx);
    }

    fn show_panel(&mut self, page: Page, cx: &mut Context<Self>) {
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
        self.terminal.update(cx, |t, cx| t.dismiss_suggestions(cx));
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
        if !vibeshell_native_core::mcp::guard::printable_command(text) {
            return Err("Insert requires a single printable line up to 4096 bytes.".into());
        }
        self.transport.send(text.as_bytes().to_vec())?;
        self.panel = None;
        self.focus_terminal(window, cx);
        cx.notify();
        Ok(())
    }

    #[cfg(any(
        all(test, feature = "ui-tests"),
        all(target_os = "macos", feature = "media-qa", debug_assertions)
    ))]
    pub(crate) fn disconnect_for_test(&self) {
        self.transport.close().unwrap();
    }

    pub fn dirty(&self, cx: &App) -> bool {
        self.panels.read(cx).is_dirty()
    }

    fn drain(&mut self, cx: &mut Context<Self>) -> Drain {
        #[cfg(all(test, feature = "ui-tests"))]
        {
            self.drain_turns += 1;
        }
        let mut bytes = Vec::new();
        let mut chunks = 0;
        let mut state = Drain::More;
        for _ in 0..EVENTS_PER_TURN {
            let (event, start) = match self.pending_output.take() {
                Some((data, offset)) => (Ok(BackendEvent::Output(data)), offset),
                None => (self.transport.events.try_recv(), 0),
            };
            match event {
                Ok(BackendEvent::Connected { id }) => {
                    let source = self
                        .agent_workspace()
                        .is_none()
                        .then(|| self.transport.completion_source())
                        .flatten();
                    if source.as_ref().is_some_and(|s| s.is_attachment()) {
                        self.attachment = true;
                        self.post_login = PostLogin::Skip;
                    }
                    self.terminal
                        .update(cx, |t, cx| t.bind_suggestions(source, cx));
                    self.connected = Some(id);
                    self.challenge = None;
                    cx.notify();
                }
                Ok(BackendEvent::Output(data)) => {
                    let end = data.len().min(start + (BYTES_PER_TURN - bytes.len()));
                    bytes.extend_from_slice(&data[start..end]);
                    // Completion reviews count fully displayed source chunks,
                    // not slices passed to the streaming VT parser.
                    if end == data.len() {
                        chunks += 1;
                    } else {
                        self.pending_output = Some((data, end));
                    }
                    if bytes.len() == BYTES_PER_TURN {
                        break;
                    }
                }
                Ok(BackendEvent::OutputLagged(count)) => {
                    // A missing VT sequence can make even a plausible prompt unsafe.
                    self.terminal
                        .update(cx, |t, cx| t.bind_suggestions(None, cx));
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
                    self.terminal.update(cx, |t, cx| t.dismiss_suggestions(cx));
                    self.notice = Some(match message.as_str() {
                        "Suggestion expired. Nothing was inserted." => {
                            tr(cx, "Suggestion expired. Nothing was inserted.").into()
                        }
                        _ => message,
                    });
                    cx.notify();
                }
                Ok(BackendEvent::Closed) | Err(TryRecvError::Disconnected) => {
                    self.panels.update(cx, |p, cx| {
                        p.stop_agent();
                        p.revoke_delete(cx);
                        p.revoke_bound_review(cx);
                        p.snippet_disconnected(cx);
                        p.plugin_disconnected(cx);
                        p.recording_disconnected(cx);
                        p.tunnel_disconnected(cx);
                    });
                    self.connected = None;
                    self.ended = true;
                    self.terminal
                        .update(cx, |t, cx| t.bind_suggestions(None, cx));
                    self.challenge = None;
                    cx.notify();
                    state = Drain::Closed;
                    break;
                }
                Err(TryRecvError::Empty) => {
                    state = Drain::Idle;
                    break;
                }
            }
        }
        if !bytes.is_empty() {
            self.terminal
                .update(cx, |terminal, cx| terminal.feed_chunks(&bytes, chunks, cx));
        }
        state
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
                Some(tr(cx, "Session closed").into())
            } else if self.connected.is_none() {
                Some(tr(cx, "Connecting…").into())
            } else if self.skipped_chunks > 0 {
                Some(crate::i18n::localized!(
                    cx,
                    "Output skipped ({} chunks). Display may be incomplete.",
                    "已跳过 {} 个输出块，当前显示可能不完整。",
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
                    .id("terminal-status")
                    .role(gpui::Role::Label)
                    .aria_label(text.clone())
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
                            .child(tr(cx, "Verify SSH host key")),
                    )
                    .child(tr(
                        cx,
                        "Check this fingerprint with the server owner before trusting this host.",
                    ))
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
                                button(cx, "Cancel", p, false)
                                    .debug_selector(|| "cancel-host-review".into())
                                    .on_click(cx.listener(|s, _, w, cx| s.trust(false, w, cx))),
                            )
                            .child(
                                button(cx, "Trust and connect", p, true)
                                    .debug_selector(|| "trust-and-connect".into())
                                    .on_click(cx.listener(|s, _, w, cx| s.trust(true, w, cx))),
                            ),
                    ),
            );
        }
        view
    }
}
