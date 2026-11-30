mod app_data;
mod capabilities;

mod native_glass;

#[cfg(target_os = "macos")]
pub(crate) use native_glass::update_macos_shape;
#[cfg(target_os = "windows")]
pub(crate) use native_glass::update_windows_shape;
pub(crate) use native_glass::{
    configure_native_glass, configure_native_glass_window, forget_window, NativeGlassStatus,
};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) use app_data::{copy_legacy_app_data, APP_BUNDLE_IDENTIFIER};
pub(crate) use app_data::{
    database_path, default_database_path, default_fingerprint_path, fingerprint_path,
};
pub use capabilities::{RuntimeCapabilities, RuntimePlatform};
