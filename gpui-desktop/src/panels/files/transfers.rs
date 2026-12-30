//! Keep the operation, progress and result on the originating session.
//! Never enqueue a second item until the previous one has finished cleanup.
use super::*;
use vibeshell_native_core::Transfer;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Direction {
    Upload,
    Download,
}

pub(super) struct Plan {
    pub(super) direction: Direction,
    folder: bool,
    sync: bool,
    items: Vec<(PathBuf, String)>,
}

impl Plan {
    // Keep the policy visible even when a long path list is scrolled.
    pub(super) fn warning(&self, cx: &gpui::App) -> String {
        if self.sync {
            localized!(
                cx,
                "Existing files will not be replaced. Extra remote files will be kept. No files will be deleted. Up to 10,000 entries and 32 levels; conflicts are reported.",
                "不会替换或删除已有文件，远端独有文件将保留。最多处理 10,000 项、32 层，冲突会列出。"
            )
        } else if self.folder {
            localized!(
                cx,
                "Up to 10,000 entries and 32 levels. No links, merges or overwrites. Completed items remain if stopped.",
                "最多处理 10,000 项、32 层。不复制链接、不合并或覆盖。停止后保留已复制的内容。"
            )
        } else {
            localized!(
                cx,
                "Existing files will not be replaced.",
                "不会覆盖已有文件。"
            )
        }
    }

    pub(super) fn review(&self, cx: &gpui::App) -> String {
        let (local, remote) = &self.items[0];
        if self.folder {
            let local = local.display().to_string();
            let (source, dest) = match self.direction {
                Direction::Upload => (local.as_str(), remote.as_str()),
                Direction::Download => (remote.as_str(), local.as_str()),
            };
            if self.sync {
                return localized!(
                    cx,
                    "Sync folder {source} into {dest} using the exclusions in Settings → Files?",
                    "按设置 → 文件中的排除规则，将文件夹 {source} 同步到 {dest}？"
                );
            }
            if self.direction == Direction::Upload {
                return localized!(
                    cx,
                    "Copy folder {source} to {dest}, including hidden files except those excluded in Settings → Files?",
                    "将文件夹 {source} 连同隐藏文件复制到 {dest}？会应用设置 → 文件中的排除规则。"
                );
            }
            return localized!(
                cx,
                "Copy folder {source} to {dest}, including hidden files?",
                "将文件夹 {source} 连同隐藏文件复制到 {dest}？"
            );
        }
        if self.items.len() == 1 {
            return match self.direction {
                Direction::Upload => localized!(
                    cx,
                    "Copy {} to {remote}?",
                    "将 {} 复制到 {remote}？",
                    local.display()
                ),
                Direction::Download => localized!(
                    cx,
                    "Copy {remote} to {}?",
                    "将 {remote} 复制到 {}？",
                    local.display()
                ),
            };
        }
        let destination = if self.direction == Direction::Upload {
            paths::parent(remote)
        } else {
            local.parent().unwrap_or(local).display().to_string()
        };
        // All selected items are reviewable, not just an ellipsized count.
        let names = self
            .items
            .iter()
            .map(|(local, remote)| match self.direction {
                Direction::Upload => local.display().to_string(),
                Direction::Download => remote.clone(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        localized!(
            cx,
            "Copy {} files to {destination}?\n{names}",
            "将 {} 个文件复制到 {destination}？\n{names}",
            self.items.len()
        )
    }
}

pub(super) struct Running {
    pub(super) current: String,
    pub(super) progress: Transfer,
    pub(super) stopping: bool,
}

impl Running {
    pub(super) fn stop(&mut self) {
        self.stopping = true;
        self.progress.cancel();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Last-resort cleanup if the panel itself is destroyed. No effect
        // after the worker wins the atomic transition into publication.
        self.progress.cancel();
    }
}

#[derive(Default)]
pub(super) struct Report {
    pub(super) sync: Option<updates::Receipt>,
    pub(super) total: usize,
    pub(super) completed: usize,
    pub(super) failures: Vec<String>,
    pub(super) notes: Vec<String>,
    pub(super) stopped: bool,
}

impl Panels {
    pub(super) fn offer_upload(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if !self.files.ready() || self.files.document.is_some() || paths.is_empty() {
            return;
        }
        let mut items = Vec::with_capacity(paths.len());
        for local in paths {
            let Some(name) = local.file_name().and_then(|n| n.to_str()) else {
                return self.fail("Select files with UTF-8 names.", cx);
            };
            // Single-file uploads give early feedback. A batch uses the
            // no-clobber check per item so one conflict won't skip the rest.
            let destination = if paths.len() == 1 {
                self.files.target(name)
            } else if self.files.location.is_empty() || self.files.location == "." {
                Err("Open a directory before writing files.".into())
            } else {
                paths::child(&self.files.location, name)
            };
            match destination {
                Ok(remote) => items.push((local.clone(), remote)),
                Err(error) => return self.fail(format!("{name}: {error}"), cx),
            }
        }
        self.files.prompt = Some(Prompt::Transfer(Plan {
            direction: Direction::Upload,
            folder: false,
            sync: false,
            items,
        }));
        self.files.notice = None;
        cx.notify();
    }

    /// Folder copies are opt-in. A file picker or drag cannot silently
    /// promote a single file transfer into recursive access.
    pub(super) fn folder_picker(&mut self, direction: Direction, cx: &mut Context<Self>) {
        if !self.files.ready() || self.files.is_local() || self.files.document.is_some() {
            return;
        }
        let selected = if direction == Direction::Download {
            let Some(entry) = self.files.selected().filter(|e| e.is_dir).cloned() else {
                return;
            };
            if paths::download_name(&entry.name) != entry.name {
                return self.fail("Select a portable folder name.", cx);
            }
            Some(entry)
        } else {
            None
        };
        let generation = self.files.generation;
        self.files.busy = Some("Selecting a folder…");
        let label = if selected.is_some() {
            "Choose destination folder"
        } else {
            "Choose folder to upload"
        };
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr(cx, label).into()),
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let picked = picker.await;
            let _ = this.update(cx, |this, cx| {
                if this.files.generation != generation {
                    return;
                }
                this.files.busy = None;
                cx.notify();
                let folder = match picked {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => paths.pop().unwrap(),
                    Ok(Ok(None)) => return,
                    _ => return this.fail("The system directory picker is unavailable.", cx),
                };
                let item = if let Some(entry) = selected {
                    (folder.join(entry.name), entry.path)
                } else {
                    let Some(name) = folder.file_name().and_then(|s| s.to_str()) else {
                        return this.fail("Select a named folder with a UTF-8 name.", cx);
                    };
                    match this.files.target(name) {
                        Ok(remote) => (folder, remote),
                        Err(error) => return this.fail(error, cx),
                    }
                };
                this.files.prompt = Some(Prompt::Transfer(Plan {
                    direction,
                    folder: true,
                    sync: false,
                    items: vec![item],
                }));
                this.files.notice = None;
            });
        })
        .detach();
    }

