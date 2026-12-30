use super::*;
use std::io::{Cursor, Write};

fn png() -> Vec<u8> {
    let mut encoded = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(3, 2, image::Rgba([255, 8, 72, 255]))
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    encoded.into_inner()
}

#[cfg(feature = "ui-tests")]
fn chime() -> Vec<u8> {
    let data: Vec<_> = (0..8000)
        .flat_map(|i| {
            let phase = i as f32 / 8000.;
            let volume = (phase * std::f32::consts::PI).sin();
            let amplitude = ((phase * 275. * std::f32::consts::TAU).sin() * volume * 26500.) as i16;
            amplitude.to_le_bytes()
        })
        .collect();
    wave::sample_wave(1, 1, 16, &data)
}

fn tar() -> Vec<u8> {
    let mut data = Vec::new();
    for name in ["docs/开发.md", "../never-extract"] {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[124..136].copy_from_slice(b"00000000003\0");
        header[148..156].fill(b' ');
        header[156] = b'0';
        let sum = header.iter().map(|&c| c as usize).sum::<usize>();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        data.extend_from_slice(&header);
        data.extend_from_slice(b"abc");
        data.extend_from_slice(&[0; 509]);
    }
    data.extend_from_slice(&[0; 1024]);
    data
}

fn zip() -> Vec<u8> {
    let mut local = [0u8; 30];
    local[..4].copy_from_slice(b"PK\x03\x04");
    local[26] = 4;
    let mut header = [0u8; 46];
    header[..4].copy_from_slice(b"PK\x01\x02");
    header[28] = 4;
    let mut end = [0u8; 22];
    end[..4].copy_from_slice(b"PK\x05\x06");
    end[8] = 1;
    end[10] = 1;
    end[12] = 50;
    end[16] = 34;
    [&local[..], b"a/b/", &header, b"a/b/", &end].concat()
}

#[test]
fn bounded_bytes_reject_wrong_formats_and_excessive_payloads() {
    for name in [
        "image.png",
        "archive.zip",
        "archive.tar",
        "archive.tgz",
        "doc.pdf",
    ] {
        assert!(from_bytes(Path::new(name), b"not this format".to_vec()).is_err());
    }
    assert!(from_bytes(Path::new("doc.md"), vec![0]).is_err());
    assert!(from_bytes(Path::new("doc.md"), vec![b'a'; 4 * 1024 * 1024 + 1]).is_err());
    assert!(from_bytes(Path::new("huge.png"), vec![1; INPUT_LIMIT + 1]).is_err());
    let loaded = from_bytes(Path::new("notes.md"), b"\r\n# Header\r\n".to_vec()).unwrap();
    assert_eq!(loaded.text, "\r\n# Header\r\n");
    assert!(matches!(loaded.preview, Preview::Markdown(Mode::Split)));
}

#[test]
fn decoded_static_image_is_bgra_and_charged_to_batch() {
    let loaded = from_bytes(Path::new("demo.PNG"), png()).unwrap();
    assert!(loaded.preview.read_only() && !loaded.preview.has_editor());
    assert_eq!(loaded.preview.memory(), 24);
    let Preview::Raster(view) = loaded.preview else {
        panic!()
    };
    assert_eq!(&view.image.as_bytes(0).unwrap()[..4], &[72, 8, 255, 255]);
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("test.png");
    std::fs::write(&path, png()).unwrap();
    let batch = super::super::io::load(vec![path], vec![], super::super::io::BATCH_LIMIT - 20);
    assert!(batch.files.is_empty() && batch.error.is_some());
}

#[test]
fn zip_and_compressed_tar_are_list_only_and_validate_directory() {
    let mut data = zip();
    let entries = archive::zip(&data).unwrap().entries;
    assert_eq!(entries.len(), 1);
    assert!(entries[0].folder);
    assert_eq!(entries[0].name, "a/b/");
    data[30] = b'z';
    assert!(archive::zip(&data).is_err());
    for end in 0..data.len() {
        assert!(archive::zip(&data[..end]).is_err());
    }

    let mut data = tar();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&data).unwrap();
    let encoded = gz.finish().unwrap();
    let loaded = from_bytes(Path::new("package.tar.GZ"), encoded).unwrap();
    let Preview::Archive(list) = loaded.preview else {
        panic!()
    };
    assert_eq!(list.matches("开发.MD"), [0]);
    assert_eq!(list.matches("never"), [1]);
    assert_eq!(list.entries[1].size, 3);
    assert_eq!(list.entries[1].name, "../never-extract");
    data[0] = b'!';
    assert!(archive::tar(&data).is_err());
}

