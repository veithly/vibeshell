//! One submission per archive. Preserve receipts across the final read-only
//! refresh, including when an earlier tool failed or the last reply was lost.
use super::*;
use ArchiveOutcome::*;
use gpui::{AnyWindowHandle, App, FontWeight};

pub(super) struct Review {
    window: AnyWindowHandle,
    queue: Sftp,
    directory: String,
    revision: u64,
    entries: Vec<Entry>,
}

impl std::ops::Deref for Review {
    type Target = [Entry];
    fn deref(&self) -> &[Entry] {
        &self.entries
    }
}

fn eligible(entry: &Entry) -> bool {
    !entry.is_dir && is_archive_name(&entry.name)
}

impl Review {
    fn current(&self, files: &Files) -> bool {
        files.location == self.directory
            && files
                .session
                .as_ref()
                .is_some_and(|q| q.same_queue(&self.queue))
            && files.queue_revision == self.queue.listing_revision()
            && self.queue.cwd().as_deref() == Some(&self.directory)
    }
}

pub(super) struct Receipt {
    pub(super) items: Vec<(String, ArchiveOutcome)>,
    compressed: bool,
}

impl Receipt {
    pub(super) fn summary(&self, cx: &App) -> String {
        let mut ok = 0;
        let mut failed = 0;
        let mut unknown = 0;
        let mut skipped = 0;
        for (_, outcome) in &self.items {
            match outcome {
                Succeeded => ok += 1,
                Failed(_) | Changed => failed += 1,
                Skipped => skipped += 1,
                Unconfirmed => unknown += 1,
            }
        }
        let mut summary = if self.compressed {
            localized!(cx, "Created {ok}", "已创建 {ok}")
        } else {
            localized!(cx, "Extracted {ok}", "已解压 {ok}")
        };
        if failed > 0 {
            summary.push_str(&localized!(cx, " · Failed {failed}", " · 失败 {failed}"));
        }
        if unknown > 0 {
            summary.push_str(&localized!(
                cx,
                " · Unconfirmed {unknown}",
                " · 未确认 {unknown}"
            ));
        }
        if skipped > 0 {
            summary.push_str(&localized!(
                cx,
                " · Not processed {skipped}",
                " · 未处理 {skipped}"
            ));
        }
        summary
    }

    pub(super) fn rows(&self, p: Palette, cx: &App) -> Vec<(gpui::Rgba, String)> {
        self.items
            .iter()
            .map(|(path, outcome)| match outcome {
                Succeeded if self.compressed => (
                    p.green,
                    localized!(cx, "Created · {path}", "已创建 · {path}"),
                ),
                Succeeded => (
                    p.green,
                    localized!(cx, "Extracted · {path}", "已解压 · {path}"),
                ),
                Failed(code) => (
                    p.red,
                    localized!(
                        cx,
                        "Failed (exit {code}) · {path}",
                        "失败（退出码 {code}）· {path}"
                    ),
                ),
                Changed => (
                    p.red,
                    localized!(cx, "Path check failed · {path}", "路径核对失败 · {path}"),
                ),
                Skipped => (
                    p.fg_dark,
                    localized!(cx, "Not processed · {path}", "未处理 · {path}"),
                ),
                Unconfirmed => (
                    p.red,
                    localized!(cx, "Unconfirmed · {path}", "未确认 · {path}"),
                ),
            })
            .collect()
    }
}

impl Panels {
    pub(super) fn expire_archive(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (review, extracting) = match &self.files.prompt {
            Some(Prompt::Compress { entries, .. }) => (entries, false),
            Some(Prompt::Extract(review)) => (review, true),
            _ => return,
        };
        if review.window != window.window_handle()
            || review.revision != self.files.rows_revision
            || !review.current(&self.files)
            || !self.owns_file_session(window, cx)
            || !self
                .files
                .selected_entries()
                .filter(|e| !extracting || eligible(e))
                .eq(review.iter())
        {
            self.files.cancel_bound_review();
            self.fail(tr(cx, "The entry changed. Select it again."), cx);
        }
    }

    fn archive_review(
        &mut self,
        extract: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Review> {
        if self.files.is_local() || !self.files.ready() || self.files.document.is_some() {
            return None;
        }
        let review = Review {
            window: window.window_handle(),
            queue: self.files.session.clone()?,
            directory: self.files.location.clone(),
            revision: self.files.rows_revision,
            entries: self
                .files
                .selected_entries()
                .filter(|e| !extract || eligible(e))
                .cloned()
                .collect(),
        };
        if review.is_empty() {
            return None;
        }
        // Modified clicks and keyboard selection need not have installed the
        // window activation observer. Blurring the list for name input is OK.
        self.watch_click_focus(window, cx);
        Some(review)
    }

    pub(super) fn open_compress_prompt(
        &mut self,
        format: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entries) = self.archive_review(false, window, cx) else {
            return;
        };
        let initial = if entries.len() == 1 {
            let name = entries[0].name.as_str();
            name.rsplit_once('.')
                .filter(|(stem, _)| !stem.is_empty())
                .map_or(name, |(stem, _)| stem)
        } else {
            "archive"
        };
        let input = self.prompt_input("Archive name", initial, window, cx);
        self.files.prompt = Some(Prompt::Compress {
            entries,
            input,
            format,
        });
    }

