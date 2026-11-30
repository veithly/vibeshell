//! Native window materials are capabilities, not OS-name guesses. When a
//! compositor cannot supply a material, the WebView uses its own glass UI.
use serde::Serialize;
use std::{collections::HashMap, sync::Mutex};
use tauri::Manager;

#[cfg(any(target_os = "macos", target_os = "windows"))]
const WINDOW_CORNER_RADIUS: f64 = 14.0;

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NativeGlassStatus {
    pub native_glass: bool,
    pub rounded_window: bool,
}

#[derive(Default)]
struct GlassRegistry(Mutex<HashMap<String, NativeGlassStatus>>);

pub(crate) fn configure_native_glass(app: &tauri::App) {
    app.manage(GlassRegistry::default());
    if let Some(window) = app.get_webview_window("main") {
        configure_native_glass_window(&window);
    }
}

/// Called on the UI thread. Cache by native window label so React remounts,
/// reloads and detached-window handoff cannot stack native effect views.
pub(crate) fn configure_native_glass_window(window: &tauri::WebviewWindow) -> NativeGlassStatus {
    let registry = window.state::<GlassRegistry>();
    let mut statuses = registry.0.lock().unwrap_or_else(|error| error.into_inner());
    *statuses
        .entry(window.label().to_owned())
        .or_insert_with(|| configure(window))
}

pub(crate) fn forget_window(window: &tauri::Window) {
    if let Some(registry) = window.try_state::<GlassRegistry>() {
        if let Ok(mut statuses) = registry.0.lock() {
            statuses.remove(window.label());
        }
    }
}

#[cfg(target_os = "macos")]
fn configure(window: &tauri::WebviewWindow) -> NativeGlassStatus {
    use window_vibrancy::{
        LiquidGlassOptions, NSGlassEffectViewStyle, NSVisualEffectMaterial, NSVisualEffectState,
    };

    let native_glass = match window_vibrancy::apply_liquid_glass(
        window,
        LiquidGlassOptions::new(NSGlassEffectViewStyle::Regular)
            .radius(WINDOW_CORNER_RADIUS)
            .opaque(false),
    ) {
        Ok(()) => {
            // Tauri's configured sidebar effect is a separate native view.
            // Remove it only after the replacement has been installed.
            if let Err(error) = window_vibrancy::clear_vibrancy(window) {
                log::warn!("[Glass] Could not clear the legacy sidebar: {error}");
            }
            true
        }
        Err(error) => {
            log::info!("[Glass] Liquid Glass unavailable, using vibrancy: {error}");
            match window_vibrancy::clear_vibrancy(window) {
                Ok(_) => window_vibrancy::apply_vibrancy(
                    window,
                    NSVisualEffectMaterial::Sidebar,
                    Some(NSVisualEffectState::Active),
                    Some(WINDOW_CORNER_RADIUS),
                )
                .is_ok(),
                Err(error) => {
                    log::warn!("[Glass] Could not configure legacy vibrancy: {error}");
                    false
                }
            }
        }
    };
    let rounded_window = window.ns_window().ok().is_some_and(macos_shape::clip);
    NativeGlassStatus {
        native_glass,
        rounded_window,
    }
}

#[cfg(target_os = "macos")]
mod macos_shape {
    use super::WINDOW_CORNER_RADIUS;
    use objc2::{msg_send, runtime::NSObjectProtocol, sel, MainThreadMarker};
    use objc2_app_kit::{NSColor, NSView, NSWindow, NSWindowStyleMask};
    use objc2_quartz_core::CATransaction;
    use std::ffi::c_void;

    /// Clip the real AppKit backing tree, not just the WKWebView's CSS.
    /// In recent AppKit releases the material view can have a rectangular
    /// backing outside its nominal rounded glass shape. Mask its enclosing
    /// frame and content together, without a second border or shadow.
    pub(super) fn clip(handle: *mut c_void) -> bool {
        if MainThreadMarker::new().is_none() || handle.is_null() {
            return false;
        }
        // The Tauri window owns this NSWindow for the duration of this call.
        let window = unsafe { &*handle.cast::<NSWindow>() };
        let Some(content) = window.contentView() else {
            return false;
        };
        let fullscreen = window.styleMask().contains(NSWindowStyleMask::FullScreen);
        let radius = if fullscreen {
            0.0
        } else {
            WINDOW_CORNER_RADIUS
        };
        // Do not animate masks during resize or fullscreen transitions.
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(false);
        // The immediate superview is the native frame around the content;
        // never modify unrelated views elsewhere in the app.
        let frame_clipped = unsafe { content.superview() }.is_none_or(|frame| mask(&frame, radius));
        let clipped = mask(&content, radius) && frame_clipped;
        // The material is a direct child installed by window-vibrancy.
        // Guard the selector for older systems. Both native effect classes
        // expose the radius setter used by window-vibrancy itself.
        for view in content.subviews().iter() {
            if view.respondsToSelector(sel!(setCornerRadius:)) {
                let (): () = unsafe { msg_send![&*view, setCornerRadius: radius] };
            }
        }
        CATransaction::commit();
        clipped
    }

