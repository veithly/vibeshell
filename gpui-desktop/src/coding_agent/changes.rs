//! A review owns its working directory and tasks. Returning to the form
//! drops both tasks, so a late result cannot enter a reopened dialog.
use super::{Form, Picker, diff::Index, row};
use crate::{
    Dialog, Palette, Workspace,
    agent_services::visible,
    button,
    i18n::{localized, tr},
};
use gpui::{
    Context, Div, FontWeight, ListAlignment, ListState, ScrollHandle, Task,
    UniformListScrollHandle, Window, div, list, prelude::*, px, uniform_list,
};
use std::time::Duration;
use vibeshell_native_core::coding_agent::{
    GitFileKind, GitWorkspaceDiff, GitWorkspaceStatus, WorkspaceDiffRequest,
    WorkspaceStatusRequest, get_workspace_diff, get_workspace_status,
};

pub(crate) struct Review {
    form: Option<Form>,
    cwd: String,
    pub(super) status: Option<Result<GitWorkspaceStatus, String>>,
    pub(super) diff: Option<Result<Diff, String>>,
    pub(super) selected: Option<String>,
    files: UniformListScrollHandle,
    pub(super) wrap: bool,
    pub(super) task: Option<Task<()>>,
    _poll: Task<()>,
}

pub(super) struct Diff {
    pub(super) data: GitWorkspaceDiff,
    index: Index,
    pub(super) lines: ListState,
    pub(super) horizontal: ScrollHandle,
}

