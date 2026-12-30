//! A folder comparison and its single-use publication belong to the same
//! window, selection, listing and authenticated SFTP queue.
use super::*;
use gpui::{AnyWindowHandle, App};
use transfers::{Report, Running};
use vibeshell_native_core::{SyncAction, SyncReview};

impl Files {
    pub(super) fn sync_destination(&self) -> &str {
        self.selected()
            .filter(|e| e.is_dir)
            .map_or(&self.location, |e| &e.path)
    }
}

pub(super) struct Review {
    owner: AnyWindowHandle,
    queue: Sftp,
    rows: u64,
    revision: u64,
    local: PathBuf,
    remote: String,
    plan: Option<Box<SyncReview>>,
}

impl Review {
    pub(super) fn new(
        files: &Files,
        owner: AnyWindowHandle,
        local: PathBuf,
        remote: String,
    ) -> Self {
        Self {
            owner,
            queue: files.session.clone().unwrap(),
            rows: files.rows_revision,
            revision: files.queue_revision,
            local,
            remote,
            plan: None,
        }
    }

    fn current(&self, files: &Files) -> bool {
        self.rows == files.rows_revision
            && self.revision == self.queue.listing_revision()
            && self.queue.cwd().as_deref() == Some(files.location.as_str())
            && files
                .session
                .as_ref()
                .is_some_and(|q| q.same_queue(&self.queue))
            && self.remote == files.sync_destination()
    }

    fn counts(&self) -> [usize; 4] {
        let mut counts = [0; 4];
        if let Some(plan) = &self.plan {
            for (action, _) in plan.entries() {
                counts[match action {
                    SyncAction::AddFile | SyncAction::AddFolder => 0,
                    SyncAction::Replace => 1,
                    SyncAction::Identical => 2,
                    SyncAction::Conflict => 3,
                }] += 1;
            }
        }
        counts
    }

    pub(super) fn replaces(&self) -> bool {
        self.counts()[1] != 0
    }

    pub(super) fn action(&self) -> &'static str {
        if self.plan.is_none() {
            return "Compare files";
        }
        match self.counts() {
            [0, 0, ..] => "Done",
            [_, 0, ..] => "Add only",
            [0, _, ..] => "Replace files",
            _ => "Replace & add",
        }
    }

    fn summary(&self, cx: &App) -> String {
        let [add, replace, skip, conflict] = self.counts();
        localized!(
            cx,
            "Add {add} · Replace {replace} · Skip {skip} · Conflicts {conflict}",
            "新增 {add} · 替换 {replace} · 跳过 {skip} · 冲突 {conflict}"
        )
    }

    pub(super) fn warning(&self, cx: &App) -> String {
        if self.plan.is_none() {
            return localized!(
                cx,
                "Read-only comparison using Settings → Files exclusions. Up to 512 items, 64 MiB across both sides.",
                "只读比较，应用设置 → 文件中的排除规则。最多 512 项，两端合计 64 MiB。"
            );
        }
        let summary = self.summary(cx);
        if self.replaces() {
            localized!(
                cx,
                "{summary}\nReplace listed files only. No deletions. Avoid concurrent edits.",
                "{summary}\n仅替换列出的差异文件，不删除其他项。请勿同时编辑。"
            )
        } else {
            localized!(
                cx,
                "{summary}\nNo replacements or deletions.",
                "{summary}\n不会替换或删除已有项。"
            )
        }
    }

    fn rows(&self, cx: &App) -> Vec<String> {
        let Some(plan) = &self.plan else {
            return Vec::new();
        };
        plan.entries()
            .map(|(action, path)| match action {
                SyncAction::AddFolder => {
                    localized!(cx, "Add folder · {path}/", "新增文件夹 · {path}/")
                }
                SyncAction::AddFile => localized!(cx, "Add · {path}", "新增 · {path}"),
                SyncAction::Replace => localized!(cx, "Replace · {path}", "替换 · {path}"),
                SyncAction::Identical => {
                    localized!(cx, "Skip identical · {path}", "内容相同，跳过 · {path}")
                }
                SyncAction::Conflict => localized!(
                    cx,
                    "Type conflict, keep · {path}",
                    "类型冲突，保留 · {path}"
                ),
            })
            .collect()
    }

    pub(super) fn details(&self, cx: &App) -> String {
        let remote = &self.remote;
        let local = self.local.display();
        let mut rows = vec![localized!(
            cx,
            "To: {remote}\nFrom: {local}",
            "目标：{remote}\n来源：{local}"
        )];
        if self.replaces() {
            rows.push(localized!(
                cx,
                "Hard links, ACLs and extended attributes may change. Completed items remain if stopped.",
                "硬链接、访问控制列表和扩展属性可能改变。停止后已完成的项会保留。"
            ));
        }
        rows.extend(self.rows(cx));
        rows.join("\n")
    }
}

/// Unlike a transfer batch, a reviewed sync has one queue request but
/// potentially many writes, and a missing acknowledgement is not a failure.
pub(super) enum Receipt {
    Pending,
    Complete(usize),
    Stopped {
        written: usize,
        path: String,
        unconfirmed: bool,
        remaining: usize,
    },
    BeforeWrite(usize),
    ComparisonStopped,
    Missing,
}