    pub(super) fn extract_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(review) = self.archive_review(true, window, cx) {
            self.files.prompt = Some(Prompt::Extract(review));
            self.files.notice = None;
        }
    }

    pub(super) fn confirm_archive(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.expire_archive(window, cx);
        let output = if let Some(Prompt::Compress { input, format, .. }) = &self.files.prompt {
            let field = input.read(cx);
            if field.is_composing() {
                return;
            }
            let name = field.value();
            if name.trim().is_empty() || name.contains('/') || name.chars().any(char::is_control) {
                return self.fail(
                    localized!(
                        cx,
                        "Enter a file name without slashes or control characters.",
                        "请输入文件名，不要包含斜杠或控制字符。"
                    ),
                    cx,
                );
            }
            let Ok(path) = self.files.target(&format!("{}.{format}", name.trim())) else {
                return self.fail(
                    localized!(
                        cx,
                        "That name is already in use. Choose another.",
                        "此名称已被使用，请换一个。"
                    ),
                    cx,
                );
            };
            Some((path, *format))
        } else {
            None
        };
        let (review, items) = match self.files.prompt.take() {
            Some(Prompt::Compress { entries, .. }) => {
                let (path, _) = output.as_ref().unwrap();
                (entries, vec![(path.clone(), Skipped)])
            }
            Some(Prompt::Extract(entries)) => {
                let items = entries
                    .iter()
                    .map(|entry| (entry.path.clone(), Skipped))
                    .collect();
                (entries, items)
            }
            _ => return,
        };
        self.files.archived = None;
        self.files.deleted = None;
        let receipt = Receipt {
            items,
            compressed: output.is_some(),
        };
        self.archive_next(review, receipt, output, 0, cx);
    }

    fn archive_next(
        &mut self,
        review: Review,
        mut receipt: Receipt,
        output: Option<(String, &'static str)>,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let revision = self.files.queue_revision;
        let (label, command) = if let Some((archive_path, format)) = output {
            (
                "Compressing…",
                Command::Compress {
                    revision,
                    entries: review.entries.clone(),
                    archive_path,
                    format: format.into(),
                },
            )
        } else {
            (
                "Extracting…",
                Command::Extract {
                    revision,
                    entry: review[index].clone(),
                },
            )
        };
        self.request(label, command, cx, move |this, response, cx| {
            let outcome = match response {
                Response::Archived(outcome) => outcome,
                _ => Unconfirmed,
            };
            receipt.items[index].1 = outcome;
            let current = review.current(&this.files);
            if current
                && review.revision == this.files.rows_revision
                && matches!(outcome, Succeeded | Failed(_) | Changed)
                && index + 1 < receipt.items.len()
            {
                return this.archive_next(review, receipt, None, index + 1, cx);
            }
            if current {
                this.refresh(cx);
            } else {
                this.files.entries.clear();
                this.files.invalidate_rows();
            }
            this.files.archived = Some(receipt);
        });
    }

    pub(super) fn archive_receipt(
        &self,
        receipt: &Receipt,
        short: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let warning = receipt
            .items
            .iter()
            .any(|(_, result)| matches!(result, Failed(_) | Unconfirmed));
        let summary = div()
            .min_w_0()
            .flex_auto()
            .line_height(px(18.))
            .font_weight(FontWeight::SEMIBOLD)
            .debug_selector(|| "archive-summary".into())
            .child(receipt.summary(cx));
        let dismiss = button(cx, p, "Dismiss", |this, _, _| this.files.archived = None);
        let mut rows = div()
            .id(("archive-results", self.files.rows_revision as usize))
            .debug_selector(|| "archive-results".into())
            .min_h_0()
            .overflow_y_scroll()
            .when(short, |v| v.flex_1())
            .when(!short, |v| v.max_h(px(150.)))
            .flex()
            .flex_col()
            .line_height(px(18.))
            .gap(px(4.));
        if warning {
            rows = rows.child(div().flex_none().child(localized!(
                cx,
                "Partial output is possible. Check files before retrying.",
                "可能已写入部分内容，重试前请先核对文件。"
            )));
        }
        div()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .when(short, |v| v.flex_1())
            .when(!short, |v| v.flex_none())
            .child(
                row()
                    .flex_nowrap()
                    .flex_none()
                    .justify_end()
                    .child(summary)
                    .child(dismiss),
            )
            .child(
                rows.children(receipt.rows(p, cx).into_iter().enumerate().map(
                    |(index, (color, text))| {
                        div()
                            .debug_selector(move || format!("archive-result-{index}"))
                            .flex_none()
                            .text_color(color)
                            .child(text)
                    },
                )),
            )
    }
}
