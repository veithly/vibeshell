//! A review belongs to one live selection. Nothing queued by this panel can
//! remove a file until the matching foreground confirmation is clicked.
use super::*;
use gpui::{
    AnyWindowHandle, App, AvailableSpace, Bounds, FontWeight, Pixels, ScrollHandle, Size,
    container_query, size,
};
use std::{cell::Cell, rc::Rc};
use vibeshell_native_core::{
    DeleteFault, DeleteIssue, DeleteKind, DeleteOutcome, DeletePlan, DeleteReport, Transfer,
};

pub(super) struct Target {
    window: AnyWindowHandle,
    queue: Sftp,
    session: String,
    label: String,
    generation: u64,
    revision: u64,
    directory: String,
    pub(super) entries: Vec<Entry>,
}

impl Target {
    fn same_directory(&self, files: &Files) -> bool {
        files.generation == self.generation
            && files.id == self.session
            && files.location == self.directory
            && files
                .session
                .as_ref()
                .is_some_and(|q| q.same_queue(&self.queue))
    }

    fn active(&self, panel: &Panels, window: &Window, cx: &Context<Panels>) -> bool {
        let files = &panel.files;
        self.window == window.window_handle()
            && panel.page == super::super::Page::Files
            && panel.file_list_focus.is_focused(window)
            && !files.busy()
            && files.document.is_none()
            && self.same_directory(files)
            && self.revision == files.rows_revision
            && files.queue_revision == self.queue.listing_revision()
            && files.selected_entries().eq(self.entries.iter())
            && self.queue.cwd().as_deref() == Some(&self.directory)
            && panel.owns_file_session(window, cx)
    }
}

pub(super) struct Review {
    pub(super) target: Rc<Target>,
    cancel: Transfer,
    pub(super) plan: Option<Result<DeletePlan, DeleteFault>>,
    layout: Rc<ReviewLayout>,
}

// Room for two lines of paths, independent of the warning and the buttons.
const PATH_HEIGHT: f32 = 52.;
const REVIEW_WIDTH: f32 = 240.;

#[derive(Default)]
struct ReviewLayout {
    paths: ScrollHandle,
    visible: Cell<Option<(Size<Pixels>, Bounds<Pixels>)>>,
    generation: Cell<u64>,
}

impl ReviewLayout {
    fn can_confirm(&self, window: &Window) -> bool {
        let Some((viewport, pane)) = self.visible.get() else {
            return false;
        };
        let visible = self.paths.bounds().intersect(&pane);
        window.viewport_size() == viewport
            && visible.size.width >= px(REVIEW_WIDTH)
            && visible.size.height >= px(PATH_HEIGHT)
    }
}

impl Drop for Review {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub(super) struct Receipt {
    target: Rc<Target>,
    pub(super) outcomes: Vec<DeleteOutcome>,
    refreshed: bool,
}

fn issue(cx: &App, issue: DeleteIssue) -> String {
    match issue {
        DeleteIssue::Changed => localized!(
            cx,
            "Items changed. Refresh and select again.",
            "项目已变化。请刷新并重新选择。"
        ),
        DeleteIssue::Unsafe => localized!(
            cx,
            "Unsafe path or unsupported file type.",
            "路径不安全或文件类型不受支持。"
        ),
        DeleteIssue::Limit => localized!(
            cx,
            "Review limit reached. Select fewer items (256 selected, 4,096 total, 32 levels).",
            "已达审阅上限。请减少选择（最多选 256 项，共 4,096 项、32 层）。"
        ),
        DeleteIssue::Denied => localized!(cx, "Permission denied.", "权限不足。"),
        DeleteIssue::Unavailable => localized!(cx, "File service unavailable.", "文件服务不可用。"),
        DeleteIssue::Failed => localized!(cx, "File operation failed.", "文件操作失败。"),
        DeleteIssue::Unconfirmed => localized!(
            cx,
            "No reply. Check before retrying.",
            "未收到回执，请核对后再重试。"
        ),
    }
}

impl Review {
    pub(super) fn heading(&self, cx: &App) -> String {
        let count = self.target.entries.len();
        if count == 1 {
            localized!(cx, "Permanently delete 1 item?", "永久删除 1 项？")
        } else {
            localized!(
                cx,
                "Permanently delete {count} items?",
                "永久删除 {count} 项？"
            )
        }
    }

