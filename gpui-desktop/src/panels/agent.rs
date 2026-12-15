//! Per-session, explicitly enabled, one-request-at-a-time reviews.
use super::{Panels, button, row};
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
    history: Vec<String>,
    more: Option<i64>,
}

impl Agent {
    fn refresh(&mut self, before: Option<i64>) {
        if let Some((backend, _)) = &self.target {
            match backend.share_history(before) {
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

    fn decide(&mut self, id: &str, approved: bool) {
        if approved && self.reviewed.as_deref() != Some(id) {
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

    pub fn stop_agent(&mut self) {
        self.agent = Agent::default();
    }

    fn start_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.agent;
        let Some((backend, id)) = &state.target else {
            return;
        };
        if state.link.is_some() {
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
                    if !window.is_visible()
                        || !state
                            .visibility
                            .as_ref()
                            .is_some_and(|f| f.is_rendered(window))
                    {
                        state.stop();
                        state.notice = Some("Link stopped because the panel is hidden.".to_owned());
                        cx.notify();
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
            return div().child("SSH session closed.");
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
                    button(cx, p, "Share once", move |this, _, _| {
                        this.agent.decide(&review.id, true);
                    })
                } else {
                    button(cx, p, "I reviewed this text", move |this, _, _| {
                        this.agent.reviewed = Some(review.id.clone());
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
                    .child(button(cx, p, "Deny read", move |this, _, _| {
                        this.agent.decide(&deny, false);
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
        let mut history = row()
            .flex_wrap()
            .child("Read history · this profile")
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
            content = content.child("No session reviews on this page.");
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
    use crate::{Theme, Workspace, panels};
    use gpui::{TestAppContext, VisualTestContext, prelude::*, px, size};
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

    #[gpui::test]
    fn agent_toolbar_grants_only_the_visible_pending_request(cx: &mut TestAppContext) {
        let fixture = SshFixture::new();
        cx.update(|cx| {
            panels::init(cx);
            cx.set_global(Theme("paper-white".into()));
        });
        let (workspace, cx) = cx.add_window_view(|w, cx| {
            Workspace::new(
                Ok(fixture.backend.clone()),
                Some(cx.weak_entity()),
                Ok(None),
                w,
                cx,
            )
        });
        cx.simulate_resize(size(px(1200.), px(800.)));
        cx.update(|window, cx| {
            workspace.update(cx, |w, cx| {
                w.launch(
                    fixture.profile.name.clone(),
                    Target::Saved(fixture.profile.id.clone()),
                    window,
                    cx,
                )
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("toolbar-Agent review").is_none());
        click(cx, "trust-and-connect");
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
        click(cx, "Enable read requests");
        let id = cx.read_entity(&panel, |p, _| {
            p.agent.link.as_ref().unwrap().link().to_owned()
        });
        let handoff = fixture.request_test_excerpt(id.clone());
        click(cx, "I reviewed this text");
        assert!(cx.debug_bounds("Share once").is_some());
        cx.update(|_, cx| {
            workspace.update(cx, |w, cx| {
                w.current()
                    .unwrap()
                    .update(cx, |s, cx| s.stop_agent_for_handoff(cx));
            });
        });
        cx.run_until_parked();
        assert!(!handoff.join().unwrap());
        assert!(!fixture.request_test_excerpt(id).join().unwrap());
        assert!(cx.debug_bounds("Share once").is_none());
        assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
    }
}
