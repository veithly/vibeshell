//! GIF/WebP decode only. Reuse image's maintained compositors and keep a
//! strict bound on retained frames. No network, external players, or autoplay.
use gpui::RenderImage;
use image::{
    AnimationDecoder, DynamicImage, Frame, ImageDecoder, ImageFormat, Limits,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
    metadata::Orientation,
};
use std::{io::Cursor, sync::Arc, time::Duration};

const MAX_SIDE: u32 = 2048;
const MAX_FRAMES: usize = 120;
const FRAME_BYTES: u64 = 12 * 1024 * 1024;
const BAD: &str = "Unsupported or damaged raster animation.";

pub(super) enum Loaded {
    Static,
    Large,
    Frames {
        image: Arc<RenderImage>,
        limited: bool,
    },
}

pub(super) fn decode(bytes: &[u8], kind: ImageFormat) -> Result<Loaded, &'static str> {
    match kind {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(Cursor::new(bytes)).map_err(|_| BAD)?;
            let (w, h) = decoder.dimensions();
            let Some(max) = budget(w, h) else {
                return Ok(Loaded::Large);
            };
            let mut limits = Limits::default();
            limits.max_image_width = Some(MAX_SIDE);
            limits.max_image_height = Some(MAX_SIDE);
            limits.max_alloc = Some(32 * 1024 * 1024);
            decoder.set_limits(limits).map_err(|_| BAD)?;
            collect(
                decoder.into_frames(),
                max,
                (w, h),
                Orientation::NoTransforms,
            )
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(|_| BAD)?;
            if !decoder.has_animation() {
                return Ok(Loaded::Static);
            }
            let (w, h) = decoder.dimensions();
            let Some(max) = budget(w, h) else {
                return Ok(Loaded::Large);
            };
            let orientation = decoder.orientation().map_err(|_| BAD)?;
            collect(decoder.into_frames(), max, (w, h), orientation)
        }
        _ => Ok(Loaded::Static),
    }
}

fn budget(w: u32, h: u32) -> Option<usize> {
    if !(1..=MAX_SIDE).contains(&w) || !(1..=MAX_SIDE).contains(&h) {
        return None;
    }
    let bytes = u64::from(w) * u64::from(h) * 4;
    let count = (FRAME_BYTES / bytes) as usize;
    (count >= 2).then_some(count.min(MAX_FRAMES))
}

fn collect(
    frames: impl Iterator<Item = image::ImageResult<Frame>>,
    max: usize,
    size: (u32, u32),
    orientation: Orientation,
) -> Result<Loaded, &'static str> {
    let mut ready = Vec::new();
    for frame in frames.take(max + 1) {
        let frame = frame.map_err(|_| BAD)?;
        if frame.buffer().dimensions() != size {
            return Err(BAD);
        }
        if ready.len() == max {
            // Preserve only the first composited image when the file cannot
            // be accurately played within the budget. Never loop half a file.
            ready.truncate(1);
            return Ok(Loaded::Frames {
                image: Arc::new(RenderImage::new(ready)),
                limited: true,
            });
        }
        let delay = frame.delay();
        let mut pixels = DynamicImage::ImageRgba8(frame.into_buffer());
        pixels.apply_orientation(orientation);
        let mut pixels = pixels.into_rgba8();
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2); // RGBA to GPUI BGRA
        }
        ready.push(Frame::from_parts(pixels, 0, 0, delay));
    }
    if ready.is_empty() {
        return Err(BAD);
    }
    Ok(Loaded::Frames {
        image: Arc::new(RenderImage::new(ready)),
        limited: false,
    })
}

pub(super) fn hold(image: &RenderImage, index: usize) -> Duration {
    // A zero-delay frame otherwise schedules a busy loop. Keep a frame
    // visible for at least 20 ms and preserve longer author-specified times.
    Duration::from(image.delay(index)).max(Duration::from_millis(20))
}
