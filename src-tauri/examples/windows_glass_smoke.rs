//! Windows-only interactive smoke test, without the production database,
//! sessions, IPC server or single-instance plugin. Start Vite on port 5179,
//! then `cargo run -p vibeshell-desktop --example windows_glass_smoke`.
#[cfg(target_os = "windows")]
#[allow(dead_code)]
#[path = "../src/platform/native_glass.rs"]
mod native_glass;

#[cfg(target_os = "windows")]
fn main() {
    use tauri::Manager;

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let mut context = tauri::generate_context!();
    let config = context.config_mut();
    config.identifier = "com.vibeshell.glass-smoke".into();
    config.app.windows.clear();
    tauri::Builder::default()
        .on_page_load(|window, _| {
            if window.label() == "main" || window.label() == "detach-qa" {
                let Some(status) = window.try_state::<native_glass::NativeGlassStatus>() else { return; };
                let json = serde_json::to_string(&*status).unwrap();
                let _ = window.eval(&format!(
                    "window.__GLASS_STATUS__={json}; for(const [k,v] of Object.entries(window.__GLASS_STATUS__)) document.documentElement.dataset[k]=String(v);"
                ));
            }
        })
        .on_window_event(|window, event| {
            if window.label() != "main" && window.label() != "detach-qa" { return; }
            match event {
                tauri::WindowEvent::Resized(_) | tauri::WindowEvent::ScaleFactorChanged { .. } =>
                    native_glass::update_windows_shape(window),
                tauri::WindowEvent::CloseRequested { .. } if window.label() == "main" => window.app_handle().exit(0),
                _ => {}
            }
        })
        .setup(|app| {
            // This background is another HWND, not a CSS backdrop in the
            // tested WebView: it distinguishes real desktop blur from a tint.
            tauri::WebviewWindowBuilder::new(app, "backdrop", tauri::WebviewUrl::External(
                "http://localhost:5179/src/test/windows-glass-smoke.html?backdrop".parse()?))
                .title("VibeShell Glass QA Background")
                .inner_size(1300.0, 850.0).position(30.0, 30.0)
                .decorations(false).build()?;
            tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::External(
                "http://localhost:5179/src/test/windows-glass-smoke.html".parse()?))
                .title("VibeShell Glass QA - isolated")
                .inner_size(800.0, 560.0).position(100.0, 80.0)
                .min_inner_size(480.0, 320.0)
                .transparent(true).decorations(false).shadow(false)
                .theme(Some(tauri::Theme::Dark))
                .disable_drag_drop_handler().visible(false).build()?;
            native_glass::configure_native_glass(app);
            let window = app.get_webview_window("main").unwrap();
            let status = native_glass::configure_native_glass_window(&window);
            eprintln!("GLASS_STATUS={}", serde_json::to_string(&status)?);
            app.manage(status);
            window.show()?;
            window.set_focus()?;
            if std::env::var_os("VIBESHELL_GLASS_QA_DETACHED").is_some() {
                let detached = tauri::WebviewWindowBuilder::new(app, "detach-qa", tauri::WebviewUrl::External(
                    "http://localhost:5179/src/test/windows-glass-smoke.html?detached".parse()?))
                    .title("VibeShell Glass QA - detached")
                    .inner_size(600.0, 440.0).position(520.0, 240.0)
                    .transparent(true).decorations(false).shadow(false)
                    .theme(Some(tauri::Theme::Light)).disable_drag_drop_handler().visible(false).build()?;
                let status = native_glass::configure_native_glass_window(&detached);
                eprintln!("DETACHED_GLASS_STATUS={}", serde_json::to_string(&status)?);
                detached.show()?;
            }
            Ok(())
        })
        .run(context)
        .expect("isolated glass smoke test failed");
}

#[cfg(not(target_os = "windows"))]
fn main() {
    eprintln!("This smoke test requires Windows. Use npm test for portable pane gesture tests.");
}
