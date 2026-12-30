//! Explicit terminal output capture. The log is a byte stream, not a keystroke
//! macro: its viewer is a separate, inert terminal parser without a PTY.
use super::{Panels, button, row};
use crate::i18n::{localized, tr};
use crate::theme::Palette;
use gpui::{Context, Div, div, prelude::*, px};
use std::{
    sync::{Arc, mpsc::TryRecvError},
    time::Duration,
};
use vibeshell_native_core::{
    Backend, RecordingAction as Action, RecordingOwner, RecordingPanel, TRANSCRIPT_BYTES, Target,
};

mod legacy;

#[derive(Default)]
pub(super) struct Recordings {
    backend: Option<Backend>,
    owner: Option<RecordingOwner>,
    label: String,
    review: Option<Action>,
    panel: RecordingPanel,
    busy: bool,
    history: bool,
    export: Option<legacy::View>,
    changing: bool,
    transcript: Option<String>,
    // A delayed file read may complete after a closed panel has been reopened.
    view_generation: Arc<()>,
}

impl Recordings {
    pub(super) fn hide(&mut self) {
        self.view_generation = Arc::new(());
        self.review = None;
        self.transcript = None;
        self.export = None;
    }
}

fn transcript(bytes: &[u8]) -> String {
    // The historical log has no timing or geometry. Keep output bounded,
    // never send escape sequences, cursor reports or OSC back to a host.
    let mut parser = vt100::Parser::new(36, 100, 0);
    parser.process(&bytes[..bytes.len().min(TRANSCRIPT_BYTES)]);
    let mut text = parser.screen().contents();
    text.retain(|c| !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'));
    if bytes.len() > TRANSCRIPT_BYTES {
        text.push_str("\n[Preview limited to the first 256 KiB.]");
    }
    text
}

impl Panels {
    pub fn set_recordings(
        &mut self,
        backend: Backend,
        owner: Option<RecordingOwner>,
        label: String,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        let s = &mut self.recordings;
        if s.owner != owner {
            *s = Recordings::default();
        }
        s.history = false;
        s.owner = owner;
        s.label = label;
        s.backend = Some(backend);
        s.hide();
        if matches!(action, Action::Start) {
            // A shortcut requests the same unencrypted-output consent as the
            // history panel. Only its confirmation button can send Start.
            self.recording(Action::List, cx);
            if self.recordings.panel.error.is_none() {
                self.recordings.review = Some(Action::Start);
            }
        } else {
            self.recording(action, cx);
        }
    }

    pub(crate) fn hide_recording_review(&mut self) {
        self.recordings.hide();
    }

    pub fn recording_disconnected(&mut self, cx: &mut Context<Self>) {
        self.recordings = Recordings::default();
        cx.notify();
    }

    pub(crate) fn recording_id(&self) -> Option<&str> {
        self.recordings.panel.active.as_deref()
    }

    pub(crate) fn recording_busy(&self) -> bool {
        self.recordings.busy
    }

    pub fn is_recording(&self) -> bool {
        self.recording_id().is_some()
    }

    pub fn recording_pending(&self) -> bool {
        self.recordings.changing || self.is_recording()
    }

    fn recording(&mut self, action: Action, cx: &mut Context<Self>) {
        let s = &mut self.recordings;
        if s.busy {
            return;
        }
        let Some(backend) = &s.backend else { return };
        let changing = matches!(action, Action::Start | Action::Stop(_));
        let owner = s.owner.clone();
        let receiver = match backend.session_recording_request(owner.clone(), action) {
            Ok(rx) => rx,
            Err(error) => {
                s.panel.error = Some(error);
                return;
            }
        };
        s.panel.error = None;
        s.hide();
        let generation = s.view_generation.clone();
        s.busy = true;
        s.changing = changing;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = loop {
                match receiver.try_recv() {
                    Ok(panel) => break Some(panel),
                    Err(TryRecvError::Disconnected) => break None,
                    Err(TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await
                    }
                }
            };
            let _ = this.update(cx, |this, cx| {
                let s = &mut this.recordings;
                if s.owner != owner {
                    return;
                }
                s.busy = false;
                s.changing = false;
                if let Some(mut panel) = result {
                    let output = panel.output.take();
                    if this.page == super::Page::Recordings
                        && Arc::ptr_eq(&generation, &s.view_generation)
                    {
                        s.transcript = output.as_deref().map(transcript);
                    }
                    s.panel = panel;
                } else {
                    s.panel.error =
                        Some("Recording worker stopped. Refresh to check the state.".into());
                }
                if s.panel.error.is_some() || s.panel.active.is_some() {
                    s.review = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn recordings_view(&self, p: Palette, cx: &Context<Self>) -> Div {
        let s = &self.recordings;
        let mut root = div()
            .size_full()
            .id("recording-history")
            .overflow_y_scroll()
            .child(
                div()
                    .p(px(10.))
                    .text_color(p.fg_dark)
                    .child(s.label.clone()),
            );
        if s.backend.is_none() {
            return div().p_3().child(tr(
                cx,
                "Session ended. Reopen Recordings to see the history.",
            ));
        }
        if s.busy {
            return div().p_3().child(tr(cx, "Updating recordings…"));
        }
        if let Some(export) = &s.export {
            return export.render(p, cx);
        }
        if let Some(err) = &s.panel.error {
            root = root.child(div().p_2().text_color(p.red).child(err.clone()));
        }
        let local = s.owner.as_ref().is_some_and(|o| o.target == Target::Local);
        if let Some(review) = &s.review {
            let (label, warning) = match review {
                Action::Start if local => (
                    "Start recording",
                    "Save local terminal output to an unencrypted log on this device? It may include secrets and echoed input. Hiding the panel keeps recording. Stop before closing the tab.",
                ),
                Action::Start => (
                    "Start recording",
                    "Save SSH output to an unencrypted log on this device? It may include sensitive information. Hiding the panel keeps recording. Stop before closing the tab.",
                ),
                Action::DiscardInterrupted(_) => (
                    "Discard log",
                    "This recording was interrupted and cannot be reviewed. Permanently delete its partial log and history entry?",
                ),
                _ => (
                    "Delete log",
                    "Permanently delete the selected recording from this device?",
                ),
            };
            let detail = match review {
                Action::Delete(id) | Action::DiscardInterrupted(id) => s
                    .panel
                    .items
                    .iter()
                    .find(|item| &item.id == id)
                    .map(|item| item.label.clone())
                    .unwrap_or_default(),
                _ => String::new(),
            };
            return div()
                .p_3()
                .child(s.label.clone())
                .when(!detail.is_empty(), |d| d.child(detail))
                .child(div().py_2().child(tr(cx, warning)))
                .child(
                    row()
                        .child(button(cx, p, "Cancel", |this, _, _| {
                            this.recordings.review = None
                        }))
                        .child(button(cx, p, label, |this, _, cx| {
                            if let Some(action) = this.recordings.review.take() {
                                this.recording(action, cx);
                            }
                        })),
                );
        }
        let mut controls = row().px_2();
        if let Some(id) = s.panel.active.clone() {
            controls = controls.child(
                button(cx, p, "Stop recording", move |this, _, cx| {
                    this.recording(Action::Stop(id.clone()), cx)
                })
                .text_color(p.red),
            );
        } else if s.owner.is_some() {
            controls = controls.child(button(
                cx,
                p,
                if local {
                    "Record local output"
                } else {
                    "Record SSH output"
                },
                |this, _, _| this.recordings.review = Some(Action::Start),
            ));
        }
        root = root.child(controls.child(button(cx, p, "Refresh", |this, _, cx| {
            this.recording(Action::List, cx)
        })));
        if let Some(text) = &s.transcript {
            return div().size_full().child(
                root.child(
                    div()
                        .p_2()
                        .child(button(cx, p, "Back to recordings", |this, _, _| {
                            this.recordings.transcript = None
                        })),
                )
                .child(div().p_2().text_color(p.fg_dark).child(tr(
                    cx,
                    "Read-only · final screen of 100 × 36 replay (up to 256 KiB)",
                )))
                .child(
                    div()
                        .p_2()
                        .text_size(px(12.))
                        .bg(p.bg_dark)
                        .child(text.clone()),
                ),
            );
        }
        if s.history {
            root = root.child(div().p_2().child(button(
                cx,
                p,
                "Browse exported recordings",
                |this, _, _| {
                    this.recordings.hide();
                    this.recordings.export = Some(legacy::View::Instructions);
                },
            )));
        }
        if s.panel.items.is_empty() {
            return div().size_full().child(
                root.child(
                    div()
                        .p_3()
                        .text_color(p.fg_dark)
                        .child(tr(cx, "No recordings yet.")),
                ),
            );
        }
        for (index, item) in s.panel.items.iter().enumerate() {
            let label = &item.label;
            let mut line = row().child(if item.complete {
                label.clone()
            } else if item.discardable {
                localized!(cx, "{label} · Interrupted", "{label} · 已中断")
            } else {
                localized!(
                    cx,
                    "{label} · In use or unavailable",
                    "{label} · 正在使用或不可用"
                )
            });
            if item.complete {
                let view = item.id.clone();
                let remove = item.id.clone();
                line = line
                    .child(
                        button(cx, p, "Review", move |this, _, cx| {
                            this.recording(Action::View(view.clone()), cx)
                        })
                        .debug_selector(move || format!("recording-view-{index}").into()),
                    )
                    .child(
                        button(cx, p, "Delete", move |this, _, _| {
                            this.recordings.review = Some(Action::Delete(remove.clone()))
                        })
                        .debug_selector(move || format!("recording-delete-{index}").into()),
                    );
            } else if item.discardable {
                let id = item.id.clone();
                line = line.child(
                    button(cx, p, "Discard log", move |this, _, _| {
                        this.recordings.review = Some(Action::DiscardInterrupted(id.clone()))
                    })
                    .debug_selector(move || format!("recording-discard-{index}").into()),
                );
            }
            root = root.child(
                div()
                    .id(("recording", index))
                    .p_2()
                    .border_b_1()
                    .border_color(p.bg_hl)
                    .child(line),
            );
        }
        div().size_full().child(root)
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod tests;
