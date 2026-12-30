//! Offscreen rendering of production GPUI views, not an OS window test.
//! No database, shell, credentials, network or persisted workspace.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use crate::{Theme, Workspace, panels, terminal::Terminal};
use gpui::{AnyWindowHandle, AppContext, HeadlessAppContext, px, size};
use std::{fs, path::Path, sync::Arc, time::SystemTime};
use vibeshell_native_core::Profile;

pub(crate) fn context() -> HeadlessAppContext {
    // A libtest worker cannot create AppKit's main-thread-only MacPlatform.
    #[cfg(target_os = "macos")]
    let text = Arc::new(gpui_platform_apple::AppleTextSystem::new());
    #[cfg(target_os = "linux")]
    let text = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(
        text,
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        // The offscreen renderer has no desktop backdrop to blur. Use the
        // opaque material on both backends for comparable contrast checks.
        cx.set_global(crate::terminal::Preferences {
            glass_enabled: false,
            ..Default::default()
        });
        panels::input_colors("paper-white", cx);
    });
    cx
}

pub(crate) fn capture(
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
        // Probe the icon itself, leaving room for macOS window controls.
        // Its SVG used to be invisible despite a working hitbox.
        let start = if cfg!(target_os = "macos") { 86 } else { 10 };
        let red = image.get_pixel(start, 9)[0];
        let ink = (9..37)
            .map(|y| {
                (start..start + 30)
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
#[ignore = "requires Vulkan or Metal; see docs/gpui-qa for the isolated invocation"]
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

    let mut cx = context();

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
                    workspace.grid = true;
                    workspace.profiles = ["Loopback", "测试环境"]
                        .into_iter()
                        .enumerate()
                        .map(|(i, title)| Profile {
                            id: format!("fixture-{i}"),
                            name: title.into(),
                            host: "127.0.0.1".into(),
                            username: "fixture".into(),
                            port: 2022 + i as u16,
                            teleport: false,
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
#[ignore = "requires Vulkan or Metal and synthetic local files"]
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
    let mut cx = context();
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

/// Compare with docs/gpui-qa/chrome-reference.mjs. No desktop capture; both
/// hosts render opaque themes at scale 1. The shell is a disposable /bin/sh.
#[test]
#[ignore = "isolated PTY, fresh VS_FILE_FRAMES and Metal or Vulkan required"]
fn capture_chrome() {
    use crate::{i18n::Language, terminal::Preferences};
    use gpui::{MouseMoveEvent, PlatformInput, point};
    use std::time::{Duration, Instant};
    use vibeshell_native_core::{Backend, Target};
    let out = std::path::PathBuf::from(std::env::var_os("VS_FILE_FRAMES").unwrap());
    assert!(out.is_absolute() && out.read_dir().unwrap().next().is_none());
    assert!(std::env::var_os("VIBESHELL_GPUI_DATA_DIR").is_some());
    assert_eq!(std::env::var("SHELL").unwrap(), "/bin/sh");
    let fixture = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(fixture.path()).unwrap();
    for name in ["notes.txt", "readme.txt"] {
        fs::write(fixture.path().join(name), "").unwrap();
    }
    for (width, height) in [(1200, 800), (800, 600)] {
        for (lang, language) in [("en", Language::En), ("zh", Language::Zh)] {
            for theme in ["paper-white", "ink-black"] {
                let mut cx = context();
                cx.update(|cx| {
                    cx.set_global(Theme(theme.into()));
                    cx.set_global(Preferences {
                        language,
                        theme: Some(theme.into()),
                        follow_system: false,
                        glass_enabled: true,
                        window_material_opacity: 1.,
                        terminal_background_opacity: 1.,
                        ..Default::default()
                    });
                });
                let dimensions = size(px(width as f32), px(height as f32));
                let view = cx
                    .open_window(dimensions, |w, cx| {
                        cx.new(|cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx))
                    })
                    .unwrap();
                cx.simulate_window_scale_factor_change(view.into(), 1.);
                let prefix = format!("{width}-{lang}-{theme}");
                let frame = |cx: &mut HeadlessAppContext, handle, mode: &str| {
                    capture(
                        cx,
                        handle,
                        &out,
                        &format!("{prefix}-{mode}"),
                        (width, height),
                    );
                };
                let pointer = |cx: &mut gpui::HeadlessAppContext, position| {
                    cx.update_window(view.into(), |_, w, cx| {
                        w.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position,
                                pressed_button: None,
                                modifiers: Default::default(),
                            }),
                            cx,
                        );
                    })
                    .unwrap();
                };
                pointer(&mut cx, point(px(400.), px(400.)));
                frame(&mut cx, view.into(), "empty");
                view.update(&mut cx, |s, w, cx| {
                    s.launch("Local Shell".into(), Target::Local, w, cx)
                })
                .unwrap();
                let start = Instant::now();
                while !view
                    .read_with(&cx, |s, cx| s.tabs[0].session.read(cx).connected.is_some())
                    .unwrap()
                {
                    assert!(start.elapsed() < Duration::from_secs(8));
                    std::thread::sleep(Duration::from_millis(10));
                    cx.run_until_parked();
                }
                frame(&mut cx, view.into(), "local");
                view.update(&mut cx, |s, w, cx| {
                    s.queue_documents(
                        fixture.path(),
                        ["notes.txt".into(), "readme.txt".into()],
                        w,
                        cx,
                    )
                })
                .unwrap();
                cx.run_until_parked();
                view.update(&mut cx, |s, w, cx| {
                    assert_eq!(s.page_order.len(), 3);
                    s.activate(1, w, cx);
                })
                .unwrap();
                frame(&mut cx, view.into(), "files");
                view.read_with(&cx, |s, _| {
                    eprintln!(
                        "{prefix} rail {:?} offset {:?}",
                        s.tab_scroll.bounds(),
                        s.tab_scroll.offset()
                    );
                    for i in 0..4 {
                        eprintln!("item {i} {:?}", s.tab_scroll.bounds_for_item(i).unwrap());
                    }
                })
                .unwrap();
                if lang == "en" && theme == "paper-white" {
                    let pos = view
                        .read_with(&cx, |s, _| {
                            s.tab_scroll.bounds_for_item(1).unwrap().center()
                        })
                        .unwrap();
                    pointer(&mut cx, pos);
                    frame(&mut cx, view.into(), "hover");
                    pointer(&mut cx, point(px(width as f32 - 25.), px(23.)));
                    view.update(&mut cx, |s, w, cx| {
                        s.open_chrome_menu(None, w, cx);
                    })
                    .unwrap();
                    frame(&mut cx, view.into(), "more");
                }
                let parent = view.update(&mut cx, |_, _, cx| cx.weak_entity()).unwrap();
                let child = cx
                    .open_window(dimensions, |w, cx| {
                        cx.new(|cx| {
                            Workspace::new(Ok(backend.clone()), Some(parent), Ok(None), w, cx)
                        })
                    })
                    .unwrap();
                cx.simulate_window_scale_factor_change(child.into(), 1.);
                // Mount the same live session in the detached-window view.
                // Ownership transfer is exercised separately via TestWindow.
                let session = view
                    .read_with(&cx, |s, _| s.tabs[0].session.clone())
                    .unwrap();
                child
                    .update(&mut cx, |s, w, cx| s.open_tab(session, w, cx))
                    .unwrap();
                frame(&mut cx, child.into(), "detached");
            }
        }
    }
}

/// Pair with docs/gpui-qa/chrome-reference.mjs --launcher. Click production
/// controls; no shell, SSH session, agent process or profile edit is started.
#[test]
#[ignore = "requires Metal/Vulkan and the isolated /bin/sh launcher fixture"]
fn capture_launcher() {
    capture_pages(Capture::Launcher);
}

/// Pair with docs/gpui-qa/chrome-reference.mjs --settings.
#[test]
#[ignore = "requires Metal/Vulkan and the isolated launcher fixture"]
fn capture_settings() {
    capture_pages(Capture::Settings);
}

#[test]
#[ignore = "requires Metal/Vulkan and the isolated launcher fixture"]
fn capture_long_address() {
    capture_pages(Capture::LongAddress);
}

enum Capture {
    Launcher,
    Settings,
    LongAddress,
}

fn capture_pages(scene: Capture) {
    use crate::{i18n::Language, terminal::Preferences};
    use gpui::{MouseMoveEvent, PlatformInput, point};
    use vibeshell_native_core::{AddServerSpec, Backend};
    let out = std::path::PathBuf::from(std::env::var_os("VS_FILE_FRAMES").unwrap());
    assert!(out.is_absolute() && out.read_dir().unwrap().next().is_none());
    assert!(std::env::var_os("VIBESHELL_GPUI_DATA_DIR").is_some());
    assert_eq!(std::env::var("SHELL").unwrap(), "/bin/sh");
    let fixture = tempfile::tempdir().unwrap();
    let backend = Backend::open_at(fixture.path()).unwrap();
    assert_eq!(std::env::var("PATH").unwrap(), "/usr/bin:/bin");
    let empty_store = tempfile::tempdir().unwrap();
    let empty = Backend::open_at(empty_store.path()).unwrap();
    for (i, name) in ["Alpha", "Beta", "Gamma"].into_iter().enumerate() {
        backend
            .add_profile(AddServerSpec {
                name: name.into(),
                host: if matches!(scene, Capture::LongAddress) && i == 1 {
                    "eu4.analytics.production.internal-shared.gateway.service.sandbox.invalid"
                        .to_owned()
                } else {
                    format!("{}.invalid", name.to_lowercase())
                },
                username: "ops".into(),
                port: 22 + i as u16,
                auth_type: "password".into(),
                group_name: (i == 1).then(|| "Lab".to_owned()),
                tags: if i == 1 {
                    vec!["shared".into()]
                } else {
                    vec![]
                },
                ..Default::default()
            })
            .unwrap();
    }
    for (width, height) in [(1200, 800), (800, 600)] {
        for (lang, language) in [("en", Language::En), ("zh", Language::Zh)] {
            for theme in ["paper-white", "ink-black"] {
                let mut cx = context();
                cx.update(|cx| {
                    // Freeze the infinite ticker for stationary comparisons.
                    cx.set_reduce_motion(true);
                    cx.set_global(Theme(theme.into()));
                    panels::input_colors(theme, cx);
                    cx.set_global(Preferences {
                        language,
                        theme: Some(theme.into()),
                        follow_system: false,
                        glass_enabled: true,
                        window_material_opacity: 1.,
                        terminal_background_opacity: 1.,
                        ..Default::default()
                    });
                });
                let recording_fixture =
                    matches!(scene, Capture::Settings).then(|| tempfile::tempdir().unwrap());
                let backend = recording_fixture.as_ref().map_or_else(
                    || backend.clone(),
                    |dir| Backend::open_at(dir.path()).unwrap(),
                );
                let dimensions = size(px(width as f32), px(height as f32));
                let view = cx
                    .open_window(dimensions, |w, cx| {
                        cx.new(|cx| Workspace::new(Ok(backend.clone()), None, Ok(None), w, cx))
                    })
                    .unwrap();
                cx.simulate_window_scale_factor_change(view.into(), 1.);
                let prefix = format!("{width}-{lang}-{theme}");
                let frame = |cx: &mut HeadlessAppContext, handle, mode: &str| {
                    capture(
                        cx,
                        handle,
                        &out,
                        &format!("{prefix}-{mode}"),
                        (width, height),
                    );
                };
                let pointer = |cx: &mut gpui::HeadlessAppContext, position| {
                    cx.update_window(view.into(), |_, w, cx| {
                        w.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position,
                                pressed_button: None,
                                modifiers: Default::default(),
                            }),
                            cx,
                        );
                    })
                    .unwrap();
                };

                use gpui::{MouseButton, MouseDownEvent, MouseUpEvent};
                let click = |cx: &mut HeadlessAppContext, x: f32, y: f32| {
                    let position = point(px(x), px(y));
                    pointer(cx, position);
                    cx.update_window(view.into(), |_, w, cx| {
                        let button = MouseButton::Left;
                        w.dispatch_event(
                            PlatformInput::MouseDown(MouseDownEvent {
                                position,
                                button,
                                click_count: 1,
                                first_mouse: false,
                                modifiers: Default::default(),
                            }),
                            cx,
                        );
                        w.dispatch_event(
                            PlatformInput::MouseUp(MouseUpEvent {
                                position,
                                button,
                                click_count: 1,
                                modifiers: Default::default(),
                            }),
                            cx,
                        );
                    })
                    .unwrap();
                    pointer(cx, point(px(5.), px(60.)));
                    cx.run_until_parked();
                };
                if matches!(scene, Capture::Settings) {
                    view.update(&mut cx, |s, w, cx| s.panel(panels::Page::Settings, w, cx))
                        .unwrap();
                    let left = if width == 800 { 24. } else { 176. };
                    let right = width as f32 - left;
                    let wheel = |cx: &mut HeadlessAppContext, delta| {
                        let position = point(px(left + 10.), px(400.));
                        pointer(cx, position);
                        cx.update_window(view.into(), |_, w, cx| {
                            w.dispatch_event(
                                PlatformInput::Scroll(gpui::ScrollEvent {
                                    position,
                                    delta: gpui::ScrollDelta::Pixels(point(px(0.), delta)),
                                    ..Default::default()
                                }),
                                cx,
                            );
                        })
                        .unwrap();
                        cx.run_until_parked();
                        pointer(cx, point(px(8.), px(90.)));
                    };
                    let scroll = |cx: &mut HeadlessAppContext, index| {
                        let offset = view
                            .read_with(cx, |s, cx| {
                                let handle = s.panels.read(cx).settings_scroll();
                                handle.bounds().top()
                                    - handle.bounds_for_item(index).unwrap().top()
                                    - handle.offset().y
                            })
                            .unwrap();
                        wheel(cx, offset);
                    };
                    let shot = |cx: &mut HeadlessAppContext, id: &str| frame(cx, view.into(), id);
                    pointer(&mut cx, point(px(8.), px(90.)));
                    shot(&mut cx, "appearance");
                    wheel(&mut cx, px(-270.));
                    shot(&mut cx, "wheel");
                    if width == 800 && lang == "en" && theme == "paper-white" {
                        scroll(&mut cx, 0);
                        let key = |cx: &mut HeadlessAppContext, key: &'static str| {
                            cx.update_window(view.into(), |_, w, cx| {
                                let keystroke = gpui::Keystroke::parse(key).unwrap();
                                w.dispatch_keystroke(keystroke.clone(), cx);
                                w.dispatch_event(
                                    PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }),
                                    cx,
                                );
                            })
                            .unwrap();
                            cx.run_until_parked();
                        };
                        for n in 1..=25 {
                            key(&mut cx, "tab");
                            if matches!(n, 4 | 6 | 22 | 23 | 24 | 25) {
                                shot(&mut cx, &format!("tab-{n}"));
                            }
                        }
                        key(&mut cx, "shift-tab");
                        key(&mut cx, "space");
                        shot(&mut cx, "font-list");
                        key(&mut cx, "shift-tab");
                        shot(&mut cx, "font-shift-tab");
                    }
                    for (index, id) in [(1, "terminal"), (2, "ssh"), (3, "security"), (4, "about")]
                    {
                        scroll(&mut cx, 0);
                        let offsets = if lang == "en" {
                            [46., 139., 229., 323., 396.]
                        } else {
                            [24., 78., 160., 240., 297.]
                        };
                        click(&mut cx, left + offsets[index], 132.);
                        shot(&mut cx, id);
                    }
                    let about_y = view
                        .read_with(&cx, |s, cx| {
                            let handle = s.panels.read(cx).settings_scroll();
                            handle.bounds_for_item(14).unwrap().top() + handle.offset().y
                        })
                        .unwrap();
                    click(&mut cx, left + 176., f32::from(about_y) + 286.);
                    scroll(&mut cx, 14);
                    shot(&mut cx, "license");
                    click(&mut cx, left + 176., 378.);
                    // Locate the same section a user would wheel to. Only
                    // expand inert forms, never run a tool scan or update.
                    for (index, id, expand) in [
                        (3, "cloud", true),
                        (4, "prediction", true),
                        (6, "files", false),
                        (8, "network", true),
                        (9, "recording", false),
                        (10, "guard", true),
                        (11, "gateway", false),
                        (12, "skills", false),
                        (13, "import", true),
                    ] {
                        scroll(&mut cx, index);
                        if expand {
                            click(&mut cx, right - 42., 214.);
                        }
                        shot(&mut cx, id);
                    }
                    scroll(&mut cx, 0);
                    click(&mut cx, left + if lang == "en" { 229. } else { 160. }, 132.);
                    click(&mut cx, 60., 70.);
                    view.update(&mut cx, |s, w, _| {
                        assert!(s.dialog.is_none() && s.tabs.is_empty() && s.focus.is_focused(w))
                    })
                    .unwrap();
                    view.update(&mut cx, |s, w, cx| s.panel(panels::Page::Settings, w, cx))
                        .unwrap();
                    shot(&mut cx, "reopen");
                    for (i, end) in [95, 3780].into_iter().enumerate() {
                        crate::ui_tests::seed_recording(
                            &backend,
                            recording_fixture.as_ref().unwrap(),
                            i,
                            Some(end),
                        );
                    }
                    click(&mut cx, 60., 70.);
                    view.update(&mut cx, |s, w, cx| s.panel(panels::Page::Settings, w, cx))
                        .unwrap();
                    cx.run_until_parked();
                    scroll(&mut cx, 9);
                    shot(&mut cx, "recorded");
                    continue;
                }
                let left = if width == 800 { 24. } else { 88. };
                let right = width as f32 - left;
                let ssh = left + 151.;
                let agent = left + 245.;
                let add = if lang == "en" { 120. } else { 114. };
                frame(&mut cx, view.into(), "empty");
                click(
                    &mut cx,
                    if cfg!(target_os = "macos") { 102. } else { 24. },
                    24.,
                );
                view.read_with(&cx, |s, _| {
                    assert!(s.dialog == Some(crate::Dialog::Launcher) && !s.ssh && !s.grid)
                })
                .unwrap();
                frame(&mut cx, view.into(), "local-list");
                click(&mut cx, right - 38., 167.);
                view.read_with(&cx, |s, _| assert!(s.grid)).unwrap();
                frame(&mut cx, view.into(), "local-grid");
                click(&mut cx, right - 66., 167.);
                click(&mut cx, ssh, 167.);
                view.read_with(&cx, |s, _| {
                    assert!(s.ssh && !s.grid && s.profiles.len() == 3)
                })
                .unwrap();
                frame(&mut cx, view.into(), "ssh-list");
                click(&mut cx, right - add - 38., 195.);
                view.read_with(&cx, |s, _| assert!(s.grid)).unwrap();
                frame(&mut cx, view.into(), "ssh-grid");
                click(&mut cx, left + 380., 195.);
                view.update(&mut cx, |s, w, cx| {
                    s.search
                        .update(cx, |field, cx| field.set_value("shared", w, cx))
                })
                .unwrap();
                frame(&mut cx, view.into(), "tag");
                pointer(&mut cx, point(px(left + 62.), px(308.)));
                frame(&mut cx, view.into(), "hover");
                let remove_x = if width == 800 { 188. } else { 272. };
                let mid_x = width as f32 / 2.;
                let mid_y = height as f32 / 2.;
                let key = |cx: &mut HeadlessAppContext, key: &'static str| {
                    cx.update_window(view.into(), |_, w, cx| {
                        w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx);
                    })
                    .unwrap();
                    cx.run_until_parked();
                };
                if matches!(scene, Capture::LongAddress) {
                    click(&mut cx, remove_x, 271.);
                    view.update(&mut cx, |s, w, _| {
                        let beta = s.profiles.iter().find(|p| p.name == "Beta").unwrap();
                        assert_eq!(
                            s.launcher.removal_with_cancel_focused(w),
                            Some(beta.id.as_str())
                        );
                    })
                    .unwrap();
                    frame(&mut cx, view.into(), "long-review");
                    key(&mut cx, "escape");
                    view.read_with(&cx, |s, cx| {
                        assert!(!s.launcher.reviewing() && s.ssh && s.grid && s.tabs.is_empty());
                        assert_eq!(s.search.read(cx).value().as_ref(), "shared");
                    })
                    .unwrap();
                    assert_eq!(backend.profiles().unwrap().len(), 3);
                    continue;
                }
                for path in ["keep", "escape", "close", "backdrop"] {
                    click(&mut cx, remove_x, 271.);
                    view.update(&mut cx, |s, w, _| {
                        let beta = s.profiles.iter().find(|p| p.name == "Beta").unwrap();
                        assert_eq!(
                            s.launcher.removal_with_cancel_focused(w),
                            Some(beta.id.as_str())
                        );
                        assert!(
                            s.grid
                                && s.ssh
                                && s.dialog == Some(crate::Dialog::Launcher)
                                && s.tabs.is_empty()
                        );
                    })
                    .unwrap();
                    match path {
                        "keep" => {
                            frame(&mut cx, view.into(), "confirm");
                            click(&mut cx, mid_x + 85., mid_y + 57.);
                        }
                        "escape" => {
                            key(&mut cx, "shift-tab");
                            frame(&mut cx, view.into(), "focus");
                            key(&mut cx, "escape");
                        }
                        "close" => click(&mut cx, mid_x + 175., mid_y - 59.),
                        _ => click(&mut cx, 5., 60.),
                    }
                    view.read_with(&cx, |s, cx| {
                        assert!(
                            !s.launcher.reviewing() && s.dialog == Some(crate::Dialog::Launcher)
                        );
                        assert_eq!(s.search.read(cx).value().as_ref(), "shared");
                        assert!(s.grid && s.ssh && s.tabs.is_empty());
                    })
                    .unwrap();
                    frame(&mut cx, view.into(), path);
                }
                click(&mut cx, agent, 195.);
                view.read_with(&cx, |s, _| {
                    assert!(s.dialog == Some(crate::Dialog::CodingAgent))
                })
                .unwrap();
                frame(&mut cx, view.into(), "agent");
                click(&mut cx, ssh, 167.);
                click(&mut cx, 5., 60.);
                view.update(&mut cx, |s, w, cx| {
                    assert!(s.dialog.is_none() && s.tabs.is_empty());
                    s.backend = Ok(empty.clone());
                    s.open_launcher(w, cx);
                    assert!(s.ssh && s.profiles.is_empty());
                })
                .unwrap();
                frame(&mut cx, view.into(), "no-servers");
            }
        }
    }
}