    fn mask(view: &NSView, radius: f64) -> bool {
        if view.layer().is_none() {
            view.setWantsLayer(true);
        }
        let Some(layer) = view.layer() else {
            return false;
        };
        layer.setOpaque(false);
        layer.setBorderWidth(0.0);
        layer.setCornerRadius(radius);
        layer.setMasksToBounds(true);
        true
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn update_macos_shape(window: &tauri::Window) {
    if let Ok(handle) = window.ns_window() {
        macos_shape::clip(handle);
    }
}

#[cfg(target_os = "windows")]
mod windows_glass {
    use super::NativeGlassStatus;
    use std::{mem::size_of, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::{HWND, RECT},
        Graphics::{
            Dwm::{
                DwmIsCompositionEnabled, DwmSetWindowAttribute, DWMWA_BORDER_COLOR,
                DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
            },
            Gdi::{
                CreateRectRgn, CreateRoundRectRgn, DeleteObject, EqualRgn, GetWindowRgn,
                SetWindowRgn,
            },
        },
        UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsZoomed},
    };

    // Windows 11 DWM draws a border for some frameless windows even when
    // decorations are disabled. Suppress it, and clip the actual HWND (not
    // just its WebView) so older Windows and custom corners agree as well.
    fn suppress_frame(hwnd: HWND) {
        unsafe {
            let none = DWMWA_COLOR_NONE;
            let round = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR as u32,
                (&none as *const u32).cast(),
                size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&round as *const i32).cast(),
                size_of::<i32>() as u32,
            );
        }
    }

    fn clip(hwnd: HWND, scale: f64, fullscreen: bool) -> bool {
        unsafe {
            if IsIconic(hwnd) != 0 {
                return true;
            }
            let existing = CreateRectRgn(0, 0, 0, 0);
            if existing.is_null() {
                return false;
            }
            let has_region = GetWindowRgn(hwnd, existing) != 0;
            if fullscreen || IsZoomed(hwnd) != 0 {
                DeleteObject(existing);
                return !has_region || SetWindowRgn(hwnd, null_mut(), 1) != 0;
            }
            let mut rect: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut rect) == 0 {
                DeleteObject(existing);
                return false;
            }
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            if width <= 0 || height <= 0 {
                DeleteObject(existing);
                return false;
            }
            let diameter = ((super::WINDOW_CORNER_RADIUS * 2.0 * scale).round() as i32)
                .clamp(2, width.min(height).max(2));
            // Region coordinates are in physical pixels, unlike CSS radii.
            let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, diameter, diameter);
            if region.is_null() {
                DeleteObject(existing);
                return false;
            }
            let unchanged = has_region && EqualRgn(existing, region) != 0;
            DeleteObject(existing);
            if unchanged {
                DeleteObject(region);
                return true;
            }
            // On success the OS owns the region; on failure we still own it.
            if SetWindowRgn(hwnd, region, 1) != 0 {
                true
            } else {
                DeleteObject(region);
                false
            }
        }
    }

    pub(super) fn configure(window: &tauri::WebviewWindow) -> NativeGlassStatus {
        let Ok(handle) = window.hwnd() else {
            return NativeGlassStatus::default();
        };
        let hwnd = handle.0 as HWND;
        suppress_frame(hwnd);
        let mut composition = 0;
        let composited =
            unsafe { DwmIsCompositionEnabled(&mut composition) >= 0 && composition != 0 };
        // window-vibrancy 0.8 uses Desktop Acrylic (the documented DWM
        // transient backdrop) on Windows 11 22H2+, and legacy acrylic on 10.
        // Blur is the fallback for a system that rejects acrylic.
        let native_glass = composited
            && (window_vibrancy::apply_acrylic(window, Some((127, 127, 127, 24))).is_ok()
                || window_vibrancy::apply_blur(window, Some((127, 127, 127, 24))).is_ok());
        let rounded_window = clip(
            hwnd,
            window.scale_factor().unwrap_or(1.0),
            window.is_fullscreen().unwrap_or(false),
        );
        if !native_glass {
            log::warn!("[Glass] Windows compositor material unavailable; using in-app glass");
        }
        NativeGlassStatus {
            native_glass,
            rounded_window,
        }
    }

    pub(crate) fn update_windows_shape(window: &tauri::Window) {
        if let Ok(handle) = window.hwnd() {
            let _ = clip(
                handle.0 as HWND,
                window.scale_factor().unwrap_or(1.0),
                window.is_fullscreen().unwrap_or(false),
            );
        }
    }
}

#[cfg(target_os = "windows")]
use windows_glass::configure;
#[cfg(target_os = "windows")]
pub(crate) use windows_glass::update_windows_shape;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn configure(_window: &tauri::WebviewWindow) -> NativeGlassStatus {
    // Linux compositor blur is desktop-specific; mobile apps cannot sample
    // other apps. Never turn an unsupported webview into a transparent hole.
    NativeGlassStatus::default()
}
