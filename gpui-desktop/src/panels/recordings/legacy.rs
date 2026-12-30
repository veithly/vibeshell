//! Deliberately separate from capture and the modern history's Delete action.
use super::{Backend, Context, Div, Palette, Panels, button, transcript};
use crate::i18n::tr;
use crate::panels::Page;
use gpui::{PathPromptOptions, Window, div, prelude::*, px};
use std::sync::Arc;
use vibeshell_native_core::legacy_recordings::Export;

pub(super) enum View {
    Instructions,
    Waiting,
    List(Arc<Export>),
    Summary {
        export: Arc<Export>,
        index: usize,
        digest: String,
        screen: String,
    },
    Error(String),
}

impl Panels {
    // Session panels (including a local shell without an SSH owner) do
    // not retain or carry a folder choice across tabs or a tear-out.
    pub(crate) fn set_recording_history(&mut self, backend: Backend, cx: &mut Context<Self>) {
        self.set_recordings(
            backend,
            None,
            tr(cx, "Local recording history").into(),
            super::Action::List,
            cx,
        );
        self.recordings.history = true;
    }

    fn export_pending(&mut self, token: &Arc<()>, window: &Window, cx: &mut Context<Self>) -> bool {
        let s = &mut self.recordings;
        if !Arc::ptr_eq(token, &s.view_generation) || !matches!(s.export, Some(View::Waiting)) {
            return false;
        }
        if self.page != Page::Recordings || !s.history || !window.is_visible() {
            s.hide();
            cx.notify();
            return false;
        }
        true
    }

    fn select_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = &mut self.recordings;
        if self.page != Page::Recordings
            || !s.history
            || !window.is_visible()
            || !matches!(
                s.export,
                Some(View::Instructions | View::Error(_) | View::List(_))
            )
        {
            return;
        }
        let Some(backend) = s.backend.clone() else {
            return;
        };
        s.hide();
        s.export = Some(View::Waiting);
        let token = s.view_generation.clone();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose the copied recordings folder".into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let response = picker.await;
            if !matches!(
                weak.update_in(cx, |this, window, cx| this
                    .export_pending(&token, window, cx)),
                Ok(true)
            ) {
                return;
            }
            let result = match response {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    cx.background_spawn(async move {
                        match backend.browse_recording_export(&paths[0]) {
                            Ok(export) => View::List(Arc::new(export)),
                            Err(message) => View::Error(message),
                        }
                    })
                    .await
                }
                Ok(Ok(None)) => View::Instructions,
                _ => View::Error("The system folder picker is unavailable.".into()),
            };
            let _ = weak.update_in(cx, |this, window, cx| {
                if this.export_pending(&token, window, cx) {
                    this.recordings.export = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn review_recording_copy(
        &mut self,
        source: &Arc<Export>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = &mut self.recordings;
        if self.page != Page::Recordings
            || !s.history
            || !window.is_visible()
            || !matches!(&s.export, Some(View::List(active)) if Arc::ptr_eq(source, active))
        {
            return;
        }
        let export = source.clone();
        s.hide();
        s.export = Some(View::Waiting);
        let token = s.view_generation.clone();
        cx.spawn_in(window, async move |weak, cx| {
            if !matches!(
                weak.update_in(cx, |this, window, cx| this
                    .export_pending(&token, window, cx)),
                Ok(true)
            ) {
                return;
            }
            let outcome = cx
                .background_spawn(async move {
                    match export.review(index) {
                        Ok(receipt) => {
                            let mut screen = transcript(&receipt.preview);
                            if receipt.truncated {
                                screen.push_str("\n[Preview limited to the first 256 KiB.]");
                            }
                            View::Summary {
                                export,
                                index,
                                digest: receipt.digest,
                                screen,
                            }
                        }
                        Err(message) => View::Error(message),
                    }
                })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if this.export_pending(&token, window, cx) {
                    this.recordings.export = Some(outcome);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl View {
    pub(super) fn render(&self, p: Palette, cx: &Context<Panels>) -> Div {
        let mut pane = div().size_full().id("recording-copy").overflow_y_scroll().p_3()
            .child(button(cx, p, "Close export", |this, _, _| this.recordings.hide()))
            .child(div().py_2().child(tr(cx, "Legacy copy · read-only · original timing unavailable")))
            .child(div().pb_2().text_color(p.fg_dark).child(
                concat!("One row per file. Start is from its UTC filename. ",
                "No host or completion data; same-second captures may have overwritten earlier output.")
            ));
        match self {
            View::Waiting => pane = pane.child(tr(cx, "Waiting for recording copy…")),
            View::Summary {
                export,
                index,
                digest,
                screen,
            } => {
                let source = export.clone();
                pane = pane
                    .child(button(cx, p, "Back to export", move |this, _, _| {
                        if matches!(&this.recordings.export, Some(Self::Summary { export, .. }) if Arc::ptr_eq(export, &source)) {
                            this.recordings.hide();
                            this.recordings.export = Some(Self::List(source.clone()));
                        }
                    }))
                    .child(div().py_2().child(export.slots()[*index].label()))
                    .child(tr(cx, "SHA-256 · whole file"))
                    .child(div().text_size(px(12.)).child(format!("{}\n{}", &digest[..32], &digest[32..])))
                    .child(div().py_2().text_color(p.fg_dark).child(tr(cx, "Final screen · 100 × 36 · first 256 KiB")))
                    .child(div().p_2().text_size(px(12.)).bg(p.bg_dark).child(screen.clone()));
            }
            View::Instructions | View::Error(_) | View::List(_) => {
                pane = pane.child(div().pb_2().child(
                    concat!("Stop Tauri and its recorder. Choose a private, closed local copy of the recordings folder, ",
                    "not a live profile. Review reads sensitive output up to 2 MiB per file. No import.")
                )).child(button(cx, p, "Choose recordings copy", Panels::select_export));
                match self {
                    View::Error(message) => {
                        pane = pane.child(div().py_2().text_color(p.red).child(message.clone()))
                    }
                    View::List(source) => {
                        if source.slots().is_empty() {
                            pane =
                                pane.child(div().py_2().child(tr(cx, "No matching legacy logs.")));
                        }
                        for (index, item) in source.slots().iter().enumerate() {
                            let entry = div()
                                .id(("legacy-slot", index))
                                .py_2()
                                .border_b_1()
                                .border_color(p.bg_hl)
                                .child(div().pb_1().child(item.label()));
                            pane = pane.child(if item.supported() {
                                let source = source.clone();
                                entry.child(
                                    button(cx, p, "Review copy", move |this, window, cx| {
                                        this.review_recording_copy(&source, index, window, cx);
                                    })
                                    .debug_selector(
                                        move || format!("legacy-review-{index}").into(),
                                    ),
                                )
                            } else {
                                entry.child(tr(cx, "Over 2 MiB · preview unavailable"))
                            });
                        }
                    }
                    _ => (),
                }
            }
        }
        div().size_full().child(pane)
    }
}
