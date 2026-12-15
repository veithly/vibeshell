use super::{Context, Div, PageId, Palette, Workspace, button, div, px};
use gpui::{Corners, ObjectFit, RenderImage, canvas, img, prelude::*};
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
}

fn render(data: RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new([Frame::new(data)]))
}

impl Raster {
    pub fn decode(bytes: &[u8]) -> Result<Self, &'static str> {
        let format = image::guess_format(bytes).map_err(|_| BAD)?;
        // No vectors, resource resolution, embedded players or frame collections.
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
        })
    }

    pub fn memory(&self) -> usize {
        (self.width * self.height * 4) as usize
    }

    pub(super) fn rotate(&mut self) -> Option<Arc<RenderImage>> {
        let buffer =
            RgbaImage::from_raw(self.width, self.height, self.image.as_bytes(0)?.to_vec())?;
        let new = render(image::imageops::rotate90(&buffer));
        std::mem::swap(&mut self.width, &mut self.height);
        Some(std::mem::replace(&mut self.image, new))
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
                "{} × {} · Static preview",
                self.full_size.0, self.full_size.1
            )));
        for (name, selector) in [
            ("Fit", "raster-fit"),
            ("−", "raster-out"),
            ("+", "raster-in"),
            ("Rotate", "raster-rotate"),
        ] {
            bar = bar.child(
                button(name, p, name == "Fit" && self.zoom.is_none())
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
        let viewport = if let Some(q) = self.zoom {
            let scale = q as f32 / 4.;
            div().id(("image-canvas", id)).overflow_scroll().child(
                img(self.image.clone())
                    .w(px(self.width as f32 * scale))
                    .h(px(self.height as f32 * scale)),
            )
        } else {
            div().id(("image-canvas", id)).overflow_hidden().child(
                canvas(|_, _, _| {}, {
                    let image = self.image.clone();
                    move |bounds, (), window, _| {
                        // Scale against the visible viewport, not an Img
                        // child whose intrinsic aspect ratio can expand its
                        // percentage layout past the parent's clip.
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
                })
                .absolute()
                .inset_0(),
            )
        };
        div().size_full().flex().flex_col().child(bar).child(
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
