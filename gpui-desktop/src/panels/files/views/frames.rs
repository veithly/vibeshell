//! Offscreen production panel with a disposable SFTP queue and synthetic labels.
use super::*;
use crate::{Theme, i18n::Language, panels, terminal::Preferences, visual_tests};
use gpui::{AppContext, size};
use std::{env, fs, sync::atomic::Ordering};
use vibeshell_native_core::{BackendEvent, SshFixture, Target};

#[test]
#[ignore = "requires Metal or Vulkan and an empty VS_FILE_FRAMES output directory"]
fn capture_browsers() {
    capture(false);
}

#[test]
#[ignore = "requires Metal or Vulkan and an empty VS_FILE_FRAMES output directory"]
fn capture_context_menus() {
    capture(true);
}

fn capture(menus: bool) {
    use gpui::{InputEvent as _, KeyDownEvent, Keystroke, point};
    let target = PathBuf::from(env::var_os("VS_FILE_FRAMES").expect("set VS_FILE_FRAMES"));
    assert!(fs::read_dir(&target).unwrap().next().is_none());
    let f = SshFixture::new();
    let (terminal, id, queue) = open_fixture(&f);
    let send = |cmd| {
        queue
            .request(cmd)
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap()
    };
    let tmp = tempfile::tempdir().unwrap();
    let path = "/fixture/Engineering – 设计与工程团队/Release notes – 版本说明";
    let mut listings = Vec::new();
    for (dir, child) in [
        ("/fixture", "Engineering – 设计与工程团队"),
        (
            "/fixture/Engineering – 设计与工程团队",
            "Release notes – 版本说明",
        ),
        (path, "Drafts"),
    ] {
        assert!(matches!(
            send(Command::Mkdir(format!("{dir}/{child}"))),
            Response::Done
        ));
        for name in [
            ".hidden",
            "Build.zip",
            "Logo.png",
            "README 说明.md",
            "audio.wav",
            "release-2026.12.29-changelog.md",
        ] {
            let local = tmp.path().join(name);
            fs::write(&local, name).unwrap();
            assert!(matches!(
                send(Command::Upload {
                    local,
                    remote: format!("{dir}/{name}")
                }),
                Response::Done
            ));
        }
        let Response::Entries(mut entries) = send(Command::List(dir.into())) else {
            panic!("no listing")
        };
        for entry in &mut entries {
            entry.modified = Some(1_735_776_000);
            entry.permissions = Some(if entry.is_dir { 0o755 } else { 0o644 });
        }
        listings.push((dir.to_owned(), entries));
    }
    let mut cx = visual_tests::context();
    for (w, h, theme, language, locale) in [
        (560, 690, "paper-white", Language::En, "en"),
        (383, 490, "ink-black", Language::Zh, "zh"),
        (383, 490, "paper-white", Language::En, "en"),
        (560, 690, "ink-black", Language::Zh, "zh"),
    ] {
        let h = if menus && w == 560 { 340 } else { h };
        cx.update(|cx| {
            cx.set_global(Theme(theme.into()));
            cx.set_global(Preferences {
                glass_enabled: false,
                show_hidden: false,
                language,
                ..Default::default()
            });
            panels::input_colors(theme, cx);
        });
        let view = cx
            .open_window(size(px(w as f32), px(h as f32)), |_, cx| {
                cx.new(|cx| {
                    let mut p = Panels::new(cx);
                    p.theme = theme.into();
                    p.files.session = Some(queue.clone());
                    p.files.id = id.clone();
                    p.files.browser.mode = Mode::Columns;
                    for (cwd, entries) in listings.clone() {
                        p.files.install_listing(cwd, entries);
                    }
                    p.files.select_row(2, Modifiers::none(), false);
                    p.files.select_row(4, Modifiers::shift(), false);
                    p
                })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        for (mode, label) in [
            (Mode::Columns, "columns"),
            (Mode::Details, "details"),
            (Mode::Icons, "icons"),
        ] {
            view.update(&mut cx, |p, w, cx| {
                p.file_list_focus.focus(w, cx);
                p.files.browser.mode = mode;
                if menus {
                    p.files.dismiss_menu();
                    p.files.prompt = None;
                    p.files.select_row(2, Modifiers::none(), false);
                    if mode == Mode::Icons {
                        p.files.select_row(4, Modifiers::shift(), false);
                    }
                } else {
                    p.copy_paths(cx);
                }
                p.files.reveal_cursor(false);
                cx.notify();
            })
            .unwrap();
            let dispatch = |cx: &mut gpui::HeadlessAppContext, event| {
                cx.update_window(view.into(), |_, win, app| {
                    win.dispatch_event(event, app);
                })
                .unwrap();
                cx.run_until_parked();
            };
            let key = |cx: &mut gpui::HeadlessAppContext, name| {
                dispatch(
                    cx,
                    KeyDownEvent {
                        keystroke: Keystroke::parse(name).unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    }
                    .to_platform_input(),
                );
            };
            if menus {
                cx.run_until_parked();
                let position = view
                    .update(&mut cx, |p, _, _| {
                        let view = &p.files.browser;
                        let bounds = view.scroll[mode as usize].0.borrow().base_handle.bounds();
                        let (x, y) = match mode {
                            Mode::Columns => (bounds.right() - px(18.), px(14.)),
                            Mode::Details => (bounds.right() - px(18.), px(44.)),
                            Mode::Icons => (
                                bounds.left() + bounds.size.width * 2.5 / view.stride() as f32,
                                px(43.),
                            ),
                        };
                        point(x, bounds.top() + y)
                    })
                    .unwrap();
                dispatch(
                    &mut cx,
                    MouseDownEvent {
                        position,
                        button: MouseButton::Right,
                        click_count: 1,
                        ..Default::default()
                    }
                    .to_platform_input(),
                );
                dispatch(
                    &mut cx,
                    MouseUpEvent {
                        position,
                        button: MouseButton::Right,
                        click_count: 1,
                        ..Default::default()
                    }
                    .to_platform_input(),
                );
                view.update(&mut cx, |p, _, _| {
                    assert!(
                        p.files.browser.menu.is_some(),
                        "{locale} {label} {position:?}"
                    );
                    assert_eq!(
                        p.files.selected.len(),
                        if mode == Mode::Icons { 3 } else { 1 }
                    );
                })
                .unwrap();
                if h == 340 {
                    key(&mut cx, "end");
                }
            }
            visual_tests::capture(
                &mut cx,
                view.into(),
                &target,
                &format!("{w}-{locale}-{label}"),
                (w, h),
            );
            if menus && w == 383 && mode == Mode::Columns {
                for name in ["down", "down", "down", "down", "enter"] {
                    key(&mut cx, name);
                }
                view.update(&mut cx, |p, _, _| {
                    assert!(matches!(&p.files.prompt, Some(Prompt::Compress { entries, .. }) if entries.len() == 1 && entries[0].is_dir));
                }).unwrap();
                visual_tests::capture(
                    &mut cx,
                    view.into(),
                    &target,
                    &format!("{w}-{locale}-review"),
                    (w, h),
                );
            }
        }
    }
    assert_eq!(f.auth.load(Ordering::SeqCst), 1);
    assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
    terminal.close().unwrap();
}

fn open_fixture(f: &SshFixture) -> (vibeshell_native_core::Terminal, String, Sftp) {
    let terminal = f
        .backend
        .launch(Target::Saved(f.profile.id.clone()), 80, 24)
        .unwrap();
    let next = || {
        terminal
            .events
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
    };
    assert!(matches!(next(), BackendEvent::HostKey { .. }));
    terminal.trust(true).unwrap();
    let BackendEvent::Connected { id } = next() else {
        panic!("no connection")
    };
    let queue = f.backend.sftp(&id).unwrap();
    (terminal, id, queue)
}

#[test]
#[ignore = "requires Metal or Vulkan and an empty VS_FILE_FRAMES output directory"]
fn capture_batch_delete() {
    let destination = PathBuf::from(env::var_os("VS_FILE_FRAMES").expect("set VS_FILE_FRAMES"));
    assert!(fs::read_dir(&destination).unwrap().next().is_none());
    let mut cx = visual_tests::context();
    for (width, height, theme, language, locale) in [
        (383, 490, "paper-white", Language::En, "en"),
        (383, 490, "ink-black", Language::Zh, "zh"),
        (320, 285, "paper-white", Language::En, "en"),
        (320, 285, "ink-black", Language::Zh, "zh"),
    ] {
        let f = SshFixture::with_delete_samples();
        let (terminal, id, queue) = open_fixture(&f);
        let request = |command| {
            queue
                .request(command)
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap()
        };
        request(Command::Rename {
            from: "/fixture/a.txt".into(),
            to: "/fixture/a-very-long-continuous-name-without-spaces-to-review-before-removal.txt"
                .into(),
        });
        let Response::Entries(entries) = request(Command::List("/fixture".into())) else {
            panic!("no listing")
        };
        cx.update(|cx| {
            cx.set_global(Theme(theme.into()));
            cx.set_global(Preferences {
                glass_enabled: false,
                show_hidden: false,
                language,
                ..Default::default()
            });
            panels::input_colors(theme, cx);
        });
        let view = cx
            .open_window(size(px(width as f32), px(height as f32)), |_, cx| {
                cx.new(|cx| {
                    let mut panel = Panels::new(cx);
                    panel.theme = theme.into();
                    panel.files.id = id;
                    panel.files.session = Some(queue);
                    panel.files.install_listing("/fixture".into(), entries);
                    for index in [0, 3, 4, 5, 6] {
                        panel.files.select_row(index, Modifiers::command(), false);
                    }
                    panel
                })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        view.update(&mut cx, |p, w, cx| p.delete_prompt(w, cx))
            .unwrap();
        for state in ["review", "receipt"] {
            let start = std::time::Instant::now();
            loop {
                cx.advance_clock(Duration::from_millis(50));
                cx.run_until_parked();
                let ready = view.update(&mut cx, |p, _, _| {
                    if state == "review" {
                        matches!(&p.files.prompt, Some(Prompt::Delete(review)) if matches!(&review.plan, Some(Ok(_))))
                    } else { p.files.deleted.is_some() }
                }).unwrap();
                if ready {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(12), "{state}");
                std::thread::sleep(Duration::from_millis(5));
            }
            visual_tests::capture(
                &mut cx,
                view.into(),
                &destination,
                &format!("{width}-{locale}-{state}"),
                (width, height),
            );
            if state == "review" {
                view.update(&mut cx, |p, window, cx| {
                    let Some(Prompt::Delete(review)) = &p.files.prompt else {
                        panic!("no review")
                    };
                    let target = review.target.clone();
                    p.confirm_delete(&target, window, cx);
                })
                .unwrap();
            }
        }
        assert_eq!(f.removal_requests().len(), 9);
        assert_eq!(f.exec_requests.load(Ordering::SeqCst), 0);
        terminal.close().unwrap();
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires Metal, macOS archive tools and an empty VS_FILE_FRAMES directory"]
fn capture_archive_receipts() {
    let destination = PathBuf::from(env::var_os("VS_FILE_FRAMES").expect("set VS_FILE_FRAMES"));
    assert!(fs::read_dir(&destination).unwrap().next().is_none());
    let mut cx = visual_tests::context();
    for (width, height, theme, language, locale) in [
        (383, 490, "paper-white", Language::En, "en"),
        (383, 490, "ink-black", Language::Zh, "zh"),
        (320, 285, "paper-white", Language::En, "en"),
        (320, 285, "ink-black", Language::Zh, "zh"),
    ] {
        let f = SshFixture::with_archive_samples();
        let (terminal, id, queue) = open_fixture(&f);
        let Response::Entries(entries) = queue
            .request(Command::List("/fixture".into()))
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap()
        else {
            panic!("no listing")
        };
        cx.update(|cx| {
            cx.set_global(Theme(theme.into()));
            cx.set_global(Preferences {
                glass_enabled: false,
                language,
                ..Default::default()
            });
            panels::input_colors(theme, cx);
        });
        let view = cx
            .open_window(size(px(width as f32), px(height as f32)), |_, cx| {
                cx.new(|cx| {
                    let mut panel = Panels::new(cx);
                    panel.theme = theme.into();
                    panel.files.id = id;
                    panel.files.session = Some(queue);
                    panel.files.install_listing("/fixture".into(), entries);
                    panel.select_all_rows();
                    panel
                })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        view.update(&mut cx, |p, w, cx| p.extract_prompt(w, cx))
            .unwrap();
        visual_tests::capture(
            &mut cx,
            view.into(),
            &destination,
            &format!("{width}-{locale}-review"),
            (width, height),
        );
        view.update(&mut cx, |p, w, cx| p.confirm(w, cx)).unwrap();
        let start = std::time::Instant::now();
        loop {
            cx.advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            if view
                .update(&mut cx, |p, _, _| {
                    p.files.ready() && p.files.archived.is_some()
                })
                .unwrap()
            {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(12));
            std::thread::sleep(Duration::from_millis(5));
        }
        visual_tests::capture(
            &mut cx,
            view.into(),
            &destination,
            &format!("{width}-{locale}-receipt"),
            (width, height),
        );
        assert_eq!(f.exec_requests.load(Ordering::SeqCst), 4);
        terminal.close().unwrap();
    }
}

#[test]
#[ignore = "requires Metal or Vulkan and an empty VS_FILE_FRAMES output directory"]
fn capture_update_manifest() {
    let target = PathBuf::from(env::var_os("VS_FILE_FRAMES").unwrap());
    assert!(fs::read_dir(&target).unwrap().next().is_none());
    let f = SshFixture::new();
    let (terminal, id, queue) = open_fixture(&f);
    let tmp = tempfile::tempdir().unwrap();
    let send = |command| {
        queue
            .request(command)
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap()
    };
    let source = tmp.path().join("Release");
    fs::create_dir(&source).unwrap();
    let first = tmp.path().join("notes.txt");
    fs::write(&first, b"prior").unwrap();
    for name in ["notes.txt", "index.html"] {
        send(Command::Upload {
            local: first.clone(),
            remote: format!("/fixture/{name}"),
        });
    }
    for (file, contents) in [
        ("notes.txt", "prior"),
        ("index.html", "new"),
        ("logo.svg", "new"),
    ] {
        fs::write(source.join(file), contents).unwrap();
    }
    let mut cx = visual_tests::context();
    for (width, height, theme, language, locale) in [
        (383, 490, "paper-white", Language::En, "en"),
        (320, 285, "ink-black", Language::Zh, "zh"),
    ] {
        let Response::Entries(entries) = send(Command::List("/fixture".into())) else {
            panic!()
        };
        cx.update(|cx| {
            cx.set_global(Theme(theme.into()));
            cx.set_global(Preferences {
                glass_enabled: false,
                language,
                ..Default::default()
            });
            panels::input_colors(theme, cx);
        });
        let view = cx
            .open_window(size(px(width as f32), px(height as f32)), |w, cx| {
                cx.new(|cx| {
                    let mut p = Panels::new(cx);
                    p.theme = theme.into();
                    p.files.id = id.clone();
                    p.files.session = Some(queue.clone());
                    p.files.install_listing("/fixture".into(), entries);
                    p.files.prompt = Some(Prompt::Update(updates::Review::new(
                        &p.files,
                        w.window_handle(),
                        source.clone(),
                        "/fixture".into(),
                    )));
                    p
                })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(view.into(), 1.);
        view.update(&mut cx, |p, w, cx| p.confirm_update(w, cx))
            .unwrap();
        let start = std::time::Instant::now();
        loop {
            cx.advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            if view
                .update(
                    &mut cx,
                    |p, _, _| matches!(&p.files.prompt,Some(Prompt::Update(r)) if r.replaces()),
                )
                .unwrap()
            {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        visual_tests::capture(
            &mut cx,
            view.into(),
            &target,
            &format!("{width}-{locale}-sync"),
            (width, height),
        );
    }
    assert_eq!(f.sftp_counts().1, 0);
    terminal.close().unwrap();
}