impl Workspace {
    pub(super) fn show_form_changes(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Picker::Launch(form)) = &mut self.coding_agent else {
            return;
        };
        let cwd = form.workspace.read(cx).value().trim().to_owned();
        if cwd.is_empty() {
            form.error = Some(tr(cx, "Choose a workspace first.").into());
            cx.notify();
            return;
        }
        form.error = None;
        let Some(Picker::Launch(form)) = self.coding_agent.take() else {
            unreachable!()
        };
        self.open_changes(cwd, Some(form), w, cx);
    }

    pub(crate) fn show_session_changes(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_some() {
            return;
        }
        let Some(cwd) = self
            .current()
            .and_then(|session| session.read(cx).agent_workspace().map(str::to_owned))
        else {
            return;
        };
        self.open_changes(cwd, None, w, cx);
    }

    fn open_changes(
        &mut self,
        cwd: String,
        form: Option<Form>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_remote_checks();
        self.cancel_gesture(cx);
        self.dialog = Some(Dialog::CodingAgent);
        self.coding_agent = Some(Picker::Changes(Review {
            form,
            cwd,
            status: None,
            diff: None,
            selected: None,
            files: UniformListScrollHandle::new(),
            wrap: false,
            task: None,
            _poll: cx.spawn_in(w, async move |weak, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(2500))
                        .await;
                    let Ok(()) = weak.update_in(cx, |s, w, cx| {
                        if s.dialog == Some(Dialog::CodingAgent)
                            && w.is_visible()
                            && w.is_window_active()
                            && matches!(&s.coding_agent, Some(Picker::Changes(r)) if r.task.is_none())
                        {
                            s.read_changes(cx);
                        }
                    }) else {
                        break;
                    };
                }
            }),
        }));
        self.focus.focus(w, cx);
        self.read_changes(cx);
    }

    fn read_changes(&mut self, cx: &mut Context<Self>) {
        let Some(Picker::Changes(review)) = &mut self.coding_agent else {
            return;
        };
        let cwd = review.cwd.clone();
        let selected = review.selected.clone();
        let root = review
            .status
            .as_ref()
            .and_then(|s| s.as_ref().ok())
            .map(|s| s.root.clone());
        // Replacing or dropping the task cancels its UI continuation, including
        // on Back and when a different review opens for the same directory.
        review.task = Some(cx.spawn(async move |weak, cx| {
            let (status, diff) = cx
                .background_spawn(async move {
                    let status = get_workspace_status(WorkspaceStatusRequest { cwd })
                        .map_err(|e| format!("{e:#}"));
                    let diff = status.as_ref().ok().and_then(|status| {
                        let path = selected?;
                        if Some(&status.root) != root.as_ref()
                            || !status.files.iter().any(|f| f.path == path)
                        {
                            return None;
                        }
                        Some(
                            get_workspace_diff(WorkspaceDiffRequest {
                                cwd: status.root.clone(),
                                path,
                            })
                            .map(|data| {
                                let index = Index::parse(&data.content);
                                (data, index)
                            })
                            .map_err(|e| format!("{e:#}")),
                        )
                    });
                    (status, diff)
                })
                .await;
            let _ = weak.update(cx, |s, cx| {
                if let Some(Picker::Changes(review)) = &mut s.coding_agent {
                    review.task = None;
                    review.status = Some(status);
                    if diff.is_none() {
                        review.selected = None;
                    }
                    review.diff = diff.map(|result| {
                        result.map(|(data, index)| {
                            Diff::refresh(review.diff.take().and_then(Result::ok), data, index)
                        })
                    });
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn read_diff(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(Picker::Changes(review)) = &mut self.coding_agent else {
            return;
        };
        review.selected = Some(path);
        review.diff = None;
        self.read_changes(cx);
    }

    pub(super) fn back_from_changes(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Picker::Changes(review)) = &mut self.coding_agent else {
            return;
        };
        if review.selected.take().is_some() {
            review.diff = None;
            review.task = None;
        } else if let Some(form) = review.form.take() {
            self.coding_agent = Some(Picker::Launch(form));
        } else {
            self.dismiss(w, cx);
        }
        cx.notify();
    }
}

impl Review {
    pub(super) fn view(&self, p: Palette, cx: &Context<Workspace>) -> Div {
        let back = self.form.is_some() || self.selected.is_some();
        let mut body = div().size_full().flex().flex_col().p_4().gap_2().child(
            row()
                .child(
                    div()
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tr(cx, "Git changes")),
                )
                .when(matches!(self.diff, Some(Ok(_))), |d| {
                    d.child(
                        button(cx, "Wrap lines", p, self.wrap)
                            .debug_selector(|| "git-wrap".into())
                            .aria_toggled(self.wrap.into())
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(Picker::Changes(review)) = &mut s.coding_agent
                                    && let Some(Ok(diff)) = &review.diff
                                {
                                    review.wrap = !review.wrap;
                                    diff.lines.remeasure();
                                    cx.notify();
                                }
                            })),
                    )
                })
                .child(
                    button(cx, "Refresh", p, false)
                        .debug_selector(|| "git-refresh".into())
                        .on_click(cx.listener(|s, _, _, cx| s.read_changes(cx))),
                )
                .child(
                    button(cx, if back { "Back" } else { "Done" }, p, false)
                        .debug_selector(|| "git-back".into())
                        .on_click(cx.listener(|s, _, w, cx| s.back_from_changes(w, cx))),
                ),
        );
        body = body.child(
            div()
                .flex_none()
                .text_color(p.fg_dark)
                .text_size(px(13.))
                .child(visible(&self.cwd)),
        );
        let error = |message: &str| {
            div()
                .id("git-error")
                .debug_selector(|| "git-error".into())
                .overflow_y_scroll()
                .text_color(p.red)
                .child(format!(
                    "{}: {}",
                    tr(cx, "Git could not read the changes"),
                    visible(message)
                ))
        };
        let status = match &self.status {
            None => return body.child(tr(cx, "Reading Git status…")),
            Some(Err(message)) => return body.child(error(message)),
            Some(Ok(status)) => status,
        };
        let summary = localized!(
            cx,
            "{} · {} changed files",
            "{} · {} 个文件有变更",
            visible(status.branch.as_deref().unwrap_or("HEAD")),
            status.files.len()
        );
        body = body.child(
            div()
                .flex_none()
                .text_size(px(13.))
                .text_color(p.fg_dark)
                .child(summary),
        );
        if self.selected.is_some() && self.diff.is_none() {
            return body.child(tr(cx, "Reading diff…"));
        }
        if let Some(diff) = &self.diff {
            return match diff {
                Err(message) => body.child(error(message)),
                Ok(diff) => body.child(diff.view(self.wrap, p, cx)),
            };
        }
        if status.files.is_empty() {
            return body.child(tr(cx, "No changes."));
        }
        let files = uniform_list(
            "agent-files",
            status.files.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let Some(Picker::Changes(review)) = &s.coding_agent else {
                    return Vec::new();
                };
                let Some(Ok(status)) = &review.status else {
                    return Vec::new();
                };
                range
                    .filter_map(|ix| {
                        let file = status.files.get(ix)?;
                        let kind = match file.kind {
                            GitFileKind::Added => "Added",
                            GitFileKind::Modified => "Modified file",
                            GitFileKind::Deleted => "Deleted",
                            GitFileKind::Renamed => "Renamed",
                            GitFileKind::Conflicted => "Conflict",
                            GitFileKind::Untracked => "Untracked",
                        };
                        let stage = match (file.staged, file.unstaged) {
                            (true, true) => "Staged + unstaged",
                            (true, false) => "Staged",
                            _ => "Unstaged",
                        };
                        let path = file.path.clone();
                        let name = match &file.old_path {
                            Some(old) => format!("{} → {}", visible(old), visible(&path)),
                            None => visible(&path),
                        };
                        Some(
                            div()
                                .id(("git-file", ix))
                                .w_full()
                                .flex()
                                .items_center()
                                .h(px(54.))
                                .gap_2()
                                .px_2()
                                .border_b_1()
                                .border_color(p.bg_hl)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(div().truncate().child(name))
                                        .child(
                                            div().text_color(p.fg_dark).text_size(px(12.)).child(
                                                format!("{} · {}", tr(cx, kind), tr(cx, stage)),
                                            ),
                                        ),
                                )
                                .child(
                                    button(cx, "Diff", p, false)
                                        .debug_selector(move || format!("agent-diff-{ix}"))
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            s.read_diff(path.clone(), cx)
                                        })),
                                ),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.files)
        .size_full();
        body.child(
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .debug_selector(|| "agent-files".into())
                .child(files),
        )
    }
}

