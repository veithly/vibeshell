use super::*;
use gpui::{Size, Stateful, container_query, relative};

const ROW_HEIGHT: f32 = 29.;
const TILE_HEIGHT: f32 = 94.;
const COMPACT_BAR_HEIGHT: f32 = 28.;
const COMPACT_GAP: f32 = 5.;

// The full controls can occupy three rows, plus a two-line footer.
fn needs_compact_bar(width: Pixels, height: Pixels) -> bool {
    height < px(320.) || width < px(280.)
}

struct FileHint(String);

impl Render for FileHint {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(&cx.global::<crate::Theme>().0);
        div()
            .max_w(px(440.))
            .px_2()
            .py_1()
            .rounded_md()
            .shadow_md()
            .bg(p.bg_hl)
            .text_color(p.fg)
            .text_size(px(12.))
            .child(self.0.clone())
    }
}

fn glyph(entry: &Entry, size: f32, p: Palette) -> gpui::Svg {
    let (path, color) = if entry.is_dir {
        (icon::FILES, p.accent)
    } else if is_archive_name(&entry.name) {
        ("M3 5h18v4H3zM5 9v11h14V9M10 13h4", p.orange)
    } else {
        match FileKind::named(&entry.name) {
            FileKind::Raster => ("M3 4h18v16H3zM3 16l5-5 4 4 3-3 6 6M15 8h1", p.green),
            FileKind::Wave => ("M3 10v4M7 6v12M12 3v18M17 7v10M21 10v4", p.magenta),
            #[cfg(target_os = "macos")]
            FileKind::Movie => ("M3 5h18v14H3zM10 9l5 3-5 3z", p.magenta),
            #[cfg(any(target_os = "macos", all(windows, feature = "windows-pdf")))]
            FileKind::Pdf => (icon::DOCUMENT, p.red),
            FileKind::Text => (icon::DOCUMENT, p.cyan),
            _ => (icon::DOCUMENT, p.fg_dark),
        }
    };
    icon::icon(path, size, color).flex_none()
}

fn modified(entry: &Entry, detailed: bool) -> String {
    entry
        .modified
        .filter(|&stamp| stamp != 0)
        .and_then(|stamp| chrono::DateTime::from_timestamp(stamp.into(), 0))
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format(if detailed {
                    "%Y-%m-%d %H:%M:%S"
                } else {
                    "%Y-%m-%d"
                })
                .to_string()
        })
        .unwrap_or_else(|| "–".into())
}

fn checkbox(checked: bool, partial: bool, p: Palette) -> Div {
    div()
        .size(px(15.))
        .flex_none()
        .rounded_sm()
        .border_1()
        .border_color(p.fg_dark)
        .flex()
        .items_center()
        .justify_center()
        .when(checked || partial, |mark| {
            let path = if partial {
                "M5 12h14"
            } else {
                "M4 12l5 5L20 6"
            };
            mark.bg(p.accent)
                .border_color(p.accent)
                .child(icon::icon(path, 13., p.on_accent))
        })
}

impl Panels {
    pub(in crate::panels::files) fn browser_area(&self, p: Palette, cx: &Context<Self>) -> Div {
        let slot = || div().flex_1().min_h_0().overflow_hidden();
        let listing = slot().child(container_query(
            cx.processor(move |this, area, window, cx| this.directory_view(area, window, p, cx)),
        ));
        if (self.files.deleted.is_none() && self.files.archived.is_none()) || !self.files.ready() {
            return listing;
        }
        // A short split gets the full receipt and no underlying hit targets.
        // In a taller pane measure the listing *after* the receipt has wrapped.
        let panel = cx.entity();
        slot().child(container_query(move |area, window, cx| {
            panel.update(cx, |this, cx| {
                let mask = window.content_mask().bounds;
                let short = needs_compact_bar(
                    area.width.min(mask.size.width),
                    area.height.min(mask.size.height),
                );
                let mut pane = div().size_full().flex().flex_col().gap(px(8.));
                if let Some(receipt) = &this.files.deleted {
                    pane = pane.child(this.delete_receipt(receipt, short, p, cx));
                } else if let Some(receipt) = &this.files.archived {
                    pane = pane.child(this.archive_receipt(receipt, short, p, cx));
                }
                if short {
                    this.files.browser.set_viewport(None);
                    return pane.track_focus(&this.file_list_focus);
                }
                pane.child(listing)
            })
        }))
    }

