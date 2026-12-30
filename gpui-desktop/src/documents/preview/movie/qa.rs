//! AVPlayer posts readiness and seeks to the process main queue. libtest's
//! worker threads cannot run that queue, so the integration test launches a
//! test-only entry point before backend, menus or AppKit windows are opened.
mod lifetime;

use super::*;
use crate::{Theme, panels, terminal::Preferences};
use gpui::{AppContext, Entity, HeadlessAppContext, TestAppContext, VisualTestContext, size};
use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::FileExt,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use vibeshell_native_core::{SshFixture, Target};

pub(super) static RUNNING: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn vs_movie_test_pump();
}

fn advance(cx: &mut VisualTestContext) {
    unsafe { vs_movie_test_pump() };
    cx.executor().advance_clock(Duration::from_millis(25));
    cx.run_until_parked();
}

#[track_caller]
fn wait(cx: &mut VisualTestContext, mut ready: impl FnMut(&mut VisualTestContext) -> bool) {
    let until = Instant::now() + Duration::from_secs(45);
    while !ready(cx) {
        assert!(Instant::now() < until, "GPUI fixture did not settle");
        advance(cx);
    }
}

#[track_caller]
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    wait(cx, |cx| cx.debug_bounds(selector).is_some());
    let point = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_click(point, Default::default());
    cx.run_until_parked();
}

fn inspect<T>(cx: &VisualTestContext, ws: &Entity<Workspace>, read: impl FnOnce(&Movie) -> T) -> T {
    cx.read_entity(ws, |w, _| {
        let doc = w
            .documents
            .tabs
            .iter()
            .find(|d| Some(d.id) == w.active)
            .unwrap();
        let Preview::Movie(movie) = &doc.preview else {
            panic!("expected movie")
        };
        assert!(movie.error.is_none(), "{:?}", movie.error);
        read(movie)
    })
}

fn verify_bytes(file: &MovieFile, source: &Path) {
    let snapshot = File::from(file.descriptor().try_clone_to_owned().unwrap());
    let mut input = File::open(source).unwrap();
    let mut block = [0; 32768];
    let mut expected = [0; 32768];
    let mut offset = 0;
    loop {
        let n = input.read(&mut expected).unwrap();
        if n == 0 {
            break;
        }
        snapshot.read_exact_at(&mut block[..n], offset).unwrap();
        assert!(block[..n] == expected[..n]);
        offset += n as u64;
    }
    assert_eq!(offset, file.size());
    assert_eq!(snapshot.read_at(&mut block[..1], offset).unwrap(), 0);
}

fn sample(cx: &VisualTestContext, ws: &Entity<Workspace>, late: bool) {
    inspect(cx, ws, |movie| {
        let image = movie.image.as_ref().unwrap();
        let bgra = &image.as_bytes(0).unwrap()[..4];
        let hz = movie.status.hz;
        let seconds = movie.status.position;
        eprintln!("  t={seconds:.3} s, BGRA={bgra:?}, decoded PCM={hz} Hz");
        if late {
            assert!(bgra[0] > 215 && bgra[1] > 215 && bgra[2] < 40);
            assert!(hz.abs_diff(1320) < 18);
        } else {
            assert!(bgra[0] < 40 && bgra[1] < 40 && bgra[2] > 215);
            assert!(hz.abs_diff(440) < 10);
        }
    });
}

fn seek(cx: &mut VisualTestContext, fraction: f32) {
    let b = cx.debug_bounds("movie-timeline").unwrap();
    let mut point = b.center();
    point.x = b.left() + b.size.width * fraction;
    cx.simulate_click(point, Default::default());
    cx.run_until_parked();
}

fn paused_seeks(cx: &mut VisualTestContext, ws: &Entity<Workspace>, remote: bool) {
    let check = |cx: &mut VisualTestContext, expected: f64| {
        cx.run_until_parked();
        wait(cx, |cx| inspect(cx, ws, |m| !m.status.seeking));
        inspect(cx, ws, |m| {
            assert!(m.ready && !m.playing && m.snapshot.is_some());
            assert!((m.status.position - expected).abs() < 0.002);
            let pixel = &m.image.as_ref().unwrap().as_bytes(0).unwrap()[..4];
            if expected < 6. {
                assert!(pixel[2] > 215 && pixel[0] < 40);
            } else {
                assert!(pixel[2] < 40 && pixel[0] > 215);
            }
        });
        assert!(cx.debug_bounds("movie-play").is_some());
    };
    if remote {
        click(cx, "movie-back");
    } else {
        cx.simulate_keystrokes("left");
    }
    check(cx, 0.);
    for seconds in [3.840, 3.840, 3.845] {
        seek(cx, seconds as f32 / 8.);
        check(cx, seconds);
    }
    for _ in 0..2 {
        cx.simulate_keystrokes("right");
        check(cx, 7.95);
    }
    for fraction in [0.12, 0.89, 0.30, 0.94] {
        seek(cx, fraction);
    }
    check(cx, 7.52);
    cx.simulate_keystrokes("left left left");
    check(cx, 0.);
    if remote {
        // Let the real watchdog interval elapse before exercising Play.
        let start = Instant::now();
        while start.elapsed() <= TIMEOUT + Duration::from_millis(100) {
            advance(cx);
        }
        check(cx, 0.);
    }
    eprintln!("  paused seeks: start, same sample 3.840→3.845, end, rapid reverse to start");
}