    pub(super) fn download_selection(&mut self, cx: &mut Context<Self>) {
        let entries: Vec<_> = self
            .files
            .selected_entries()
            .filter(|entry| !entry.is_dir)
            .cloned()
            .collect();
        if entries.is_empty() || !self.files.ready() {
            return;
        }
        if entries
            .iter()
            .any(|e| paths::download_name(&e.name) != e.name)
        {
            return self.fail(
                "Select a portable file name or download the file individually.",
                cx,
            );
        }
        let generation = self.files.generation;
        self.files.busy = Some("Selecting a destination folder…");
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr(cx, "Choose destination folder").into()),
        });
        cx.spawn(async move |this, cx| {
            let picked = picker.await;
            let _ = this.update(cx, |this, cx| {
                if this.files.generation != generation {
                    return;
                }
                this.files.busy = None;
                match picked {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        let items = entries
                            .into_iter()
                            .map(|entry| (paths[0].join(entry.name), entry.path))
                            .collect();
                        this.files.prompt = Some(Prompt::Transfer(Plan {
                            direction: Direction::Download,
                            folder: false,
                            sync: false,
                            items,
                        }));
                        this.files.notice = None;
                    }
                    Ok(Ok(None)) => (),
                    _ => this.fail("The system directory picker is unavailable.", cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The selected directory is the destination; otherwise use the open one.
    pub(super) fn sync_folder_picker(
        &mut self,
        updates: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.files.ready() || self.files.is_local() || self.files.document.is_some() {
            return;
        }
        // Toolbar access need not have focused or even clicked a list row.
        // Revoke a held confirmation and any pending comparison on deactivation.
        if updates {
            self.watch_click_focus(window, cx);
        }
        let remote = self.files.sync_destination().to_owned();
        let revision = self.files.rows_revision;
        let owner = window.window_handle();
        let generation = self.files.generation;
        self.files.busy = Some("Selecting a folder…");
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr(cx, "Choose folder to sync").into()),
        });
        cx.spawn(async move |this, cx| {
            let picked = picker.await;
            let _ = this.update(cx, |this, cx| {
                if this.files.generation != generation {
                    return;
                }
                this.files.busy = None;
                let folder = match picked {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => paths.pop().unwrap(),
                    Ok(Ok(None)) => return,
                    _ => return this.fail("The system directory picker is unavailable.", cx),
                };
                if revision != this.files.rows_revision || remote != this.files.sync_destination() {
                    return this.fail(tr(cx, "The entry changed. Select it again."), cx);
                }
                this.files.prompt_layout.reset();
                this.files.prompt = Some(if updates {
                    Prompt::Update(updates::Review::new(&this.files, owner, folder, remote))
                } else {
                    Prompt::Transfer(Plan {
                        direction: Direction::Upload,
                        folder: true,
                        sync: true,
                        items: vec![(folder, remote)],
                    })
                });
                this.files.notice = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn one_download(&mut self, local: PathBuf, remote: String, cx: &mut Context<Self>) {
        self.start_batch(
            Plan {
                direction: Direction::Download,
                folder: false,
                sync: false,
                items: vec![(local, remote)],
            },
            cx,
        );
    }

    pub(super) fn start_batch(&mut self, plan: Plan, cx: &mut Context<Self>) {
        let Some(session) = self.files.session.clone() else {
            return;
        };
        if self.files.busy() || plan.items.is_empty() {
            return;
        }
        let generation = self.files.generation;
        let total = plan.items.len();
        let upload = plan.direction == Direction::Upload;
        let chinese = crate::i18n::chinese(cx);
        self.files.busy = Some(if upload { "Uploading" } else { "Downloading" });
        self.files.notice = None;
        self.files.deleted = None;
        self.files.report = Some(Report {
            total,
            ..Default::default()
        });
        cx.notify();
        cx.spawn(async move |weak, cx| {
            for (index, (local, remote)) in plan.items.into_iter().enumerate() {
                let name = remote.rsplit('/').next().unwrap_or(&remote).to_owned();
                let command = match (plan.direction, plan.folder) {
                    (Direction::Upload, true) if plan.sync => Command::SyncFolder { local, remote },
                    (Direction::Upload, true) => Command::UploadFolder { local, remote },
                    (Direction::Download, true) => Command::DownloadFolder { remote, local },
                    (Direction::Upload, false) => Command::Upload { local, remote },
                    (Direction::Download, false) => Command::Download { remote, local },
                };
                // Dispatch inside update, so a dropped/replaced panel can never
                // start a new item, and a cancel click cannot race the next one.
                let Ok(Some(request)) = weak.update(cx, |this, cx| {
                    if this.files.generation != generation {
                        return None;
                    }
                    let request = session.transfer(command);
                    if let Ok((_, progress)) = &request {
                        this.files.running = Some(Running {
                            current: format!("{} / {total} · {name}", index + 1),
                            progress: progress.clone(),
                            stopping: false,
                        });
                        cx.notify();
                    }
                    Some(request)
                }) else {
                    return;
                };
                let result = match request {
                    Err(error) => Err(error),
                    Ok((receiver, progress)) => {
                        let mut last = None;
                        loop {
                            match receiver.try_recv() {
                                Ok(Ok(Response::Done)) => break Ok(Vec::new()),
                                Ok(Ok(Response::FolderReport { skipped, conflicts })) => {
                                    let mut notes = Vec::new();
                                    if skipped > 0 {
                                        notes.push(if chinese {
                                            format!("已保留 {skipped} 个同名文件")
                                        } else {
                                            format!("{skipped} existing file(s) kept")
                                        });
                                    }
                                    notes.extend(conflicts.into_iter().map(|path| {
                                        if chinese {
                                            format!("冲突，保留原项：{path}")
                                        } else {
                                            format!("Conflict kept: {path}")
                                        }
                                    }));
                                    break Ok(notes);
                                }
                                Ok(Ok(_)) => break Err("Unexpected transfer response.".to_string()),
                                Ok(Err(error)) => break Err(error),
                                Err(TryRecvError::Disconnected) => {
                                    break Err("File service stopped.".to_string());
                                }
                                Err(TryRecvError::Empty) => (),
                            }
                            let state = (progress.progress(), progress.publishing());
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
                        }
                    }
                };
                let stopped = weak
                    .update(cx, |this, cx| {
                        if this.files.generation != generation {
                            return true;
                        }
                        let stopped = this.files.running.take().is_some_and(|r| r.stopping);
                        let Some(report) = this.files.report.as_mut() else {
                            return true;
                        };
                        match result {
                            Ok(notes) => {
                                report.completed += 1;
                                report.notes.extend(notes);
                            }
                            Err(error) => report.failures.push(format!("{name}: {error}")),
                        }
                        report.stopped = stopped;
                        cx.notify();
                        stopped
                    })
                    .unwrap_or(true);
                if stopped {
                    break;
                }
            }
            let _ = weak.update(cx, |this, cx| {
                if this.files.generation != generation {
                    return;
                }
                this.files.busy = None;
                // Preserve the receipt independently even if the listing fails.
                if upload {
                    this.refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn transfer_view(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let Some(report) = &self.files.report else {
            return div();
        };
        let completed = report.completed;
        let failed = report.failures.len();
        let mut pane = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(5.))
            .text_size(px(12.));
        if let Some(running) = &self.files.running {
            let (bytes, size) = running.progress.progress();
            let state = if running.stopping {
                "Stopping…"
            } else if running.progress.publishing() {
                "Finalizing…"
            } else {
                self.files.busy.unwrap_or("Copying")
            };
            let can_stop = !running.stopping
                && (!running.progress.publishing() || completed + failed + 1 < report.total);
            let progress = if report.sync.is_some() {
                format!("{} / {}", paths::size_label(bytes), paths::size_label(size))
            } else {
                localized!(
                    cx,
                    "{} / {} · {completed} done · {failed} failed",
                    "{} / {} · 完成 {completed} · 失败 {failed}",
                    paths::size_label(bytes),
                    paths::size_label(size)
                )
            };
            return pane
                .child(
                    div()
                        .truncate()
                        .child(format!("{} {}", tr(cx, state), running.current)),
                )
                .child(
                    row()
                        .flex_nowrap()
                        .child(div().flex_1().min_w_0().truncate().child(progress))
                        .when(can_stop, |bar| {
                            bar.child(button(cx, p, "Cancel transfer", |this, _, _| {
                                if let Some(active) = &mut this.files.running {
                                    // A committed file stays committed. Stop the remainder.
                                    active.stop();
                                }
                            }))
                        }),
                );
        }
        let (title, warning) = if let Some(sync) = &report.sync {
            sync.text(cx)
        } else {
            let remaining = report.total - completed - failed;
            let heading = if report.stopped {
                localized!(cx, "Stopped", "已停止")
            } else {
                localized!(cx, "Transfer", "传输")
            };
            let title = localized!(
                cx,
                "{heading}: {completed} done · {failed} failed · {remaining} skipped",
                "{heading}：完成 {completed} · 失败 {failed} · 跳过 {remaining}"
            );
            (title, None)
        };
        pane = pane.child(
            row()
                .child(title)
                .child(button(cx, p, "Dismiss", |this, _, _| {
                    if !this.files.busy() {
                        this.files.report = None;
                    }
                })),
        );
        if failed > 0 {
            pane = pane.child(
                div()
                    .id("transfer-errors")
                    .max_h(px(82.))
                    .overflow_y_scroll()
                    .text_color(p.red)
                    .children(report.failures.iter().map(|e| div().child(e.clone()))),
            );
        }
        if warning.is_some() || !report.notes.is_empty() {
            pane = pane.child(
                div()
                    .id("transfer-notes")
                    .max_h(px(82.))
                    .overflow_y_scroll()
                    .text_color(p.fg_dark)
                    .when_some(warning, |list, message| {
                        list.child(div().text_color(p.red).child(message))
                    })
                    .children(report.notes.iter().map(|e| div().child(e.clone()))),
            );
        }
        pane
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod tests;
