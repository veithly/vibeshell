//! Read-only binary previews and text documents. The only input is the approved byte sequence;
//! never resolve a URL or path mentioned in a document or archive entry.
mod archive;
#[cfg(target_os = "macos")]
pub(super) mod movie;
#[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
mod pdf;
mod raster;
mod raster_animation;
mod wave;

use super::{
    Context, Div, Document, Entity, FileKind, PageId, Palette, Path, Window, Workspace, button,
    div, px,
};
use crate::i18n::tr;
use archive::Archive;
use gpui::{ImageSource, RenderImage, prelude::*, uniform_list};
use gpui_base::{
    input::{Editor, Input, InputState},
    text::TextView,
};
use raster::Raster;
use std::sync::{Arc, OnceLock};

pub(super) const INPUT_LIMIT: usize = vibeshell_native_core::PreviewKind::Binary.limit();

pub(super) struct Loaded {
    pub text: String,
    pub preview: Preview,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Source,
    Split,
    Preview,
}

pub(super) enum Preview {
    Text,
    TextPrefix,
    Markdown(Mode),
    Raster(Raster),
    Archive(Archive),
    Wave(wave::Wave),
    #[cfg(target_os = "macos")]
    Movie(movie::Movie),
    #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
    Pdf(pdf::Pdf),
}

pub(super) fn text(path: &Path, text: String) -> Loaded {
    let extension = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let preview = match extension.as_str() {
        "md" | "mdx" | "markdown" => Preview::Markdown(Mode::Split),
        _ => Preview::Text,
    };
    Loaded { text, preview }
}

pub(super) fn from_bytes(path: &Path, bytes: Vec<u8>) -> Result<Loaded, String> {
    decode(path, FileKind::for_path(path), bytes)
}

/// Large text is intentionally a distinct, non-saveable document, including
/// Markdown. Trim only an incomplete UTF-8 codepoint at the byte boundary.
pub(super) fn text_prefix(mut bytes: Vec<u8>) -> Result<Loaded, String> {
    if let Err(e) = std::str::from_utf8(&bytes)
        && e.error_len().is_none()
    {
        bytes.truncate(e.valid_up_to());
    }
    Ok(Loaded {
        text: super::io::utf8(bytes)?,
        preview: Preview::TextPrefix,
    })
}

pub(super) fn decode(path: &Path, kind: FileKind, bytes: Vec<u8>) -> Result<Loaded, String> {
    let limit = kind.preview_kind().limit();
    if bytes.len() > limit {
        return Err(format!(
            "Preview input exceeds {} MiB.",
            limit / (1024 * 1024)
        ));
    }
    let preview = match kind {
        FileKind::Raster => Preview::Raster(Raster::decode(&bytes)?),
        FileKind::Zip => Preview::Archive(archive::zip(&bytes)?),
        FileKind::Tar => Preview::Archive(archive::tar(&bytes)?),
        FileKind::TarGz => Preview::Archive(archive::tgz(&bytes)?),
        FileKind::Wave => Preview::Wave(wave::Wave::decode(&bytes)?),
        #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
        FileKind::Pdf => Preview::Pdf(pdf::Pdf::decode(bytes)?),
        #[cfg(target_os = "macos")]
        FileKind::Movie => return Err("MP4 requires a staged file.".into()),
        FileKind::Unsupported => return Err(FileKind::NO_VIEWER.into()),
        FileKind::Text => return Ok(text(path, super::io::utf8(bytes)?)),
    };
    Ok(Loaded {
        text: String::new(),
        preview,
    })
}

impl Preview {
    pub(super) fn memory(&self) -> usize {
        match self {
            Self::Raster(raster) => raster.memory(),
            Self::Archive(archive) => archive.memory,
            Self::Wave(wave) => wave.memory(),
            #[cfg(target_os = "macos")]
            Self::Movie(_) => movie::BUDGET,
            #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
            Self::Pdf(pdf) => pdf.memory(),
            _ => 0,
        }
    }

    pub(super) fn read_only(&self) -> bool {
        !matches!(self, Self::Text | Self::Markdown(_))
    }

    pub(super) fn has_editor(&self) -> bool {
        matches!(
            self,
            Self::Text | Self::TextPrefix | Self::Markdown(Mode::Source | Mode::Split)
        )
    }

    pub(super) fn release(self, window: &mut Window, cx: &mut Context<Workspace>) {
        let image = match self {
            Self::Raster(raster) => raster.image,
            #[cfg(target_os = "macos")]
            Self::Movie(movie) => match movie.image {
                Some(image) => image,
                None => return,
            },
            #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
            Self::Pdf(pdf) => pdf.image,
            _ => return,
        };
        cx.drop_image(image, Some(window));
    }

    pub(super) fn suspend(&mut self) {
        match self {
            Self::Raster(raster) => raster.playing = None,
            #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
            Self::Pdf(pdf) => pdf.pending = None,
            _ => {}
        }
    }

    pub(super) fn search(
        &self,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Option<Entity<InputState>> {
        if !matches!(self, Self::Archive(_)) {
            return None;
        }
        let filter = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter paths…")
                .autocorrect(false)
        });
        Some(filter)
    }
}

fn editor(doc: &Document) -> Div {
    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .p_2()
        .overflow_hidden()
        .font_family(if cfg!(target_os = "windows") {
            "Consolas"
        } else if cfg!(target_os = "macos") {
            "Menlo"
        } else {
            "monospace"
        })
        .line_height(px(19.))
        .child(Editor::new(&doc.editor))
}

