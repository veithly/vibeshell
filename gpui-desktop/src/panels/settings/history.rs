//! Settings can show an index without opening recordings or acquiring writer
//! locks. Only the separate history viewer can display output or discard a
//! partial capture. Completed files use the same checked delete operation.
use super::*;
use crate::{i18n::chinese, icon};
use chrono::{DateTime, Local, Utc};
use vibeshell_native_core::{RecordingAction, storage::Recording};

#[derive(Default)]
pub(super) struct History {
    rows: Option<Vec<Entry>>,
    pub(super) review: Option<String>,
    scroll: gpui::ScrollHandle,
    loading: Option<gpui::Task<()>>,
    pub(super) deleting: bool,
    error: Option<String>,
}

struct Entry {
    id: String,
    name: Option<String>,
    date: String,
    duration: Option<String>,
}

fn duration(seconds: i64) -> String {
    match seconds {
        3600.. => format!("{}h {}m", seconds / 3600, seconds / 60 % 60),
        60.. => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{seconds}s"),
    }
}

impl Entry {
    fn from_row(row: Recording) -> Self {
        // Don't expose paths, host names, or arbitrary strings in imported DB
        // paths. Show only the native writer's generated file name.
        let time = DateTime::<Utc>::from_timestamp(row.started_at, 0);
        let name = time
            .filter(|_| {
                row.id.len() == 36 && row.id.bytes().all(|c| c == b'-' || c.is_ascii_hexdigit())
            })
            .map(|t| {
                format!(
                    "{}_{}{}",
                    t.format("%Y-%m-%d_%H-%M-%S"),
                    row.id,
                    if row.file_path.ends_with(".capture.log") {
                        ".capture.log"
                    } else {
                        ".log"
                    }
                )
            })
            .filter(|name| {
                std::path::Path::new(&row.file_path)
                    .file_name()
                    .is_some_and(|n| n == name.as_str())
            });
        Self {
            id: row.id,
            name,
            date: time
                .map(|t| {
                    t.with_timezone(&Local)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default(),
            duration: row
                .ended_at
                .map(|end| duration(end.saturating_sub(row.started_at).max(0))),
        }
    }
}

impl Panels {
    pub(in crate::panels) fn load_settings_summary(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.profile_backend.clone() else {
            return;
        };
        self.settings.history.loading = Some(cx.spawn(async move |weak, cx| {
            let (count, rows) = cx
                .background_spawn(async move {
                    let count = backend.trusted_hosts().ok().map(|list| list.len());
                    let rows = backend
                        .database()
                        .recording_list(None)
                        .map(|rows| rows.into_iter().map(Entry::from_row).collect())
                        .ok();
                    (count, rows)
                })
                .await;
            let _ = weak.update(cx, |s, cx| {
                if s.settings.hosts.count.is_none() {
                    s.settings.hosts.count = count;
                }
                s.settings.history.rows = rows;
                s.settings.history.loading = None;
                cx.notify();
            });
        }));
    }

    fn delete_from_history(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(backend) = self.profile_backend.clone() else {
            return;
        };
        let history = &mut self.settings.history;
        if self.page != crate::panels::Page::Settings
            || history.deleting
            || history.review.as_deref() != Some(id)
        {
            return;
        }
        history.review = None;
        history.error = None;
        let request =
            backend.session_recording_request(None, RecordingAction::Delete(id.to_owned()));
        history.deleting = true;
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    let panel = request?.recv().map_err(|_| "Recording worker stopped.")?;
                    panel.error.map_or(Ok(()), Err)
                })
                .await;
            let _ = weak.update(cx, |s, cx| {
                s.settings.history.deleting = false;
                s.settings.history.error = result.err();
                if s.page == crate::panels::Page::Settings {
                    s.load_settings_summary(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn recording_settings(&self, p: Palette, cx: &Context<Self>) -> Div {
        let history = &self.settings.history;
        let location = row()
            .gap(px(8.))
            .text_color(p.fg_dark)
            .font_family("Menlo")
            .text_size(px(14.))
            .child(icon::icon(icon::FILES, 16., p.fg_dark))
            .child(localized!(
                cx,
                "GPUI profile / recordings",
                "GPUI 档案 / recordings"
            ));
        let mut body = div().child(common::setting(
            p,
            localized!(cx, "Storage Location", "存储位置"),
            localized!(
                cx,
                "Recordings are stored in the application data directory.",
                "录制文件存储在应用数据目录中。"
            ),
            location,
            false,
        ));
        if let Some(items) = &history.rows {
            let count = items.len();
            let open = common::action(cx, "Recordings", tr(cx, "Recordings"), p, |_, w, cx| {
                w.dispatch_action(Box::new(crate::workspace::OpenRecordings), cx)
            })
            .size(px(24.))
            .rounded_md()
            .child(icon::icon(icon::OUT, 15., p.fg_dark));
            body = body.child(
                row()
                    .pt(px(12.))
                    .pb(px(12.))
                    .justify_between()
                    .text_size(px(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(localized!(
                        cx,
                        "Recorded Sessions ({count})",
                        "已录制的会话 ({count})"
                    ))
                    .child(open),
            );
            if let Some(entry) = items
                .iter()
                .find(|i| Some(&i.id) == history.review.as_ref())
            {
                let id = entry.id.clone();
                body = body.child(
                    group()
                        .pt(px(12.))
                        .child(entry.name.clone().unwrap_or_default())
                        .child(tr(
                            cx,
                            "Permanently delete the selected recording from this device?",
                        ))
                        .child(
                            row()
                                .justify_end()
                                .child(
                                    button(cx, p, "Cancel", |s, _, _| {
                                        s.settings.history.review = None
                                    })
                                    .debug_selector(|| "cancel-recording-delete".into()),
                                )
                                .child(
                                    button(cx, p, "Delete log", move |s, _, cx| {
                                        s.delete_from_history(&id, cx)
                                    })
                                    .text_color(p.red)
                                    .debug_selector(|| "confirm-recording-delete".into()),
                                ),
                        ),
                );
            } else if items.is_empty() {
                body = body.child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .py(px(16.))
                        .text_center()
                        .text_color(p.fg_dark)
                        .debug_selector(|| "settings-recordings-empty".into())
                        .child(localized!(
                            cx,
                            "No recordings yet. Right-click a session tab to start recording.",
                            "暂无录制。右键点击会话标签开始录制。"
                        )),
                );
            } else {
                let mut list = div()
                    .id("recorded-sessions")
                    .max_h(px(256.))
                    .overflow_y_scroll()
                    .track_scroll(&history.scroll);
                for (i, item) in items.iter().enumerate() {
                    let detail = item.duration.clone().unwrap_or_else(|| {
                        localized!(cx, "In use or unavailable", "正在使用或不可用")
                    });
                    let mut line = row()
                        .id(("recorded", i))
                        .mt(px(if i == 0 { 0. } else { 8. }))
                        .border_1()
                        .border_color(p.fg.alpha(0.13))
                        .bg(p.bg.alpha(0.56))
                        .p(px(12.))
                        .rounded_md()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .line_height(px(20.))
                                        .truncate()
                                        .child(item.name.clone().unwrap_or_else(|| {
                                            localized!(
                                                cx,
                                                "Unavailable recording",
                                                "无法访问的录制"
                                            )
                                        })),
                                )
                                .child(
                                    note(p, format!("{} · {detail}", item.date))
                                        .mt(px(2.))
                                        .line_height(px(16.)),
                                ),
                        );
                    if item.duration.is_some() && item.name.is_some() && !history.deleting {
                        let id = item.id.clone();
                        let label = if chinese(cx) {
                            "删除录制"
                        } else {
                            "Delete recording"
                        };
                        line = line.child(
                            common::action_in(
                                cx,
                                "review-delete",
                                label,
                                p,
                                Some(history.scroll.clone()),
                                move |s, _, cx| {
                                    s.settings.history.review = Some(id.clone());
                                    s.settings
                                        .scroll
                                        .scroll_to_top_of_item(Section::Recording.index());
                                    cx.notify();
                                },
                            )
                            .debug_selector(move || format!("review-recording-{i}"))
                            .size(px(28.))
                            .rounded_md()
                            .child(icon::icon(
                                icon::TRASH,
                                16.,
                                p.fg_dark,
                            )),
                        );
                    }
                    list = list.child(line);
                }
                body = body.child(list);
            }
        } else {
            body = body.child(note(
                p,
                if history.loading.is_some() {
                    tr(cx, "Updating recordings…").to_string()
                } else {
                    localized!(cx, "Recording history unavailable.", "无法访问录制历史。")
                },
            ));
        }
        if let Some(error) = &history.error {
            body = body.child(note(p, error.clone()).text_color(p.red));
        }
        common::section(
            p,
            "M3 5h12a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1M16 10l6-4v12l-6-4",
            if chinese(cx) {
                "会话录制"
            } else {
                "Session Recording"
            },
            localized!(
                cx,
                "Record terminal sessions for review and auditing. Right-click a session tab to start recording.",
                "录制终端会话以供回放和审计。右键点击会话标签开始录制。"
            ),
            div().child(body.pb(px(12.))),
        )
    }
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
#[gpui::test]
fn settings_history_requires_confirmation_and_skips_active_files(cx: &mut gpui::TestAppContext) {
    use super::click_setting as click;
    use crate::{Workspace, panels, ui_tests::seed_recording};
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(dir.path()).unwrap();
    let paths: Vec<_> = (0..6)
        .map(|i| seed_recording(&backend, &dir, i, Some(65)))
        .collect();
    let active = seed_recording(&backend, &dir, 6, None);
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(crate::Theme("paper-white".into()));
    });
    let (ws, cx) =
        cx.add_window_view(|w, cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx));
    cx.simulate_resize(gpui::size(px(800.), px(600.)));
    crate::ui_tests::open_more(cx);
    click(cx, "toolbar-Settings");
    let panel = cx.read_entity(&ws, |s, _| s.panels.clone());
    let (scroll, index, id, unfinished) = cx.read_entity(&panel, |s, _| {
        let h = &s.settings.history;
        let items = h.rows.as_ref().unwrap();
        assert_eq!(items.len(), 7);
        let index = items.iter().rposition(|i| i.duration.is_some()).unwrap();
        let unfinished = items.iter().position(|i| i.duration.is_none()).unwrap();
        assert_eq!(items[index].duration.as_deref(), Some("1m 5s"));
        (h.scroll.clone(), index, items[index].id.clone(), unfinished)
    });
    let actions = [
        "review-recording-0",
        "review-recording-1",
        "review-recording-2",
        "review-recording-3",
        "review-recording-4",
        "review-recording-5",
        "review-recording-6",
    ];
    assert!(cx.debug_bounds(actions[unfinished]).is_none());
    let tab = |cx: &mut gpui::VisualTestContext, key| {
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
    };
    click(cx, "Security");
    // Manage Host Keys → Edit route → Recordings → six completed entries.
    for _ in 0..9 {
        tab(cx, "tab");
    }
    let target = cx.debug_bounds(actions[index]).unwrap().center();
    assert!(scroll.offset().y < px(0.) && scroll.bounds().contains(&target));
    assert!(
        cx.debug_bounds("settings-scroll")
            .unwrap()
            .contains(&target)
    );
    tab(cx, "enter");
    assert_eq!(
        cx.read_entity(&panel, |s, _| s.settings.history.review.clone()),
        Some(id.clone())
    );
    assert!(paths.iter().all(|p| p.exists()));
    click(cx, "cancel-recording-delete");
    assert!(paths.iter().all(|p| p.exists()));
    let target = cx.debug_bounds(actions[index]).unwrap().center();
    assert!(scroll.bounds().contains(&target));
    cx.simulate_click(target, Default::default());
    cx.run_until_parked();
    click(cx, "confirm-recording-delete");
    let start = Instant::now();
    while cx.read_entity(&panel, |s, _| {
        s.settings.history.deleting || s.settings.history.loading.is_some()
    }) {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
    assert!(backend.database().recording_get(&id).unwrap().is_none());
    assert_eq!(backend.database().recording_list(None).unwrap().len(), 6);
    assert_eq!(paths.iter().filter(|p| p.exists()).count(), 5);
    assert!(active.exists());
}
