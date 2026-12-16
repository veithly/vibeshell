//! Offscreen rendering of production GPUI views, not an OS window test.
//! No database, shell, credentials, network or persisted workspace.
#![cfg(target_os = "linux")]

use crate::{Theme, Workspace, panels, terminal::Terminal};
use gpui::{AnyWindowHandle, AppContext, HeadlessAppContext, px, size};
use std::{fs, path::Path, sync::Arc, time::SystemTime};
use vibeshell_native_core::Profile;

fn capture(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    destination: &Path,
    name: &str,
    expected_size: (u32, u32),
) -> Vec<u8> {
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .expect("draw the production scene");
    let image = cx.capture_screenshot(window).expect("render an RGBA frame");
    image.save(destination.join(format!("{name}.png"))).unwrap();
    assert_eq!(image.dimensions(), expected_size, "{name}");
    let background = image.get_pixel(0, 0);
    assert!(
        image.pixels().filter(|p| *p != background).count() > 500,
        "{name}: blank frame"
    );
    if name.ends_with("-empty") {
        // On Linux the first button is a 34px-wide New Session control, after
        // an 8px gutter. Its SVG used to be invisible despite a working hitbox.
        let red = image.get_pixel(10, 9)[0];
        let ink = (9..37)
            .map(|y| {
                (10..40)
                    .filter(|&x| image.get_pixel(x, y)[0].abs_diff(red) >= 32)
                    .count()
            })
            .sum::<usize>();
        assert!(ink >= 12, "{name}: missing New Session icon");
    }
    if name.starts_with("terminal-") {
        let scale = expected_size.0 / 800;
        let green = image
            .rows()
            .take((20 * scale) as usize)
            .flatten()
            .filter(|p| p[1].saturating_sub(p[0]) > 40)
            .count();
        assert!(green >= 30, "{name}: missing ANSI-green text");
        // The fixture deliberately asks for ink-black glyphs on the exact
        // same explicit ANSI background. Check rendered glyphs, not just math.
        let readable = (40 * scale..60 * scale)
            .flat_map(|y| (5 * scale..260 * scale).map(move |x| (x, y)))
            .filter(|&(x, y)| image.get_pixel(x, y)[0] > 70)
            .count();
        assert!(readable >= 40, "{name}: illegible low-contrast ANSI text");
    }
    image.into_raw()
}

#[test]
#[ignore = "requires a Vulkan adapter; see docs/gpui-qa for the isolated invocation"]
fn capture_workspace() {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let results = Path::new(env!("CARGO_MANIFEST_DIR")).join("../test-results");
    fs::create_dir_all(&results).unwrap();
    let destination = results.join(format!("gpui-offscreen-{stamp}"));
    fs::create_dir(&destination).unwrap();
    eprintln!("GPUI offscreen frames: {}", destination.display());

    let platform = gpui_platform::current_platform(true);
    let mut cx = HeadlessAppContext::with_platform(
        platform.text_system(),
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(crate::terminal::Preferences::default());
    });

    for (w, h) in [(1200, 800), (800, 600)] {
        let view = cx
            .open_window(size(px(w as f32), px(h as f32)), |window, cx| {
                cx.new(|cx| {
                    Workspace::new(Err("No fixture backend".into()), None, Ok(None), window, cx)
                })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        let mut last_frame = Vec::new();
        for name in [
            "empty", "local", "ssh-grid", "ssh-list", "profile", "settings",
        ] {
            view.update(&mut cx, |workspace, window, cx| match name {
                "empty" => {}
                "local" => workspace.show_launcher(false, window, cx),
                "ssh-grid" => {
                    // Only the presentation is exercised. No transport is configured.
                    workspace.ssh = true;
                    workspace.profiles = ["Loopback", "测试环境"]
                        .into_iter()
                        .enumerate()
                        .map(|(i, title)| Profile {
                            id: format!("fixture-{i}"),
                            name: title.into(),
                            host: "127.0.0.1".into(),
                            username: "fixture".into(),
                            port: 2022 + i as u16,
                            revision: Default::default(),
                        })
                        .collect();
                    cx.notify();
                }
                "ssh-list" => {
                    workspace.grid = false;
                    cx.notify();
                }
                "profile" => workspace.panel(panels::Page::Connect, window, cx),
                "settings" => workspace.panel(panels::Page::Settings, window, cx),
                _ => unreachable!(),
            })
            .unwrap();
            let frame = capture(
                &mut cx,
                view.into(),
                &destination,
                &format!("{w}-{name}"),
                (w, h),
            );
            assert!(last_frame != frame, "unchanged view after {name}");
            last_frame = frame;
        }
    }

    let terminal = cx
        .open_window(size(px(800.), px(600.)), |_, cx| cx.new(Terminal::new))
        .unwrap();
    cx.simulate_window_scale_factor_change(terminal.into(), 1.);
    terminal
        .update(&mut cx, |terminal, _, cx| {
            terminal.set_theme("ink-black", cx);
            terminal.feed(
                concat!(
                    "fixture> \x1b[32mReady\x1b[0m\r\n中文输入 · ANSI · 123\r\n",
                    "\x1b[38;2;16;19;25;48;2;16;19;25mContrast test text\x1b[0m\r\n"
                )
                .as_bytes(),
                cx,
            );
        })
        .unwrap();
    capture(
        &mut cx,
        terminal.into(),
        &destination,
        "terminal-1x",
        (800, 600),
    );
    cx.simulate_window_scale_factor_change(terminal.into(), 2.);
    capture(
        &mut cx,
        terminal.into(),
        &destination,
        "terminal-2x",
        (1600, 1200),
    );
}

#[test]
#[ignore = "requires a Vulkan adapter and synthetic local files"]
fn capture_documents() {
    let fixture = tempfile::tempdir().unwrap();
    fs::write(fixture.path().join("README.md"), "# VibeShell\n").unwrap();
    fs::write(
        fixture.path().join("settings.json"),
        "{\n  \"label\": \"Local file · 文件\",\n  \"version\": 1\n}\n",
    )
    .unwrap();
    let destination = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../test-results")
        .join(format!(
            "gpui-documents-{}",
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    fs::create_dir_all(&destination).unwrap();
    eprintln!("GPUI document frames: {}", destination.display());
    let platform = gpui_platform::current_platform(true);
    let mut cx = HeadlessAppContext::with_platform(
        platform.text_system(),
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        panels::input_colors("paper-white", cx);
    });
    for (width, height) in [(800, 600), (1200, 800)] {
        let cwd = fixture.path().to_owned();
        let view = cx
            .open_window(
                size(px(width as f32), px(height as f32)),
                move |window, cx| {
                    cx.new(|cx| {
                        let mut w =
                            Workspace::new(Err("No backend".into()), None, Ok(None), window, cx);
                        w.queue_documents(
                            &cwd,
                            ["README.md".into(), "settings.json".into()],
                            window,
                            cx,
                        );
                        w
                    })
                },
            )
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        cx.run_until_parked();
        view.update(&mut cx, |w, _, _| {
            assert_eq!(w.page_ids().count(), 2);
            assert!(w.tabs.is_empty() && w.active_editor().is_some());
        })
        .unwrap();
        capture(
            &mut cx,
            view.into(),
            &destination,
            &format!("{width}-documents"),
            (width, height),
        );
    }
}
