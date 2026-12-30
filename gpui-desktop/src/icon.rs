//! Small monochrome path icons, sized in logical pixels like the web shell.
use gpui::{Styled, Svg, px, svg};

pub fn icon(path: &'static str, size: f32, color: gpui::Rgba) -> Svg {
    stroke(path, size, color, 2.)
}

pub fn stroke(path: &'static str, size: f32, color: gpui::Rgba, weight: f32) -> Svg {
    let data = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="none" stroke="black" stroke-width="{weight}" stroke-linecap="round" stroke-linejoin="round" d="{path}"/></svg>"#
    );
    svg().data(data.as_bytes()).size(px(size)).text_color(color)
}

pub const CHEVRON_DOWN: &str = "M6 9l6 6 6-6";
pub const CHECK: &str = "M20 6 9 17l-5-5";
pub const PANEL_TOP: &str = "M5 3h14q2 0 2 2v14q0 2-2 2H5q-2 0-2-2V5q0-2 2-2M3 9h18";
pub const ADD: &str = "M12 5v14M5 12h14";
pub const CLOSE: &str = "M6 6l12 12M6 18L18 6";
// Session-tab status icons mirror the Tauri tab strip's semantic indicators:
// Wi-Fi for a connected SSH session, a monitor for a connected local shell,
// the angle-bracket glyph for a coding-agent shell, and a circled alert for
// a failed session. Keep these as named paths rather than reusing the
// generic status dot so the native tab rail carries the same information at a
// glance and remains accessible when color is unavailable.
pub const WIFI: &str =
    "M5 12.55a11 11 0 0 1 14.08 0M1.42 9a16 16 0 0 1 21.16 0M8.53 16.11a6 6 0 0 1 6.95 0M12 20h.01";
pub const MONITOR: &str =
    "M4 3h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2M12 17v4M8 21h8";
pub const WARNING: &str =
    "M10.3 3.9a2 2 0 0 1 3.4 0l8.1 14a2 2 0 0 1-1.7 3H3.9a2 2 0 0 1-1.7-3zM12 9v4M12 17h.01";
pub const ALERT_CIRCLE: &str = "M12 8v4M12 16h.01M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0";
pub const SERVER: &str = "M4 2h16q2 0 2 2v3q0 2-2 2H4q-2 0-2-2V4q0-2 2-2M4 15h16q2 0 2 2v3q0 2-2 2H4q-2 0-2-2v-3q0-2 2-2M6 5.5h.01M6 18.5h.01";
pub const PLUGINS: &str =
    "M4 5h5a3 3 0 1 1 6 0h4v5a3 3 0 1 1 0 6v4h-5a3 3 0 1 0-6 0H4v-5a3 3 0 1 0 0-6z";
pub const DOCUMENT: &str = "M6 2h8l6 6v12a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2M14 2v5a1 1 0 0 0 1 1h5M8 9h2M8 13h8M8 17h8";
pub const RECORDINGS: &str =
    "M21 12a9 9 0 1 1-18 0a9 9 0 0 1 18 0M16 12a4 4 0 1 1-8 0a4 4 0 0 1 8 0";
pub const CONTAINERS: &str = "M12 2l9 5v10l-9 5-9-5V7zM3 7l9 5 9-5M12 12v10M7.5 4.5l9 5";
pub const TUNNELS: &str = "M3 7h17l-4-4M20 7l-4 4M21 17H4l4-4M4 17l4 4";
pub const FILES: &str = "M2 19V6a2 2 0 0 1 2-2h4l3 3h7a2 2 0 0 1 2 2v2M2 18l3-6q.5-1 2-1h14q2 0 1 2l-2.5 6q-.5 1-2 1H4q-2 0-2-2";
pub const OUT: &str =
    "M15 3h6v6M21 3L10 14M10 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-5";
pub const SEARCH: &str = "M17 10a7 7 0 1 1-14 0a7 7 0 1 1 14 0M15 15l6 6";
pub const GRID: &str = "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z";
pub const LIST: &str = "M3 5h1M3 12h1M3 19h1M8 5h13M8 12h13M8 19h13";
pub const CODE: &str = "M7 6l-5 6 5 6M17 6l5 6-5 6M14 3l-4 18";
pub const AGENT: &str = "M12 2l8 3v6c0 5-4 9-8 11-4-2-8-6-8-11V5zM8 12l3 3 5-6";

// Workspace controls in a 24-unit view box.
pub const HISTORY: &str = "M3 3v6h6M3 9a9 9 0 1 1 0 6M12 7v5l4 2";
pub const PERFORMANCE: &str = "M2 12h4q1 0 1.5-1.5L10 2l4 20 2.5-8.5q.5-1.5 1.5-1.5h4";
pub const MORE: &str = "M5 12a1 1 0 1 0-2 0 1 1 0 1 0 2 0M13 12a1 1 0 1 0-2 0 1 1 0 1 0 2 0M21 12a1 1 0 1 0-2 0 1 1 0 1 0 2 0";
pub const MINIMIZE: &str = "M5 12h14";
pub const MAXIMIZE: &str = "M3 14v7h7M3 21l7-7M14 3h7v7M21 3l-7 7";
pub const RESTORE: &str = "M3 14h7v7M3 21l7-7M14 3v7h7M21 3l-7 7";
pub const RETURN: &str = "M17 7 7 17M7 7v10h10";
pub const RECONNECT: &str = "M3 12a9 9 0 0 1 16-6l2 3m0-6v6h-6M21 12a9 9 0 0 1-16 6l-2-3m0 6v-6h6";
pub const LOADING: &str = "M21 12a9 9 0 1 1-9-9";
pub const STORE: &str = "M4 10v11h16V10M2 8l3-5h14l3 5a3 3 0 0 1-5 2 4 4 0 0 1-5 0 4 4 0 0 1-5 0 3 3 0 0 1-5-2M10 21v-6h4v6";
pub const SNIPPETS: &str = "M4 5l7 7-7 7M12 19h8";
pub const BLOCKS: &str = "M3 8h7v7H3zM3 15h7v7H3zM10 15h7v7h-7zM14 3h7v7h-7z";
pub const CHANGES: &str =
    "M6 2h8l6 6v12a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2M9 10h6M12 7v6M9 16h6";
