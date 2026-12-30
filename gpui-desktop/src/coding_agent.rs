//! Native coding-agent launcher backed by the local PTY session manager.
mod changes;
mod diff;
mod preferences;
mod tab;
use preferences::Defaults;
#[cfg(all(test, feature = "ui-tests", unix))]
mod tests;

use crate::{
    Dialog, Palette, Session, Workspace, button,
    i18n::tr,
    panels::{field, input},
};
use gpui::{Context, Div, Entity, FontWeight, PathPromptOptions, Window, div, prelude::*, px};
use gpui_base::input::{InputAccessibility, InputEvent, InputState, Textarea, TextareaState};
use vibeshell_native_core::coding_agent::{
    AgentAccessMode, AgentLaunchRequest, AgentStartMode, AgentToolInfo,
};

pub(crate) enum Picker {
    Launch(Form),
    Changes(changes::Review),
}

pub(crate) struct Form {
    tools: Vec<AgentToolInfo>,
    selected: usize,
    workspace: Entity<InputState>,
    prompt: Entity<TextareaState>,
    start_mode: AgentStartMode,
    access_mode: AgentAccessMode,
    error: Option<String>,
}

fn preferred(tools: &[AgentToolInfo], id: &str) -> usize {
    tools
        .iter()
        .position(|t| t.installed && t.id == id)
        .or_else(|| tools.iter().position(|t| t.installed))
        .unwrap_or_default()
}

impl Form {
    fn select(&mut self, index: usize) {
        self.selected = index;
        let tool = &self.tools[index];
        if !tool.start_modes.contains(&self.start_mode) {
            self.start_mode = AgentStartMode::New;
        }
        if !tool.access_modes.contains(&self.access_mode) {
            self.access_mode = AgentAccessMode::Default;
        }
        self.error = None;
    }

    fn detect(&mut self, tools: Vec<AgentToolInfo>, cx: &gpui::App) {
        let current = &self.tools[self.selected].id;
        let selected = tools
            .iter()
            .position(|t| &t.id == current && t.installed)
            .unwrap_or_else(|| preferred(&tools, &Defaults::load(cx).tool));
        self.tools = tools;
        self.select(selected);
    }

    fn deferred(&self) -> bool {
        self.start_mode == AgentStartMode::ResumePicker
            && matches!(self.tools[self.selected].id.as_str(), "claude" | "codex")
    }
}