// A fixed transparent placeholder replaces *all* embedded images, including
// data URIs. Never pass an untrusted source to the GPUI resource loader.
fn offline_image(_: &gpui::SharedUri) -> ImageSource {
    static DOT: OnceLock<Arc<RenderImage>> = OnceLock::new();
    ImageSource::Render(
        DOT.get_or_init(|| {
            Arc::new(RenderImage::new([image::Frame::new(
                image::RgbaImage::new(1, 1),
            )]))
        })
        .clone(),
    )
}

fn markdown(doc: &Document, mode: Mode, p: Palette, cx: &Context<Workspace>) -> Div {
    let id = doc.id;
    let mut bar = div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .pb_2();
    for (name, selector, next) in [
        ("Source", "source-mode", Mode::Source),
        ("Split", "split-mode", Mode::Split),
        ("Preview", "preview-mode", Mode::Preview),
    ] {
        bar = bar.child(
            button(cx, name, p, mode == next)
                .debug_selector(move || selector.into())
                .on_click(cx.listener(move |s, _, w, cx| {
                    if let Some(tab) = s.documents.tabs.iter_mut().find(|d| d.id == id) {
                        tab.preview = Preview::Markdown(next);
                        s.refocus(w, cx);
                        cx.notify();
                    }
                })),
        );
    }
    let mut body = div().flex_1().min_h_0().flex().overflow_hidden();
    if mode != Mode::Preview {
        body = body.child(editor(doc));
    }
    if mode != Mode::Source {
        bar = bar.child(
            div()
                .text_sm()
                .text_color(p.fg_dark)
                .child(tr(cx, "Offline · links and embeds disabled")),
        );
        let source = doc.editor.read(cx).value();
        let view = div()
            .id(("markdown-body", id))
            .debug_selector(|| "markdown-body".into())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .p_3()
            .bg(p.bg);
        let view = if source.len() > 256 * 1024 {
            view.child(tr(
                cx,
                "Live preview is limited to 256 KiB. Use Source to edit the entire document.",
            ))
        } else {
            view.child(
                TextView::markdown(("markdown", id), source.to_string())
                    .markdown_raw_html(false)
                    .link(|_, _| None)
                    .on_link_click(|_, _, _, _| {})
                    .image_source(offline_image)
                    .scrollable(true),
            )
        };
        body = body.child(view);
    }
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(bar)
        .child(body)
}

fn directory(doc: &Document, archive: &Archive, p: Palette, cx: &Context<Workspace>) -> Div {
    let id = doc.id;
    let Some(filter) = &doc.filter else {
        return div().child(tr(cx, "Archive search unavailable."));
    };
    let indices = archive.matches(&filter.read(cx).value());
    let count = indices.len();
    let header = div()
        .flex_none()
        .flex()
        .gap_3()
        .px_3()
        .pb_2()
        .items_center()
        .child(format!(
            "{count} of {} entries · list only",
            archive.entries.len()
        ))
        .child(
            div()
                .id("archive-search")
                .debug_selector(|| "archive-search".into())
                .flex_1()
                .min_w_0()
                .h(px(32.))
                .py(px(5.))
                .px(px(8.))
                .line_height(px(20.))
                .bg(p.bg_dark)
                .border_1()
                .border_color(p.bg_hl)
                .rounded_md()
                .child(Input::new(filter)),
        );
    let list = uniform_list(
        ("archive", id),
        count,
        cx.processor(move |s, range: std::ops::Range<usize>, _, _| {
            let Some(Document {
                preview: Preview::Archive(archive),
                ..
            }) = s.documents.tabs.iter().find(|d| d.id == id)
            else {
                return Vec::new();
            };
            range
                .filter_map(|row| {
                    let ix = *indices.get(row)?;
                    let entry = archive.entries.get(ix)?;
                    let label = if entry.folder {
                        "Folder".to_owned()
                    } else {
                        format!("{} B", entry.size)
                    };
                    Some(
                        div()
                            .id(("archive-entry", ix))
                            .debug_selector(move || format!("archive-entry-{ix}"))
                            .w_full()
                            .h(px(30.))
                            .px_3()
                            .flex()
                            .gap_2()
                            .items_center()
                            .when(ix % 2 == 1, |d| d.bg(p.bg_dark))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(entry.name.clone()),
                            )
                            .child(div().text_color(p.fg_dark).child(label)),
                    )
                })
                .collect::<Vec<_>>()
        }),
    )
    .size_full();
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(header)
        .when(count == 0, |d| {
            d.child(div().p_3().child(tr(cx, "No matching entries.")))
        })
        .child(div().flex_1().min_h_0().child(list))
}

pub(super) fn content(doc: &Document, p: Palette, cx: &Context<Workspace>) -> Div {
    match &doc.preview {
        Preview::Text | Preview::TextPrefix => editor(doc),
        Preview::Markdown(mode) => markdown(doc, *mode, p, cx),
        Preview::Archive(archive) => directory(doc, archive, p, cx),
        Preview::Raster(raster) => div().flex_1().min_h_0().child(raster.view(doc.id, p, cx)),
        Preview::Wave(wave) => wave.view(doc.id, p, cx),
        #[cfg(target_os = "macos")]
        Preview::Movie(movie) => movie.view(doc.id, p, cx),
        #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
        Preview::Pdf(pdf) => pdf.view(doc.id, p, cx),
    }
}

#[cfg(test)]
mod tests;
