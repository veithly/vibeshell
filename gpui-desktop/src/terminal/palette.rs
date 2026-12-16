use vt100::Color;

// Same tokens as settingsStore.ts and Terminal.tsx. Custom SGR true colors
// and indexed xterm colors >= 16 do not change when the theme changes.
#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub bg: u32,
    pub fg: u32,
    pub accent: u32,
    pub selection: u32,
    ansi: [u32; 16],
}

impl Palette {
    pub fn named(name: &str) -> Self {
        let [
            bg,
            selection,
            fg,
            dim,
            accent,
            red,
            green,
            yellow,
            magenta,
            cyan,
        ] = match name {
            "warm-ivory" => [
                0xf7f3ea, 0xded5c6, 0x181714, 0x746e64, 0x5d3fd3, 0xb52f3e, 0x18714a, 0x805200,
                0x743796, 0x087477,
            ],
            "ink-black" => [
                0x101319, 0x354052, 0xe9edf4, 0xbac7db, 0xa8bfff, 0xff8991, 0x8be59f, 0xe6c480,
                0xcea6ed, 0x8dcfdf,
            ],
            "violet-black" => [
                0x100d16, 0x282032, 0xf4efff, 0x958aa6, 0x9b72ff, 0xff7b86, 0x63d9a0, 0xe7b75f,
                0xd8a1f0, 0x55d6d8,
            ],
            "cyan-black" => [
                0x071112, 0x112729, 0xe9f8f7, 0x7b9998, 0x2dd4bf, 0xff7b86, 0x63d9a0, 0xe7b75f,
                0xd8a1f0, 0x55d6d8,
            ],
            _ => [
                0xf4f5f7, 0xd5dce8, 0x1c2535, 0x445369, 0x355ac5, 0xb52f3e, 0x187148, 0x805200,
                0x743796, 0x236b85,
            ],
        };
        let (black, white) = if matches!(name, "ink-black" | "violet-black" | "cyan-black") {
            (selection, fg)
        } else {
            (fg, dim)
        };
        Self {
            bg,
            fg,
            accent,
            selection,
            ansi: [
                black, red, green, yellow, accent, magenta, cyan, white, dim, red, green, yellow,
                accent, magenta, cyan, fg,
            ],
        }
    }

    pub fn foreground(self, color: Color, bold: bool) -> u32 {
        let color = match color {
            Color::Idx(i @ 0..=7) if bold => Color::Idx(i + 8),
            color => color,
        };
        self.resolve(color, self.fg)
    }

    pub fn resolve(self, color: Color, default: u32) -> u32 {
        match color {
            Color::Default => default,
            Color::Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
            Color::Idx(i @ 0..=15) => self.ansi[usize::from(i)],
            Color::Idx(i @ 16..=231) => {
                let v = i - 16;
                let channel = |c: u8| if c == 0 { 0 } else { 55 + c * 40 };
                u32::from_be_bytes([0, channel(v / 36), channel(v / 6 % 6), channel(v % 6)])
            }
            Color::Idx(i) => u32::from(8 + (i - 232) * 10) * 0x010101,
        }
    }
}

// Tauri asks xterm for a 4.5:1 foreground contrast floor. Use the same
// sRGB reference (the pane tint when transparent), never rewrite explicit
// backgrounds or disable the glass effect just to meet this floor.
pub(super) fn readable_foreground(foreground: u32, background: u32) -> u32 {
    let bg = luminance(background);
    let fg = luminance(foreground);
    let meets_floor = |luma: f64| (bg.max(luma) + 0.05) >= 4.5 * (bg.min(luma) + 0.05);
    if meets_floor(fg) {
        return foreground;
    }

    // Preserve the intended light/dark relationship where possible. At least
    // one of black or white meets 4.5:1 against every opaque sRGB color.
    let endpoint = if (fg < bg && meets_floor(0.0)) || !meets_floor(1.0) {
        0
    } else {
        255
    };
    let blend = |weight: u32| {
        let mix = |shift: u32| {
            let ch = (foreground >> shift) & 255;
            (ch * (255 - weight) + endpoint * weight + 127) / 255
        };
        (mix(16) << 16) | (mix(8) << 8) | mix(0)
    };
    let mut low = 1;
    let mut high = 255;
    while low < high {
        let mid = (low + high) / 2;
        if meets_floor(luminance(blend(mid))) {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    blend(high)
}

fn luminance(rgb: u32) -> f64 {
    fn linear(c: u32) -> f64 {
        let c = f64::from(c & 255) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * linear(rgb >> 16) + 0.7152 * linear(rgb >> 8) + 0.0722 * linear(rgb)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn low_contrast_is_corrected_in_both_appearance_modes() {
        for background in [0xf4f5f7, 0x101319, 0x777777, 0x123abc] {
            for foreground in [background, 0xa1a1a1, 0x222222, 0xabcdef] {
                let output = readable_foreground(foreground, background);
                let b = luminance(background);
                let f = luminance(output);
                assert!((b.max(f) + 0.05) / (b.min(f) + 0.05) >= 4.5);
            }
        }
        assert_eq!(readable_foreground(0, 0xffffff), 0);
        assert_eq!(readable_foreground(0xffffff, 0), 0xffffff);
    }

    #[test]
    fn bold_intensity_only_changes_basic_ansi_colors() {
        let p = Palette::named("ink-black");
        assert_ne!(
            p.foreground(Color::Idx(0), true),
            p.foreground(Color::Idx(0), false)
        );
        assert_eq!(
            p.foreground(Color::Idx(0), true),
            p.foreground(Color::Idx(8), false)
        );
        for color in [Color::Default, Color::Idx(42), Color::Rgb(5, 8, 13)] {
            assert_eq!(p.foreground(color, true), p.foreground(color, false));
        }
    }

    #[test]
    fn palette_preserves_xterm_cube_and_grayscale_endpoints() {
        for name in [
            "paper-white",
            "warm-ivory",
            "ink-black",
            "violet-black",
            "cyan-black",
        ] {
            let p = Palette::named(name);
            assert_ne!(p.bg, p.fg);
            assert_eq!(p.resolve(Color::Idx(4), 0), p.accent);
            assert_eq!(p.resolve(Color::Idx(16), 0), 0);
            assert_eq!(p.resolve(Color::Idx(196), 0), 0xff0000);
            assert_eq!(p.resolve(Color::Idx(231), 0), 0xffffff);
            assert_eq!(p.resolve(Color::Idx(232), 0), 0x080808);
            assert_eq!(p.resolve(Color::Idx(255), 0), 0xeeeeee);
        }
    }
}