pub const SETTINGS: &str = "M10 2h4l1 3 2 1 3-.5 2 3.5-2 2v2l2 2-2 3.5-3-.5-2 1-1 3h-4l-1-3-2-1-3 .5L2 15l2-2v-2L2 9l2-3.5 3 .5 2-1zM15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0";

pub const CIRCLE: &str = "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0";
const DRIVE: &str = "M2 12L5 4h14l3 8M4 12h16a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-4a2 2 0 0 1 2-2M6 16h.01M10 16h.01";
const DATABASE: &str =
    "M3 5a9 3 0 1 0 18 0 9 3 0 1 0-18 0M3 5v14a9 3 0 0 0 18 0V5M3 12a9 3 0 0 0 18 0";
const PLUG: &str = "M9 2v5m6-5v5M5 7h14M6 7v5a6 6 0 0 0 12 0V7M12 18v4";

// The built-in identity wins over a legacy manifest icon. Imported plugins
// can select known glyphs by name, never supply executable SVG.
pub fn plugin(id: &str, icon: &str) -> &'static str {
    let name = match id {
        "cron-scheduler" => "calendar-clock",
        "database-inspector" => "database",
        "disk-usage" => "hard-drive",
        "docker-containers" => "container",
        "git-workspace" => "git-branch",
        "kubernetes-pods" => "boxes",
        "network-inspector" => "network",
        "process-explorer" => "cpu",
        "redis-inspector" => "database-zap",
        "server-performance" => "activity",
        "system-logs" => "scroll-text",
        "systemd-services" => "cog",
        _ => icon,
    };
    match name {
        "activity" => PERFORMANCE,
        "box" => CONTAINERS,
        "boxes" => {
            "M12 2l5 3v5l5 3v6l-5 3-5-3-5 3-5-3v-6l5-3V5zM7 5l5 3 5-3m-5 3v5m-5-3 5 3 5-3M2 13l5 3 5-3 5 3 5-3M7 16v6m10-6v6m-5-9v6"
        }
        "calendar-clock" => {
            "M20 10V5H4v16h6M8 3v4m8-4v4M4 10h16M17 12a5 5 0 1 0 0 10 5 5 0 1 0 0-10m0 2v3l2 1"
        }
        "clock" => "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M12 6v6l4 2",
        "container" => "M2 8l13-5 7 3v10L9 21l-7-3zM2 8l7 3 13-5M9 11v10m4-8v3m5-5v3",
        "cog" => {
            "M12 4a8 8 0 1 1 0 16 8 8 0 0 1 0-16M12 2v7m0 6v7M2 12h7m6 0h7M5 5l5 5m4 4 5 5M5 19l5-5m4-4 5-5M15 12a3 3 0 1 0-6 0 3 3 0 1 0 6 0"
        }
        "cpu" => "M5 5h14v14H5zM9 9h6v6H9zM9 2v3m6-3v3M9 19v3m6-3v3M2 9h3m-3 6h3m14-6h3m-3 6h3",
        "database" => DATABASE,
        "database-zap" | "redis" => {
            "M3 5a9 3 0 1 0 18 0 9 3 0 1 0-18 0M3 5v14a9 3 0 0 0 8 3M21 5v5M3 12a9 3 0 0 0 8 3M18 12l-4 5h7l-4 5"
        }
        "file-text" => DOCUMENT,
        "git-branch" => {
            "M6 3v12m3 3a3 3 0 1 0-6 0 3 3 0 1 0 6 0M18 9a3 3 0 1 0 0-6 3 3 0 1 0 0 6 9 9 0 0 1-9 9"
        }
        "hard-drive" => DRIVE,
        "network" => "M9 2h6v6H9zM2 16h6v6H2zM16 16h6v6h-6zM12 8v4M5 16v-4h14v4",
        "settings" => SETTINGS,
        "scroll-text" => {
            "M2 7V5a2 2 0 0 1 4 0v14a2 2 0 0 0 4 0v-2h12v2a2 2 0 0 1-2 2H8M4 3h12a2 2 0 0 1 2 2v12M10 8h4m-4 4h4"
        }
        "workflow" => "M3 3h7v7H3zM14 14h7v7h-7zM6 10v5q0 3 3 3h5",
        "wrench" => "M21 7l-4 4-4-4 4-4a6 6 0 0 0-8 8l-6 6a3 3 0 0 0 4 4l6-6a6 6 0 0 0 8-8Z",
        _ => PLUG,
    }
}

pub const BOT: &str =
    "M12 8V4H8M4 10q0-2 2-2h12q2 0 2 2v8q0 2-2 2H6q-2 0-2-2zM2 14h2m16 0h2M9 13v2m6-2v2";
pub const PENCIL: &str = "M3 17 16 4a2.8 2.8 0 1 1 4 4L7 21l-5 1zM14 6l4 4";
pub const TRASH: &str = "M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15M10 10v7m4-7v7";
pub const PLAY: &str = "M6 4v16l14-8z";
