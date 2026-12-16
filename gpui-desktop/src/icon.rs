//! Small monochrome path icons, sized in logical pixels like the web shell.
use gpui::{Styled, Svg, px, svg};

pub fn icon(path: &'static str, size: f32, color: gpui::Rgba) -> Svg {
    let data = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="none" stroke="black" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" d="{path}"/></svg>"#
    );
    svg().data(data.as_bytes()).size(px(size)).text_color(color)
}

pub const ADD: &str = "M12 4v16M4 12h16";
pub const CLOSE: &str = "M5 5l14 14M5 19L19 5";
pub const SCREEN: &str = "M3 4h18v13H3zM12 17v3M8 20h8";
pub const SERVER: &str = "M3 3h18v7H3zM3 14h18v7H3zM6 6.5h1M6 17.5h1";
pub const SETTINGS: &str =
    "M4 6h5M14 6h6M4 12h10M19 12h1M4 18h2M11 18h9M9 4h5v4H9zM14 10h5v4h-5zM6 16h5v4H6z";
pub const PLUGINS: &str =
    "M4 5h5a3 3 0 1 1 6 0h4v5a3 3 0 1 1 0 6v4h-5a3 3 0 1 0-6 0H4v-5a3 3 0 1 0 0-6z";
pub const DOCUMENT: &str = "M5 3h9l5 5v13H5zM14 3v5h5M9 12h6M9 16h5";
pub const RECORDINGS: &str =
    "M21 12a9 9 0 1 1-18 0a9 9 0 0 1 18 0M16 12a4 4 0 1 1-8 0a4 4 0 0 1 8 0";
pub const TUNNELS: &str = "M3 7h18l-4-4M21 17H3l4 4";
pub const FILES: &str = "M3 19V5h7l2 3h8v4M3 19h16l3-7H7z";
pub const OUT: &str = "M14 4h6v6M20 4L10 14M10 5H4v15h15v-6";
pub const BACK: &str = "M3 12h17M3 12l7-7M3 12l7 7";
pub const SNIPPETS: &str = "M3 4h18v16H3zM7 9l3 3-3 3M13 15h4";
pub const SEARCH: &str = "M17 10a7 7 0 1 1-14 0a7 7 0 1 1 14 0M15 15l6 6";
pub const GRID: &str = "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z";
pub const LIST: &str = "M3 5h1M3 12h1M3 19h1M8 5h13M8 12h13M8 19h13";
pub const AGENT: &str = "M12 2l8 3v6c0 5-4 9-8 11-4-2-8-6-8-11V5zM8 12l3 3 5-6";
