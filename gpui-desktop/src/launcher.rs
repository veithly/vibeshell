mod cards;
mod motion;
mod picker;
mod removal;
use crate::i18n::tr;
use crate::{Dialog, Workspace, button, icon::icon, theme::Palette};
use gpui::{Context, Div, FontWeight, Role, Stateful, Window, div, prelude::*, px, relative};
pub(crate) use picker::Launcher;
use vibeshell_native_core::Target;

fn focus_ring(p: Palette, keyboard: bool) -> Vec<gpui::BoxShadow> {
    let (outer, inner) = if keyboard { (3., 1.) } else { (1., 0.) };
    [(p.ink(), outer), (p.bg, inner)]
        .map(|(color, spread)| gpui::BoxShadow {
            color: color.into(),
            offset: Default::default(),
            blur_radius: px(0.),
            spread_radius: px(spread),
            inset: false,
        })
        .into()
}

struct ToolTip(&'static str);

impl gpui::Render for ToolTip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(&cx.global::<crate::Theme>().0);
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .shadow_md()
            .bg(p.bg_hl)
            .text_color(p.fg)
            .text_size(px(13.))
            .child(tr(
                cx,
                if self.0 == "More actions" {
                    "More actions · Right-click for workspace tools (Ctrl+Shift+U)"
                } else {
                    self.0
                },
            ))
    }
}

pub(crate) fn tool(
    cx: &gpui::App,
    label: &'static str,
    path: &'static str,
    p: Palette,
) -> Stateful<Div> {
    tool_icon(cx, label, path, p, 16., p.fg).hover(move |s| s.bg(p.fg.alpha(0.06)))
}

pub(crate) fn tool_icon(
    cx: &gpui::App,
    label: &'static str,
    path: &'static str,
    p: Palette,
    size: f32,
    color: gpui::Rgba,
) -> Stateful<Div> {
    div()
        .id(label)
        .debug_selector(move || format!("toolbar-{label}"))
        .role(Role::Button)
        .aria_label(tr(cx, label))
        .tooltip(move |_, cx| cx.new(|_| ToolTip(label)).into())
        .flex_none()
        .flex()
        .size(px(34.))
        .rounded_lg()
        .justify_center()
        .items_center()
        .text_color(p.fg)
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(p.ink()))
        .active(move |s| s.bg(p.ink().alpha(0.13)))
        .child(icon(path, size, color))
}