fn stalled_seek(cx: &mut VisualTestContext, ws: &Entity<Workspace>, source: &Path) {
    cx.simulate_keystrokes("ctrl-o");
    cx.simulate_path_prompt_response(|_| Some(vec![source.to_owned()]));
    wait(cx, |cx| cx.debug_bounds("movie-play").is_some());
    seek(cx, 0.86);
    assert!(inspect(cx, ws, |m| m.status.seeking));
    // Withhold the AVPlayer main-queue completion across the real deadline.
    // Let the GPUI watchdog run first, then drain the late completion.
    std::thread::sleep(TIMEOUT + Duration::from_millis(100));
    cx.executor().advance_clock(Duration::from_millis(25));
    cx.run_until_parked();
    for _ in 0..2 {
        cx.read_entity(ws, |w, _| {
            assert!(w.documents.player.is_none());
            let Preview::Movie(m) = &w.documents.tabs[0].preview else {
                panic!("lost stalled page")
            };
            assert_eq!(m.error, Some(STALLED));
            assert!(m.snapshot.is_none() && m.image.is_none());
        });
        advance(cx);
    }
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    eprintln!("blocked seek timed out; delayed native completion did not restore preview");
}

fn exercise(cx: &mut VisualTestContext, ws: &Entity<Workspace>, source: &Path, remote: bool) {
    wait(cx, |cx| {
        cx.read_entity(ws, |w, _| {
            assert!(w.notice.is_none(), "{:?}", w.notice);
            !w.documents.opening && w.documents.player.is_some()
        })
    });
    wait(cx, |cx| inspect(cx, ws, |m| m.ready));
    cx.read_entity(ws, |w, _| {
        let doc = w.documents.tabs.last().unwrap();
        assert!(w.active_editor().is_none() && doc.preview.read_only());
        assert!(doc.original.is_empty() && doc.retained() == BUDGET);
        assert_eq!(doc.remote.is_some(), remote);
    });
    let (duration, bytes) = inspect(cx, ws, |movie| {
        assert!(!movie.playing && movie.status.audio && movie.status.position == 0.);
        let file = movie.snapshot.as_ref().unwrap();
        verify_bytes(file, source);
        (movie.status.duration, file.size())
    });
    eprintln!(
        "{} {:?} {bytes} B, complete snapshot + EOF, no autoplay",
        if remote { "SFTP" } else { "local" },
        source.file_name().unwrap()
    );
    if source.ends_with("small.mp4") {
        assert!((duration - 8.).abs() < 0.002);
        paused_seeks(cx, ws, remote);
    }
    click(cx, "movie-mute");
    assert!(inspect(cx, ws, |m| m.muted));
    click(cx, "movie-mute");
    assert!(!inspect(cx, ws, |m| m.muted));
    let first = inspect(cx, ws, |m| m.image.as_ref().unwrap().id);
    click(cx, "movie-play");
    wait(cx, |cx| inspect(cx, ws, |m| m.status.position > 0.35));
    assert!(inspect(cx, ws, |m| m.image.as_ref().unwrap().id != first));
    sample(cx, ws, false);
    click(cx, "movie-play");
    for _ in 0..5 {
        advance(cx);
    }
    assert!(!inspect(cx, ws, |m| m.playing));
    let native_clock = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            ws.update(cx, |w, _| {
                w.documents
                    .player
                    .as_mut()
                    .unwrap()
                    .decoder
                    .poll()
                    .unwrap()
                    .0
                    .position
            })
        })
    };
    let paused = native_clock(cx);
    for _ in 0..12 {
        advance(cx);
    }
    assert!((native_clock(cx) - paused).abs() < 0.005);
    cx.simulate_keystrokes("right");
    cx.run_until_parked();
    wait(cx, |cx| {
        inspect(cx, ws, |m| {
            !m.status.seeking && (m.status.position - paused - 5.).abs() < 0.1
        })
    });
    click(cx, "movie-back");
    wait(cx, |cx| {
        inspect(cx, ws, |m| {
            !m.status.seeking && (m.status.position - paused).abs() < 0.1
        })
    });
    seek(cx, 0.86);
    wait(cx, |cx| {
        inspect(cx, ws, |m| {
            !m.status.seeking && m.status.position > duration * 0.8
        })
    });
    inspect(cx, ws, |m| {
        assert!(!m.playing && (m.status.position - duration * 0.86).abs() < 0.1);
        eprintln!(
            "  paused at {paused:.3}, seek {:.3}/{duration:.3}",
            m.status.position
        );
    });
    click(cx, "movie-play");
    wait(cx, |cx| {
        inspect(cx, ws, |m| {
            m.status.position > duration * 0.9 && m.status.hz > 1200
        })
    });
    sample(cx, ws, true);
    if !remote && duration < 10. {
        wait(cx, |cx| inspect(cx, ws, |m| m.status.ended && !m.playing));
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
        wait(cx, |cx| {
            inspect(cx, ws, |m| {
                m.playing && m.status.position > 0.1 && m.status.position < 1.
            })
        });
        eprintln!("  reached end; Space replayed from the beginning");
    }
    if remote {
        cx.simulate_keystrokes("ctrl-tab");
        cx.run_until_parked();
        cx.read_entity(ws, |w, _| assert!(w.documents.player.is_none()));
        cx.simulate_keystrokes("ctrl-tab");
        cx.run_until_parked();
        wait(cx, |cx| inspect(cx, ws, |m| m.ready));
        assert!(inspect(cx, ws, |m| !m.playing && m.status.position > duration * 0.8));
        eprintln!("  switched tabs; released player and resumed paused at late cue");
    }
    cx.simulate_keystrokes("ctrl-s ctrl-w");
    cx.run_until_parked();
    cx.read_entity(ws, |w, _| {
        assert!(w.documents.tabs.is_empty() && w.documents.player.is_none())
    });
}

