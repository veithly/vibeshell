//! Ordinary file reviews use the visible pane, not the enclosing window.
//! Keep the warning fixed while scrolling through long paths.
use super::*;
use gpui::{
    AnyWindowHandle, AvailableSpace, Bounds, KeyDownEvent, Modifiers, Pixels, ScrollHandle, Size,
    container_query, size,
};

const WIDTH: f32 = 240.;
const LINE: f32 = 19.;
const GAP: f32 = 4.;
const PATHS: f32 = LINE * 2.;
const MAX_PATHS: f32 = 160.;
const BUTTON: f32 = 28.;
const FIELD: f32 = 32.;
// Panel title (49) and the body padding (20) precede the review.
const MIN_PANE: f32 = 49. + 20. + BUTTON;

#[derive(Default)]
pub(super) struct Layout {
    visible: Option<(AnyWindowHandle, Size<Pixels>, Bounds<Pixels>)>,
    revision: u64,
    paths: ScrollHandle,
}

impl Layout {
    fn measure(&mut self, window: &Window, fits: bool) {
        let visible = fits.then(|| {
            (
                window.window_handle(),
                window.viewport_size(),
                window.content_mask().bounds,
            )
        });
        if self.visible != visible {
            // A mouse-up after a round trip through a different split must
            // never complete the mouse-down from the previous geometry.
            self.revision = self.revision.wrapping_add(1);
            self.visible = visible;
        }
    }

    pub(super) fn reset(&mut self) {
        self.visible = None;
        self.paths.set_offset(Default::default());
    }

    pub(super) fn can_confirm(&self, window: &Window) -> bool {
        let Some((owner, viewport, mask)) = self.visible else {
            return false;
        };
        let paths = self.paths.bounds().intersect(&mask);
        owner == window.window_handle()
            && viewport == window.viewport_size()
            && paths.size.width >= px(WIDTH)
            && paths.size.height >= px(PATHS)
    }
}

impl Panels {
    // PressEnter loses the repeat flag. A held key must not become a fresh
    // confirmation when resizing makes the review actionable.
    fn prompt_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key != "enter" || event.prefer_character_input {
            return;
        }
        let Some(Prompt::Path(field) | Prompt::Mkdir(field) | Prompt::Rename(_, field)) =
            &self.files.prompt
        else {
            return;
        };
        let input = field.read(cx);
        if !input.focus_handle(cx).is_focused(window) || input.is_composing() {
            return;
        }
        let m = event.keystroke.modifiers;
        if m.modified() && m != Modifiers::shift() && m != Modifiers::secondary_key(cx) {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
        if !event.is_held {
            self.confirm(window, cx);
        }
    }

    fn cancel_prompt(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.files.prompt = None;
        self.files.notice = None;
    }

    // At the smallest split the padded body has no room even for Cancel.
    pub(super) fn prompt_header(&self, p: Palette, cx: &Context<Self>) -> Div {
        let cancel = button(cx, p, "Cancel", Self::cancel_prompt);
        let hint = localized!(cx, "Enlarge pane", "请放大窗格");
        div()
            .w(px(146.))
            .h(px(BUTTON))
            .child(container_query(move |_, w, _| {
                if w.content_mask().bounds.size.height < px(MIN_PANE) {
                    return row().flex_nowrap().text_size(px(12.)).child(cancel).child(
                        div()
                            .debug_selector(|| "file-prompt-header-hint".into())
                            .child(hint),
                    );
                }
                div()
            }))
    }

    pub(super) fn prompt_view(&self, p: Palette, cx: &Context<Self>) -> Div {
        div()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(container_query(cx.processor(
                move |this, area, window, cx| this.review_contents(area, window, p, cx),
            )))
    }