#[test]
fn all_markdown_embeds_use_the_same_local_placeholder() {
    let ids: Vec<_> = [
        "file:///not-loaded",
        "https://example.invalid/image",
        "data:image/png;base64,AA==",
    ]
    .into_iter()
    .map(|url| {
        let ImageSource::Render(image) = offline_image(&url.into()) else {
            panic!()
        };
        image.id
    })
    .collect();
    assert_eq!(ids[0], ids[1]);
    assert_eq!(ids[1], ids[2]);
}

#[cfg(all(feature = "ui-tests", debug_assertions))]
#[gpui::test]
fn previews_from_open_shortcut_preserve_source_and_only_save_edits(cx: &mut gpui::TestAppContext) {
    use crate::{Theme, panels, terminal::Preferences};
    use gpui::{VisualTestContext, size};
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let note = tmp.path().join("note.md");
    let picture = tmp.path().join("image.png");
    let package = tmp.path().join("sample.tar");
    let source = "# Hello\n\n[link](https://example.invalid/) ![blocked](file:///not-loaded)\n";
    fs::write(&note, source).unwrap();
    fs::write(&picture, png()).unwrap();
    fs::write(&package, tar()).unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences::default());
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(Err("No backend".into()), None, Ok(None), window, cx)
    });
    cx.simulate_resize(size(px(1100.), px(700.)));
    cx.run_until_parked();
    let click = |cx: &mut VisualTestContext, selector| {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        cx.simulate_click(bounds.center(), Default::default());
        cx.run_until_parked();
    };
    cx.simulate_keystrokes("ctrl-o");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| {
        Some(vec![package.clone(), picture.clone(), note.clone()])
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("markdown-body").is_some());
    click(cx, "source-mode");
    assert!(cx.debug_bounds("markdown-body").is_none());
    cx.simulate_input("edit");
    cx.run_until_parked();
    click(cx, "preview-mode");
    assert!(cx.debug_bounds("markdown-body").is_some());
    cx.read_entity(&workspace, |w, _| {
        assert!(w.active_editor().is_none());
        assert!(w.documents.pending().is_some());
    });
    assert_eq!(fs::read_to_string(&note).unwrap(), source);
    click(cx, "split-mode");
    cx.read_entity(&workspace, |w, cx| {
        assert!(w.active_editor().unwrap().read(cx).value().contains("edit"))
    });
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert!(fs::read_to_string(&note).unwrap().contains("edit"));
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert!(cx.debug_bounds("raster-pixels").is_some());
    click(cx, "raster-in");
    click(cx, "raster-rotate");
    cx.read_entity(&workspace, |w, _| {
        assert!(w.active_editor().is_none());
        let Preview::Raster(raster) = &w.documents.tabs[1].preview else {
            panic!()
        };
        assert_eq!(raster.image.size(0).width.0, 2);
    });
    cx.simulate_keystrokes("ctrl-s ctrl-w");
    cx.run_until_parked();
    assert_eq!(fs::read(&picture).unwrap(), png());
    assert!(cx.debug_bounds("archive-entry-0").is_some());
    assert!(cx.debug_bounds("archive-entry-1").is_some());
    click(cx, "archive-search");
    cx.simulate_input("never");
    cx.run_until_parked();
    assert!(cx.debug_bounds("archive-entry-0").is_none());
    assert!(cx.debug_bounds("archive-entry-1").is_some());
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| assert_eq!(w.page_ids().count(), 0));
    assert_eq!(fs::read(&package).unwrap(), tar());
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 3);
}

