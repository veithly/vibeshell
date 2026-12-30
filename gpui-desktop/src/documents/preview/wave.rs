//! WAV inspection from bounded, approved bytes. Keep extrema, not the audio
//! payload. Unknown RIFF chunks are inert and never opened as paths or URLs.
use super::{Context, Div, PageId, Palette, Preview, Workspace, button, div, px};
use crate::i18n::tr;
use gpui::{Bounds, CursorStyle, MouseButton, Pixels, canvas, fill, point, prelude::*, size};
use std::{cell::Cell, rc::Rc, sync::Arc};

const BUCKETS: usize = 512;
const CHUNK_LIMIT: usize = 4096;
const INVALID: &str = "Unsupported or damaged RIFF/WAVE file.";
const UNSUPPORTED: &str = "Waveform supports uncompressed PCM and IEEE floating-point WAV.";

#[derive(Clone, Copy)]
enum Sample {
    Unsigned8,
    Signed16,
    Signed24,
    Signed32,
    Float32,
    Float64,
}

impl Sample {
    fn normal(self, data: &[u8]) -> Result<f32, &'static str> {
        // Caller supplies an exact-size sample, based on this format's stride.
        let value = match self {
            Self::Unsigned8 => f64::from(data[0]) / 128. - 1.,
            Self::Signed16 => f64::from(i16::from_le_bytes([data[0], data[1]])) / 32768.,
            Self::Signed24 => {
                f64::from(i32::from_le_bytes([0, data[0], data[1], data[2]])) / 2147483648.
            }
            Self::Signed32 => {
                f64::from(i32::from_le_bytes(data.try_into().map_err(|_| INVALID)?)) / 2147483648.
            }
            Self::Float32 => f64::from(f32::from_le_bytes(data.try_into().map_err(|_| INVALID)?)),
            Self::Float64 => f64::from_le_bytes(data.try_into().map_err(|_| INVALID)?),
        };
        if value.is_finite() {
            Ok(value.clamp(-1., 1.) as f32)
        } else {
            Err(INVALID)
        }
    }
}

#[derive(Clone, Copy)]
struct Format {
    sample: Sample,
    rate: u32,
    channels: u16,
    bits: u16,
    stride: usize,
}

fn read_u16(data: &[u8], offset: usize) -> Result<u16, &'static str> {
    Ok(u16::from_le_bytes(
        data.get(offset..offset + 2)
            .ok_or(INVALID)?
            .try_into()
            .map_err(|_| INVALID)?,
    ))
}
fn read_u32(data: &[u8], offset: usize) -> Result<u32, &'static str> {
    Ok(u32::from_le_bytes(
        data.get(offset..offset + 4)
            .ok_or(INVALID)?
            .try_into()
            .map_err(|_| INVALID)?,
    ))
}