    fn review_contents(
        &mut self,
        area: Size<Pixels>,
        window: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(prompt) = &self.files.prompt else {
            return div();
        };
        let paths = |entries: &[Entry]| {
            entries
                .iter()
                .map(|entry| entry.path.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let document = || {
            self.files
                .document
                .as_ref()
                .map(|d| d.path.clone())
                .unwrap_or_default()
        };
        let (warning, objects, action, field) = match prompt {
            Prompt::Delete(_) => return div(),
            Prompt::InPlace => (
                localized!(
                    cx,
                    "Atomic replacement unavailable. Nothing was written. In-place overwrite can damage the original if interrupted. Cancel to keep editing.",
                    "无法原子替换，尚未写入。原位覆盖若中断，可能损坏原文件。取消可继续编辑。"
                ),
                document(),
                "Overwrite in place",
                None,
            ),
            Prompt::Save => (
                if self.files.is_local() {
                    localized!(
                        cx,
                        "Replace the file on disk with your edited text?",
                        "用编辑后的文本替换磁盘上的文件？"
                    )
                } else {
                    localized!(
                        cx,
                        "Stage and replace this remote file? Owner and mode are checked. ACLs, hard links and extended attributes may change. Avoid concurrent saves.",
                        "暂存并替换远端文件？将核对所有者和权限。访问控制列表、硬链接和扩展属性可能改变。请勿同时保存。"
                    )
                },
                document(),
                "Confirm save",
                None,
            ),
            Prompt::Discard => (
                localized!(cx, "Discard unsaved changes?", "放弃未保存的更改？"),
                document(),
                "Discard",
                None,
            ),
            Prompt::Path(field) => (
                tr(cx, "Go to directory").to_owned(),
                self.files.location.clone(),
                "Go",
                Some(field),
            ),
            Prompt::Mkdir(field) => (
                localized!(cx, "New folder in", "新建文件夹的位置"),
                self.files.location.clone(),
                "Create",
                Some(field),
            ),
            Prompt::Rename(entry, field) => (
                tr(cx, "Rename").to_owned(),
                entry.path.clone(),
                "Apply",
                Some(field),
            ),
            Prompt::Update(review) => (
                review.warning(cx),
                review.details(cx),
                review.action(),
                None,
            ),
            Prompt::Transfer(plan) => (
                plan.warning(cx),
                plan.review(cx),
                if plan.direction == Direction::Upload {
                    "Confirm upload"
                } else {
                    "Confirm download"
                },
                None,
            ),
            Prompt::Compress {
                input,
                format,
                entries,
            } => (
                if entries.len() == 1 {
                    localized!(
                        cx,
                        "Compress as .{format} without replacing existing files:",
                        "压缩为 .{format}，不会覆盖已有文件："
                    )
                } else {
                    localized!(
                        cx,
                        "Compress {} items as .{format} without replacing existing files:",
                        "将 {} 项压缩为 .{format}，不会覆盖已有文件：",
                        entries.len()
                    )
                },
                paths(entries),
                "Compress",
                Some(input),
            ),
            Prompt::Extract(entries) => (
                localized!(
                    cx,
                    "Extract here? Only use trusted archives. Existing files may be overwritten.",
                    "解压到此处？请仅解压可信的压缩包，已有文件可能被覆盖。"
                ),
                format!("{}\n{}", self.files.location, paths(entries)),
                "Extract",
                None,
            ),
        };
        let mask = window.content_mask().bounds;
        let width = area.width.min(mask.size.width);
        let height = area.height.min(mask.size.height);
        let title = || {
            div()
                .w(width)
                .flex_none()
                .line_height(px(LINE))
                .debug_selector(|| "file-prompt-warning".into())
                .child(warning.clone())
        };
        let measured = title().into_any_element().layout_as_root(
            size(AvailableSpace::Definite(width), AvailableSpace::MaxContent),
            window,
            cx,
        );
        let controls = BUTTON + GAP + if field.is_some() { FIELD + GAP } else { 0. };
        let fits = width >= px(WIDTH) && height >= measured.height + px(GAP + PATHS + controls);
        let layout = &mut self.files.prompt_layout;
        layout.measure(window, fits);
        if height < px(BUTTON) {
            return div();
        }
        let objects = div()
            .debug_selector(|| "file-prompt-objects".into())
            .child(objects);
        let mut details = div()
            .id("file-confirmation-details")
            .debug_selector(|| "file-prompt-paths".into())
            .track_scroll(&layout.paths)
            .min_h_0()
            .max_h(px(MAX_PATHS))
            .overflow_y_scroll()
            .line_height(px(LINE));
        if let Some(Err(error)) = &self.files.notice {
            details = details.child(div().text_color(p.red).child(error.clone()));
        }
        let field = field.map(|f| {
            input(f, p)
                .debug_selector(|| "file-prompt-input".into())
                .on_key_down(cx.listener(Self::prompt_key))
        });
        let mut actions = row()
            .id(("file-prompt-actions", layout.revision as usize))
            // A cancelled press must not move focus to the terminal.
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .flex_none()
            .flex_nowrap();
        let cancel = button(cx, p, "Cancel", Self::cancel_prompt);
        let card = div().size_full().flex().flex_col().gap(px(GAP));
        if !fits {
            let hint = if width >= px(WIDTH) {
                localized!(cx, "Enlarge pane to confirm.", "请放大窗格后再确认。")
            } else {
                localized!(cx, "Enlarge pane", "请放大窗格")
            };
            // Don't squeeze a path down to a few clipped pixels just to
            // keep the field mounted. Its draft survives in the prompt.
            let inline = width >= px(320.) && height >= px(FIELD + GAP + PATHS);
            actions = actions
                .when(inline, |bar| bar.children(field))
                .child(
                    div()
                        .debug_selector(|| "file-prompt-hint".into())
                        .min_w_0()
                        .text_size(px(12.))
                        .text_color(p.fg_dark)
                        .child(hint),
                )
                .child(cancel);
            return card
                .when(height >= px(BUTTON + GAP + PATHS), |v| {
                    v.child(details.flex_1().child(title()).child(objects))
                })
                .child(actions);
        }
        let danger = matches!(
            prompt,
            Prompt::Discard | Prompt::InPlace | Prompt::Extract(_)
        );
        let replacing = matches!(prompt, Prompt::Update(review) if review.replaces());
        let danger = danger || replacing;
        let confirm = button(cx, p, action, |this, window, cx| this.confirm(window, cx))
            .text_color(if danger { p.red } else { p.accent });
        // Keep publication away from the preceding Compare button: a
        // second click at that point must never authorize replacement.
        let actions = if replacing {
            actions.child(cancel).child(div().flex_1()).child(confirm)
        } else {
            actions.child(confirm).child(cancel)
        };
        card.child(title())
            .child(details.min_h(px(PATHS)).child(objects))
            .when_some(field, |card, field| {
                card.child(row().flex_none().child(field))
            })
            .child(actions)
            // The disabled listing (or live draft) stays in context on
            // tall panes, but may never displace a warning or path.
            .when(
                height >= measured.height + px(GAP + MAX_PATHS + controls + 180.),
                |card| {
                    let below = if self.files.document.is_some() {
                        self.editor_view(window, p, cx)
                    } else {
                        self.browser_area(p, cx)
                    };
                    card.child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .mt(px(6.))
                            .pt(px(8.))
                            .border_t_1()
                            .border_color(p.bg_hl)
                            .child(below),
                    )
                },
            )
    }
}