fn workspace<'a>(
    app: &'a mut TestAppContext,
    fixture: &SshFixture,
    home: &Path,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    app.update(|cx| {
        panels::init(cx);
        cx.set_global(crate::terminal::PreferenceStore(Ok(home.to_owned())));
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences::default());
    });
    let (ws, cx) = app.add_window_view(|w, cx| {
        Workspace::new(Ok(fixture.backend.clone()), None, Ok(None), w, cx)
    });
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    (ws, cx)
}

fn connect(cx: &mut VisualTestContext, ws: &Entity<Workspace>, fixture: &SshFixture) {
    let first = fixture.auth.load(Ordering::SeqCst) == 0;
    cx.update(|window, cx| {
        ws.update(cx, |w, cx| {
            w.launch(
                fixture.profile.name.clone(),
                Target::Saved(fixture.profile.id.clone()),
                window,
                cx,
            );
        })
    });
    if first {
        click(cx, "trust-and-connect");
    }
    wait(cx, |cx| {
        cx.read_entity(ws, |w, cx| {
            w.current().unwrap().read(cx).connected.is_some()
        })
    });
}

fn upload(cx: &mut VisualTestContext, files: Vec<std::path::PathBuf>) {
    click(cx, "toolbar-Files");
    click(cx, "Upload");
    cx.simulate_path_prompt_response(|_| Some(files));
    cx.run_until_parked();
    click(cx, "Confirm upload");
}

