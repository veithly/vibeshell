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
    /// DWM owns the entire outer shape. Do not apply a second CSS/GDI mask.
    pub native_corners: bool,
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
        native_corners: false,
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
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DwmExtendFrameIntoClientArea, DwmGetWindowAttribute, DwmIsCompositionEnabled,
                DwmSetWindowAttribute, DWMNCRP_ENABLED, DWMSBT_TRANSIENTWINDOW, DWMWA_BORDER_COLOR,
                DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY, DWMWA_SYSTEMBACKDROP_TYPE,
                DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
            },
            Gdi::{
                CreateRectRgn, CreateRoundRectRgn, DeleteObject, EqualRgn, FillRect, GetDC,
                GetStockObject, GetWindowRgn, ReleaseDC, SetWindowRgn, BLACK_BRUSH, HDC,
            },
        },
        UI::{
            Controls::MARGINS,
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                GetClientRect, GetWindowLongW, GetWindowRect, IsIconic, IsZoomed, SetWindowLongW,
                SetWindowPos, GWL_STYLE, STYLESTRUCT, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
                SWP_NOSIZE, SWP_NOZORDER, WM_ERASEBKGND, WM_NCACTIVATE, WM_NCDESTROY, WM_NCPAINT,
                WM_STYLECHANGING, WS_CAPTION,
            },
        },
    };

    const FRAME_SUBCLASS_ID: usize = 0x5649_4245;

    #[link(name = "vibeshell_windows_backdrop", kind = "static")]
    #[link(name = "d3d11")]
    #[link(name = "dxgi")]
    #[link(name = "dcomp")]
    #[link(name = "dwmapi")]
    #[link(name = "comctl32")]
    #[link(name = "advapi32")]
    extern "C" {
        fn vibeshell_attach_live_backdrop(hwnd: HWND) -> i32;
    }

    fn frameless_style(style: u32) -> u32 {
        // Preserve thick-frame resize, system menu, minimize and maximize.
        style & !WS_CAPTION
    }

    unsafe fn clear_compositor_surface(hwnd: HWND, dc: HDC) -> bool {
        // DWM glass needs zero-alpha pixels in the host's backing surface.
        // GDI's BLACK_BRUSH provides them; an ordinary system-window brush
        // leaves an opaque square frame underneath the transparent WebView.
        // This runs on the window's DPI-aware UI thread (physical pixels).
        let mut rect: RECT = std::mem::zeroed();
        !dc.is_null()
            && GetClientRect(hwnd, &mut rect) != 0
            && FillRect(dc, &rect, GetStockObject(BLACK_BRUSH)) != 0
    }

    unsafe extern "system" fn frame_subclass(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        if message == WM_ERASEBKGND && clear_compositor_surface(hwnd, wparam as HDC) {
            return 1;
        }
        if message == WM_NCPAINT {
            return 0;
        }
        if message == WM_NCACTIVATE {
            // Keep Tao's focus bookkeeping, but do not let DefWindowProc
            // paint a native caption through the custom transparent one.
            return DefSubclassProc(hwnd, message, wparam, -1);
        }
        if message == WM_STYLECHANGING && wparam == GWL_STYLE as isize as usize && lparam != 0 {
            // Windows owns this STYLESTRUCT for the duration of this message.
            // Tao rebuilds its style on show/maximize/fullscreen; otherwise it
            // reinstates WS_CAPTION and DWM draws native buttons through our
            // transparent custom titlebar (or paints a second square frame).
            let styles = &mut *(lparam as *mut STYLESTRUCT);
            styles.styleNew = frameless_style(styles.styleNew);
        }
        if message == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(frame_subclass), FRAME_SUBCLASS_ID);
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }

    fn configure_custom_frame(hwnd: HWND) -> bool {
        unsafe {
            if SetWindowSubclass(hwnd, Some(frame_subclass), FRAME_SUBCLASS_ID, 0) == 0 {
                return false;
            }
            let current = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let next = frameless_style(current);
            if current != next {
                SetWindowLongW(hwnd, GWL_STYLE, next as i32);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
                );
            }
            // Changing styles does not erase pixels painted at creation.
            // Clear the full backing surface once, before revealing it.
            let dc = GetDC(hwnd);
            let _ = clear_compositor_surface(hwnd, dc);
            if !dc.is_null() {
                ReleaseDC(hwnd, dc);
            }
            GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CAPTION == 0
        }
    }

    fn set_attribute<T>(hwnd: HWND, attribute: u32, value: &T) -> bool {
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute,
                (value as *const T).cast(),
                size_of::<T>() as u32,
            ) >= 0
        }
    }

    // Native rounding and a GDI window region are mutually exclusive. Query
    // the actual DWM capability instead of guessing from an OS/user-agent name.
    fn has_native_corners(hwnd: HWND) -> bool {
        let mut preference = 0i32;
        unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&mut preference as *mut i32).cast(),
                size_of::<i32>() as u32,
            ) >= 0
        }
    }

    fn prepare_frame(hwnd: HWND) -> bool {
        // Extend the material across the full client area. The caption is
        // suppressed separately, so enabling non-client composition cannot
        // paint native buttons behind the app's transparent toolbar.
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let enabled = set_attribute(hwnd, DWMWA_NCRENDERING_POLICY as u32, &DWMNCRP_ENABLED);
        let extended = unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) >= 0 };
        let _ = set_attribute(hwnd, DWMWA_BORDER_COLOR as u32, &DWMWA_COLOR_NONE);
        enabled && extended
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
        if !window.is_decorated().unwrap_or(true) && !configure_custom_frame(hwnd) {
            log::warn!("[Glass] Could not suppress the native caption for the custom titlebar");
        }
        let native_corners = has_native_corners(hwnd)
            && set_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &DWMWCP_ROUND);
        if native_corners {
            // Also remove a region left by an older configuration. Never
            // recreate it from resize events: it disables DWM's native shape.
            unsafe {
                SetWindowRgn(hwnd, null_mut(), 1);
            }
        }
        let mut composition = 0;
        let composited =
            unsafe { DwmIsCompositionEnabled(&mut composition) >= 0 && composition != 0 };
        // Prefer the documented Desktop Acrylic on Windows 11 22H2+.
        // Legacy acrylic stalls dragging on older Windows; use blur there.
        let system_glass = composited
            && prepare_frame(hwnd)
            && (set_attribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE as u32,
                &DWMSBT_TRANSIENTWINDOW,
            ) || window_vibrancy::apply_blur(window, Some((127, 127, 127, 24))).is_ok());
        // Some Windows 11 compositors accept Acrylic but only draw its solid
        // policy/tint fallback. Keep that as a safe backing, and place a live
        // GPU blur below the WebView. The native host owns its own lifetime,
        // DPI, accessibility/power fallback and device-loss recovery.
        let backdrop_result = if composited {
            unsafe { vibeshell_attach_live_backdrop(hwnd) }
        } else {
            -1
        };
        let live_backdrop = backdrop_result == 0;
        if live_backdrop {
            log::info!("[Glass] Live GPU backdrop attached to {}", window.label());
        } else {
            log::info!("[Glass] Live GPU backdrop unavailable ({backdrop_result:#010x}); retaining system material");
        }
        let native_glass = live_backdrop || system_glass;
        let rounded_window = native_corners
            || clip(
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
            native_corners,
        }
    }

    pub(crate) fn update_windows_shape(window: &tauri::Window) {
        if let Ok(handle) = window.hwnd() {
            // DWM owns modern Windows maximize, snap, resize and DPI changes.
            // Repeated SetWindowRgn here used to invalidate the compositor
            // during every resize and made glass/rounded edges disagree.
            if has_native_corners(handle.0 as HWND) {
                return;
            }
            let _ = clip(
                handle.0 as HWND,
                window.scale_factor().unwrap_or(1.0),
                window.is_fullscreen().unwrap_or(false),
            );
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
        };

        #[test]
        fn custom_frame_preserves_native_resize_and_window_controls() {
            let controls = WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
            assert_eq!(frameless_style(controls | WS_CAPTION), controls);
            assert_eq!(frameless_style(controls), controls);
            assert_eq!(
                frameless_style(frameless_style(controls | WS_CAPTION)),
                controls
            );
        }

        #[test]
        fn live_backdrop_rejects_a_missing_window_without_touching_the_desktop() {
            assert_eq!(
                unsafe { vibeshell_attach_live_backdrop(std::ptr::null_mut()) },
                0x80070057_u32 as i32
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
