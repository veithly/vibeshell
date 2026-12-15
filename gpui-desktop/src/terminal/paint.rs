use super::{Position, Terminal};
use gpui::{
    App, Bounds, Pixels, TextAlign, TextRun, UnderlineStyle, Window, fill, point, px, rgb, size,
};

#[derive(Default, PartialEq, Clone, Copy)]
struct Style {
    fg: u32,
    bg: u32,
    bold: bool,
    italic: bool,
    underline: bool,
    dim: bool,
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
        if style.bg != self.palette.bg {
            window.paint_quad(fill(bounds, rgb(style.bg)));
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

    pub(super) fn paint(&self, window: &mut Window, cx: &mut App) {
        let screen = self.engine.screen();
        let p = self.palette;
        let (cols, rows) = self.dimensions();
        let cursor = self.cursor();
        let focused = self.focus.is_focused(window);
        let show_cursor =
            (!focused || self.cursor_visible) && !screen.hide_cursor() && screen.scrollback() == 0;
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
                let mut fg = p.resolve(cell.fgcolor(), p.fg);
                let mut bg = p.resolve(cell.bgcolor(), p.bg);
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if selected.as_ref().is_some_and(|s| s.contains(&pos)) {
                    bg = p.selection;
                }
                if show_cursor && focused && pos == cursor && self.cursor_style == "block" {
                    fg = p.bg;
                    bg = p.accent;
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
        if focused && !self.preedit.is_empty() {
            let text = self.preedit.replace(['\n', '\r'], " ");
            let width = (text.chars().count() as u16).min(cols - cursor.1);
            self.span(
                self.cell_bounds(cursor, width),
                text,
                Style {
                    fg: p.fg,
                    bg: p.selection,
                    underline: true,
                    ..Default::default()
                },
                window,
                cx,
            );
        }
    }
}