    fn directory_view(
        &mut self,
        area: Size<Pixels>,
        window: &Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let mask = window.content_mask().bounds;
        let width = area.width.min(mask.size.width);
        let height = area.height.min(mask.size.height);
        let view = &mut self.files.browser;
        // Compact toolbar, gap, then one complete row including its header.
        let minimum = COMPACT_BAR_HEIGHT
            + COMPACT_GAP
            + match view.mode {
                Mode::Details => 27. + ROW_HEIGHT,
                Mode::Columns => 29. + ROW_HEIGHT,
                Mode::Icons => 5. + TILE_HEIGHT,
            };
        if height < px(minimum) || width < px(190.) {
            view.set_viewport(None);
            if !self.files.ready() {
                return div();
            }
            let pane = div().size_full().track_focus(&self.file_list_focus);
            if height < px(20.) {
                return pane;
            }
            return pane
                .debug_selector(|| "files-enlarge".into())
                .text_color(p.fg_dark)
                .child(localized!(
                    cx,
                    "Enlarge pane to browse files.",
                    "请放大窗格以浏览文件。"
                ));
        }
        view.set_viewport(Some((window.viewport_size(), mask)));
        let measured = f32::from(width) as usize;
        if view.width != measured {
            let stride = view.stride();
            view.width = measured;
            if stride != view.stride() || view.columns_mode() {
                self.files.reveal_cursor(self.show_hidden);
            }
        }
        let short = needs_compact_bar(width, height);
        div().size_full().child(
            self.listing(short, window, p, cx)
                .id(("files-listing", self.files.browser.layout_revision)),
        )
    }

