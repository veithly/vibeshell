//! Open a new, independent PTY inside a running container on the current SSH
//! connection. Neither discovery nor opening a shell may start a container.
use crate::i18n::tr;
use crate::{
    Dialog, Palette, Workspace,
    agent_services::visible,
    button,
    panels::{field, input},
};
use gpui::{App, Context, Div, Entity, FontWeight, Window, div, prelude::*, px};
use gpui_base::input::InputState;
use vibeshell_native_core::{
    Target,
    session::container::{ContainerInfo, ContainerOpenRequest},
};

const SHELLS: [&str; 4] = ["/bin/sh", "/bin/bash", "/bin/ash", "/bin/zsh"];
const PAGE: usize = 24;

pub(crate) struct Picker {
    parent: String,
    title: String,
    user: Entity<InputState>,
    workdir: Entity<InputState>,
    shell: &'static str,
    items: Vec<ContainerInfo>,
    page: usize,
    loading: bool,
    opening: bool,
    error: Option<String>,
}

impl Workspace {
    pub(crate) fn show_containers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.owner.is_some() || self.dialog.is_some() || self.backend.is_err() {
            return;
        }
        let Some(tab) = self.current().map(|tab| tab.read(cx)) else {
            return;
        };
        if !matches!(tab.target, Target::Saved(_)) || tab.container.is_some() {
            return;
        }
        let Some(parent) = tab.connected.clone() else {
            return;
        };
        let title = tab.title.clone();
        self.cancel_remote_checks();
        self.cancel_gesture(cx);
        self.cancel_pending_insertion(cx);
        self.containers = Some(Picker {
            parent,
            title,
            user: field("Container user", "", false, window, cx),
            workdir: field("Working directory", "", false, window, cx),
            shell: SHELLS[0],
            items: vec![],
            page: 0,
            loading: false,
            opening: false,
            error: None,
        });
        self.dialog = Some(Dialog::Containers);
        self.focus.focus(window, cx);
        self.refresh_containers(window, cx);
    }

    fn container_parent(&self, cx: &App) -> bool {
        self.dialog == Some(Dialog::Containers)
            && self.containers.as_ref().is_some_and(|picker| {
                self.current()
                    .is_some_and(|tab| tab.read(cx).connected.as_ref() == Some(&picker.parent))
            })
    }

    fn refresh_containers(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.container_parent(cx) {
            return;
        }
        let (Some(picker), Ok(backend)) = (&mut self.containers, self.backend.clone()) else {
            return;
        };
        if picker.loading || picker.opening {
            return;
        }
        picker.loading = true;
        picker.error = None;
        picker.page = 0;
        picker.items.clear();
        let parent = picker.parent.clone();
        // Input entities belong to this particular picker. Reopening the same
        // parent must not accept a callback from a cancelled operation.
        let owner = picker.user.clone();
        cx.notify();
        let result = cx.background_spawn(async move { backend.containers(&parent) });
        cx.spawn_in(w, async move |weak, cx| {
            let result = result.await;
            let _ = weak.update_in(cx, |s, _, cx| {
                if !s.container_parent(cx) {
                    return;
                }
                let Some(picker) = s.containers.as_mut().filter(|p| p.user == owner) else {
                    return;
                };
                picker.loading = false;
                match result {
                    Ok(items) => picker.items = items,
                    Err(error) => picker.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_container(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        if !self.container_parent(cx) || !w.is_visible() {
            return;
        }
        let (Some(picker), Ok(backend)) = (&mut self.containers, self.backend.clone()) else {
            return;
        };
        if picker.loading
            || picker.opening
            || !picker
                .items
                .iter()
                .any(|item| item.id == id && item.state == "running")
        {
            return;
        }
        if self.tabs.len() + self.detached.len() >= 100 {
            picker.error = Some("Close a tab before opening a container terminal.".into());
            cx.notify();
            return;
        }
        let read = |f: &Entity<InputState>| {
            let value = f.read(cx).value().to_string();
            (!value.is_empty()).then_some(value)
        };
        let request = ContainerOpenRequest {
            parent_session_id: picker.parent.clone(),
            container: id.into(),
            user: read(&picker.user),
            workdir: read(&picker.workdir),
            shell: picker.shell.into(),
        };
        let owner = picker.user.clone();
        picker.opening = true;
        picker.error = None;
        cx.notify();
        let result = cx.background_spawn(async move { backend.open_container(request) });
        cx.spawn_in(w, async move |weak, cx| {
            let result = result.await;
            let _ = weak.update_in(cx, |s, w, cx| {
                if !w.is_visible()
                    || !s.container_parent(cx)
                    || s.containers.as_ref().is_none_or(|p| p.user != owner)
                {
                    return;
                }
                let error = match result {
                    Ok(pending) => match s.attach_tab(pending.info(), w, cx) {
                        Ok(()) => {
                            pending.adopted();
                            return;
                        }
                        Err(error) => error,
                    },
                    Err(error) => error,
                };
                if let Some(picker) = &mut s.containers {
                    picker.error = Some(error);
                    picker.opening = false;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn container_view(&self, p: Palette, cx: &Context<Self>) -> Div {
        let Some(picker) = &self.containers else {
            return div();
        };
        let row = || div().flex().flex_none().items_center().gap_2();
        let current = self.container_parent(cx);
        let busy = picker.loading || picker.opening;
        let mut pane = div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(14.))
            .child(
                row()
                    .px_5()
                    .py_3()
                    .border_b_1()
                    .border_color(p.bg_hl)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(17.))
                                    .child(tr(cx, "Container terminals")),
                            )
                            .child(
                                div()
                                    .text_color(p.fg_dark)
                                    .truncate()
                                    .child(visible(&picker.title)),
                            ),
                    )
                    .when(current && !busy, |r| {
                        r.child(
                            button(cx, "Refresh", p, false)
                                .debug_selector(|| "docker-refresh".into())
                                .on_click(cx.listener(|s, _, w, cx| s.refresh_containers(w, cx))),
                        )
                    })
                    .child(
                        button(cx, "Cancel", p, false)
                            .debug_selector(|| "docker-close".into())
                            .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                    ),
            );
        let mut body = div().flex().flex_col().gap_3().p_5();
        if !current {
            return pane.child(body.child(tr(
                cx,
                "The SSH host disconnected. Reconnect before opening a container.",
            )));
        }
        if picker.opening {
            return pane.child(body.child(tr(cx, "Starting an independent container shell…")));
        }
        let form = |label: &'static str, name: &'static str, f: &Entity<InputState>| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(p.fg_dark).child(tr(cx, label)))
                .child(row().debug_selector(move || name.into()).child(input(f, p)))
        };
        body = body.child(
            row()
                .child(form(
                    "User or UID:GID (optional)",
                    "docker-user",
                    &picker.user,
                ))
                .child(form(
                    "Working directory (optional)",
                    "docker-dir",
                    &picker.workdir,
                )),
        );
        let mut shells = row()
            .flex_wrap()
            .child(div().text_color(p.fg_dark).child(tr(cx, "Shell")));
        for shell in SHELLS {
            shells = shells.child(
                button(cx, shell, p, shell == picker.shell)
                    .debug_selector(move || format!("docker-{shell}"))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(picker) = &mut s.containers {
                            picker.shell = shell;
                            cx.notify();
                        }
                    })),
            );
        }
        body = body.child(shells);
        if let Some(error) = &picker.error {
            body = body.child(
                div()
                    .text_color(p.red)
                    .whitespace_normal()
                    .child(visible(error)),
            );
        }
        if picker.loading {
            body = body.child(tr(cx, "Loading Docker containers…"));
        } else if picker.items.is_empty() && picker.error.is_none() {
            body = body.child(tr(cx, "No Docker containers found on this host."));
        } else if !picker.items.is_empty() {
            let running = picker
                .items
                .iter()
                .take_while(|item| item.state == "running")
                .count();
            let count = picker.items.len();
            let mut summary = row().child(div().flex_1().text_color(p.fg_dark).child(
                crate::i18n::localized!(
                    cx,
                    "{running} running · {} stopped",
                    "{running} 个运行中 · {} 个已停止",
                    count - running
                ),
            ));
            if count > PAGE {
                summary = summary
                    .child(format!("{} / {}", picker.page + 1, count.div_ceil(PAGE)))
                    .when(picker.page > 0, |d| {
                        d.child(button(cx, "Previous", p, false).on_click(cx.listener(
                            |s, _, _, cx| {
                                if let Some(p) = &mut s.containers {
                                    p.page = p.page.saturating_sub(1);
                                    cx.notify();
                                }
                            },
                        )))
                    })
                    .when((picker.page + 1) * PAGE < count, |d| {
                        d.child(button(cx, "Next", p, false).on_click(cx.listener(
                            |s, _, _, cx| {
                                if let Some(p) = &mut s.containers
                                    && (p.page + 1) * PAGE < p.items.len()
                                {
                                    p.page += 1;
                                    cx.notify();
                                }
                            },
                        )))
                    });
            }
            body = body.child(summary);
            for (i, item) in picker
                .items
                .iter()
                .enumerate()
                .skip(picker.page * PAGE)
                .take(PAGE)
            {
                let id = item.id.clone();
                let mut line = row()
                    .id(("container", i))
                    .border_t_1()
                    .border_color(p.bg_hl)
                    .pt_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(visible(&item.name)),
                            )
                            .child(div().text_color(p.fg_dark).truncate().child(format!(
                                "{} · {} · {}",
                                visible(&item.image),
                                &id[..12],
                                visible(&item.status)
                            ))),
                    );
                if item.state == "running" {
                    line = line.child(
                        button(cx, "Open terminal", p, false)
                            .debug_selector(move || format!("docker-open-{i}"))
                            .on_click(
                                cx.listener(move |s, _, w, cx| s.start_container(&id, w, cx)),
                            ),
                    );
                } else {
                    line = line.child(
                        div()
                            .debug_selector(move || format!("docker-stopped-{i}"))
                            .text_color(p.fg_dark)
                            .child(tr(cx, "Not running")),
                    );
                }
                body = body.child(line);
            }
        }
        pane = pane.child(
            div()
                .id(("container-list", picker.page))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(body),
        );
        pane.child(
            div()
                .px_5()
                .py_3()
                .border_t_1()
                .border_color(p.bg_hl)
                .text_color(p.fg_dark)
                .child(tr(
                    cx,
                    "Uses this SSH connection. Stopped containers will not be started.",
                )),
        )
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod tests {
    use super::*;
    use crate::{
        Theme,
        panels::{self, Page},
        terminal::Preferences,
    };
    use gpui::{TestAppContext, VisualTestContext, size};
    use std::{
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };
    use vibeshell_native_core::{SftpCommand, SshFixture, TunnelAction};

    #[track_caller]
    fn wait(cx: &mut VisualTestContext, mut test: impl FnMut(&mut VisualTestContext) -> bool) {
        let start = Instant::now();
        while !test(cx) {
            assert!(
                start.elapsed() < Duration::from_secs(12),
                "timed out waiting for container terminal"
            );
            std::thread::sleep(Duration::from_millis(8));
            cx.executor().advance_clock(Duration::from_millis(32));
            cx.run_until_parked();
        }
    }
    #[track_caller]
    fn click(cx: &mut VisualTestContext, id: &'static str) {
        wait(cx, |cx| cx.debug_bounds(id).is_some());
        let center = cx.debug_bounds(id).unwrap().center();
        cx.simulate_click(center, Default::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn two_independent_container_tabs_never_substitute_the_ssh_host(cx: &mut TestAppContext) {
        let f = SshFixture::new();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(Theme("paper-white".into()));
            cx.set_global(Preferences::default());
        });
        let (ws, cx) = cx
            .add_window_view(|w, cx| Workspace::new(Ok(f.backend.clone()), None, Ok(None), w, cx));
        cx.simulate_accessibility_activation();
        cx.simulate_resize(size(px(1300.), px(900.)));
        cx.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.launch(
                    f.profile.name.clone(),
                    Target::Saved(f.profile.id.clone()),
                    w,
                    cx,
                )
            })
        });
        click(cx, "trust-and-connect");
        crate::ui_tests::wait_for_ssh(cx);
        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Container terminals");
        click(cx, "docker-refresh");
        wait(cx, |cx| cx.debug_bounds("docker-stopped-3").is_some());
        assert!(cx.debug_bounds("docker-open-3").is_none());
        let (parent, session) = cx.read_entity(&ws, |s, cx| {
            (
                s.active.unwrap(),
                s.current().unwrap().read(cx).connected.clone().unwrap(),
            )
        });
        let request = |c: char, shell: &str| ContainerOpenRequest {
            parent_session_id: session.clone(),
            container: c.to_string().repeat(64),
            user: None,
            workdir: None,
            shell: shell.into(),
        };
        for (c, shell) in [
            ('c', "/bin/sh"),
            ('d', "/bin/sh"),
            ('a', "/bin/zsh"),
            ('a', "/bin/ash"),
        ] {
            assert!(f.backend.open_container(request(c, shell)).is_err());
        }
        let cancelled = f.backend.open_container(request('a', "/bin/sh")).unwrap();
        assert_eq!(f.backend.live_sessions().unwrap().len(), 2);
        drop(cancelled);
        wait(cx, |_| f.backend.live_sessions().unwrap().len() == 1);
        click(cx, "docker-user");
        cx.simulate_input("1000:1000");
        click(cx, "docker-dir");
        cx.simulate_input("/app/测试");
        click(cx, "docker-/bin/bash");
        click(cx, "docker-open-0");
        let opened = |cx: &mut VisualTestContext, name: &str| {
            cx.read_entity(&ws, |s, cx| {
                if let Some(p) = &s.containers {
                    assert!(p.error.is_none(), "{:?}", p.error);
                }
                let tab = s.current().unwrap().read(cx);
                tab.connected.is_some()
                    && tab.terminal.read(cx).visible_text_for_test().contains(name)
            })
        };
        wait(cx, |cx| opened(cx, "alpha $"));
        crate::ui_tests::open_more(cx);
        assert!(
            cx.debug_bounds("toolbar-SSH Tunnels").is_none()
                && cx.debug_bounds("toolbar-Files").is_none()
                && cx.debug_bounds("toolbar-Container terminals").is_none()
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let (alpha, child) = cx.read_entity(&ws, |s, cx| {
            let tab = s.current().unwrap().read(cx);
            let scope = tab.container.as_ref().unwrap();
            assert_eq!(scope.container_id, "a".repeat(64));
            assert_eq!(scope.workdir.as_deref(), Some("/app/测试"));
            assert_eq!(scope.user.as_deref(), Some("1000:1000"));
            assert_eq!(scope.shell, "/bin/bash");
            (s.active.unwrap(), tab.connected.clone().unwrap())
        });
        assert!(f.backend.containers(&child).is_err());
        assert!(
            f.backend
                .tunnel_request(&child, &f.profile.id, TunnelAction::Refresh)
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .is_err()
        );
        assert!(
            f.backend
                .sftp(&child)
                .unwrap()
                .request(SftpCommand::List("/".into()))
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .is_err()
        );
        assert_eq!(f.sftp_counts().0, 0);
        cx.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.panel(Page::Files, w, cx);
                s.panel(Page::Tunnels, w, cx);
                assert!(s.current().unwrap().read(cx).panel.is_none());
            })
        });
        // Escape restored the More button, not the container PTY.
        cx.update(|w, cx| assert!(ws.read(cx).more_focus.is_focused(w)));
        click(cx, "session-tab-2");
        cx.simulate_input("only-alpha");
        wait(cx, |cx| opened(cx, "only-alpha"));
        cx.update(|w, cx| ws.update(cx, |s, cx| s.activate(parent, w, cx)));
        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Container terminals");
        click(cx, "docker-open-1");
        wait(cx, |cx| opened(cx, "beta $"));
        cx.simulate_input("only-beta");
        wait(cx, |cx| opened(cx, "only-beta"));
        cx.read_entity(&ws, |s, cx| {
            assert_eq!(s.tabs.len(), 3);
            let layout = s.snapshot(cx);
            assert_eq!(
                (layout.tabs.len(), layout.groups.len(), layout.active),
                (1, 1, None)
            );
            assert_eq!(layout.tabs[0].id, parent);
            let text = |i: usize| {
                s.tabs[i]
                    .session
                    .read(cx)
                    .terminal
                    .read(cx)
                    .visible_text_for_test()
            };
            assert!(
                !text(0).contains("only-")
                    && !text(1).contains("only-beta")
                    && !text(2).contains("only-alpha")
            );
            assert!(!text(2).contains("vibeshell-container"));
        });
        cx.update(|w, cx| ws.update(cx, |s, cx| s.ask_close(alpha, w, cx)));
        click(cx, "dialog-confirm-Close session");
        wait(cx, |_| f.backend.live_sessions().unwrap().len() == 2);
        cx.simulate_input("still-beta");
        wait(cx, |cx| opened(cx, "still-beta"));
        cx.update(|w, cx| ws.update(cx, |s, cx| s.activate(parent, w, cx)));
        cx.simulate_input("still-parent");
        wait(cx, |cx| opened(cx, "still-parent"));
        assert_eq!(f.auth.load(Ordering::SeqCst), 1);
        cx.update(|w, cx| ws.update(cx, |s, cx| s.ask_close(parent, w, cx)));
        click(cx, "dialog-confirm-Close session");
        wait(cx, |cx| {
            cx.read_entity(&ws, |s, cx| s.current().unwrap().read(cx).ended)
        });
        assert!(cx.debug_bounds("reconnect-session").is_none());
        assert!(f.backend.live_sessions().unwrap().is_empty());
    }
}
