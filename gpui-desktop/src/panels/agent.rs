//! Per-session, explicitly enabled, one-request-at-a-time reviews.
use super::{Panels, button, row};
use crate::i18n::tr;
use crate::theme::Palette;
use gpui::{Context, Div, FocusHandle, Task, Window, div, prelude::*, px};
use std::time::Duration;
use vibeshell_native_core::{Backend, bridge::Bridge};

#[derive(Default)]
pub(super) struct Agent {
    target: Option<(Backend, String)>,
    link: Option<Bridge>,
    notice: Option<String>,
    visibility: Option<FocusHandle>,
    poll: Option<Task<()>>,
    displayed: Option<String>,
    reviewed: Option<String>,
    profile_history: bool,
    history: Vec<String>,
    more: Option<i64>,
}

impl Agent {
    fn refresh(&mut self, before: Option<i64>) {
        // Never leave another scope's rows or cursor on screen if a refresh fails.
        self.history.clear();
        self.more = None;
        if let Some((backend, id)) = &self.target {
            let session = (!self.profile_history).then_some(id.as_str());
            match backend.share_history_page(session, before) {
                Ok((rows, more)) => {
                    self.history = rows;
                    self.more = more;
                }
                Err(error) => self.notice = Some(error),
            }
        }
    }

    fn stop(&mut self) {
        self.link = None;
        self.displayed = None;
        self.reviewed = None;
        self.poll = None;
    }

    fn visible_in(&self, window: &Window) -> bool {
        window.is_visible()
            && self
                .visibility
                .as_ref()
                .is_some_and(|view| view.is_rendered(window))
    }

    fn decide(&mut self, id: &str, approved: bool, window: &Window) {
        if !self.visible_in(window) {
            self.stop();
            return;
        }
        if approved && (!window.is_window_active() || self.reviewed.as_deref() != Some(id)) {
            return;
        }
        self.reviewed = None;
        let success = self
            .link
            .as_ref()
            .is_some_and(|link| link.decide(id, approved));
        self.notice = Some(
            if !success {
                "No longer pending."
            } else if approved {
                "Approved once. No future reads authorized."
            } else {
                "Declined."
            }
            .to_owned(),
        );
    }
}

impl Panels {
    pub fn set_agent(&mut self, backend: Backend, id: String) {
        self.agent = Agent {
            target: Some((backend, id)),
            ..Default::default()
        };
        self.agent.refresh(None);
    }

    pub(crate) fn reset_agent_review(&mut self, cx: &mut Context<Self>) {
        if self.agent.reviewed.take().is_some() {
            cx.notify();
        }
    }

    pub fn stop_agent(&mut self) {
        self.agent = Agent::default();
    }

    pub(crate) fn has_agent_link(&self) -> bool {
        self.agent.link.is_some()
    }

    /// Preserve the pane's target and history, but never automatically pair
    /// the companion again on returning to the pane.
    pub(crate) fn revoke_agent_link(&mut self, cx: &mut Context<Self>) {
        if self.has_agent_link() {
            self.agent.stop();
            self.agent.notice =
                Some("Link stopped because its review is no longer in front.".into());
            cx.notify();
        }
    }