impl Workspace {
    pub(crate) fn modal(
        &self,
        dialog: Dialog,
        p: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.launcher_visible() {
            return self.launcher_view(window, p, cx);
        }
        let material = crate::material::current(cx);
        let backdrop = div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(p.bg_dark.opacity(0.36))
            .flex()
            .items_center()
            .justify_center();
        // Keep dialog IDs separate from the toolbar and underlying workspace.
        let card = div()
            .id("workspace-modal")
            .role(Role::Dialog)
            .flex()
            .flex_col()
            .rounded_lg()
            .bg(material.floating(
                p,
                self.page_ids().next().is_some()
                    || matches!(
                        dialog,
                        Dialog::Services | Dialog::Migration | Dialog::SignIn
                    ),
                matches!(dialog, Dialog::AddProfile | Dialog::Settings),
            ))
            .overflow_hidden()
            .border_1()
            .border_color(p.bg_hl)
            .shadow_lg();
        if dialog == Dialog::SignIn {
            return backdrop.child(
                card.w(relative(0.92))
                    .max_w(px(490.))
                    .max_h(relative(0.92))
                    .overflow_y_scroll()
                    .child(self.sign_in_view(p, cx)),
            );
        }
        if dialog == Dialog::Containers {
            return backdrop.child(
                card.w(relative(0.92))
                    .max_w(px(680.))
                    .h(relative(0.82))
                    .max_h(px(620.))
                    .child(self.container_view(p, cx)),
            );
        }
        if dialog == Dialog::CodingAgent {
            let form = matches!(
                self.coding_agent,
                Some(crate::coding_agent::Picker::Launch(_))
            );
            return backdrop.child(
                card.w(relative(0.9))
                    .max_w(px(if form { 610. } else { 860. }))
                    .h(relative(0.82))
                    .max_h(px(if form { 478. } else { 680. }))
                    .child(self.coding_agent_view(p, cx)),
            );
        }
        if dialog == Dialog::Migration {
            return backdrop.child(
                card.w(relative(0.9))
                    .max_w(px(690.))
                    .h(relative(0.84))
                    .max_h(px(660.))
                    .child(self.migration_view(p, cx)),
            );
        }
        if dialog == Dialog::Services {
            return backdrop.child(
                card.w(relative(0.92))
                    .max_w(px(760.))
                    .h(relative(0.85))
                    .max_h(px(690.))
                    .child(self.services_view(p, cx)),
            );
        }
        if dialog == Dialog::Drafts {
            return backdrop.child(
                card.w(relative(0.89))
                    .max_w(px(860.))
                    .h(relative(0.78))
                    .child(self.draft_view(p, cx)),
            );
        }
        if matches!(dialog, Dialog::AddProfile | Dialog::Settings) {
            return backdrop.child(
                card.w(relative(0.94))
                    .max_w(px(if dialog == Dialog::Settings {
                        896.
                    } else {
                        580.
                    }))
                    .h(relative(0.87))
                    .child(self.panels.clone()),
            );
        }
        let (heading,body,confirm,cancel)=match dialog {
            Dialog::Restore=>{
                let saved=self.restore.as_ref().expect("restore shown only with saved tabs");
                let crate::snapshot::RestoreCounts { shells, ssh, files, remote, plugins } = saved.counts();
                let mut text = crate::i18n::localized!(cx, "Local shells: {shells}. Saved SSH sessions: {ssh}.", "本地终端：{shells} 个。已保存的 SSH 会话：{ssh} 个。");
                if !saved.detached.is_empty() {
                    let windows = saved.detached.len();
                    text.push_str(&crate::i18n::localized!(cx, " Separate windows: {windows}.", " 独立窗口：{windows} 个。"));
                }
                if ssh > 0 {
                    text.push_str(&crate::i18n::localized!(cx, " Only unchanged SSH routes will reconnect. Review older or changed routes in the SSH launcher. Post-login commands will not run.", " 仅重新连接路径未变的 SSH 会话。旧版或有变动的连接需在 SSH 列表中核对。不会执行登录后命令。"));
                }
                if files > 0 {
                    text.push_str(&crate::i18n::localized!(cx, " Local files: {files}. Files reopen from disk without unsaved edits.", " 本地文件：{files} 个。从磁盘重新打开，不包含未保存的编辑。"));
                }
                if remote > 0 {
                    text.push_str(&crate::i18n::localized!(cx, " SFTP tabs: {remote}. Choose which files to read after connecting.", " SFTP 标签：{remote} 个。连接后再选择要读取的文件。"));
                }
                if plugins > 0 {
                    text.push_str(&crate::i18n::localized!(cx, " Plugin tabs: {plugins}. Actions and monitoring stay off until you review them.", " 插件标签：{plugins} 个。操作和监控需重新审阅后才能启动。"));
                }
                ("Restore your workspace?", text, if self.opening_files() { "Opening local files…" } else { "Restore" }, "Start empty")
            }
            Dialog::Close(id)=>{
                let title=self.tabs.iter().find(|t|t.id==id).map(|t|t.session.read(cx).title.as_str()).unwrap_or("Terminal");
                ("Close session?",crate::i18n::localized!(cx, "Closing {title} will end its session and may stop running processes.","关闭“{title}”将结束会话，正在运行的进程可能会停止。"),"Close session","Cancel")
            }
            Dialog::Quit if !self.detached_windows.is_empty() => (
                "Quit VibeShell?",
                crate::i18n::localized!(cx, "Sessions in the main window will close. Separate windows will stay open. The layout will be saved.", "主窗口中的会话将关闭，独立窗口会保持打开。工作区布局将保存。"),
                "Quit",
                "Cancel",
            ),
            Dialog::Quit=>("Quit VibeShell?",tr(cx, "This will close all active sessions. The layout will be saved, not running processes.").into(),"Quit","Cancel"),
            Dialog::SaveFailed=>("Save failed",tr(cx, "Quit using the previously saved layout? Recent layout changes will be lost.").into(),"Quit anyway","Cancel"),
            _=>unreachable!(),
        };
        let detachable = match dialog {
            Dialog::Close(id)
                if self.tabs.iter().any(|t| {
                    t.id == id
                        && t.session.read(cx).connected.is_some()
                        && matches!(t.session.read(cx).target, Target::Saved(_))
                }) =>
            {
                Some(id)
            }
            _ => None,
        };
        backdrop.child(
            card.w(px(440.))
                .aria_label(tr(cx, heading))
                .aria_description(body.clone())
                .gap_4()
                .p_5()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(17.))
                        .child(tr(cx, heading)),
                )
                .child(div().text_color(p.fg_dark).child(body))
                .when(detachable.is_some(), |d| d.child(div().text_color(p.fg_dark).child(tr(cx, "Detach to leave the shell running. Reattach in CLI & MCP before quitting VibeShell."))))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .justify_end()
                        .when_some(detachable, |row, id| row.child(button(cx, "Detach",p,false)
                            .debug_selector(|| "detach-session".into())
                            .on_click(cx.listener(move |s,_,w,cx| s.detach_tab(id,w,cx)))))
                        .child(button(cx, cancel, p, false).on_click(cx.listener(
                            move |this, _, window, cx| {
                                if dialog == Dialog::Restore {
                                    if this.opening_files() { return; }
                                    this.restore = None;
                                    this.changed(cx);
                                }
                                this.dismiss(window, cx);
                            },
                        )))
                        .child(
                            button(cx, confirm, p, true)
                                .debug_selector(move || format!("dialog-confirm-{confirm}"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if this.dialog != Some(dialog) {
                                        return;
                                    }
                                    match dialog {
                                        Dialog::Restore => {
                                            if let Err(error) = this.restore_tabs(window, cx) {
                                                this.notice = Some(error);
                                                cx.notify();
                                            }
                                        }
                                        Dialog::Close(id) => {
                                            this.confirm_close(id, window, cx);
                                        }
                                        Dialog::Quit | Dialog::SaveFailed => {
                                            this.confirm_quit(window, cx)
                                        }
                                        _ => {}
                                    }
                                })),
                        ),
                ),
        )
    }
}
