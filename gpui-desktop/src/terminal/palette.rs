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

#[cfg(test)]
mod tests {
    use super::*;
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
