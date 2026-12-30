//! Picker deletion is nested, not an edit form. Leave the list mounted so
//! cancelling never re-queries the database or changes the scroll position.
use crate::{
    Dialog, Palette, Workspace,
    agent_services::visible,
    i18n::{chinese, localized, tr},
    icon::{self, icon},
};
use gpui::{Context, Div, FocusHandle, Focusable, FontWeight, Role, Window, div, prelude::*, px};
use vibeshell_native_core::{Profile, profile_edit::ProfileEdit};

pub(super) struct Removal {
    source: FocusHandle,
    cancel: FocusHandle,
    close: FocusHandle,
    delete: FocusHandle,
    target: ProfileEdit,
    pub(super) saving: bool,
    error: Option<String>,
}

#[cfg(all(test, feature = "ui-tests"))]
impl super::Launcher {
    pub(crate) fn removal_with_cancel_focused(&self, window: &Window) -> Option<&str> {
        self.removal
            .as_ref()
            .filter(|r| r.cancel.is_focused(window))
            .map(|r| r.target.server.id.as_str())
    }
}

impl Workspace {
    pub(super) fn review_server_removal(
        &mut self,
        profile: &Profile,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.launcher.removal.is_some() {
            return;
        }
        // Freeze the metadata first. Reject a stale card, including a route
        // revision change. The backend compares the snapshot again on commit.
        let result = self
            .backend
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|backend| {
                let target = backend.edit_profile(&profile.id)?;
                if !backend.profiles()?.contains(profile) {
                    return Err(localized!(
                        cx,
                        "Server changed. Reopen the SSH list to review it.",
                        "服务器已更改，请重新打开 SSH 列表核对。"
                    ));
                }
                Ok(target)
            });
        match result {
            Err(error) => self.notice = Some(error),
            Ok(target) => {
                let review = Removal {
                    source: w
                        .focused(cx)
                        .unwrap_or_else(|| self.search.focus_handle(cx)),
                    cancel: cx.focus_handle().tab_stop(true),
                    close: cx.focus_handle().tab_stop(true),
                    delete: cx.focus_handle().tab_stop(true),
                    target,
                    saving: false,
                    error: None,
                };
                self.notice = None;
                review.cancel.focus(w, cx);
                self.launcher.removal = Some(review);
            }
        }
        cx.notify();
    }

    fn cancel_removal(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.launcher.removing()
            && let Some(review) = self.launcher.removal.take()
        {
            review.source.focus(w, cx);
            cx.notify();
        }
    }

    pub(super) fn removal_key(
        &mut self,
        key: &str,
        reverse: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(review) = &self.launcher.removal else {
            return false;
        };
        match key {
            "escape" => self.cancel_removal(w, cx),
            "tab" if !review.saving => {
                let controls = [&review.close, &review.cancel, &review.delete];
                let at = controls.iter().position(|h| h.is_focused(w)).unwrap_or(0);
                controls[(at + if reverse { 2 } else { 1 }) % 3].focus(w, cx);
            }
            "tab" => {}
            _ => return false,
        }
        true
    }

    fn confirm_removal(&mut self, owner: &FocusHandle, w: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = &mut self.launcher.removal else {
            return;
        };
        if &review.delete != owner || review.saving || self.dialog != Some(Dialog::Launcher) {
            return;
        }
        let Ok(backend) = self.backend.clone() else {
            return;
        };
        let target = review.target.clone();
        review.saving = true;
        review.error = None;
        review.cancel.focus(w, cx);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = cx
                .background_spawn(async move { backend.remove_profile(&target) })
                .await;
            let _ = this.update_in(cx, |s, w, cx| {
                let Some(review) = &mut s.launcher.removal else {
                    return;
                };
                if let Err(error) = result {
                    review.saving = false;
                    review.error = Some(error);
                } else {
                    let id = &review.target.server.id;
                    s.profiles.retain(|p| &p.id != id);
                    s.launcher.removal = None;
                    s.refresh_marquee(cx);
                    s.search.focus_handle(cx).focus(w, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn removal_overlay(&self, review: &Removal, p: Palette, cx: &Context<Self>) -> Div {
        let server = &review.target.server;
        let name = visible(&server.name);
        let route = visible(&format!(
            "{}@{}:{}",
            server.username, server.host, server.port
        ));
        let title = if chinese(cx) {
            "删除服务器"
        } else {
            "Delete Server"
        };
        let prompt = localized!(
            cx,
            "Delete server \"{name}\"?",
            "确定删除服务器 \"{name}\"？"
        );
        let impact = localized!(
            cx,
            "Removes login, tunnels and history. Recordings and host keys stay. Deletion syncs if enabled.",
            "同时移除登录信息、隧道配置和命令历史，保留录制和主机密钥。若已启用同步，删除也会同步。"
        );
        let edge = p.fg.alpha(0.13);
        let control = |id: &'static str, label: &'static str, focus: &FocusHandle| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .track_focus(focus)
                .role(Role::Button)
                .aria_label(tr(cx, label))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .cursor_pointer()
                .focus_visible(move |d| d.shadow(super::focus_ring(p, true)))
                .when(review.saving, |d| d.opacity(0.5))
        };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(57.))
            .px(px(16.))
            .border_b_1()
            .border_color(edge)
            .child(icon(icon::WARNING, 20., p.red))
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(16.))
                    .child(title),
            )
            .child(
                control("removal-close", "Close", &review.close)
                    .size(px(32.))
                    .hover(move |d| d.bg(p.fg.alpha(0.1)))
                    .child(icon(icon::CLOSE, 16., p.fg_dark))
                    .on_click(cx.listener(|s, _, w, cx| s.cancel_removal(w, cx))),
            );
        let owner = review.delete.clone();
        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .h(px(61.))
            .px(px(16.))
            .border_t_1()
            .border_color(edge)
            .font_weight(FontWeight::MEDIUM)
            .child(
                control("removal-cancel", "Cancel", &review.cancel)
                    .px(px(12.))
                    .h(px(36.))
                    .bg(p.fg.alpha(0.08))
                    .hover(move |d| d.bg(p.ink().alpha(0.18)))
                    .child(tr(cx, "Cancel"))
                    .on_click(cx.listener(|s, _, w, cx| s.cancel_removal(w, cx))),
            )
            .child(
                control("removal-delete", "Delete", &review.delete)
                    .px(px(12.))
                    .h(px(36.))
                    .bg(p.red)
                    .text_color(p.on_accent)
                    .hover(|d| d.opacity(0.9))
                    .child(tr(
                        cx,
                        if review.saving {
                            "Removing…"
                        } else {
                            "Delete"
                        },
                    ))
                    .on_click(cx.listener(move |s, _, w, cx| s.confirm_removal(&owner, w, cx))),
            );
        let panel = div()
            .id("removal-panel")
            .debug_selector(|| "removal-panel".into())
            .role(Role::AlertDialog)
            .aria_label(title)
            .aria_description(format!("{prompt} {route}. {impact}"))
            .occlude()
            .flex()
            .flex_col()
            .w(px(416.))
            .max_w_full()
            .max_h_full()
            .rounded(px(16.))
            .overflow_hidden()
            .border_1()
            .border_color(edge)
            .bg(p.bg)
            .shadow_xl()
            .font_weight(FontWeight::NORMAL)
            .text_size(px(14.))
            .child(header)
            .child(
                div()
                    .id("removal-message")
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(16.))
                    .py(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_x(px(8.))
                            .line_height(px(18.))
                            .child(div().max_w_full().whitespace_normal().child(prompt))
                            .child(
                                div()
                                    .max_w_full()
                                    .whitespace_normal()
                                    .text_color(p.fg_dark)
                                    .text_size(px(12.))
                                    .child(route),
                            ),
                    )
                    .child(
                        div()
                            .text_color(p.fg_dark)
                            .text_size(px(12.))
                            .line_height(px(15.))
                            .child(impact),
                    )
                    .when_some(review.error.clone(), |d, e| {
                        d.child(div().text_color(p.red).child(e))
                    }),
            )
            .child(footer);
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .p(px(16.))
            .items_center()
            .justify_center()
            .child(
                div()
                    .id("removal-scrim")
                    .absolute()
                    .inset_0()
                    .bg(p.bg_dark.alpha(0.36))
                    .on_click(cx.listener(|s, _, w, cx| s.cancel_removal(w, cx))),
            )
            .child(panel)
    }
}