    fn listing(&self, short: bool, window: &Window, p: Palette, cx: &mut Context<Self>) -> Div {
        let visible: Vec<_> = self.files.visible_indices(self.show_hidden).collect();
        let count = visible.len();
        let focused = self.files.ready() && self.file_list_focus.is_focused(window);
        let border = if focused { p.accent } else { p.bg_hl };
        // Copy feedback must not shrink the scrolled viewport under the pointer.
        let receipt = self.files.notice.as_ref().and_then(|r| r.as_ref().ok());
        let pending = self.files.browser.pending.is_some();
        let path = self.files.location.clone();
        let interactive = self.files.ready() || pending;
        let contents = match self.files.browser.mode {
            Mode::Details => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    self.details_header(count, p, cx)
                        .border_b_1()
                        .border_color(border),
                )
                .child(self.file_rows(None, visible, p, cx)),
            Mode::Icons => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(border)
                .pt(px(4.))
                .child(self.file_rows(None, visible, p, cx)),
            Mode::Columns => self
                .columns(visible, p, cx)
                .border_t_1()
                .border_color(border),
        };
        div()
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(if short { COMPACT_GAP } else { 8. }))
            .capture_any_mouse_down(cx.listener(Self::file_mouse_down))
            .capture_any_mouse_up(cx.listener(Self::file_mouse_up))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.offer_upload(paths.paths(), cx)
            }))
            .when(short && interactive, |pane| {
                pane.child(self.compact_controls(p, cx))
            })
            .when(!short || !interactive, |pane| {
                pane.child(
                    div()
                        .flex_none()
                        .h(px(21.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_color(p.fg_dark)
                        .child(
                            div()
                                .id("files-location")
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_ellipsis_start()
                                .child(path.clone())
                                .tooltip(move |_, cx| cx.new(|_| FileHint(path.clone())).into()),
                        )
                        .when(pending, |bar| {
                            bar.child(localized!(cx, "Loading…", "加载中…"))
                        })
                        .when_some(receipt, |bar, message| {
                            bar.child(
                                div()
                                    .max_w(relative(0.55))
                                    .truncate()
                                    .text_color(p.green)
                                    .child(message.clone()),
                            )
                        }),
                )
            })
            .when(interactive, |pane| {
                // Keep the parent's file under the pointer while the queue
                // changes directory. Block clicks on commands during this read.
                pane.track_focus(&self.file_list_focus)
                    .on_key_down(cx.listener(Self::file_list_keys))
                    .when(!short, |pane| {
                        pane.child(
                            self.controls(p, cx)
                                .id("files-nav")
                                .max_h(px(96.))
                                .overflow_y_scroll()
                                .when(pending, |bar| {
                                    bar.relative()
                                        .opacity(0.55)
                                        .child(div().absolute().inset_0().occlude())
                                }),
                        )
                    })
            })
            .child(contents)
            // Reserve both action lines *before* selection, even when the
            // current column is empty. At a narrow split, scroll additional
            // actions inside the footer rather than covering the last file.
            .when(
                !short && (count > 0 || !self.files.browser.ancestors.is_empty()) && interactive,
                |pane| {
                    pane.child(
                        div()
                            .id("files-actions")
                            .flex_none()
                            .h(px(62.))
                            .overflow_y_scroll()
                            .when(count > 0 && !pending, |bar| {
                                bar.child(self.selection_controls(p, cx))
                            }),
                    )
                },
            )
            .children(self.file_menu_overlay(window, p, cx))
    }

    fn compact_controls(&self, p: Palette, cx: &Context<Self>) -> Div {
        let id = self.files.listing_id();
        let path = self.files.location.clone();
        let count = self.files.selected.len();
        let label = tr(cx, "Actions");
        let nav = |label, glyph, action: fn(&mut Self, &mut Context<Self>)| {
            crate::launcher::tool(cx, label, glyph, p)
                .debug_selector(move || label.into())
                .size(px(COMPACT_BAR_HEIGHT))
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    if e.standard_click() && this.active_listing(id, window, cx) {
                        action(this, cx);
                        cx.notify();
                    }
                }))
        };
        let message = self.files.notice.as_ref().and_then(|n| n.as_ref().ok());
        let narrow = self.files.browser.width < 340;
        div()
            .flex_none()
            .flex()
            .items_center()
            .h(px(COMPACT_BAR_HEIGHT))
            .gap(px(3.))
            .child(nav(
                "Home",
                "M3 10l9-7 9 7M5 9v12h14V9M10 21v-7h4v7",
                |this, cx| this.list(".".into(), cx),
            ))
            .child(nav("Up", "M12 20V4M5 11l7-7 7 7", |this, cx| {
                this.list(paths::parent(&this.files.location), cx)
            }))
            .child(
                div()
                    .id("files-location")
                    .debug_selector(|| "files-location".into())
                    .role(Role::Button)
                    .aria_label(tr(cx, "Go to…"))
                    .cursor_pointer()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_start()
                    .text_color(if narrow && message.is_some() {
                        p.green
                    } else {
                        p.fg_dark
                    })
                    .hover(move |s| s.text_color(p.accent))
                    .child(if narrow {
                        message.unwrap_or(&path).clone()
                    } else {
                        path.clone()
                    })
                    .tooltip(move |_, cx| cx.new(|_| FileHint(path.clone())).into())
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        if e.standard_click() && this.active_listing(id, window, cx) {
                            this.go_to_prompt(window, cx);
                            cx.notify();
                        }
                    })),
            )
            .when_some(message.filter(|_| !narrow), |bar, message| {
                bar.child(
                    div()
                        .max_w(relative(0.25))
                        .truncate()
                        .text_color(p.green)
                        .child(message.clone()),
                )
            })
            .when(self.files.browser.width >= 240, |bar| {
                bar.child(nav(
                    "Copy path",
                    "M8 8h12v13H8zM4 15H3V3h12v1",
                    Self::copy_paths,
                ))
            })
            .when(self.files.browser.width >= 300, |bar| {
                bar.child(nav(
                    "Refresh",
                    "M20 11a8 8 0 1 0-2 7M20 4v7h-7",
                    Self::refresh,
                ))
            })
            .child(
                div()
                    .id("files-compact-menu")
                    .debug_selector(|| "files-compact-menu".into())
                    .role(Role::Button)
                    .aria_label(label)
                    .cursor_pointer()
                    .flex_none()
                    .flex()
                    .items_center()
                    .h_full()
                    .px(px(8.))
                    .rounded_md()
                    .bg(p.bg_dark)
                    .hover(move |s| s.bg(p.bg_hl))
                    .text_size(px(12.))
                    .child(if count == 0 {
                        label.into()
                    } else {
                        format!("{label} ({count})")
                    })
                    .child(icon::icon("M6 9l6 6 6-6", 14., p.fg_dark))
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        if e.standard_click() && this.active_listing(id, window, cx) {
                            this.show_file_menu(None, e, window, cx);
                        }
                    })),
            )
            .when(self.files.browser.pending.is_some(), |bar| {
                bar.relative()
                    .opacity(0.55)
                    .child(div().absolute().inset_0().occlude())
            })
    }

    fn details_header(&self, count: usize, p: Palette, cx: &Context<Self>) -> Div {
        let id = self.files.listing_id();
        let selected = self.files.selected.len();
        let width = self.files.browser.width;
        let label = if selected == 0 {
            "Select all"
        } else {
            "Clear selection"
        };
        div()
            .flex()
            .items_center()
            .flex_none()
            .text_size(px(12.))
            .text_color(p.fg_dark)
            .px(px(6.))
            .pb(px(2.))
            .child(
                div()
                    .id("files-select-visible")
                    .debug_selector(|| "files-select-visible".into())
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .role(Role::Button)
                    .aria_label(tr(cx, label))
                    .cursor_pointer()
                    .child(checkbox(selected > 0, selected > 0 && selected < count, p))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if event.standard_click() && this.active_listing(id, window, cx) {
                            if this.files.selected.is_empty() {
                                this.select_all_rows()
                            } else {
                                this.clear_selected_rows()
                            }
                            cx.notify();
                        }
                    })),
            )
            .child(div().flex_1().min_w_0().truncate().child(localized!(
                cx,
                "Name ({count})",
                "名称（{count}）"
            )))
            .child(div().w(px(72.)).child(tr(cx, "Size")))
            .when(width >= 280, |r| {
                r.child(
                    div()
                        .w(px(if width >= 435 { 148. } else { 80. }))
                        .child(tr(cx, "Modified")),
                )
            })
            .when(width >= 315, |r| {
                r.child(div().w(px(44.)).child(tr(cx, "Mode")))
            })
    }

    fn columns(&self, visible: Vec<usize>, p: Palette, cx: &mut Context<Self>) -> Div {
        let view = &self.files.browser;
        let id = self.files.listing_id();
        let mut strip = div()
            .id("files-columns")
            .flex()
            .size_full()
            .min_h_0()
            .overflow_x_scroll()
            .track_scroll(&view.horizontal);
        let mut active = Some(visible);
        for i in 0..=view.ancestors.len() {
            let ancestor = view.ancestors.get(i);
            let path = ancestor
                .map_or(&self.files.location, |column| &column.path)
                .clone();
            let title = path
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(&path)
                .to_owned();
            let rows = if let Some(column) = ancestor {
                column
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| self.show_hidden || !e.name.starts_with('.'))
                    .map(|(i, _)| i)
                    .collect()
            } else {
                active.take().unwrap()
            };
            let hint = path.clone();
            let header = div()
                .id(("files-column", i))
                .debug_selector(move || format!("files-column-{i}"))
                .h(px(28.))
                .px(px(8.))
                .flex_none()
                .flex()
                .items_center()
                .text_size(px(12.))
                .text_color(p.accent)
                .bg(p.bg_dark)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_middle()
                        .child(title),
                )
                .tooltip(move |_, cx| cx.new(|_| FileHint(hint.clone())).into())
                .when(ancestor.is_some(), |h| {
                    h.cursor_pointer()
                        .text_color(p.fg_dark)
                        .hover(move |h| h.text_color(p.accent))
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            if event.standard_click() && this.active_listing(id, window, cx) {
                                this.list(path.clone(), cx)
                            }
                        }))
                });
            strip = strip.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .h_full()
                    .w(relative(if view.ancestors.is_empty() { 1. } else { 0.5 }))
                    .min_w(px(170.))
                    .when(ancestor.is_some(), |column| {
                        column.border_r_1().border_color(p.bg_hl)
                    })
                    .child(header)
                    .child(self.file_rows(ancestor.map(|_| i), rows, p, cx)),
            );
        }
        div().flex_1().min_h_0().min_w_0().child(strip)
    }

    fn blank(&self, name: String, cx: &Context<Self>) -> Stateful<Div> {
        let id = self.files.listing_id();
        div()
            .id(format!("{name}-{}-{}", id.session, id.revision))
            .debug_selector(|| name)
            .flex_1()
            .min_h_0()
            .min_w_0()
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.standard_click() && this.active_listing(id, window, cx) {
                    this.clear_selected_rows();
                    cx.notify();
                }
            }))
            .on_aux_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.is_secondary() && this.active_listing(id, window, cx) {
                    this.show_file_menu(None, event, window, cx);
                }
            }))
    }

    fn file_rows(
        &self,
        ancestor: Option<usize>,
        visible: Vec<usize>,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let view = &self.files.browser;
        let stride = view.stride();
        let items = visible.len().div_ceil(stride);
        let scroll = ancestor.map_or(&view.scroll[view.mode as usize], |i| {
            &view.ancestors[i].scroll
        });
        let id = self.files.listing_id();
        let icons = view.mode == Mode::Icons;
        let body = div().flex_1().min_h_0().min_w_0().flex().flex_col();
        let mut blank = self.blank(format!("files-blank-{ancestor:?}"), cx).w_full();
        if items == 0 && self.files.busy.is_none() {
            let empty = if view.columns_mode() {
                "Empty directory"
            } else {
                "No visible files. Drop a file here to upload."
            };
            blank = blank.child(div().p(px(12.)).text_color(p.fg_dark).child(tr(cx, empty)));
        }
        // A row, a spare grid cell and the space below the last row have
        // different hitboxes, so a release across them cannot clear a range.
        body.child(
            uniform_list(
                format!("file-list-{ancestor:?}"),
                items,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    if this.files.listing_id() != id {
                        return Vec::new();
                    }
                    range
                        .map(|row| {
                            if !icons {
                                return this
                                    .file_item(ancestor, visible[row], p, cx)
                                    .into_any_element();
                            }
                            let mut line = div().flex().w_full().h(px(TILE_HEIGHT));
                            for slot in row * stride..(row + 1) * stride {
                                line = if let Some(&index) = visible.get(slot) {
                                    line.child(
                                        this.blank(format!("files-grid-gutter-{index}"), cx)
                                            .h_full()
                                            .p(px(3.))
                                            .child(this.file_item(None, index, p, cx)),
                                    )
                                } else {
                                    line.child(this.blank(format!("files-grid-blank-{slot}"), cx))
                                };
                            }
                            line.into_any_element()
                        })
                        .collect()
                }),
            )
            .track_scroll(scroll)
            // The gutters between icon tiles scroll this same viewport.
            // Only a wheel event cancels the hit; relisting may scroll to it.
            .on_scroll(cx.listener(|this, _, _, _| this.files.browser.first_click = None))
            .with_sizing_behavior(gpui::ListSizingBehavior::Infer)
            .min_h_0()
            .w_full(),
        )
        .child(blank)
    }

    fn file_item(
        &self,
        ancestor: Option<usize>,
        index: usize,
        p: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let view = &self.files.browser;
        let entry = &self.files.column_entries(ancestor)[index];
        let id = self.files.listing_id();
        let path = entry.path.clone();
        let is_dir = entry.is_dir;
        let selected = ancestor.is_none() && self.files.selected.contains(&index);
        let expanded = ancestor.is_some_and(|i| {
            view.ancestors
                .get(i + 1)
                .map_or(&self.files.location, |next| &next.path)
                == &entry.path
        });
        let name = format!(
            "file-{}-{}-{ancestor:?}-{index}-{is_dir}-{path}",
            id.session, id.revision
        );
        let activate = move |this: &mut Self,
                             event: &ClickEvent,
                             window: &mut Window,
                             cx: &mut Context<Self>| {
            if this.files.listing_id() != id {
                return;
            }
            if let Some(click) = &mut this.files.browser.pending {
                if ancestor.is_some()
                    && click.path == path
                    && event.standard_click()
                    && event.mouse_position().is_none()
                    && event.click_count() == 2
                    && !event.modifiers().modified()
                {
                    click.open = Some(window.window_handle());
                }
                return;
            }
            if !this.file_list_active(window, cx) {
                return;
            }
            let matches = if let Some(i) = ancestor {
                this.files
                    .browser
                    .ancestors
                    .get(i)
                    .and_then(|c| c.entries.get(index))
                    .is_some_and(|e| e.path == path && e.is_dir == is_dir)
            } else {
                this.files.matches_row(id.session, index, &path, is_dir)
            };
            if matches {
                cx.stop_propagation();
                this.click_file_row(ancestor, index, event, window, cx);
            }
        };
        let size = if is_dir {
            "–".into()
        } else {
            paths::size_label(entry.size)
        };
        let hint = format!("{}\n{} · {}", entry.path, size, modified(entry, true));
        let item = div()
            .id(name)
            .debug_selector(move || match ancestor {
                Some(i) => format!("files-ancestor-{i}-row-{index}"),
                None => format!("files-row-{index}"),
            })
            .role(Role::ListItem)
            .aria_label(entry.name.clone())
            .aria_selected(selected)
            .tooltip(move |_, cx| cx.new(|_| FileHint(hint.clone())).into())
            .on_click(cx.listener(activate.clone()))
            .on_aux_click(cx.listener(activate))
            .flex()
            .items_center()
            .w_full()
            .min_w_0()
            .rounded_md()
            .cursor_pointer()
            .when(selected, |r| r.bg(p.bg_hl))
            .when(expanded, |r| r.bg(p.bg_dark).text_color(p.accent))
            .when(!selected && !expanded, |r| {
                r.hover(move |r| r.bg(p.bg_dark))
            });
        if view.mode == Mode::Icons {
            return item
                // The 3 px gutter has its own blank-area click handler.
                // Never let half of a tile press complete a gutter click.
                .on_any_mouse_down(cx.listener(move |this, _, window, cx| {
                    if this.active_listing(id, window, cx) {
                        this.file_list_focus.focus(window, cx);
                    }
                    cx.stop_propagation();
                }))
                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .h_full()
                .relative()
                .flex_col()
                .justify_center()
                .gap(px(8.))
                .border_1()
                .border_color(if selected { p.accent } else { p.bg_hl })
                .px(px(6.))
                .child(glyph(entry, 32., p))
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_ellipsis_middle()
                        .text_center()
                        .text_size(px(12.))
                        .child(entry.name.clone()),
                )
                .when(selected, |tile| {
                    tile.child(
                        div()
                            .absolute()
                            .right(px(5.))
                            .top(px(5.))
                            .child(checkbox(true, false, p)),
                    )
                });
        }
        let label = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_ellipsis_middle()
            .child(entry.name.clone());
        let item = item.h(px(ROW_HEIGHT)).px(px(6.)).when(selected, |r| {
            r.border_l_2().border_color(p.accent).pl(px(4.))
        });
        if view.columns_mode() {
            return item
                .gap(px(5.))
                .text_size(px(12.))
                .child(glyph(entry, 15., p))
                .child(label)
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(p.fg_dark)
                        .child(if is_dir { "›".into() } else { size }),
                );
        }
        let mode = entry
            .permissions
            .map(|m| format!("{:04o}", m & 0o7777))
            .unwrap_or_else(|| "–".into());
        let detailed = view.width >= 435;
        let toggle = div()
            .id("file-toggle")
            .debug_selector(move || format!("files-toggle-{index}"))
            .size(px(24.))
            .flex_none()
            .flex()
            .items_center()
            .child(checkbox(selected, false, p))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                if event.standard_click() && this.active_listing(id, window, cx) {
                    this.files
                        .select_row(index, Modifiers::control(), this.show_hidden);
                    this.files.notice = None;
                    cx.notify();
                }
            }));
        item.child(toggle)
            .child(glyph(entry, 15., p))
            .child(label.ml(px(5.)).mr(px(6.)))
            .child(
                div()
                    .w(px(72.))
                    .text_size(px(12.))
                    .text_color(p.fg_dark)
                    .child(size),
            )
            .when(view.width >= 280, |r| {
                r.child(
                    div()
                        .w(px(if detailed { 148. } else { 80. }))
                        .text_size(px(12.))
                        .text_color(p.fg_dark)
                        .child(modified(entry, detailed)),
                )
            })
            .when(view.width >= 315, |r| {
                r.child(
                    div()
                        .w(px(44.))
                        .text_size(px(12.))
                        .text_color(p.fg_dark)
                        .child(mode),
                )
            })
    }
}
