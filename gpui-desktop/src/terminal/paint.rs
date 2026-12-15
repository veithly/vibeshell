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
        if focused && !self.preedit.is_empty() {
            let text = self.preedit.replace(['\n', '\r'], " ");
            let width = (text.chars().count() as u16).min(cols - cursor.1);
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
