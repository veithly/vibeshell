//! One native backdrop per window. Never use subtree opacity: that would fade
//! text, cursor, input, icons and ANSI backgrounds along with the material.
use crate::{Workspace, terminal::Preferences, theme::Palette};
use gpui::{App, Context, Rgba, Window, WindowBackgroundAppearance};

/// This is eligibility, not a claim that a compositor drew the blur. GPUI
/// requests BehindWindow NSVisualEffectView / Win32 acrylic; system policy
/// (e.g. reduced transparency) still gets the final say. Other compositors
/// get a fully opaque backing, not an unblurred view of other applications.
pub fn supported() -> bool {
    #[cfg(windows)]
    {
        // GPUI 0.3 uses legacy ACCENT_ENABLE_ACRYLICBLURBEHIND. Avoid the
        // older Windows builds where that effect can stall live movement.
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(|| {
            windows_version::OsVersion::current().build >= 22621 && !windows_version::is_server()
        })
    }
    #[cfg(not(windows))]
    {
        cfg!(target_os = "macos")
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Material {
    native: bool,
    tint: f32,
    terminal: f32,
}

impl Material {
    fn new(prefs: &Preferences, eligible: bool) -> Self {
        let native = eligible && prefs.glass_enabled;
        let mask = |value: f32, min: f32| {
            if native && value.is_finite() {
                value.clamp(min, 1.)
            } else {
                1.
            }
        };
        Self {
            native,
            tint: mask(prefs.window_material_opacity, 0.),
            terminal: mask(prefs.terminal_background_opacity, 0.5),
        }
    }

    pub fn background(self) -> WindowBackgroundAppearance {
        if self.native {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Opaque
        }
    }

    // As in src/glass.css: a clear app-shell and independent masks, so
    // setting the titlebar to 100% does not cover the terminal's own mask.
    pub fn root(self, p: Palette) -> Rgba {
        p.bg.alpha(if self.native { 0. } else { 1. })
    }

    pub fn panel(self, p: Palette) -> Rgba {
        p.bg.alpha(self.tint)
    }

    pub fn terminal(self, p: Palette) -> Rgba {
        p.bg.alpha(self.terminal)
    }

    pub fn chrome(self, p: Palette) -> Rgba {
        if !self.native {
            return p.bg_dark;
        }
        // Premultiplied color-mix(glass-tint 86%, bg-dark).
        let alpha = 0.14 + 0.86 * self.tint;
        p.bg.blend(p.bg_dark.alpha(0.14 / alpha)).alpha(alpha)
    }

    pub fn floating(self, p: Palette, over_session: bool, contains_panel: bool) -> Rgba {
        // GPUI's native effect blurs *behind the OS window*, not between
        // sibling views. Do not leak terminal glyphs through an open dialog.
        if over_session || !self.native {
            p.bg
        } else if contains_panel {
            // The child panel already contributes the variable tint.
            p.bg.alpha(0.70)
        } else {
            p.bg.alpha(0.70 + 0.30 * self.tint)
        }
    }
}

pub fn current(cx: &App) -> Material {
    // Standalone panel tests can run without the desktop's globals.
    match cx.try_global::<Preferences>() {
        Some(prefs) => Material::new(prefs, supported()),
        None => Material::new(&Preferences::default(), false),
    }
}

/// Workspace::new runs for both the original and every detached window.
/// Start with the same choice as chrome::options; tint-only changes should
/// never reinstall the native view, interrupt a drag, or recreate a PTY.
pub fn observe(window: &Window, cx: &mut Context<Workspace>) {
    let mut previous = current(cx);
    cx.observe_global_in::<Preferences>(window, move |_, window, cx| {
        let next = current(cx);
        if next.background() != previous.background() {
            window.set_background_appearance(next.background());
        }
        if next != previous {
            previous = next;
            cx.notify();
        }
    })
    .detach();
}