impl Diff {
    fn refresh(previous: Option<Self>, data: GitWorkspaceDiff, index: Index) -> Self {
        let (lines, horizontal) = if let Some(previous) = previous {
            if previous.data.content != data.content {
                let top = previous.lines.logical_scroll_top();
                previous
                    .lines
                    .reset_with_uniform_height(index.len(), px(20.));
                previous.lines.scroll_to(top);
            }
            (previous.lines, previous.horizontal)
        } else {
            let lines = ListState::new(index.len(), ListAlignment::Top, px(100.));
            (lines, ScrollHandle::new())
        };
        Self {
            data,
            index,
            lines,
            horizontal,
        }
    }

    fn view(&self, wrap: bool, p: Palette, cx: &Context<Workspace>) -> Div {
        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(visible(&self.data.path)),
            )
            .when(self.data.truncated, |d| {
                d.child(
                    div()
                        .text_color(p.orange)
                        .child(tr(cx, "Diff truncated at 2 MiB.")),
                )
            });
        if self.data.content.is_empty() {
            return body.child(tr(cx, "No text diff."));
        }
        let gutter = self.index.digits.max(3) as f32 * 8.5;
        let lines = list(
            self.lines.clone(),
            cx.processor(move |s, ix: usize, _, _| {
                let Some(Picker::Changes(review)) = &s.coding_agent else {
                    return div().into_any_element();
                };
                let Some(Ok(diff)) = &review.diff else {
                    return div().into_any_element();
                };
                let (old, new, line) = diff.index.line(ix, &diff.data.content);
                let color = match (old, new) {
                    (0, 0) if line.starts_with("@@") => p.accent,
                    (0, 0) => p.fg_dark,
                    (0, _) => p.green,
                    (_, 0) => p.red,
                    _ => p.fg,
                };
                let number = |n: u32| {
                    div()
                        .w(px(gutter))
                        .flex_none()
                        .text_right()
                        .text_color(p.fg_dark)
                        .child(if n == 0 { String::new() } else { n.to_string() })
                };
                div()
                    .flex()
                    .w_full()
                    .min_h(px(20.))
                    .gap_2()
                    .child(number(old))
                    .child(number(new))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(color)
                            .when(wrap, |d| d.whitespace_normal())
                            .when(!wrap, |d| d.whitespace_nowrap())
                            .child(visible(line)),
                    )
                    .into_any_element()
            }),
        )
        .size_full()
        .when(!wrap, |d| {
            d.min_w(px(2. * gutter + 20. + self.index.columns as f32 * 8.5))
        });
        body.child(
            div()
                .flex_1()
                .min_h_0()
                .debug_selector(|| "agent-diff".into())
                .bg(p.bg_dark)
                .rounded_md()
                .p_3()
                .font_family(if cfg!(target_os = "macos") {
                    "Menlo"
                } else if cfg!(windows) {
                    "Consolas"
                } else {
                    "monospace"
                })
                .text_size(px(13.))
                .line_height(px(20.))
                .child(
                    div()
                        .id("git-lines")
                        .size_full()
                        .overflow_hidden()
                        .when(!wrap, |d| {
                            d.overflow_x_scroll()
                                .restrict_scroll_to_axis()
                                .track_scroll(&self.horizontal)
                        })
                        .child(lines),
                ),
        )
    }
}
