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
            windows_supports_blur(
                windows_version::OsVersion::current().build,
                windows_version::is_server(),
                std::env::var("GPUI_DISABLE_DIRECT_COMPOSITION")
                    .ok()
                    .as_deref(),
            )
        })
    }
    #[cfg(not(windows))]
    {
        cfg!(target_os = "macos")
    }
}

// With DirectComposition disabled GPUI uses DXGI_ALPHA_MODE_IGNORE, so
// a translucent mask would be drawn over the swapchain's clear color.
#[cfg(any(windows, test))]
fn windows_supports_blur(build: u32, server: bool, disable_composition: Option<&str>) -> bool {
    build >= 22621 && !server && !matches!(disable_composition, Some("true" | "1"))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::palette;

    #[test]
    fn windows_needs_a_modern_composited_desktop() {
        assert!(!windows_supports_blur(19045, false, None));
        assert!(!windows_supports_blur(26100, true, None));
        assert!(!windows_supports_blur(26100, false, Some("true")));
        assert!(!windows_supports_blur(26100, false, Some("1")));
        assert!(windows_supports_blur(22621, false, None));
        assert!(windows_supports_blur(26100, false, Some("0")));
    }

    #[test]
    fn independent_masks_follow_the_original_tints() {
        let mut prefs = Preferences::default();
        for name in ["paper-white", "ink-black"] {
            let p = palette(name);
            let m = Material::new(&prefs, true);
            assert_eq!(m.background(), WindowBackgroundAppearance::Blurred);
            assert_eq!(m.root(p).a, 0.);
            assert_eq!(m.panel(p).a, 0.12);
            assert!((m.chrome(p).a - 0.2432).abs() < 0.0001);
            assert_eq!(m.terminal(p).a, 0.6);
            // One readable floor whether or not the card contains a panel.
            let floor = m.floating(p, false, true).a;
            let composed = floor + (1. - floor) * m.panel(p).a;
            assert!((composed - m.floating(p, false, false).a).abs() < 0.0001);
            assert_eq!(m.floating(p, true, true).a, 1.);
        }
        let p = palette("ink-black");
        prefs.window_material_opacity = 1.;
        let m = Material::new(&prefs, true);
        assert_eq!(m.chrome(p).a, 1.);
        assert_eq!(m.terminal(p).a, 0.6);
        prefs.window_material_opacity = 0.;
        prefs.terminal_background_opacity = 1.;
        let m = Material::new(&prefs, true);
        assert_eq!(m.panel(p).a, 0.);
        assert_eq!(m.terminal(p).a, 1.);
        assert_eq!(m.floating(p, false, false).a, 0.7);
    }

    #[test]
    fn off_and_unsupported_are_solid_even_with_clear_masks() {
        let p = palette("paper-white");
        for (enabled, eligible) in [(false, true), (true, false)] {
            let prefs = Preferences {
                glass_enabled: enabled,
                window_material_opacity: 0.,
                terminal_background_opacity: 0.5,
                ..Default::default()
            };
            let m = Material::new(&prefs, eligible);
            assert_eq!(m.background(), WindowBackgroundAppearance::Opaque);
            assert_eq!(m.root(p), p.bg);
            assert_eq!(m.panel(p), p.bg);
            assert_eq!(m.chrome(p), p.bg_dark);
            assert_eq!(m.terminal(p), p.bg);
            assert_eq!(m.floating(p, false, false), p.bg);
        }
    }

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn both_window_kinds_keep_drag_affordances(cx: &mut gpui::TestAppContext) {
        // Exercise the actual options shared by main and detached windows;
        // the test platform does not simulate an OS backdrop.
        for enabled in [true, false, true] {
            cx.update(|cx| {
                cx.set_global(Preferences {
                    glass_enabled: enabled,
                    ..Default::default()
                });
                let options = crate::chrome::options(cx);
                let expected = if enabled && supported() {
                    WindowBackgroundAppearance::Blurred
                } else {
                    WindowBackgroundAppearance::Opaque
                };
                assert_eq!(options.window_background, expected);
                assert!(options.app_owns_titlebar_drag);
                assert!(options.titlebar.unwrap().appears_transparent);
            });
        }
    }
}