    fn start_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.agent;
        let Some((backend, id)) = &state.target else {
            return;
        };
        if state.link.is_some() || !state.visible_in(window) {
            return;
        }
        state.notice = None;
        match backend.share_ssh_excerpt(id) {
            Ok(bridge) => state.link = Some(bridge),
            Err(error) => {
                state.notice = Some(error);
                return;
            }
        }
        state.poll = Some(cx.spawn_in(window, async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(160))
                    .await;
                let keep = weak.update_in(cx, |this, window, cx| {
                    let state = &mut this.agent;
                    let Some(bridge) = &state.link else {
                        return false;
                    };
                    if !state.visible_in(window) {
                        this.revoke_agent_link(cx);
                        return false;
                    }
                    let id = bridge.pending().map(|p| p.id);
                    if state.displayed != id {
                        if id.is_some() {
                            state.notice = None;
                        }
                        state.displayed = id;
                        state.refresh(None);
                        cx.notify();
                    }
                    true
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        }));
    }

    pub(super) fn agent_view(&mut self, p: Palette, cx: &Context<Self>) -> Div {
        let state = &mut self.agent;
        let focus = state.visibility.get_or_insert_with(|| cx.focus_handle());
        let mut pane = div()
            .track_focus(focus)
            .id("agent-panel")
            .size_full()
            .p(px(12.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.));
        let Some((_, id)) = &state.target else {
            return div().child(tr(cx, "SSH session closed."));
        };
        let mut content = div()
            .flex_none()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(10.))
            .child(format!(
                "Session {}",
                id.chars().take(8).collect::<String>()
            ))
            .child(concat!(
                "Read only. No commands or keyboard input. Approve each excerpt separately. ",
                "Anyone running as your local user can request a read while linked."
            ));
        if let Some(link) = &state.link {
            content = content.child(button(cx, p, "Stop link", |this, _, _| {
                this.agent.stop();
                this.agent.notice = Some("Link stopped.".to_owned());
            }));
            if let Some(review) = link.pending() {
                // Bind pointer state and the explicit review step to this request.
                // Neither a stale mouse-up nor a double click may approve the next one.
                let key = format!("review-{}", review.id);
                let deny = review.id.clone();
                let action = if state.reviewed.as_deref() == Some(&review.id) {
                    button(cx, p, "Share once", move |this, window, _| {
                        this.agent.decide(&review.id, true, window);
                    })
                } else {
                    button(cx, p, "I reviewed this text", move |this, window, _| {
                        if window.is_window_active() && this.agent.visible_in(window) {
                            this.agent.reviewed = Some(review.id.clone());
                        }
                    })
                };
                let excerpt = div()
                    .id(format!("excerpt-{key}"))
                    .bg(p.bg_dark)
                    .rounded_md()
                    .p(px(8.))
                    .flex_none()
                    .h(px(152.))
                    .overflow_scroll()
                    .child(div().whitespace_normal().child(review.excerpt));
                let buttons = row()
                    .id(key)
                    .flex_wrap()
                    .child(button(cx, p, "Deny read", move |this, window, _| {
                        this.agent.decide(&deny, false, window);
                    }))
                    .child(action);
                content = content
                    .child(format!("{} · expires after 45 s", review.source))
                    .child(div().text_color(p.red).child(concat!(
                        "Check for secrets. Only the escaped text below will be shared. ",
                        "The client may send it to an external model."
                    )))
                    .child(excerpt)
                    .child(buttons);
            } else {
                let id = link.link().to_owned();
                let cli = format!("vibeshell-session read {id}");
                let mcp = format!("vibeshell-session mcp {id}");
                let commands = row()
                    .flex_wrap()
                    .child(button(cx, p, "Copy CLI command", move |_, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(cli.clone()))
                    }))
                    .child(button(cx, p, "Copy MCP command", move |_, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(mcp.clone()))
                    }));
                content = content
                    .child(concat!(
                        "Pair the CLI or stdio MCP companion with this link. ",
                        "Closing the panel revokes it."
                    ))
                    .child(div().bg(p.bg_dark).rounded_md().p(px(8.)).child(id))
                    .child(commands);
            }
        } else {
            content = content.child(button(cx, p, "Enable read requests", |this, w, cx| {
                this.start_agent(w, cx)
            }));
        }
        if let Some(notice) = &state.notice {
            content = content.child(notice.clone());
        }
        let (scope, switch) = if state.profile_history {
            ("Read history · this profile", "Show this session")
        } else {
            ("Read history · this session", "Show whole profile")
        };
        let mut history = row()
            .flex_wrap()
            .child(scope)
            .child(button(cx, p, switch, |this, _, _| {
                this.agent.profile_history = !this.agent.profile_history;
                this.agent.refresh(None);
            }))
            .child(button(cx, p, "Latest", |this, _, _| {
                this.agent.refresh(None)
            }));
        if let Some(cursor) = state.more {
            history = history.child(button(cx, p, "Older", move |this, _, _| {
                this.agent.refresh(Some(cursor))
            }));
        }
        content = content.child(history);
        if state.history.is_empty() {
            content = content.child(tr(cx, "No session reviews on this page."));
        }
        for item in &state.history {
            content = content.child(div().text_size(px(12.)).child(item.clone()));
        }
        pane = pane.child(content);
        div().size_full().child(pane)
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod tests {
    use crate::{Panels, Theme, Workspace, panels};
    use gpui::{
        Entity, TestAppContext, VisualTestContext, WindowVisibility, point, prelude::*, px, size,
    };
    use std::{
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };
    use vibeshell_native_core::{SshFixture, Target};

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let start = Instant::now();
        while cx.debug_bounds(selector).is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "Missing {selector}"
            );
            std::thread::sleep(Duration::from_millis(15));
            cx.executor().advance_clock(Duration::from_millis(175));
            cx.run_until_parked();
        }
        let bounds = cx.debug_bounds(selector).unwrap();
        assert!(
            bounds.size.width > px(0.) && bounds.size.height > px(0.),
            "Empty button {selector}"
        );
        cx.simulate_click(bounds.center(), Default::default());
        cx.run_until_parked();
    }

    fn agent_workspace<'a>(
        cx: &'a mut TestAppContext,
        fixture: &SshFixture,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(Theme("paper-white".into()));
        });
        let (workspace, cx) = cx.add_window_view(|w, cx| {
            Workspace::new(Ok(fixture.backend.clone()), None, Ok(None), w, cx)
        });
        cx.simulate_resize(size(px(1200.), px(800.)));
        cx.update(|window, cx| {
            workspace.update(cx, |w, cx| {
                window.activate_window();
                // Suppress autosave, not foreground eligibility or docking.
                w.restore = Some(crate::snapshot::Snapshot {
                    theme: "paper-white".into(),
                    tabs: vec![],
                    active: None,
                    groups: vec![],
                    detached: vec![],
                });
                w.launch(
                    fixture.profile.name.clone(),
                    Target::Saved(fixture.profile.id.clone()),
                    window,
                    cx,
                );
            });
        });
        cx.run_until_parked();
        (workspace, cx)
    }

    #[gpui::test]
    fn agent_toolbar_history_defaults_to_this_session_and_resets_on_close(cx: &mut TestAppContext) {
        let fixture = SshFixture::new();
        let (workspace, cx) = agent_workspace(cx, &fixture);
        click(cx, "trust-and-connect");
        crate::ui_tests::wait_for_ssh(cx);
        fixture
            .backend
            .database()
            .record_history_action(
                "gpui-bridge",
                "mcp.session_read",
                "ccccdddd-0000-4000-8000-000000000002",
                "PRIVATE",
                true,
            )
            .unwrap();
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "toolbar-Agent review");
        let panel = cx.read_entity(&workspace, |w, cx| {
            w.current().unwrap().read(cx).panels.clone()
        });
        let current_only = |p: &Panels| {
            assert!(!p.agent.profile_history);
            assert!(p.agent.history.is_empty());
            assert!(!p.has_agent_link());
        };
        cx.read_entity(&panel, |p, _| current_only(p));
        click(cx, "Show whole profile");
        cx.read_entity(&panel, |p, _| {
            assert!(p.agent.profile_history);
            assert_eq!(p.agent.history.len(), 1);
            assert!(p.agent.history[0].contains("ccccdddd · MCP · Approved"));
            assert!(!p.agent.history[0].contains("PRIVATE"));
            assert!(!p.has_agent_link());
        });
        click(cx, "Show this session");
        cx.read_entity(&panel, |p, _| current_only(p));
        click(cx, "Show whole profile");
        click(cx, "Close");
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "toolbar-Agent review");
        cx.read_entity(&panel, |p, _| current_only(p));
        assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    }

    #[gpui::test]
    fn agent_toolbar_grants_only_the_visible_pending_request(cx: &mut TestAppContext) {
        let fixture = SshFixture::new();
        let (workspace, cx) = agent_workspace(cx, &fixture);
        crate::ui_tests::open_workspace_tools(cx);
        assert!(cx.debug_bounds("toolbar-Agent review").is_none());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        click(cx, "trust-and-connect");
        crate::ui_tests::wait_for_ssh(cx);
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "toolbar-Agent review");
        assert!(cx.debug_bounds("Share once").is_none());
        assert!(cx.debug_bounds("Stop link").is_none());
        click(cx, "Enable read requests");
        let panel = cx.read_entity(&workspace, |w, cx| {
            w.current().unwrap().read(cx).panels.clone()
        });
        let id = cx.read_entity(&panel, |p, _| {
            p.agent.link.as_ref().unwrap().link().to_owned()
        });
        let denied = fixture.request_test_excerpt(id.clone());
        click(cx, "I reviewed this text");
        cx.deactivate_window();
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        assert!(cx.debug_bounds("Share once").is_none());
        click(cx, "Deny read");
        assert!(!denied.join().unwrap());
        let allowed = fixture.request_test_excerpt(id.clone());
        click(cx, "I reviewed this text");
        click(cx, "Share once");
        assert!(allowed.join().unwrap());
        let revoked = fixture.request_test_excerpt(id.clone());
        let started = Instant::now();
        while cx.debug_bounds("I reviewed this text").is_none() {
            assert!(started.elapsed() < Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(10));
            cx.executor().advance_clock(Duration::from_millis(175));
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("Share once").is_none());
        click(cx, "Close");
        assert!(!revoked.join().unwrap());
        assert!(!fixture.request_test_excerpt(id).join().unwrap());
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "toolbar-Agent review");
        assert!(cx.debug_bounds("Enable read requests").is_some());
        cx.read_entity(&panel, |p, _| {
            assert!(p.agent.history.iter().any(|line| line.contains("Approved")));
            assert!(
                p.agent
                    .history
                    .iter()
                    .any(|line| line.contains("Not shared"))
            );
        });
        assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    }

    fn pending_read(
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        fixture: &SshFixture,
    ) -> (Entity<Panels>, String, std::thread::JoinHandle<bool>) {
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        assert!(cx.update(|w, _| w.is_window_active()));
        if cx.debug_bounds("Enable read requests").is_none() {
            crate::ui_tests::open_workspace_tools(cx);
            click(cx, "toolbar-Agent review");
        }
        click(cx, "Enable read requests");
        let panel = cx.read_entity(workspace, |w, cx| {
            w.current().unwrap().read(cx).panels.clone()
        });
        let id = cx.read_entity(&panel, |p, _| {
            p.agent.link.as_ref().unwrap().link().to_owned()
        });
        let read = fixture.request_test_excerpt(id.clone());
        click(cx, "I reviewed this text");
        assert!(cx.debug_bounds("Share once").is_some());
        (panel, id, read)
    }

    fn refused(
        cx: &VisualTestContext,
        fixture: &SshFixture,
        (panel, id, read): (Entity<Panels>, String, std::thread::JoinHandle<bool>),
    ) {
        cx.read_entity(&panel, |p, _| assert!(!p.has_agent_link()));
        assert!(!read.join().unwrap());
        assert!(!fixture.request_test_excerpt(id).join().unwrap());
    }

    #[gpui::test]
    fn agent_toolbar_revokes_on_modal_hide_split_and_handoff(cx: &mut TestAppContext) {
        use crate::layout::{Axis, Layout, Node};
        let fixture = SshFixture::new();
        let (workspace, cx) = agent_workspace(cx, &fixture);
        click(cx, "trust-and-connect");
        crate::ui_tests::wait_for_ssh(cx);

        let modal = pending_read(&workspace, cx, &fixture);
        crate::ui_tests::open_more(cx);
        click(cx, "toolbar-Settings");
        refused(cx, &fixture, modal);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("Share once").is_none());

        let hidden = pending_read(&workspace, cx, &fixture);
        cx.simulate_visibility_change(WindowVisibility::Hidden);
        cx.run_until_parked();
        refused(cx, &fixture, hidden);
        cx.simulate_visibility_change(WindowVisibility::Visible);
        cx.run_until_parked();
        assert!(cx.debug_bounds("Share once").is_none());

        // Keep both panes mounted, then switch away through the shipped
        // terminal area. Focus/render presence alone cannot detect this.
        cx.update(|window, cx| {
            workspace.update(cx, |w, cx| {
                let first = w.active.unwrap();
                w.launch(
                    fixture.profile.name.clone(),
                    Target::Saved(fixture.profile.id.clone()),
                    window,
                    cx,
                );
                let second = w.active.unwrap();
                w.groups = vec![
                    Layout::new(Node::Split {
                        axis: Axis::Horizontal,
                        first_share: 5000,
                        first: Box::new(Node::Pane(first)),
                        second: Box::new(Node::Pane(second)),
                    })
                    .unwrap(),
                ];
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.simulate_click(point(px(140.), px(350.)), Default::default());
        cx.run_until_parked();
        let split = pending_read(&workspace, cx, &fixture);
        cx.simulate_click(point(px(750.), px(350.)), Default::default());
        cx.run_until_parked();
        refused(cx, &fixture, split);

        cx.simulate_click(point(px(140.), px(350.)), Default::default());
        cx.run_until_parked();
        let tearout = pending_read(&workspace, cx, &fixture);
        let main = cx.update(|w, _| w.window_handle());
        let original = cx.read_entity(&workspace, |w, _| w.current().unwrap().entity_id());
        crate::ui_tests::open_workspace_tools(cx);
        click(cx, "toolbar-Open in a separate window");
        let receiver = cx.windows().into_iter().find(|w| *w != main).unwrap();
        let mut detached = VisualTestContext::from_window(receiver, cx);
        detached.update(|w, cx| {
            w.simulate_next_frame(cx);
            w.draw(cx).clear(cx);
        });
        detached.run_until_parked();
        refused(cx, &fixture, tearout);
        let receiver_workspace = detached.update(|w, _| w.root::<Workspace>().unwrap().unwrap());
        assert_eq!(
            detached.read_entity(&receiver_workspace, |w, _| w.current().unwrap().entity_id()),
            original
        );

        let returning = pending_read(&receiver_workspace, &mut detached, &fixture);
        click(&mut detached, "toolbar-Return to main window");
        detached.run_until_parked();
        cx.run_until_parked();
        refused(cx, &fixture, returning);
        assert_eq!(
            cx.read_entity(&workspace, |w, _| w.current().unwrap().entity_id()),
            original
        );
        assert_eq!(fixture.auth.load(Ordering::SeqCst), 2);
    }
}