impl Format {
    fn read(data: &[u8]) -> Result<Self, &'static str> {
        let mut tag = read_u16(data, 0)?;
        let channels = read_u16(data, 2)?;
        let rate = read_u32(data, 4)?;
        let bytes_per_second = read_u32(data, 8)?;
        let align = read_u16(data, 12)?;
        let bits = read_u16(data, 14)?;
        if !(1..=8).contains(&channels) || !(1_000..=384_000).contains(&rate) {
            return Err("Waveform supports 1–8 channels at 1–384 kHz.");
        }
        if tag == 0xfffe {
            // WAVE_FORMAT_EXTENSIBLE: only the well-known PCM/IEEE GUID family.
            // Valid PCM bits may occupy the most-significant bits of a wider container.
            if read_u16(data, 16)? < 22
                || data.len() < 40
                || !(1..=bits).contains(&read_u16(data, 18)?)
                || data[26..40] != [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]
            {
                return Err(UNSUPPORTED);
            }
            tag = read_u16(data, 24)?;
        }
        let sample = match (tag, bits) {
            (1, 8) => Sample::Unsigned8,
            (1, 16) => Sample::Signed16,
            (1, 24) => Sample::Signed24,
            (1, 32) => Sample::Signed32,
            (3, 32) => Sample::Float32,
            (3, 64) => Sample::Float64,
            _ => return Err(UNSUPPORTED),
        };
        if align != (bits / 8) * channels || bytes_per_second != u32::from(align) * rate {
            return Err(INVALID);
        }
        Ok(Self {
            sample,
            rate,
            channels,
            bits,
            stride: usize::from(align),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Extent {
    pub(super) low: f32,
    pub(super) high: f32,
}

pub(in crate::documents) struct Wave {
    pub(super) bins: Arc<[Extent]>,
    pub(super) frames: usize,
    pub(super) frame: usize,
    format: Format,
}

impl Wave {
    pub fn decode(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() > super::INPUT_LIMIT
            || bytes.get(..4) != Some(b"RIFF")
            || bytes.get(8..12) != Some(b"WAVE")
        {
            return Err(INVALID);
        }
        let end = 8usize
            .checked_add(read_u32(bytes, 4)? as usize)
            .ok_or(INVALID)?;
        let riff = bytes.get(12..end).ok_or(INVALID)?;
        let mut offset = 0usize;
        let mut count = 0;
        let mut format = None;
        let mut frames = None;
        while offset < riff.len() {
            count += 1;
            if count > CHUNK_LIMIT {
                return Err("WAV has too many chunks for offline preview.");
            }
            let label = riff.get(offset..offset + 4).ok_or(INVALID)?;
            let len = read_u32(riff, offset + 4)? as usize;
            let start = offset + 8;
            let end = start.checked_add(len).ok_or(INVALID)?;
            let data = riff.get(start..end).ok_or(INVALID)?;
            offset = end
                .checked_add(len & 1)
                .filter(|&end| end <= riff.len())
                .ok_or(INVALID)?;
            match label {
                b"fmt " if format.is_none() => format = Some(Format::read(data)?),
                b"data" if frames.is_none() => frames = Some(data),
                b"fmt " | b"data" => return Err(INVALID),
                _ => (),
            }
        }
        let format = format.ok_or(INVALID)?;
        let payload = frames.ok_or(INVALID)?;
        if payload.is_empty() || payload.len() % format.stride != 0 {
            return Err(INVALID);
        }
        let frames = payload.len() / format.stride;
        let count = frames.min(BUCKETS);
        let sample_bytes = usize::from(format.bits / 8);
        let mut bins = Vec::with_capacity(count);
        for bucket in 0..count {
            // Widen the products: input size is capped but multiplication by
            // the bucket count can exceed usize on a 32-bit client.
            let index = |step: usize| {
                ((step as u64 * frames as u64) / count as u64) as usize * format.stride
            };
            let mut low = 1.0f32;
            let mut high = -1.0f32;
            for data in payload[index(bucket)..index(bucket + 1)].chunks_exact(sample_bytes) {
                let sample = format.sample.normal(data)?;
                low = low.min(sample);
                high = high.max(sample);
            }
            bins.push(Extent { low, high });
        }
        Ok(Self {
            bins: Arc::from(bins),
            frames,
            frame: 0,
            format,
        })
    }

    pub fn memory(&self) -> usize {
        std::mem::size_of::<Self>() + self.bins.len() * std::mem::size_of::<Extent>()
    }

    fn timestamp(&self, frame: usize) -> String {
        let ms = frame as u64 * 1000 / u64::from(self.format.rate);
        format!("{:02}:{:02}.{:03}", ms / 60000, ms / 1000 % 60, ms % 1000)
    }

    fn seek(s: &mut Workspace, id: PageId, position: f32) {
        if let Some(doc) = s.documents.tabs.iter_mut().find(|d| d.id == id)
            && let Preview::Wave(wave) = &mut doc.preview
        {
            wave.frame = ((wave.frames as f64 * f64::from(position.clamp(0., 1.))).round()
                as usize)
                .min(wave.frames);
        }
    }

    pub fn view(&self, id: PageId, p: Palette, cx: &Context<Workspace>) -> Div {
        let layout = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let capture = layout.clone();
        let bins = self.bins.clone();
        let position = self.frame as f32 / self.frames as f32;
        let waveform = div()
            .id(("waveform", id))
            .debug_selector(|| "waveform".into())
            .cursor(CursorStyle::PointingHand)
            .h(px(172.))
            .w_full()
            .flex_none()
            .overflow_hidden()
            .rounded_md()
            .bg(p.bg_dark)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &gpui::MouseDownEvent, _, cx| {
                    let b = layout.get();
                    if b.contains(&e.position) && b.size.width > px(0.) {
                        let fraction = f32::from(e.position.x - b.left()) / f32::from(b.size.width);
                        Self::seek(s, id, fraction);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .child(
                canvas(
                    move |b, _, _| capture.set(b),
                    move |b, (), w, _| {
                        let width = b.size.width;
                        if width < px(2.) || b.size.height < px(10.) {
                            return;
                        }
                        let mid = b.center().y;
                        let height = b.size.height * 0.43;
                        w.paint_quad(fill(
                            Bounds::new(point(b.left(), mid), size(width, px(1.))),
                            p.bg_hl,
                        ));
                        let step = width * (1. / bins.len() as f32);
                        for (i, span) in bins.iter().enumerate() {
                            w.paint_quad(fill(
                                Bounds::new(
                                    point(b.left() + step * i as f32, mid - height * span.high),
                                    size(step, (height * (span.high - span.low)).max(px(1.))),
                                ),
                                p.accent,
                            ));
                        }
                        let x = b.left() + (width * position).min(width - px(2.));
                        w.paint_quad(fill(
                            Bounds::new(point(x, b.top()), size(px(2.), b.size.height)),
                            p.orange,
                        ));
                    },
                )
                .size_full(),
            );
        let sample_label = match self.format.sample {
            Sample::Float32 | Sample::Float64 => "float",
            _ => "PCM",
        };
        let metadata = format!(
            "{} Hz  ·  {}-bit {sample_label}  ·  {} ch  ·  {}",
            self.format.rate,
            self.format.bits,
            self.format.channels,
            self.timestamp(self.frames)
        );
        let controls = div()
            .flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .flex_none()
            .child(
                button(cx, "Start", p, false).on_click(cx.listener(move |s, _, _, cx| {
                    Self::seek(s, id, 0.);
                    cx.notify();
                })),
            )
            .child(
                button(cx, "End", p, false).on_click(cx.listener(move |s, _, _, cx| {
                    Self::seek(s, id, 1.);
                    cx.notify();
                })),
            )
            .child(
                div()
                    .id("wave-cursor")
                    .child(format!("Cursor: {}", self.timestamp(self.frame))),
            );
        div().flex_1().min_h_0().overflow_hidden().child(div()
            .id("wave-preview")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .flex().flex_col().gap_2()
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(tr(cx, "WAV waveform")))
            .child(div().text_color(p.fg_dark).child(metadata))
            .child(waveform)
            .child(controls)
            .child(div().text_sm().text_color(p.fg_dark).child(
                tr(cx, "Peak range across all channels. Click to inspect time. Waveform only; playback is unavailable."),
            )))
    }
}

#[cfg(test)]
pub(super) fn sample_wave(tag: u16, channels: u16, bits: u16, data: &[u8]) -> Vec<u8> {
    let rate = 8000u32;
    let align = bits.div_ceil(8) * channels;
    let mut wave = Vec::new();
    wave.extend(b"RIFF");
    wave.extend(((36 + data.len() + (data.len() & 1)) as u32).to_le_bytes());
    wave.extend(b"WAVEfmt ");
    wave.extend(16u32.to_le_bytes());
    wave.extend(tag.to_le_bytes());
    wave.extend(channels.to_le_bytes());
    wave.extend(rate.to_le_bytes());
    wave.extend((rate * u32::from(align)).to_le_bytes());
    wave.extend(align.to_le_bytes());
    wave.extend(bits.to_le_bytes());
    wave.extend(b"data");
    wave.extend((data.len() as u32).to_le_bytes());
    wave.extend(data);
    if data.len() & 1 != 0 {
        wave.push(0);
    }
    wave
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_reads_samples_including_partial_bucket_and_stereo_peaks() {
        let fixture = sample_wave(1, 2, 16, &[0, 0x80, 0xff, 0x7f, 0, 0, 0, 0x40]);
        let wave = Wave::decode(&fixture).unwrap();
        assert_eq!(wave.frames, 2);
        assert_eq!(wave.bins[0].low, -1.);
        assert!(wave.bins[0].high > 0.999);
        assert_eq!(wave.bins[1], Extent { low: 0., high: 0.5 });

        let mut payload = vec![128u8; BUCKETS * 2 + 1];
        *payload.last_mut().unwrap() = 0;
        let wave = Wave::decode(&sample_wave(1, 1, 8, &payload)).unwrap();
        assert_eq!(wave.bins.len(), BUCKETS);
        assert_eq!(wave.bins.last().unwrap().low, -1.);
        assert!(wave.memory() < 8192);
        assert_eq!(
            Wave::decode(&sample_wave(1, 1, 24, &[0, 0, 0xc0]))
                .unwrap()
                .bins[0]
                .low,
            -0.5
        );
        assert_eq!(
            Wave::decode(&sample_wave(3, 1, 32, &1.5f32.to_le_bytes()))
                .unwrap()
                .bins[0]
                .high,
            1.
        );
        assert!(Wave::decode(&sample_wave(3, 1, 64, &f64::NAN.to_le_bytes())).is_err());
    }

    #[test]
    fn waveform_rejects_truncated_unaligned_and_unknown_encodings() {
        let bytes = sample_wave(1, 1, 8, &[128, 0, 255]);
        for end in 0..bytes.len() {
            assert!(Wave::decode(&bytes[..end]).is_err(), "{end}");
        }
        assert!(Wave::decode(&sample_wave(1, 2, 16, &[0, 0])).is_err());
        assert!(Wave::decode(&sample_wave(6, 1, 8, &[128])).is_err());
        let mut mismatch = bytes;
        mismatch[32] = 2;
        assert!(Wave::decode(&mismatch).is_err());
    }
}
