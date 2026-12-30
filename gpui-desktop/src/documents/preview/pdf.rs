//! Hold one bitmap plus the approved, immutable bytes. A page change never
//! reopens the path (including SFTP), even if the source has been replaced.
use super::{
    Context, Div, PageId, Palette, Preview, RenderImage, Window, Workspace, button, div, px,
};
use crate::documents::pdf_worker;
use crate::i18n::tr;
use gpui::{Corners, ObjectFit, Task, canvas, prelude::*};
use std::sync::Arc;

pub(in crate::documents) struct Pdf {
    bytes: Arc<[u8]>,
    current: u32,
    pages: u32,
    pub(super) image: Arc<RenderImage>,
    pub(super) pending: Option<Task<()>>,
    error: Option<&'static str>,
}

fn page(bytes: &[u8], index: u32) -> Result<(u32, Arc<RenderImage>), &'static str> {
    let (pages, pixels) = pdf_worker::render(bytes, index)?;
    Ok((
        pages,
        Arc::new(RenderImage::new([image::Frame::new(pixels)])),
    ))
}

impl Pdf {
    pub(super) fn decode(bytes: Vec<u8>) -> Result<Self, &'static str> {
        let (pages, image) = page(&bytes, 1)?;
        Ok(Self {
            bytes: bytes.into(),
            current: 1,
            pages,
            image,
            pending: None,
            error: None,
        })
    }

    pub(super) fn memory(&self) -> usize {
        // A later page may have a different aspect ratio. Reserve the
        // worst case now, so navigation cannot grow the retained budget.
        self.bytes.len() + pdf_worker::PAGE_BUDGET
    }

    fn get(s: &mut Workspace, id: PageId) -> Option<&mut Self> {
        let Preview::Pdf(pdf) = &mut s.documents.tabs.iter_mut().find(|d| d.id == id)?.preview
        else {
            return None;
        };
        Some(pdf)
    }

    fn show(
        s: &mut Workspace,
        id: PageId,
        index: u32,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        if s.active != Some(id) || s.dialog.is_some() {
            return;
        }
        let Some(pdf) = Self::get(s, id) else { return };
        if pdf.pending.is_some() || !(1..=pdf.pages).contains(&index) || index == pdf.current {
            return;
        }
        pdf.error = None;
        let bytes = pdf.bytes.clone();
        pdf.pending = Some(cx.spawn_in(w, async move |weak, cx| {
            let result = cx
                .background_spawn(async move { page(&bytes, index) })
                .await;
            let _ = weak.update_in(cx, |s, w, cx| {
                let Some(pdf) = Self::get(s, id) else { return };
                pdf.pending = None;
                match result {
                    Ok((count, image)) if count == pdf.pages => {
                        pdf.current = index;
                        cx.drop_image(std::mem::replace(&mut pdf.image, image), Some(w));
                    }
                    Ok(_) => pdf.error = Some("PDF page count changed."),
                    Err(message) => pdf.error = Some(message),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn view(&self, id: PageId, p: Palette, cx: &Context<Workspace>) -> Div {
        let mut bar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .pb_2()
            .child(format!("Page {} / {}", self.current, self.pages));
        for (label, selector, index) in [
            ("Previous page", "pdf-prev", self.current - 1),
            ("Next page", "pdf-next", self.current + 1),
        ] {
            if self.pending.is_none() && (1..=self.pages).contains(&index) {
                bar = bar.child(
                    button(cx, label, p, false)
                        .debug_selector(move || selector.into())
                        .on_click(cx.listener(move |s, _, w, cx| Self::show(s, id, index, w, cx))),
                );
            } else {
                bar = bar.child(
                    div()
                        .px_3()
                        .text_size(px(13.))
                        .text_color(p.fg_dark)
                        .child(label),
                );
            }
        }
        if self.pending.is_some() {
            bar = bar.child(tr(cx, "Rendering…"));
        } else if let Some(message) = self.error {
            bar = bar.child(div().text_color(p.red).child(message));
        }

        let image = self.image.clone();
        let pixels = canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                if bounds.size.width > px(0.) && bounds.size.height > px(0.) {
                    let fit = ObjectFit::Contain.get_bounds(bounds, image.size(0));
                    let _ = window.paint_image(
                        bounds,
                        fit,
                        Corners::default(),
                        image.clone(),
                        0,
                        false,
                    );
                }
            },
        );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(bar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .debug_selector(|| "pdf-pixels".into())
                    .bg(p.bg_dark)
                    .child(pixels.absolute().inset_0()),
            )
    }
}

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
mod tests;
