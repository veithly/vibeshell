#[test]
fn desktop_glass_overrides_remove_the_square_native_frame() {
    for source in [
        include_str!("../tauri.macos.conf.json"),
        include_str!("../tauri.windows.conf.json"),
    ] {
        let config: serde_json::Value = serde_json::from_str(source).unwrap();
        let window = &config["app"]["windows"][0];
        assert_eq!(window["transparent"], true);
        assert_eq!(window["decorations"], false);
        assert_eq!(window["shadow"], false);
        assert_eq!(window["resizable"], true);
    }
    let base: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    assert_ne!(base["app"]["windows"][0]["transparent"], true);
}

#[cfg(target_os = "windows")]
#[test]
fn windows_production_context_enables_the_transparent_webview() {
    let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
    let main = context
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .expect("primary application window");
    assert!(main.transparent && !main.decorations && !main.shadow);
}