    pub(super) fn warning(&self, cx: &App) -> String {
        if self.target.entries.iter().any(|e| e.is_dir) {
            localized!(
                cx,
                "Includes all folder contents, even hidden items. Links are removed, not their targets. This cannot be undone.",
                "文件夹内的所有内容（含隐藏项）都会删除。仅删除链接本身，不删除其目标。此操作无法撤销。"
            )
        } else if matches!(&self.plan, Some(Ok(plan)) if plan.items().any(|(kind, _)| kind == DeleteKind::Link))
        {
            localized!(
                cx,
                "Links are removed, not their targets. This cannot be undone.",
                "仅删除链接本身，不删除其目标。此操作无法撤销。"
            )
        } else {
            localized!(cx, "This cannot be undone.", "此操作无法撤销。")
        }
    }

    pub(super) fn rows(&self, cx: &App) -> Vec<String> {
        let Some(Ok(plan)) = &self.plan else {
            return vec![];
        };
        self.target
            .entries
            .iter()
            .zip(plan.items())
            .map(|(entry, (kind, descendants))| {
                let path = &entry.path;
                match kind {
                    DeleteKind::Folder => localized!(
                        cx,
                        "Folder ({descendants} inside)  ·  {path}",
                        "文件夹（含 {descendants} 项） ·  {path}"
                    ),
                    DeleteKind::File => localized!(cx, "File  ·  {path}", "文件  ·  {path}"),
                    DeleteKind::Link => localized!(cx, "Link  ·  {path}", "链接  ·  {path}"),
                }
            })
            .collect()
    }
}

impl Receipt {
    pub(super) fn summary(&self, cx: &App) -> String {
        let mut deleted = 0;
        let mut failed = 0;
        let mut skipped = 0;
        let mut unknown = 0;
        for result in &self.outcomes {
            match result {
                DeleteOutcome::Deleted => deleted += 1,
                DeleteOutcome::Failed { fault, .. } if fault.issue == DeleteIssue::Unconfirmed => {
                    unknown += 1
                }
                DeleteOutcome::Failed { .. } => failed += 1,
                DeleteOutcome::Skipped => skipped += 1,
            }
        }
        let mut text = localized!(
            cx,
            "Deleted {deleted} · Failed {failed} · Not processed {skipped}",
            "已删除 {deleted} · 失败 {failed} · 未处理 {skipped}"
        );
        if unknown > 0 {
            text.push_str(&localized!(
                cx,
                " · Unconfirmed {unknown}",
                " · 未确认 {unknown}"
            ));
        }
        text
    }

    pub(super) fn rows(&self, p: Palette, cx: &App) -> Vec<(gpui::Rgba, String)> {
        self.target
            .entries
            .iter()
            .zip(&self.outcomes)
            .map(|(entry, result)| {
                let path = &entry.path;
                match result {
                    DeleteOutcome::Deleted => (
                        p.green,
                        localized!(cx, "Deleted  ·  {path}", "已删除  ·  {path}"),
                    ),
                    DeleteOutcome::Skipped => (
                        p.fg_dark,
                        localized!(cx, "Not processed  ·  {path}", "未处理  ·  {path}"),
                    ),
                    DeleteOutcome::Failed {
                        fault,
                        removed,
                        remaining,
                    } => {
                        let mut status = if fault.issue == DeleteIssue::Unconfirmed {
                            localized!(cx, "Unconfirmed  ·  {path}", "未确认  ·  {path}")
                        } else {
                            localized!(cx, "Failed  ·  {path}", "失败  ·  {path}")
                        };
                        if fault.path != *path {
                            status.push_str(&format!("\n{}", fault.path));
                        }
                        status.push_str(&format!(" — {}", issue(cx, fault.issue)));
                        if *removed > 0 || *remaining > 0 {
                            status.push_str(&localized!(
                                cx,
                                " ({removed} removed, {remaining} not attempted)",
                                "（已删除 {removed} 项，未尝试 {remaining} 项）"
                            ));
                        }
                        (p.red, status)
                    }
                }
            })
            .collect()
    }
}

impl Files {
    pub(in crate::panels) fn cancel_delete(&mut self) -> bool {
        if !matches!(self.prompt, Some(Prompt::Delete(_))) {
            return false;
        }
        self.prompt = None;
        true
    }
}

impl Panels {
    pub(crate) fn revoke_delete(&mut self, cx: &mut Context<Self>) {
        if self.files.cancel_delete() {
            cx.notify();
        }
    }

    pub(super) fn expire_delete(&mut self, window: &Window, cx: &Context<Self>) {
        if let Some(Prompt::Delete(review)) = &self.files.prompt
            && (!review.target.active(self, window, cx)
                || matches!(&review.plan, Some(Ok(plan)) if !plan.current(&review.target.queue)))
        {
            self.files.cancel_delete();
            self.files.notice = Some(Err(issue(cx, DeleteIssue::Changed)));
        }
    }

