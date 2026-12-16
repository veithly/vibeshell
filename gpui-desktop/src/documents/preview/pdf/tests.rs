use super::*;
use crate::{Theme, panels, terminal::Preferences};
use gpui::{VisualTestContext, size};
use std::fs;

impl Workspace {
    pub(crate) fn assert_pdf_fixture(&self, index: u32, remote: bool) {
        assert!(self.active_editor().is_none() && self.documents.pending().is_none());
        let doc = self
            .documents
            .tabs
            .iter()
            .find(|d| Some(d.id) == self.active)
            .unwrap();
        assert_eq!(doc.remote.is_some(), remote);
        let Preview::Pdf(pdf) = &doc.preview else {
            panic!("not a PDF")
        };
        assert_eq!((pdf.current, pdf.pages), (index, 2));
        assert!(pdf.error.is_none() && pdf.pending.is_none());
        assert_eq!(
            doc.retained(),
            pdf_worker::PAGE_BUDGET + pdf_worker::FIXTURE.len()
        );
        let pixels = pdf.image.as_bytes(0).unwrap();
        let size = pdf.image.size(0);
        let (width, height) = (
            u32::from(size.width) as usize,
            u32::from(size.height) as usize,
        );
        #[cfg(target_os = "macos")]
        assert_eq!((width, height), (1280, 800));
        #[cfg(windows)]
        assert!((640..=1280).contains(&width) && (400..=1280).contains(&height));
        assert_eq!(pixels.len(), width * height * 4);
        let center = &pixels[(height / 2 * width + width / 2) * 4..][..4];
        if index == 1 {
            assert!(
                center[2] > 220 && center[1] < 30 && center[0] < 30,
                "{center:?}"
            );
        } else {
            assert!(
                center[0] > 220 && center[1] > 70 && center[2] < 30,
                "{center:?}"
            );
        }
        // The dark heading belongs above, not beneath the colored rectangle.
        let top = &pixels[..height / 5 * width * 4];
        assert!(
            top.chunks_exact(4)
                .filter(|p| p[..3].iter().all(|&v| v < 100))
                .count()
                > 200
        );
    }
}

#[gpui::test]
fn pdf_open_navigate_close_and_reopen(cx: &mut gpui::TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sample.PdF");
    fs::write(&path, pdf_worker::FIXTURE).unwrap();
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences::default());
    });
    let (workspace, cx) = cx.add_window_view(|win, cx| {
        Workspace::new(Err("No backend".into()), None, Ok(None), win, cx)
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
    for round in 0..2 {
        cx.simulate_keystrokes("ctrl-o");
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        cx.run_until_parked();
        assert!(cx.debug_bounds("pdf-pixels").is_some());
        assert!(cx.debug_bounds("pdf-prev").is_none());
        cx.read_entity(&workspace, |w, _| w.assert_pdf_fixture(1, false));
        if round == 0 {
            // Navigation must not re-open the source, nor should Save touch it.
            fs::write(&path, "replaced").unwrap();
        }
        click(cx, "pdf-next");
        assert!(cx.debug_bounds("pdf-next").is_none());
        cx.read_entity(&workspace, |w, _| w.assert_pdf_fixture(2, false));
        click(cx, "pdf-prev");
        cx.read_entity(&workspace, |w, _| w.assert_pdf_fixture(1, false));
        cx.simulate_keystrokes("ctrl-s ctrl-w");
        cx.run_until_parked();
        cx.read_entity(&workspace, |w, _| assert!(w.documents.tabs.is_empty()));
        assert!(cx.debug_bounds("pdf-pixels").is_none());
        if round == 0 {
            assert_eq!(fs::read_to_string(&path).unwrap(), "replaced");
            fs::write(&path, pdf_worker::FIXTURE).unwrap();
        }
    }
    assert_eq!(fs::read_to_string(path).unwrap(), pdf_worker::FIXTURE);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires a Mac with a Metal device"]
fn pdf_pages_paint_in_metal() {
    use gpui::{HeadlessAppContext, size};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_owned();
    fs::write(root.join("sample.PDF"), pdf_worker::FIXTURE).unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui::NoopTextSystem::new()),
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        panels::init(cx);
        cx.set_global(Theme("paper-white".into()));
        cx.set_global(Preferences::default());
        panels::input_colors("paper-white", cx);
    });
    let window = cx
        .open_window(size(px(800.), px(600.)), move |win, cx| {
            cx.new(|cx| {
                let mut w = Workspace::new(Err("No backend".into()), None, Ok(None), win, cx);
                w.queue_documents(&root, ["sample.PDF".into()], win, cx);
                w
            })
        })
        .unwrap();
    cx.simulate_window_scale_factor_change(window.into(), 1.);
    for index in [1, 2, 1] {
        cx.run_until_parked();
        window
            .update(&mut cx, |w, win, cx| {
                Pdf::show(w, w.active.unwrap(), index, win, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |w, _, _| w.assert_pdf_fixture(index, false))
            .unwrap();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        let frame = cx.capture_screenshot(window.into()).unwrap();
        assert_eq!(frame.dimensions(), (800, 600));
        let pixel = frame.get_pixel(400, 355);
        eprintln!("Metal page {index} center: {pixel:?}");
        if index == 1 {
            assert!(pixel[0] > 220 && pixel[2] < 30);
        } else {
            assert!(pixel[0] < 30 && pixel[2] > 220 && pixel[1] > 70);
        }
    }
}
