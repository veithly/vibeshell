//! SelectServerDialog's Coding Agent tab shares the compact launcher's live
//! form, including folder ownership, multiline input and deferred prompts.
use super::*;
use crate::{
    icon::{self, icon},
    launcher::tool_icon,
};
use gpui::Role;
use gpui_base::input::Input;

impl Workspace {
    pub(super) fn select_agent(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(Picker::Launch(form)) = &mut self.coding_agent {
            form.select(index);
            let tool = &form.tools[index];
            if tool.installed {
                Defaults::remember(cx, Some(&tool.id), None);
            }
            cx.notify();
        }
    }

    pub(super) fn refresh_agents(&mut self, cx: &mut Context<Self>) {
        if let (Some(Picker::Launch(form)), Ok(backend)) = (&mut self.coding_agent, &self.backend) {
            form.detect(backend.coding_agents(), cx);
            cx.notify();
        }
    }

    pub(crate) fn agent_tab(&self, p: Palette, cx: &Context<Self>) -> Div {
        let Some(Picker::Launch(form)) = &self.coding_agent else {
            return div();
        };
        let tool = &form.tools[form.selected];
        let edge = p.fg.alpha(0.13);
        let muted = p.fg_dark.blend(p.fg.alpha(0.6));
        let tint = p.bg_dark.alpha(0.14);
        let selected = p.ink().alpha(0.18);
        let head = || {
            div()
                .flex_none()
                .flex()
                .items_center()
                .h(px(40.))
                .border_b_1()
                .border_color(edge)
                .font_weight(FontWeight::NORMAL)
        };
        let mut sidebar = div()
            .flex_none()
            .flex()
            .flex_col()
            .w(px(224.))
            .border_r_1()
            .border_color(edge)
            .bg(tint)
            .child(
                head()
                    .px(px(12.))
                    .justify_between()
                    .text_size(px(12.))
                    .child(tr(cx, "Local CLIs"))
                    .child(
                        tool_icon(cx, "Detect tools", icon::RECONNECT, p, 14., p.fg_dark)
                            .size(px(28.))
                            .debug_selector(|| "agent-detect".into())
                            .on_click(cx.listener(|s, _, _, cx| s.refresh_agents(cx))),
                    ),
            );
        for (i, t) in form.tools.iter().enumerate() {
            let path = t
                .executable_path
                .as_deref()
                .unwrap_or_else(|| tr(cx, "Executable not found"));
            let active = i == form.selected;
            sidebar = sidebar.child(
                div()
                    .id(("agent-tool", i))
                    .debug_selector(|| format!("agent-{}", t.id))
                    .role(Role::Button)
                    .aria_label(t.name.clone())
                    .aria_description(path.to_owned())
                    .aria_selected(active)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |d| d.border_1().border_color(p.ink()))
                    .cursor_pointer()
                    .flex()
                    .flex_none()
                    .h(px(64.))
                    .items_center()
                    .gap(px(12.))
                    .px(px(12.))
                    .when(i > 0, |d| d.border_t_1().border_color(edge))
                    .when(active, |d| d.bg(selected))
                    .when(!active, |d| d.hover(move |d| d.bg(p.fg.alpha(0.10))))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .size(px(32.))
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .bg(p.bg.alpha(0.18))
                            .child(icon(
                                icon::BOT,
                                16.,
                                if t.installed { p.ink() } else { muted },
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .line_height(px(20.))
                                    .font_weight(FontWeight::NORMAL)
                                    .child(t.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .font_family("Menlo")
                                    .line_height(px(15.))
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_color(if t.installed { muted } else { p.red })
                                    .child(crate::agent_services::visible(path)),
                            ),
                    )
                    .when(active && t.installed, |d| {
                        d.child(icon(icon::CHECK, 14., p.green))
                    })
                    .on_click(cx.listener(move |s, _, _, cx| s.select_agent(i, cx))),
            );
        }
        let segment = || {
            div()
                .flex()
                .flex_none()
                .max_w(px(448.))
                .h(px(38.))
                .p(px(2.))
                .border_1()
                .border_color(edge)
                .rounded(px(6.))
                .bg(tint)
        };
        let option = |id: &'static str, label: &'static str, active: bool, enabled: bool| {
            div()
                .id(id)
                .debug_selector(move || format!("agent-{id}"))
                .role(Role::Button)
                .aria_label(label)
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(muted)
                .when(active, |d| {
                    d.bg(selected)
                        .font_weight(FontWeight::NORMAL)
                        .text_color(p.fg)
                })
                .when(enabled, |d| {
                    d.focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .focus_visible(move |d| d.border_1().border_color(p.ink()))
                })
                .when(!enabled, |d| d.opacity(0.4))
                .child(label)
        };
        let zh = crate::i18n::chinese(cx);
        let mut modes = segment();
        for (mode, id, label) in [
            (
                AgentStartMode::New,
                "New",
                if zh { "新会话" } else { "New" },
            ),
            (
                AgentStartMode::ContinueLast,
                "Continue last",
                tr(cx, "Continue latest"),
            ),
            (
                AgentStartMode::ResumePicker,
                "Resume…",
                tr(cx, "Choose session"),
            ),
        ] {
            let supported = tool.start_modes.contains(&mode);
            modes = modes.child(option(id, label, form.start_mode == mode, supported).when(
                supported,
                |d| {
                    d.on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(Picker::Launch(f)) = &mut s.coding_agent {
                            f.start_mode = mode;
                            f.error = None;
                            cx.notify();
                        }
                    }))
                },
            ));
        }
        let mut access = segment();
        for (mode, id, label) in [
            (AgentAccessMode::Default, "Default", "Tool default"),
            (AgentAccessMode::ReadOnly, "Read-only", "Read only"),
            (AgentAccessMode::AutoEdit, "Auto-edit", "Auto edit"),
        ] {
            let supported = tool.access_modes.contains(&mode);
            access = access.child(
                option(id, tr(cx, label), form.access_mode == mode, supported).when(
                    supported,
                    |d| {
                        d.on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(Picker::Launch(f)) = &mut s.coding_agent {
                                f.access_mode = mode;
                                f.error = None;
                                cx.notify();
                            }
                        }))
                    },
                ),
            );
        }
        let field = || {
            div()
                .flex_none()
                .px(px(12.))
                .border_1()
                .border_color(p.fg.alpha(0.22))
                .rounded(px(8.))
                .when(!p.is_light(), |d| d.bg(p.bg_dark.alpha(0.46)))
                .line_height(px(20.))
        };
        let section = |label: &'static str| {
            div().flex().flex_none().flex_col().gap(px(6.)).child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight::NORMAL)
                    .child(label),
            )
        };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .p(px(20.))
            .pb(px(26.))
            .child(
                section(if zh { "工作区" } else { "Workspace" }).child(
                    row()
                        .child(
                            field()
                                .flex_1()
                                .min_w_0()
                                .h(px(36.))
                                .py(px(7.))
                                .text_size(px(12.))
                                .font_family("Menlo")
                                .debug_selector(|| "agent-cwd".into())
                                .child(Input::new(&form.workspace)),
                        )
                        .child(
                            tool_icon(cx, "Select workspace", icon::FILES, p, 16., p.fg_dark)
                                .size(px(32.))
                                .border_1()
                                .border_color(edge)
                                .bg(p.fg.alpha(0.08))
                                .debug_selector(|| "agent-folder".into())
                                .on_click(cx.listener(|s, _, w, cx| s.pick_agent_workspace(w, cx))),
                        ),
                ),
            )
            .child(section(if zh { "会话" } else { "Session" }).child(modes))
            .child(section(if zh { "访问权限" } else { "Access" }).child(access))
            .child(
                section(tr(cx, "Initial prompt")).child(field().h(px(138.)).py(px(8.)).map(|d| {
                    if form.deferred() {
                        d.opacity(0.5).text_color(p.fg_dark).child(if zh {
                            "选择历史会话后再输入"
                        } else {
                            "Enter after choosing a session"
                        })
                    } else {
                        d.debug_selector(|| "agent-prompt".into())
                            .child(Textarea::new(&form.prompt))
                    }
                })),
            )
            .when_some(form.error.as_ref(), |d, e| {
                d.child(
                    div()
                        .text_color(p.red)
                        .child(crate::agent_services::visible(e)),
                )
            });
        let ready = tool.installed && !form.workspace.read(cx).value().trim().is_empty();
        let start = if zh {
            "启动 Coding Agent"
        } else {
            "Start coding agent"
        };
        let footer = row()
            .px(px(20.))
            .h(px(56.))
            .bg(tint)
            .border_t_1()
            .border_color(edge)
            .justify_between()
            .group("agent-footer")
            .child(
                tool_icon(cx, "Check Git status", icon::CHANGES, p, 16., p.fg_dark)
                    .debug_selector(|| "agent-status".into())
                    .on_click(cx.listener(|s, _, w, cx| s.show_form_changes(w, cx))),
            )
            .child(
                div()
                    .id("agent-start")
                    .debug_selector(|| "agent-start".into())
                    .role(Role::Button)
                    .aria_label(start)
                    .flex()
                    .gap(px(8.))
                    .items_center()
                    .h(px(36.))
                    .px(px(16.))
                    .rounded(px(6.))
                    .bg(p.ink())
                    .text_color(p.bg)
                    .font_weight(FontWeight::NORMAL)
                    .when(!ready, |d| d.opacity(0.5))
                    .when(ready, |d| {
                        d.focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .focus_visible(move |d| d.border_2().border_color(p.bg))
                            .on_click(cx.listener(|s, _, w, cx| s.launch_coding_agent(w, cx)))
                    })
                    .child(icon(icon::PLAY, 16., p.bg))
                    .child(start),
            );
        div().flex().flex_1().min_h_0().child(
            div().id("agent-tab").overflow_y_scroll().size_full().child(
                div().flex().min_h(px(546.)).child(sidebar).child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_1()
                        .flex_col()
                        .child(head().px(px(16.)).child(tool.name.clone()))
                        .child(body)
                        .child(footer),
                ),
            ),
        )
    }
}
