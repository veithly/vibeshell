//! Native equivalents of src/stores/settingsStore.ts ThemeDefinition tokens.
use gpui::{Rgba, rgb};

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Rgba,
    pub bg_dark: Rgba,
    pub bg_hl: Rgba,
    pub fg: Rgba,
    pub fg_dark: Rgba,
    pub accent: Rgba,
    pub on_accent: Rgba,
    pub red: Rgba,
    pub green: Rgba,
    pub yellow: Rgba,
    pub magenta: Rgba,
    pub cyan: Rgba,
    pub orange: Rgba,
}
pub fn palette(name: &str) -> Palette {
    let [bg, bg_dark, bg_hl, fg, fg_dark, accent, on_accent, red, green, yellow, magenta, cyan, orange] = match name {
        "warm-ivory" => [0xf7f3ea, 0xeee8dd, 0xded5c6, 0x181714, 0x746e64, 0x5d3fd3, 0xffffff, 0xb52f3e, 0x18714a, 0x805200, 0x743796, 0x087477, 0x974117],
        "ink-black" => [0x101319, 0x202630, 0x354052, 0xe9edf4, 0xbac7db, 0xa8bfff, 0x101319, 0xff8991, 0x8be59f, 0xe6c480, 0xcea6ed, 0x8dcfdf, 0xff9c68],
        "violet-black" => [0x100d16, 0x09070d, 0x282032, 0xf4efff, 0x958aa6, 0x9b72ff, 0x100d16, 0xff7b86, 0x63d9a0, 0xe7b75f, 0xd8a1f0, 0x55d6d8, 0xff9c68],
        "cyan-black" => [0x071112, 0x04090a, 0x112729, 0xe9f8f7, 0x7b9998, 0x2dd4bf, 0x071112, 0xff7b86, 0x63d9a0, 0xe7b75f, 0xd8a1f0, 0x55d6d8, 0xff9c68],
        _ /* paper-white */ => [0xf4f5f7, 0xe8edf4, 0xd5dce8, 0x1c2535, 0x445369, 0x355ac5, 0xffffff, 0xb52f3e, 0x187148, 0x805200, 0x743796, 0x236b85, 0x974117],
    }.map(rgb);
    Palette {
        bg,
        bg_dark,
        bg_hl,
        fg,
        fg_dark,
        accent,
        on_accent,
        red,
        green,
        yellow,
        magenta,
        cyan,
        orange,
    }
}

// src/styles.css system controls and the neutral interface ink in useThemeSync.
// These are independent of syntax and ANSI accents.
pub const TRAFFIC_LIGHTS: [u32; 3] = [0xff5f57, 0xfebc2e, 0x28c840];

impl Palette {
    pub fn is_light(self) -> bool {
        self.bg.r > self.fg.r
    }

    pub fn ink(self) -> Rgba {
        rgb(if self.is_light() { 0x181818 } else { 0xf5f5f5 })
    }
}
