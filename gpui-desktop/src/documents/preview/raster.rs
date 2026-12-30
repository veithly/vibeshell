use super::{
    Context, Div, PageId, Palette, Preview, Window, Workspace, button, div, px,
    raster_animation as animation,
};
use crate::i18n::tr;
use gpui::{Corners, ObjectFit, RenderImage, Task, canvas, prelude::*};
use image::{DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use std::{io::Cursor, sync::Arc};

const BAD: &str = "Unsupported or damaged raster image.";
const LARGE: &str = "Image exceeds the preview limit (16 megapixels, 8192 px per side).";
const EDGE: u32 = 2048;

pub(in crate::documents) struct Raster {
    pub image: Arc<RenderImage>,
    full_size: (u32, u32),
    width: u32,
    height: u32,
    // None fits the viewport. Explicit scales apply to the preview, not the file.
    zoom: Option<u8>,
    pub(super) frame: usize,
    pub(super) playing: Option<Task<()>>,
    pub(super) animation_limited: bool,
}

fn render(data: RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new([Frame::new(data)]))
}

impl Raster {
    pub fn decode(bytes: &[u8]) -> Result<Self, &'static str> {
        let format = image::guess_format(bytes).map_err(|_| BAD)?;
        // No vectors, resource resolution or external media players.
        if !matches!(
            format,
            ImageFormat::Jpeg
                | ImageFormat::Png
                | ImageFormat::Gif
                | ImageFormat::WebP
                | ImageFormat::Bmp
        ) {
            return Err(BAD);
        }
        let animation_limited = match animation::decode(bytes, format)? {
            animation::Loaded::Frames { image, limited } => {
                let size = image.size(0);
                let (width, height) = (u32::from(size.width), u32::from(size.height));
                return Ok(Self {
                    image,
                    full_size: (width, height),
                    width,
                    height,
                    zoom: None,
                    frame: 0,
                    playing: None,
                    animation_limited: limited,
                });
            }
            animation::Loaded::Large => true,
            animation::Loaded::Static => false,
        };
        let mut limits = Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(96 * 1024 * 1024);
        let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
        reader.limits(limits);
        let mut decoder = reader.into_decoder().map_err(|_| BAD)?;
        let (width, height) = decoder.dimensions();
        if width == 0
            || height == 0
            || width as u64 * height as u64 > 16_777_216
            || decoder.total_bytes() > 64 * 1024 * 1024
        {
            return Err(LARGE);
        }
        let orientation = decoder.orientation().map_err(|_| BAD)?;
        let mut image = DynamicImage::from_decoder(decoder).map_err(|_| BAD)?;
        image.apply_orientation(orientation);
        let full_size = (image.width(), image.height());
        if image.width() > EDGE || image.height() > EDGE {
            image = image.thumbnail(EDGE, EDGE);
        }
        let mut data = image.into_rgba8();
        let (width, height) = data.dimensions();
        for pixel in data.chunks_exact_mut(4) {
            // GPUI's RenderImage consumes BGRA, not RGBA.
            pixel.swap(0, 2);
        }
        Ok(Self {
            image: render(data),
            full_size,
            width,
            height,
            zoom: None,
            frame: 0,
            playing: None,
            animation_limited,
        })
    }

    pub fn memory(&self) -> usize {
        (self.width * self.height * 4) as usize * self.image.frame_count()
    }

    pub(super) fn rotate(&mut self) -> Option<Arc<RenderImage>> {
        self.playing = None;
        let frames = (0..self.image.frame_count())
            .map(|i| {
                let buffer =
                    RgbaImage::from_raw(self.width, self.height, self.image.as_bytes(i)?.to_vec())?;
                Some(Frame::from_parts(
                    image::imageops::rotate90(&buffer),
                    0,
                    0,
                    self.image.delay(i),
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        let new = Arc::new(RenderImage::new(frames));
        std::mem::swap(&mut self.width, &mut self.height);
        Some(std::mem::replace(&mut self.image, new))
    }

    fn get(s: &mut Workspace, id: PageId) -> Option<&mut Self> {
        let Preview::Raster(raster) =
            &mut s.documents.tabs.iter_mut().find(|d| d.id == id)?.preview
        else {
            return None;
        };
        Some(raster)
    }

    fn toggle(s: &mut Workspace, id: PageId, w: &mut Window, cx: &mut Context<Workspace>) {
        if s.active != Some(id) || s.dialog.is_some() || cx.reduce_motion() {
            return;
        }
        let Some(raster) = Self::get(s, id) else {
            return;
        };
        if raster.playing.take().is_some() {
            cx.notify();
            return;
        }
        if raster.image.frame_count() < 2 {
            return;
        }
        if raster.frame + 1 == raster.image.frame_count() {
            raster.frame = 0;
        }
        let first = animation::hold(&raster.image, raster.frame);
        raster.playing = Some(cx.spawn_in(w, async move |weak, cx| {
            let mut delay = first;
            loop {
                cx.background_executor().timer(delay).await;
                let next = weak.update_in(cx, |s, w, cx| {
                    let can_play = w.is_visible()
                        && s.active == Some(id)
                        && s.dialog.is_none()
                        && !cx.reduce_motion();
                    let Some(raster) = Self::get(s, id) else {
                        return None;
                    };
                    if raster.playing.is_none() {
                        return None;
                    }
                    if !can_play || raster.frame + 1 >= raster.image.frame_count() {
                        raster.playing = None;
                        cx.notify();
                        return None;
                    }
                    raster.frame += 1;
                    let hold = animation::hold(&raster.image, raster.frame);
                    cx.notify();
                    Some(hold)
                });
                let Ok(Some(next)) = next else {
                    break;
                };
                delay = next;
            }
        }));
        cx.notify();
    }

    fn playback(&self, id: PageId, p: Palette, cx: &Context<Workspace>) -> Div {
        let label = if self.playing.is_some() {
            "Pause"
        } else {
            "Play once"
        };
        let count = self.image.frame_count();
        let mut row = div()
            .flex()
            .flex_none()
            .items_center()
            .flex_wrap()
            .gap_2()
            .px_3()
            .pb_2();
        if !cx.reduce_motion() {
            row = row.child(
                button(cx, label, p, self.playing.is_some())
                    .debug_selector(|| "raster-playback".into())
                    .on_click(cx.listener(move |s, _, w, cx| Self::toggle(s, id, w, cx))),
            );
        } else {
            row = row.child(
                div()
                    .text_sm()
                    .text_color(p.fg_dark)
                    .child(tr(cx, "Reduced motion · manual frames")),
            );
        }
        for (name, advance, selector) in [
            ("Previous frame", false, "raster-previous"),
            ("Next frame", true, "raster-next"),
        ] {
            row = row.child(
                button(cx, name, p, false)
                    .debug_selector(move || selector.into())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(raster) = Self::get(s, id) {
                            raster.playing = None;
                            raster.frame = if advance {
                                (raster.frame + 1) % count
                            } else {
                                (raster.frame + count - 1) % count
                            };
                            cx.notify();
                        }
                    })),
            );
        }
        row.child(
            div()
                .text_sm()
                .text_color(p.fg_dark)
                .child(format!("Frame {} / {count}", self.frame + 1)),
        )
    }

    pub fn view(&self, id: PageId, p: Palette, cx: &Context<Workspace>) -> Div {
        let mut bar = div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .pb_2()
            .flex_none()
            .child(div().text_sm().text_color(p.fg_dark).child(format!(
                "{} × {} · {}",
                self.full_size.0,
                self.full_size.1,
                if self.animation_limited {
                    "First frame · animation exceeds preview limits"
                } else if self.image.frame_count() > 1 {
                    "Animation preview"
                } else {
                    "Static preview"
                }
            )));
        for (name, selector) in [
            ("Fit", "raster-fit"),
            ("−", "raster-out"),
            ("+", "raster-in"),
            ("Rotate", "raster-rotate"),
        ] {
            bar = bar.child(
                button(cx, name, p, name == "Fit" && self.zoom.is_none())
                    .debug_selector(move || selector.into())
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if let Some(doc) = s.documents.tabs.iter_mut().find(|d| d.id == id)
                            && let super::Preview::Raster(view) = &mut doc.preview
                        {
                            match name {
                                "Fit" => view.zoom = None,
                                "−" => view.zoom = Some((view.zoom.unwrap_or(4) - 1).max(1)),
                                "+" => view.zoom = Some((view.zoom.unwrap_or(4) + 1).min(20)),
                                _ => {
                                    if let Some(old) = view.rotate() {
                                        cx.drop_image(old, Some(w));
                                    }
                                }
                            }
                            cx.notify();
                        }
                    })),
            );
        }
        if let Some(quarter) = self.zoom {
            bar = bar.child(format!("{}%", quarter as u16 * 25));
        }
        let index = self.frame;
        let image = self.image.clone();
        let pixels = canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                    return;
                }
                // Use the actual viewport, independent of intrinsic element sizing.
                let fit = ObjectFit::Contain.get_bounds(bounds, image.size(index));
                let _ = window.paint_image(
                    bounds,
                    fit,
                    Corners::default(),
                    image.clone(),
                    index,
                    false,
                );
            },
        );
        let viewport = if let Some(q) = self.zoom {
            let scale = q as f32 / 4.;
            div().id(("image-canvas", id)).overflow_scroll().child(
                pixels
                    .w(px(self.width as f32 * scale))
                    .h(px(self.height as f32 * scale))
                    .flex_none(),
            )
        } else {
            div()
                .id(("image-canvas", id))
                .overflow_hidden()
                .child(pixels.absolute().inset_0())
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(bar)
            .when(self.image.frame_count() > 1, |d| {
                d.child(self.playback(id, p, cx))
            })
            .child(
                viewport
                    .relative()
                    .debug_selector(|| "raster-pixels".into())
                    .min_h_0()
                    .min_w_0()
                    .flex_1()
                    .bg(p.bg_dark),
            )
    }
}