impl Workspace {
    pub(crate) fn verify_mp4() {
        RUNNING.store(true, Ordering::Relaxed);
        let args: Vec<_> = std::env::args_os().collect();
        let input = Path::new(&args[2]);
        let output = Path::new(&args[3]);
        fs::create_dir(output).unwrap();
        let small = input.join("small.mp4");
        let large = input.join("large.mp4");
        let fixture = SshFixture::new();
        let home = tempfile::tempdir().unwrap();
        let mut app = TestAppContext::single();
        let (ws, cx) = workspace(&mut app, &fixture, home.path());
        for path in [&small, &large] {
            cx.simulate_keystrokes("ctrl-o");
            assert!(cx.did_prompt_for_paths());
            cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
            cx.run_until_parked();
            exercise(cx, &ws, path, false);
        }
        stalled_seek(cx, &ws, &small);
        cx.simulate_keystrokes("ctrl-o");
        cx.simulate_path_prompt_response(|_| Some(vec![input.join("codec-control.mp4")]));
        cx.run_until_parked();
        wait(cx, |cx| {
            cx.read_entity(&ws, |w, _| w.documents.tabs.iter().any(|doc| {
            matches!(&doc.preview, Preview::Movie(m) if m.error == Some(BAD) && m.snapshot.is_none())
        }))
        });
        cx.simulate_keystrokes("ctrl-w");
        cx.run_until_parked();
        eprintln!("MPEG-4 Part 2: rejected, no retained snapshot");
        connect(cx, &ws, &fixture);
        let paused = home.path().join("paused.mp4");
        fs::copy(&small, &paused).unwrap();
        upload(cx, vec![small.clone(), large.clone(), paused.clone()]);
        wait(cx, |cx| cx.debug_bounds("files-row-2").is_some());
        click(cx, "files-row-1");
        let channels = fixture.sftp_counts().0;
        click(cx, "Open in tab");
        wait(cx, |_| fixture.sftp_counts().0 > channels);
        click(cx, "movie-cancel");
        fixture.release_observation();
        cx.read_entity(&ws, |w, _| {
            assert!(!w.documents.opening && w.documents.tabs.is_empty())
        });
        eprintln!("pending SFTP open cancelled through the UI");
        for (row, path) in [("files-row-2", &small), ("files-row-0", &large)] {
            click(cx, row);
            click(cx, "Open in tab");
            exercise(cx, &ws, path, true);
        }
        click(cx, "files-row-2");
        click(cx, "Open in tab");
        wait(cx, |cx| cx.debug_bounds("movie-play").is_some());
        assert!(inspect(cx, &ws, |m| !m.playing && m.status.position == 0.));
        click(cx, "movie-play");
        wait(cx, |cx| inspect(cx, &ws, |m| m.status.position > 0.1));
        let ssh = inspect(cx, &ws, |m| m.origin.as_ref().unwrap().upgrade().unwrap());
        cx.read_entity(&ssh, |s, _| s.disconnect_for_test());
        wait(cx, |cx| {
            cx.read_entity(&ws, |w, _| w.documents.player.is_none() && w.documents.tabs.iter().any(|doc| {
            matches!(&doc.preview, Preview::Movie(m) if m.snapshot.is_none() && m.image.is_none() && !m.playing && m.error == Some(DISCONNECTED))
        }))
        });
        eprintln!("reopen paused; live SSH disconnect released video and snapshot");
        assert_eq!(fixture.auth.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.sftp_counts().1, 0);
        for exit in [
            lifetime::Exit::Close,
            lifetime::Exit::Detach,
            lifetime::Exit::Disconnect,
        ] {
            lifetime::pending_exit(&paused, &large, exit);
        }
        lifetime::owner_exit(&small, false);
        lifetime::owner_exit(&small, true);
        metal(&large, output);
    }
}

fn metal(source: &Path, output: &Path) {
    let text = Arc::new(gpui_platform_apple::AppleTextSystem::new());
    let mut cx = HeadlessAppContext::with_platform(
        text,
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences {
            language: crate::i18n::Language::Zh,
            glass_enabled: false,
            ..Preferences::default()
        });
        panels::input_colors("paper-white", cx);
    });
    let source = source.to_owned();
    let view = cx
        .open_window(size(px(960.), px(640.)), move |w, cx| {
            cx.new(|cx| {
                let mut ws = Workspace::new(Err("No backend".into()), None, Ok(None), w, cx);
                ws.queue_local_paths([source], w, cx);
                ws
            })
        })
        .unwrap();
    cx.simulate_window_scale_factor_change(view.into(), 1.);
    for late in [false, true] {
        if late {
            view.update(&mut cx, |ws, _, cx| {
                Movie::action(ws, ws.active.unwrap(), Action::Seek(0.86), cx)
            })
            .unwrap();
        }
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            unsafe { vs_movie_test_pump() };
            cx.advance_clock(Duration::from_millis(25));
            cx.run_until_parked();
            cx.update_window(view.into(), |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
            let frame = cx.capture_screenshot(view.into()).unwrap();
            let [r, g, b, _] = frame.get_pixel(480, 195).0;
            if (late && r < 40 && g > 215 && b > 215) || (!late && r > 215 && g < 40 && b < 40) {
                let name = if late { "late.png" } else { "early.png" };
                frame.save(output.join(name)).unwrap();
                eprintln!("Metal {name} RGB={r} {g} {b}");
                break;
            }
            assert!(Instant::now() < until, "Metal marker not visible");
        }
    }
}