#[cfg(all(feature = "ui-tests", debug_assertions))]
#[gpui::test]
fn open_waveform_inspect_cursor_and_close_without_writing(cx: &mut gpui::TestAppContext) {
    use crate::{Theme, panels};
    use gpui::{VisualTestContext, size};
    use std::fs;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("chime.WAV");
    let original = chime();
    fs::write(&path, &original).unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(Err("No backend".into()), None, Ok(None), window, cx)
    });
    cx.simulate_resize(size(px(900.), px(600.)));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-o");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
    cx.run_until_parked();
    let current_frame = |cx: &mut VisualTestContext| {
        cx.read_entity(&workspace, |w, _| {
            let Preview::Wave(wave) = &w.documents.tabs[0].preview else {
                panic!()
            };
            assert!(w.active_editor().is_none());
            assert_eq!(wave.frames, 8000);
            wave.frame
        })
    };
    assert_eq!(current_frame(cx), 0);
    let waveform = cx.debug_bounds("waveform").expect("Waveform rendered");
    cx.simulate_click(waveform.center(), Default::default());
    cx.run_until_parked();
    assert!((3999..=4001).contains(&current_frame(cx)));
    cx.simulate_keystrokes("ctrl-s ctrl-w");
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| assert_eq!(w.page_ids().count(), 0));
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[cfg(all(feature = "ui-tests", target_os = "linux"))]
#[test]
#[ignore = "requires a Vulkan adapter and disposable local previews"]
fn capture_previews() {
    use crate::{Theme, panels};
    use gpui::{HeadlessAppContext, size};
    use std::fs;
    let fixture = tempfile::tempdir().unwrap();
    let cwd = fixture.path();
    fs::write(cwd.join("image.png"), png()).unwrap();
    fs::write(cwd.join("package.tar"), tar()).unwrap();
    fs::write(cwd.join("chime.wav"), chime()).unwrap();
    fs::write(cwd.join("animation.gif"), gif(2)).unwrap();
    fs::write(cwd.join("note.md"), "# Deployment notes\n\n**Ready** for testing.\n\n- [x] SSH\n- [ ] Transfer\n\n> Staging only\n\n[Inert link](https://example.invalid)\n").unwrap();
    let out = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../test-results")
        .join(format!(
            "gpui-previews-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    fs::create_dir_all(&out).unwrap();
    eprintln!("Preview frames: {}", out.display());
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
    for name in [
        "image.png",
        "package.tar",
        "note.md",
        "chime.wav",
        "animation.gif",
    ] {
        let root = cwd.to_owned();
        let window = cx
            .open_window(size(px(800.), px(600.)), move |window, cx| {
                cx.new(|cx| {
                    let mut w =
                        Workspace::new(Err("No backend".into()), None, Ok(None), window, cx);
                    w.queue_documents(&root, [name.into()], window, cx);
                    w
                })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(window.into(), 1.);
        cx.run_until_parked();
        window
            .update(&mut cx, |w, _, _| assert_eq!(w.page_ids().count(), 1))
            .unwrap();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        let frame = cx.capture_screenshot(window.into()).unwrap();
        assert_eq!(frame.dimensions(), (800, 600));
        frame.save(out.join(format!("{name}.png"))).unwrap();
        if name == "image.png" {
            let pixel = frame.get_pixel(400, 350);
            assert!(
                pixel[0] > 200 && pixel[1] < 30 && pixel[2] < 110,
                "image color channels or size: {pixel:?}"
            );
        } else if name == "animation.gif" {
            assert!(frame.get_pixel(400, 350)[0] > 225 && frame.get_pixel(400, 350)[2] < 30);
            window
                .update(&mut cx, |w, _, cx| {
                    let Preview::Raster(raster) = &mut w.documents.tabs[0].preview else {
                        panic!()
                    };
                    raster.frame = 1;
                    cx.notify();
                })
                .unwrap();
            cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
            let next = cx.capture_screenshot(window.into()).unwrap();
            assert!(next.get_pixel(400, 350)[0] < 30 && next.get_pixel(400, 350)[2] > 225);
            next.save(out.join("animation-second-frame.png")).unwrap();
        } else if name == "chime.wav" {
            // A single vertical pixel column can cut through a near-zero
            // phase bucket. Compare bands instead of individual columns.
            let ink = |xmin, xmax| {
                (140..330)
                    .flat_map(|y| (xmin..xmax).map(move |x| (x, y)))
                    .filter(|&(x, y)| {
                        let p = frame.get_pixel(x, y);
                        p[2] > 150 && p[0] < 100 && p[1] < 140
                    })
                    .count()
            };
            assert!(ink(350, 450) > 7000, "missing waveform");
            assert!(ink(40, 100) < 2100, "waveform lost its amplitude envelope");
        } else {
            let ink = |x0, x1| {
                (160..380)
                    .flat_map(|y| (x0..x1).map(move |x| (x, y)))
                    .filter(|&(x, y)| frame.get_pixel(x, y)[0] < 130)
                    .count()
            };
            assert!(ink(0, 380) > 40, "missing source or archive content");
            if name == "note.md" {
                assert!(ink(410, 795) > 40, "missing rendered Markdown");
            }
        }
    }
}

#[cfg(all(feature = "ui-tests", target_os = "linux"))]
#[test]
#[ignore = "requires a Vulkan adapter and a disposable local image"]
fn capture_fit_rotation_keeps_both_halves_visible() {
    use crate::{Theme, panels};
    use gpui::{HeadlessAppContext, size};
    let fixture = tempfile::tempdir().unwrap();
    let picture = fixture.path().join("rotation.png");
    image::RgbaImage::from_fn(80, 40, |x, _| {
        if x < 40 {
            image::Rgba([255, 0, 0, 255])
        } else {
            image::Rgba([0, 0, 255, 255])
        }
    })
    .save(&picture)
    .unwrap();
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
    let window = cx
        .open_window(size(px(800.), px(600.)), move |window, cx| {
            cx.new(|cx| {
                let mut w = Workspace::new(Err("No backend".into()), None, Ok(None), window, cx);
                w.queue_local_paths([picture], window, cx);
                w
            })
        })
        .unwrap();
    cx.simulate_window_scale_factor_change(window.into(), 1.);
    cx.run_until_parked();
    let out = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../test-results")
        .join(format!(
            "gpui-fit-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    std::fs::create_dir_all(&out).unwrap();
    for (rotated, expected_ratio) in [(false, 2.0), (true, 0.5)] {
        if rotated {
            window
                .update(&mut cx, |w, window, cx| {
                    let Preview::Raster(raster) = &mut w.documents.tabs[0].preview else {
                        panic!()
                    };
                    cx.drop_image(raster.rotate().unwrap(), Some(window));
                    cx.notify();
                })
                .unwrap();
        }
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        let frame = cx.capture_screenshot(window.into()).unwrap();
        let mut min_x = 800;
        let mut min_y = 600;
        let mut max_x = 0;
        let mut max_y = 0;
        let mut red = 0;
        let mut blue = 0;
        for (x, y, p) in frame.enumerate_pixels() {
            if p[0] > 225 && p[1] < 30 && p[2] < 30 {
                red += 1;
            } else if p[2] > 225 && p[1] < 30 && p[0] < 30 {
                blue += 1;
            } else {
                continue;
            }
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        frame
            .save(out.join(if rotated {
                "rotated.png"
            } else {
                "original.png"
            }))
            .unwrap();
        eprintln!(
            "{} rotated={rotated}: red={red}, blue={blue}, bounds={min_x} {min_y} {max_x} {max_y}",
            out.display()
        );
        assert!(red > 40000 && blue > 40000);
        assert!((red as f32 / blue as f32 - 1.).abs() < 0.12);
        let ratio = (max_x - min_x + 1) as f32 / (max_y - min_y + 1) as f32;
        assert!(
            (ratio - expected_ratio).abs() < 0.07,
            "ratio {ratio} rotated={rotated}"
        );
    }
}

fn gif(count: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::gif::GifEncoder::new(&mut bytes)
        .encode_frames((0..count).map(|i| {
            let color = if i % 2 == 0 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
            image::Frame::from_parts(
                image::RgbaImage::from_pixel(4, 2, image::Rgba(color)),
                0,
                0,
                image::Delay::from_numer_denom_ms(80, 1),
            )
        }))
        .unwrap();
    bytes
}

fn webp() -> Vec<u8> {
    // Construct two full-canvas animation frames from the maintained WebP
    // encoder's output. The app itself uses image's WebP compositor.
    fn chunk(out: &mut Vec<u8>, label: &[u8; 4], payload: &[u8]) {
        out.extend(label);
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend(payload);
        if payload.len() % 2 != 0 {
            out.push(0);
        }
    }
    let mut body = b"WEBP".to_vec();
    chunk(&mut body, b"VP8X", &[2, 0, 0, 0, 3, 0, 0, 1, 0, 0]);
    chunk(&mut body, b"ANIM", &[0, 0, 0, 255, 0, 0]);
    for color in [[255, 0, 0, 255], [0, 0, 255, 255]] {
        let mut frame = vec![0, 0, 0, 0, 0, 0, 3, 0, 0, 1, 0, 0, 80, 0, 0, 2];
        let mut single = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut single)
            .encode(&color.repeat(8), 4, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        frame.extend(&single[12..]);
        chunk(&mut body, b"ANMF", &frame);
    }
    let mut file = b"RIFF".to_vec();
    file.extend((body.len() as u32).to_le_bytes());
    file.extend(body);
    file
}

#[test]
fn raster_animation_decodes_and_charges_every_gif_and_webp_frame() {
    for (name, bytes) in [("test.gif", gif(2)), ("test.webp", webp())] {
        let loaded = from_bytes(Path::new(name), bytes).unwrap();
        let Preview::Raster(mut raster) = loaded.preview else {
            panic!("missing animation")
        };
        assert_eq!(raster.image.frame_count(), 2);
        assert_eq!(raster.memory(), 64);
        assert_eq!(&raster.image.as_bytes(0).unwrap()[..4], &[0, 0, 255, 255]);
        assert_eq!(&raster.image.as_bytes(1).unwrap()[..4], &[255, 0, 0, 255]);
        assert_eq!(
            raster_animation::hold(&raster.image, 0),
            std::time::Duration::from_millis(80)
        );
        raster.rotate().unwrap();
        assert_eq!(raster.image.size(1).width.0, 2);
        assert_eq!(raster.image.size(1).height.0, 4);
        assert_eq!(&raster.image.as_bytes(1).unwrap()[..4], &[255, 0, 0, 255]);
    }
    let loaded = from_bytes(Path::new("long.gif"), gif(121)).unwrap();
    let Preview::Raster(raster) = loaded.preview else {
        panic!("missing still fallback")
    };
    assert_eq!(raster.image.frame_count(), 1);
    assert_eq!(raster.memory(), 32);
    assert!(raster.animation_limited);
}

#[cfg(all(feature = "ui-tests", debug_assertions))]
#[gpui::test]
fn raster_animation_requires_play_and_stops_after_last_frame(cx: &mut gpui::TestAppContext) {
    use crate::{Theme, panels};
    use gpui::{VisualTestContext, size};
    use std::{fs, time::Duration};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("demo.gif");
    let bytes = gif(2);
    fs::write(&path, &bytes).unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(Err("No backend".into()), None, Ok(None), window, cx)
    });
    cx.simulate_resize(size(px(900.), px(650.)));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-o");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
    cx.run_until_parked();
    let advance = |cx: &mut VisualTestContext, millis| {
        cx.executor().advance_clock(Duration::from_millis(millis));
        cx.run_until_parked();
    };
    let frame = |cx: &mut VisualTestContext| {
        cx.read_entity(&workspace, |w, _| {
            let Preview::Raster(raster) = &w.documents.tabs[0].preview else {
                panic!()
            };
            raster.frame
        })
    };
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        let button = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        cx.simulate_click(button.center(), Default::default());
        cx.run_until_parked();
    };
    advance(cx, 100);
    assert_eq!(frame(cx), 0, "No autoplay");
    click(cx, "raster-next");
    assert_eq!(frame(cx), 1);
    click(cx, "raster-previous");
    assert_eq!(frame(cx), 0);
    click(cx, "raster-playback");
    advance(cx, 100);
    assert_eq!(frame(cx), 1);
    advance(cx, 120);
    assert_eq!(frame(cx), 1, "Play once keeps last frame");
    click(cx, "raster-playback");
    assert_eq!(frame(cx), 0, "Replay starts from the beginning");
    click(cx, "raster-playback");
    advance(cx, 100);
    assert_eq!(frame(cx), 0, "Pause cancels the timer");
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    cx.read_entity(&workspace, |w, _| assert!(w.documents.tabs.is_empty()));
    assert_eq!(fs::read(&path).unwrap(), bytes);
}