    pub(super) fn delete_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.file_list_active(window, cx) || self.files.selected.is_empty() {
            return;
        }
        let Some(queue) = self.files.session.clone() else {
            return;
        };
        if self.files.selected.len() > Sftp::MAX_DELETE_SELECTION {
            return self.fail(issue(cx, DeleteIssue::Limit), cx);
        }
        let label = window
            .root::<crate::Workspace>()
            .flatten()
            .and_then(|ws| ws.read(cx).current().map(|s| s.read(cx).title.clone()))
            .unwrap_or_default();
        self.file_list_focus.focus(window, cx);
        self.watch_click_focus(window, cx);
        let target = Rc::new(Target {
            window: window.window_handle(),
            queue,
            session: self.files.id.clone(),
            label,
            generation: self.files.generation,
            revision: self.files.rows_revision,
            directory: self.files.location.clone(),
            entries: self.files.selected_entries().cloned().collect(),
        });
        if !target.active(self, window, cx) {
            return self.fail(issue(cx, DeleteIssue::Changed), cx);
        }
        let (receiver, cancel) = match target
            .queue
            .review_delete(&target.directory, target.entries.clone())
        {
            Ok(pair) => pair,
            Err(e) => return self.fail(issue(cx, e), cx),
        };
        self.files.deleted = None;
        self.files.archived = None;
        self.files.notice = None;
        self.files.prompt = Some(Prompt::Delete(Review {
            target: target.clone(),
            cancel: cancel.clone(),
            plan: None,
            layout: Rc::default(),
        }));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let plan = loop {
                if cancel.canceled() {
                    return;
                }
                match receiver.try_recv() {
                    Ok(Ok(Response::DeleteReview(plan))) => break plan,
                    Err(TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(40))
                            .await
                    }
                    _ => {
                        break Err(DeleteFault {
                            path: target.directory.clone(),
                            issue: DeleteIssue::Unavailable,
                        });
                    }
                }
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(Prompt::Delete(review)) = &mut this.files.prompt
                    && Rc::ptr_eq(&review.target, &target)
                {
                    review.plan = Some(plan);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn confirm_delete(
        &mut self,
        target: &Rc<Target>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.expire_delete(window, cx);
        let Some(Prompt::Delete(review)) = &mut self.files.prompt else {
            return;
        };
        if !Rc::ptr_eq(&review.target, target) || !review.layout.can_confirm(window) {
            return;
        }
        let Some(Ok(plan)) = review.plan.take() else {
            return;
        };
        let target = target.clone();
        self.files.prompt = None;
        self.request(
            "Deleting…",
            Command::confirm_delete(plan),
            cx,
            move |this, response, cx| {
                if !target.same_directory(&this.files) {
                    return;
                }
                let Response::Deleted(report) = response else {
                    return this.fail(issue(cx, DeleteIssue::Unconfirmed), cx);
                };
                this.finish_delete(target, report);
            },
        );
    }

    fn finish_delete(&mut self, target: Rc<Target>, report: DeleteReport) {
        let same_directory = target.queue.cwd().as_ref() == Some(&target.directory)
            && target.queue.listing_revision() == self.files.queue_revision;
        let refreshed = report.refreshed.is_some() && same_directory;
        if same_directory {
            self.files.install_listing(
                target.directory.clone(),
                report.refreshed.unwrap_or_default(),
            );
        } else {
            self.files.entries.clear();
            self.files.invalidate_rows();
        }
        self.files.deleted = Some(Receipt {
            target,
            outcomes: report.outcomes,
            refreshed,
        });
    }

    pub(super) fn delete_view(&self, review: &Review, p: Palette, cx: &Context<Self>) -> Div {
        let target = review.target.clone();
        let layout = review.layout.clone();
        let ready = matches!(review.plan, Some(Ok(_)));
        let mut details = div()
            .id(("delete-details", Rc::as_ptr(&target) as usize))
            .debug_selector(|| "delete-details".into())
            .track_scroll(&layout.paths)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .line_height(px(19.))
            .gap(px(4.));
        match &review.plan {
            None => {
                details = details.child(localized!(
                    cx,
                    "Checking selected paths…",
                    "正在核对所选路径…"
                ))
            }
            Some(Err(fault)) => {
                details = details.child(div().text_color(p.red).child(format!(
                    "{}\n{}",
                    fault.path,
                    issue(cx, fault.issue)
                )));
            }
            Some(Ok(_)) => {
                details = details.children(review.rows(cx).into_iter().enumerate().map(
                    |(index, text)| {
                        div()
                            .debug_selector(move || format!("delete-path-{index}"))
                            .flex_none()
                            .border_t_1()
                            .border_color(p.bg_hl)
                            .pt(px(3.))
                            .child(text)
                    },
                ));
            }
        }
        let heading = review.heading(cx);
        let label = target.label.clone();
        let warning = review.warning(cx);
        let enlarge = localized!(cx, "Enlarge pane to confirm.", "请放大窗格，再确认删除。");
        let cancel = button(cx, p, "Cancel", |this, _, cx| this.revoke_delete(cx));
        let confirm = button(cx, p, "Confirm delete", move |this, w, cx| {
            this.confirm_delete(&target, w, cx);
        })
        .text_color(p.red);
        let key = Rc::as_ptr(&review.target);
        div()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .track_focus(&self.file_list_focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, w, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    w.prevent_default();
                    this.revoke_delete(cx);
                }
            }))
            .child(container_query(move |area, window, cx| {
                let header = |with_warning: bool| {
                    div()
                        .w(area.width)
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(if with_warning { 6. } else { 2. }))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(16.))
                                .child(heading.clone()),
                        )
                        .when(!label.is_empty(), |v| {
                            v.child(div().truncate().text_color(p.fg_dark).child(label.clone()))
                        })
                        .when(with_warning, |v| {
                            v.child(div().text_color(p.red).child(warning.clone()))
                        })
                };
                // Measure the localized warning at this pane's actual width.
                // The containing window may be large even in a tiny split.
                let top = header(true).into_any_element().layout_as_root(
                    size(
                        AvailableSpace::Definite(area.width),
                        AvailableSpace::MaxContent,
                    ),
                    window,
                    cx,
                );
                let pane = window.content_mask().bounds;
                let fits = area.width.min(pane.size.width) >= px(REVIEW_WIDTH)
                    && area.height.min(pane.size.height)
                        >= top.height + px(PATH_HEIGHT + 28. + 16.);
                let visible = (ready && fits).then_some((window.viewport_size(), pane));
                if layout.visible.replace(visible) != visible {
                    // A release in the reshaped pane cannot complete an old
                    // mouse-down, even after shrinking and expanding back.
                    layout
                        .generation
                        .set(layout.generation.get().wrapping_add(1));
                }
                let actions = row()
                    .id(format!(
                        "delete-actions-{key:p}-{}",
                        layout.generation.get()
                    ))
                    .flex_none()
                    .child(cancel);
                let card = div().size_full().flex().flex_col().gap(px(8.));
                if !fits {
                    return card
                        .gap(px(5.))
                        .when(
                            area.height >= px(140.) && area.width >= px(REVIEW_WIDTH),
                            |c| c.child(header(false)),
                        )
                        .child(
                            actions.child(
                                div()
                                    .debug_selector(|| "delete-enlarge".into())
                                    .min_w_0()
                                    .flex_1()
                                    .text_color(p.fg_dark)
                                    .child(enlarge),
                            ),
                        )
                        .child(details);
                }
                card.child(header(true))
                    .child(details)
                    .child(actions.when(ready, |a| a.child(confirm)))
            }))
    }

    pub(super) fn delete_receipt(
        &self,
        receipt: &Receipt,
        short: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        // Keep problems above successes, including in a short split. The
        // selection and native outcomes themselves remain in listing order.
        let mut rows: Vec<_> = receipt
            .rows(p, cx)
            .into_iter()
            .zip(&receipt.outcomes)
            .collect();
        rows.sort_by_key(|(_, outcome)| match outcome {
            DeleteOutcome::Failed { .. } => 0,
            DeleteOutcome::Skipped => 1,
            DeleteOutcome::Deleted => 2,
        });
        let summary = div()
            .min_w_0()
            .flex_auto()
            .font_weight(FontWeight::SEMIBOLD)
            .debug_selector(|| "delete-summary".into())
            .child(receipt.summary(cx));
        let dismiss = button(cx, p, "Dismiss", |this, _, _| this.files.deleted = None);
        div()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .when(short, |view| view.flex_1())
            .when(!short, |view| view.flex_none())
            .child(
                row()
                    .flex_none()
                    .justify_end()
                    .child(summary)
                    .child(dismiss),
            )
            .when(!receipt.refreshed, |view| {
                view.child(div().flex_none().text_color(p.red).child(localized!(
                    cx,
                    "Listing unavailable. Refresh before retrying.",
                    "列表未更新。请刷新后再重试。"
                )))
            })
            .child(
                div()
                    .id(("delete-results", Rc::as_ptr(&receipt.target) as usize))
                    .debug_selector(|| "delete-results".into())
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(short, |list| list.flex_1())
                    .when(!short, |list| list.max_h(px(98.)))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .children(
                        rows.into_iter()
                            .enumerate()
                            .map(|(index, ((color, text), _))| {
                                div()
                                    .debug_selector(move || format!("delete-result-{index}"))
                                    .flex_none()
                                    .text_color(color)
                                    .child(text)
                            }),
                    ),
            )
    }
}