impl Workspace {
    pub(crate) fn show_coding_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.owner.is_some() || self.dialog.is_some() {
            return;
        }
        let Ok(backend) = &self.backend else { return };
        self.prepare_agent(backend.coding_agents(), window, cx);
    }

    pub(crate) fn prepare_agent(
        &mut self,
        tools: Vec<AgentToolInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tools.is_empty() {
            return;
        }
        let defaults = Defaults::load(cx);
        let selected = preferred(&tools, &defaults.tool);
        let workspace = field(
            "Workspace directory",
            &defaults.directory,
            false,
            window,
            cx,
        );
        workspace.update(cx, |input, cx| {
            input.set_placeholder(tr(cx, "/path/to/project"), window, cx)
        });
        let prompt = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .placeholder(tr(cx, "Optional"))
                .rows(5)
                .autocorrect(false);
            state.set_accessibility(
                InputAccessibility::new(Some(gpui::Role::TextInput))
                    .with_label(Some(tr(cx, "Initial prompt (optional)").into())),
            );
            state
        });
        cx.subscribe(&workspace, |s, field, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(Picker::Launch(form)) = &mut s.coding_agent
                && form.workspace == field
            {
                form.error = None;
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&prompt, |s, field, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(Picker::Launch(form)) = &mut s.coding_agent
                && form.prompt == field
            {
                form.error = None;
                cx.notify();
            }
        })
        .detach();
        self.cancel_remote_checks();
        self.cancel_gesture(cx);
        self.coding_agent = Some(Picker::Launch(Form {
            tools,
            selected,
            workspace,
            prompt,
            start_mode: AgentStartMode::New,
            access_mode: AgentAccessMode::Default,
            error: None,
        }));
        self.dialog = Some(Dialog::CodingAgent);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn pick_agent_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Picker::Launch(form)) = &self.coding_agent else {
            return;
        };
        let target = form.workspace.clone();
        let task = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr(cx, "Choose folder").into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let picked = task.await;
            let _ = weak.update_in(cx, |s, window, cx| {
                let Some(Picker::Launch(form)) = &mut s.coding_agent else {
                    return;
                };
                if form.workspace != target {
                    return;
                }
                match picked {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.first() {
                            Defaults::remember(cx, None, Some(&path.to_string_lossy()));
                            target.update(cx, |input, cx| {
                                input.set_value(path.to_string_lossy().into_owned(), window, cx)
                            });
                            form.error = None;
                        }
                    }
                    Ok(Ok(None)) => return,
                    _ => {
                        form.error = Some(
                            tr(cx, "Could not choose a folder. Enter its path instead.").into(),
                        )
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn launch_coding_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(Picker::Launch(form)), Ok(backend)) = (&mut self.coding_agent, &self.backend)
        else {
            return;
        };
        let tool = &form.tools[form.selected];
        let cwd = form.workspace.read(cx).value().trim().to_owned();
        let problem = if !tool.installed {
            Some("The selected tool was not found. Choose an installed tool.")
        } else if cwd.is_empty() {
            Some("Choose a workspace first.")
        } else if self.tabs.len() + self.detached.len() >= 100 {
            Some("Close a tab before starting a coding agent.")
        } else {
            None
        };
        if let Some(message) = problem {
            form.error = Some(tr(cx, message).into());
            cx.notify();
            return;
        }
        let prompt = form.prompt.read(cx).value().trim().to_owned();
        let request = AgentLaunchRequest {
            agent_id: tool.id.clone(),
            cwd: cwd.clone(),
            prompt: (!form.deferred() && !prompt.is_empty()).then_some(prompt),
            start_mode: form.start_mode,
            access_mode: form.access_mode,
            cols: Some(100),
            rows: Some(30),
        };
        let Some(executable) = tool.executable_path.as_deref() else {
            form.error = Some(tr(cx, "Executable not found").into());
            cx.notify();
            return;
        };
        match Session::open_coding_agent(
            tool.name.clone(),
            backend,
            request,
            executable,
            window,
            cx,
        ) {
            Ok(session) => {
                Defaults::remember(cx, Some(&tool.id), Some(&cwd));
                self.open_tab(session, window, cx);
            }
            Err(error) => {
                form.error = Some(format!(
                    "{}: {}",
                    tr(cx, "Could not start the coding agent"),
                    error
                ));
                cx.notify();
            }
        }
    }

    pub(crate) fn coding_agent_view(&self, p: Palette, cx: &Context<Self>) -> Div {
        let picker = match &self.coding_agent {
            Some(Picker::Launch(form)) => form,
            Some(Picker::Changes(review)) => return review.view(p, cx),
            None => return div(),
        };
        let tool = &picker.tools[picker.selected];
        let mut tools = row();
        for (index, t) in picker.tools.iter().enumerate() {
            let name = if t.installed {
                t.name.clone()
            } else {
                format!("{} · {}", t.name, tr(cx, "Not found"))
            };
            let active = index == picker.selected;
            tools = tools.child(
                div()
                    .id(("agent-tool", index))
                    .debug_selector(|| format!("agent-{}", t.id))
                    .role(gpui::Role::Button)
                    .aria_label(name.clone())
                    .flex_none()
                    .rounded_md()
                    .px_3()
                    .py_2()
                    .cursor_pointer()
                    .bg(if active { p.accent } else { p.bg_dark })
                    .text_color(if active { p.on_accent } else { p.fg })
                    .child(name)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.select_agent(index, cx);
                    })),
            );
        }
        let mut start = row();
        for &mode in &tool.start_modes {
            let label = match mode {
                AgentStartMode::New => "New",
                AgentStartMode::ContinueLast => "Continue last",
                AgentStartMode::ResumePicker => "Resume…",
            };
            start = start.child(
                button(cx, label, p, picker.start_mode == mode)
                    .debug_selector(move || format!("agent-{label}"))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(Picker::Launch(form)) = &mut s.coding_agent {
                            form.start_mode = mode;
                            form.error = None;
                            cx.notify();
                        }
                    })),
            );
        }
        let mut access = row();
        for &mode in &tool.access_modes {
            let label = match mode {
                AgentAccessMode::Default => "Default",
                AgentAccessMode::ReadOnly => "Read-only",
                AgentAccessMode::AutoEdit => "Auto-edit",
            };
            access = access.child(
                button(cx, label, p, picker.access_mode == mode)
                    .debug_selector(move || format!("agent-{label}"))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(Picker::Launch(form)) = &mut s.coding_agent {
                            form.access_mode = mode;
                            form.error = None;
                            cx.notify();
                        }
                    })),
            );
        }
        let label = |text| div().text_color(p.fg_dark).child(tr(cx, text));
        let mut form = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px_4()
            .py_2()
            .text_size(px(13.))
            .child(tools)
            .child(
                div()
                    .id("agent-executable")
                    .debug_selector(|| "agent-executable".into())
                    .flex_none()
                    .overflow_x_scroll()
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .text_color(p.fg_dark)
                    .child(crate::agent_services::visible(
                        tool.executable_path
                            .as_deref()
                            .unwrap_or_else(|| tr(cx, "Not found")),
                    )),
            )
            .child(label("Workspace directory"))
            .child(
                row()
                    .child(input(&picker.workspace, p).debug_selector(|| "agent-cwd".into()))
                    .child(
                        button(cx, "Choose folder", p, false)
                            .debug_selector(|| "agent-folder".into())
                            .on_click(cx.listener(|s, _, w, cx| s.pick_agent_workspace(w, cx))),
                    ),
            )
            .child(row().child(label("Start mode").w(px(80.))).child(start))
            .child(row().child(label("Access").w(px(80.))).child(access));
        if picker.deferred() {
            form = form.child(label(
                "Enter the prompt in the terminal after choosing a session.",
            ));
        } else {
            form = form.child(label("Initial prompt (optional)")).child(
                div()
                    .flex_none()
                    .h(px(112.))
                    .px_2()
                    .py(px(5.))
                    .rounded_md()
                    .border_1()
                    .border_color(p.bg_hl)
                    .bg(p.bg_dark)
                    .line_height(px(20.))
                    .debug_selector(|| "agent-prompt".into())
                    .child(Textarea::new(&picker.prompt)),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                row()
                    .px_4()
                    .pt_3()
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr(cx, "Coding agent")),
                    )
                    .child(
                        button(cx, "Detect tools", p, false)
                            .debug_selector(|| "agent-detect".into())
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.refresh_agents(cx);
                            })),
                    )
                    .child(
                        button(cx, "Cancel", p, false)
                            .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                    ),
            )
            .child(
                div()
                    .id("agent-form")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(form),
            )
            .when_some(picker.error.as_ref(), |d, error| {
                d.child(
                    div()
                        .id("agent-error")
                        .debug_selector(|| "agent-error".into())
                        .max_h(px(66.))
                        .overflow_y_scroll()
                        .px_4()
                        .text_color(p.red)
                        .child(crate::agent_services::visible(error)),
                )
            })
            .child(
                row()
                    .justify_between()
                    .px_4()
                    .py_3()
                    .child(
                        button(cx, "Check Git status", p, false)
                            .debug_selector(|| "agent-status".into())
                            .on_click(cx.listener(|s, _, w, cx| s.show_form_changes(w, cx))),
                    )
                    .child(
                        button(cx, "Start coding agent", p, tool.installed)
                            .debug_selector(|| "agent-start".into())
                            .on_click(cx.listener(|s, _, w, cx| s.launch_coding_agent(w, cx))),
                    ),
            )
    }
}

fn row() -> Div {
    div().flex().flex_none().flex_wrap().items_center().gap_2()
}