impl Receipt {
    pub(super) fn text(&self, cx: &App) -> (String, Option<String>) {
        let count = |n: usize| match n {
            1 => localized!(cx, "1 item written", "已写入 1 项"),
            _ => localized!(cx, "{n} items written", "已写入 {n} 项"),
        };
        let (heading, warning) = match self {
            Self::Pending => unreachable!("running sync uses the progress view"),
            Self::Complete(written) => {
                return (
                    localized!(cx, "Sync complete · {}", "同步完成 · {}", count(*written)),
                    None,
                );
            }
            Self::Stopped {
                written,
                path,
                unconfirmed,
                remaining,
            } => {
                let status = if *unconfirmed {
                    localized!(cx, "Write unconfirmed: {path}", "写入未确认：{path}")
                } else {
                    localized!(cx, "Not written: {path}", "未写入：{path}")
                };
                (
                    localized!(
                        cx,
                        "Sync stopped · Verified writes: {written}",
                        "同步已停止 · 已确认写入 {written} 项"
                    ),
                    localized!(
                        cx,
                        "{status}\nNot started: {remaining}. Check remote files and compare again.",
                        "{status}\n后续 {remaining} 项未处理。请核对远端后重新比较。"
                    ),
                )
            }
            Self::BeforeWrite(total) => (
                localized!(cx, "Sync stopped · {}", "同步已停止 · {}", count(0)),
                localized!(
                    cx,
                    "Not started: {total}. Check remote files and compare again.",
                    "{total} 项未处理。请核对远端后重新比较。"
                ),
            ),
            Self::ComparisonStopped => (
                localized!(cx, "Comparison stopped", "比较已停止"),
                localized!(cx, "No changes. Compare again.", "未写入文件。请重新比较。"),
            ),
            Self::Missing => (
                localized!(cx, "Sync result unknown", "同步结果未知"),
                localized!(
                    cx,
                    "No receipt. Check all destinations and compare again.",
                    "未收到回执。请核对所有目标后重新比较。"
                ),
            ),
        };
        (heading, Some(warning))
    }
}

impl Panels {
    pub(super) fn expire_update(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(Prompt::Update(review)) = &self.files.prompt
            && (review.owner != window.window_handle()
                || !review.current(&self.files)
                || !self.owns_file_session(window, cx))
        {
            self.files.prompt = None;
            self.fail(tr(cx, "Sync review expired. Compare again."), cx);
        }
    }

    pub(super) fn confirm_update(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.expire_update(window, cx);
        let Some(Prompt::Update(mut review)) = self.files.prompt.take() else {
            return;
        };
        self.files.prompt_layout.reset();
        let applying = review.plan.is_some();
        let [add, replace, ..] = review.counts();
        let notes = if applying {
            let mut notes = vec![review.summary(cx)];
            notes.extend(review.rows(cx));
            notes
        } else {
            Vec::new()
        };
        if applying && add + replace == 0 {
            self.files.report = Some(Report {
                sync: Some(Receipt::Complete(0)),
                notes,
                ..Default::default()
            });
            return;
        }
        let command = match review.plan.take() {
            Some(plan) => Command::ApplyFolder(plan),
            None => Command::CompareFolder {
                local: review.local.clone(),
                remote: review.remote.clone(),
                revision: review.revision,
            },
        };
        let (receiver, progress) = match review.queue.transfer(command) {
            Ok(r) => r,
            Err(error) => return self.fail(error, cx),
        };
        let generation = self.files.generation;
        self.files.notice = None;
        self.files.deleted = None;
        self.files.archived = None;
        self.files.busy = Some(if applying {
            "Syncing…"
        } else {
            "Comparing…"
        });
        self.files.running = Some(Running {
            current: review.remote.clone(),
            progress: progress.clone(),
            stopping: false,
        });
        self.files.report = Some(Report {
            sync: Some(Receipt::Pending),
            ..Default::default()
        });
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let mut last = None;
            let result = loop {
                match receiver.try_recv() {
                    Ok(result) => break Some(result),
                    Err(TryRecvError::Disconnected) => break None,
                    Err(TryRecvError::Empty) => (),
                }
                let state = progress.progress();
                if last != Some(state) {
                    last = Some(state);
                    if weak.update(cx, |_, cx| cx.notify()).is_err() {
                        progress.cancel();
                        return;
                    }
                }
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            };
            let _ = weak.update(cx, |this, cx| {
                if this.files.generation != generation {
                    return;
                }
                let stopped = this.files.running.take().is_some_and(|r| r.stopping);
                this.files.busy = None;
                let mut report = Report {
                    stopped,
                    ..Default::default()
                };
                let receipt = match result {
                    Some(Ok(Response::FolderReview(plan)))
                        if !applying && !stopped && review.current(&this.files) =>
                    {
                        review.plan = Some(plan);
                        this.files.report = None;
                        this.files.prompt = Some(Prompt::Update(review));
                        cx.notify();
                        return;
                    }
                    Some(Ok(Response::FolderUpdated { written })) if applying => {
                        report.notes = notes;
                        Receipt::Complete(written)
                    }
                    Some(Ok(Response::FolderStopped {
                        written,
                        path,
                        unconfirmed,
                        remaining,
                        detail,
                    })) => {
                        report.notes.extend(
                            written
                                .iter()
                                .map(|item| localized!(cx, "Written · {item}", "已写入 · {item}")),
                        );
                        report.notes.push(detail);
                        Receipt::Stopped {
                            written: written.len(),
                            path,
                            unconfirmed,
                            remaining,
                        }
                    }
                    Some(Err(error)) => {
                        report.notes.push(error);
                        if applying {
                            Receipt::BeforeWrite(add + replace)
                        } else {
                            Receipt::ComparisonStopped
                        }
                    }
                    _ if applying => Receipt::Missing,
                    _ => Receipt::ComparisonStopped,
                };
                report.sync = Some(receipt);
                this.files.report = Some(report);
                if applying {
                    this.refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
