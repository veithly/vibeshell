use super::{Palette, Position, Terminal, palette::readable_foreground};
use gpui::{
    App, Bounds, Pixels, TextAlign, TextRun, UnderlineStyle, Window, fill, point, px, rgb, size,
};
use std::collections::HashMap;

#[derive(Default, PartialEq, Clone, Copy)]
struct Style {
    fg: u32,
    bg: Option<u32>,
    bold: bool,
    italic: bool,
    underline: bool,
    dim: bool,
}

// Only the VT default background lets the pane material through. An
// application may deliberately paint a solid color equal to the theme.
fn cell_colors(cell: &vt100::Cell, p: Palette) -> (u32, Option<u32>) {
    let fg = cell.fgcolor();
    let bg = cell.bgcolor();
    if cell.inverse() {
        (
            if bg == vt100::Color::Default {
                p.bg
            } else {
                p.foreground(bg, cell.bold())
            },
            Some(p.resolve(fg, p.fg)),
        )
    } else if bg == vt100::Color::Default {
        (p.foreground(fg, cell.bold()), None)
    } else {
        (p.foreground(fg, cell.bold()), Some(p.resolve(bg, p.bg)))
    }
}

fn preedit_width(text: &str, remaining: u16) -> u16 {
    use unicode_width::UnicodeWidthStr;
    text.width().max(1).min(usize::from(remaining)) as u16
}

#[test]
fn ime_underline_uses_terminal_columns_not_scalar_count() {
    assert_eq!(preedit_width("拼音", 80), 4);
    assert_eq!(preedit_width("e\u{301}中", 80), 3);
    assert_eq!(preedit_width("输入", 2), 2);
}

impl Terminal {
    pub(super) fn cursor(&self) -> Position {
        // VT keeps an implicit wrap-pending position one column past the edge.
        let (row, col) = self.engine.screen().cursor_position();
        self.engine
            .leading_cell((row, col.min(self.dimensions().0 - 1)))
    }

    pub(super) fn cell_bounds(&self, (row, col): Position, width: u16) -> Bounds<Pixels> {
        Bounds::new(
            point(
                self.bounds.left() + self.column_width * f32::from(col),
                self.bounds.top() + self.line_height() * f32::from(row),
            ),
            size(self.column_width * f32::from(width), self.line_height()),
        )
    }

    fn span(
        &self,
        bounds: Bounds<Pixels>,
        text: String,
        style: Style,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(background) = style.bg {
            window.paint_quad(fill(bounds, rgb(background)));
        }
        if text.is_empty() || (!style.underline && text.trim().is_empty()) {
            return;
        }
        let mut font = self.font.clone();
        if style.bold {
            font = font.bold();
        }
        if style.italic {
            font = font.italic();
        }
        let mut color = rgb(style.fg);
        if style.dim {
            color.a = 0.62;
        }
        let run = TextRun {
            len: text.len(),
            font,
            color: color.into(),
            background_color: None,
            underline: style.underline.then_some(UnderlineStyle {
                color: Some(color.into()),
                thickness: px(1.),
                wavy: false,
            }),
            strikethrough: None,
        };
        let force_width = text.is_ascii().then_some(self.column_width);
        let line =
            window
                .text_system()
                .shape_line(text.into(), px(self.font_size), &[run], force_width);
        let _ = line.paint(
            bounds.origin,
            self.line_height(),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }

    fn paint_suggestions(&self, window: &mut Window, cx: &mut App) {
        use unicode_width::UnicodeWidthStr;
        let Some(menu) = self.active_menu() else {
            return;
        };
        let p = self.palette;
        let (cols, rows) = self.dimensions();
        let (row, col) = self.cursor();
        let suffix = &menu.items[menu.selected];
        let predicted = menu.predicted == Some(menu.selected);
        // Keep the live caret intact. Paint only in blank cells, never in
        // the parser, selection, clipboard, replay, or IME text store.
        use unicode_segmentation::UnicodeSegmentation;
        let block = self.cursor_style == "block" && self.cursor_visible;
        let (caret, rest) = if block {
            suffix.split_at(suffix.graphemes(true).next().unwrap_or_default().len())
        } else {
            ("", suffix.as_str())
        };
        let caret_width = caret.width() as u16;
        for (text, x, inverted) in [(caret, col, true), (rest, col + caret_width, false)] {
            if text.is_empty() {
                continue;
            }
            self.span(
                self.cell_bounds((row, x), text.width() as u16),
                text.into(),
                Style {
                    fg: if inverted {
                        p.bg
                    } else if predicted {
                        p.accent
                    } else {
                        p.fg
                    },
                    italic: !inverted,
                    dim: !inverted && !predicted,
                    ..Default::default()
                },
                window,
                cx,
            );
        }
        if !menu.expanded {
            return;
        }
        let below = rows - row - 1;
        let count = menu.items.len().min(5).min(usize::from(row.max(below)));
        if count == 0 {
            return;
        }
        let top = if below >= count as u16 {
            row + 1
        } else {
            row - count as u16
        };
        let start = menu
            .selected
            .saturating_sub(count / 2)
            .min(menu.items.len() - count);
        let prefix = menu.line.prefix();
        let width = menu
            .items
            .iter()
            .enumerate()
            .map(|(i, s)| {
                (prefix.width() + s.width() + if menu.predicted == Some(i) { 5 } else { 0 }) as u16
            })
            .max()
            .unwrap_or(0)
            .saturating_add(2)
            .max(14)
            .min(cols);
        let left = col
            .saturating_sub(prefix.width() as u16 + 1)
            .min(cols - width);
        for (i, item) in menu.items.iter().enumerate().skip(start).take(count) {
            let y = top + (i - start) as u16;
            let selected = i == menu.selected;
            let bg = if selected { p.accent } else { p.selection };
            window.paint_quad(fill(self.cell_bounds((y, left), width), rgb(bg)));
            self.span(
                self.cell_bounds((y, left + 1), width - 1),
                if menu.predicted == Some(i)
                    && prefix.width() + item.width() + 7 <= usize::from(width)
                {
                    format!("{prefix}{item}   AI")
                } else {
                    format!("{prefix}{item}")
                },
                Style {
                    fg: if selected { p.bg } else { p.fg },
                    bold: selected,
                    ..Default::default()
                },
                window,
                cx,
            );
        }
    }

    pub(super) fn paint(&self, window: &mut Window, cx: &mut App) {
        let screen = self.engine.screen();
        let p = self.palette;
        let (cols, rows) = self.dimensions();
        let cursor = self.cursor();
        let focused = self.focus.is_focused(window);
        let show_cursor =
            (!focused || self.cursor_visible) && !screen.hide_cursor() && screen.scrollback() == 0;
        let mut contrast_cache = HashMap::new();
        let selected = self.selection.map(|(a, b)| a.min(b)..=a.max(b));
        // Batch neighboring ASCII cells with equal attributes. Anchor each
        // fallback/combined/wide glyph separately to avoid cumulative drift.
        for row in 0..rows {
            let mut start = 0;
            let mut pending = String::new();
            let mut last = Style::default();
            for col in 0..cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let pos = (row, col);
                let (mut fg, mut bg) = cell_colors(cell, p);
                if selected.as_ref().is_some_and(|s| s.contains(&pos)) {
                    bg = Some(p.selection);
                }
                if show_cursor && focused && pos == cursor && self.cursor_style == "block" {
                    fg = p.bg;
                    bg = Some(p.accent);
                } else if !cell.dim() && !cell.contents().is_empty() {
                    // Dim SGR intentionally attenuates luminance. Leave it
                    // subdued, and keep the configured block cursor colors.
                    let reference = bg.unwrap_or(p.bg);
                    fg = *contrast_cache
                        .entry((fg, reference))
                        .or_insert_with(|| readable_foreground(fg, reference));
                }
                let style = Style {
                    fg,
                    bg,
                    bold: cell.bold(),
                    italic: cell.italic(),
                    underline: cell.underline(),
                    dim: cell.dim(),
                };
                let glyph = cell.contents();
                let atomic = !glyph.is_ascii() || cell.is_wide();
                if (style != last || atomic) && !pending.is_empty() {
                    self.span(
                        self.cell_bounds((row, start), col - start),
                        std::mem::take(&mut pending),
                        last,
                        window,
                        cx,
                    );
                }
                if atomic {
                    self.span(
                        self.cell_bounds(pos, if cell.is_wide() { 2 } else { 1 }),
                        glyph.to_owned(),
                        style,
                        window,
                        cx,
                    );
                } else {
                    if pending.is_empty() {
                        start = col;
                    }
                    last = style;
                    pending.push_str(if glyph.is_empty() { " " } else { glyph });
                }
            }
            if !pending.is_empty() {
                self.span(
                    self.cell_bounds((row, start), cols - start),
                    pending,
                    last,
                    window,
                    cx,
                );
            }
        }
        if show_cursor && focused && self.cursor_style == "bar" {
            let rect = self.cell_bounds(cursor, 1);
            window.paint_quad(fill(
                Bounds::new(rect.origin, size(px(2.), rect.size.height)),
                rgb(p.accent),
            ));
        } else if show_cursor && (!focused || self.cursor_style == "underline") {
            let rect = self.cell_bounds(cursor, 1);
            window.paint_quad(fill(
                Bounds::new(
                    point(rect.left(), rect.bottom() - px(2.)),
                    size(rect.size.width, px(2.)),
                ),
                rgb(p.accent),
            ));
        }
        if focused && window.is_window_active() {
            self.paint_suggestions(window, cx);
        }
        if focused && !self.preedit.is_empty() {
            let text = self.preedit.replace(['\n', '\r'], " ");
            let width = preedit_width(&text, cols.saturating_sub(cursor.1));
            self.span(
                self.cell_bounds(cursor, width),
                text,
                Style {
                    fg: p.fg,
                    bg: Some(p.selection),
                    underline: true,
                    ..Default::default()
                },
                window,
                cx,
            );
        }
    }
}

#[test]
fn material_only_shows_through_default_cells() {
    let p = Palette::named("paper-white");
    let [_, r, g, b] = p.bg.to_be_bytes();
    let mut parser = vt100::Parser::default();
    parser.process(format!("a\x1b[48;2;{r};{g};{b}mb\x1b[49mc\x1b[7md").as_bytes());
    let colors = |col| cell_colors(parser.screen().cell(0, col).unwrap(), p);
    assert_eq!(colors(0), (p.fg, None));
    assert_eq!(colors(1), (p.fg, Some(p.bg)));
    assert_eq!(colors(2), (p.fg, None));
    assert_eq!(colors(3), (p.bg, Some(p.fg)));
}
