//! A GPUI view for one local or SSH PTY. The tab owns the transport: it feeds
//! raw output bytes and sends input and window changes to the same session.
mod completion;
pub(crate) use completion::PredictionSession;
mod engine;
mod ime;
mod paint;
mod palette;
mod preferences;
pub(crate) use preferences::tauri as tauri_preferences;

pub(crate) use preferences::{PreferenceStore, Preferences};

use std::ops::Range;

use engine::{Engine, Position};
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementInputHandler, EventEmitter,
    FocusHandle, Focusable, Font, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent, Window, canvas, div, font,
    prelude::*, px,
};
use palette::Palette;

pub enum TerminalEvent {
    Input(Vec<u8>),
    Complete(vibeshell_native_core::ReviewedLine, String),
    /// Columns before rows, as required by SSH window-change.
    Resize(u16, u16),
}

impl EventEmitter<TerminalEvent> for Terminal {}

pub struct Terminal {
    focus: FocusHandle,
    engine: Engine,
    palette: Palette,
    font: Font,
    font_size: f32,
    cursor_style: String,
    cursor_visible: bool,
    blink: Option<gpui::Task<()>>,
    pristine: bool,
    bounds: Bounds<Pixels>,
    column_width: Pixels,
    scroll_remainder: f32,
    anchor: Option<Position>,
    selection: Option<(Position, Position)>,
    mouse_button: Option<u8>,
    last_motion: Option<Position>,
    suggestions: completion::Suggestions,
    preedit: String,
    preedit_selection: Range<usize>,
}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Terminal {
    fn resolve_font(requested: &str, cx: &App) -> Font {
        let families = cx.text_system().all_font_names();
        let family = [
            requested,
            "JetBrains Mono",
            "SF Mono",
            "Menlo",
            "Cascadia Mono",
            "Consolas",
            "DejaVu Sans Mono",
            "Liberation Mono",
        ]
        .into_iter()
        .find(|name| families.iter().any(|f| f == name))
        .unwrap_or("monospace");
        font(family.to_owned())
    }

    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.observe_global::<PredictionSession>(|term, cx| {
            term.suggestions.reset_prediction();
            term.dismiss_suggestions(cx);
        })
        .detach();
        let settings = Preferences::default();
        Self {
            focus: cx.focus_handle(),
            engine: Engine::default(),
            palette: Palette::named("paper-white"),
            font: Self::resolve_font(&settings.font_family, cx),
            font_size: settings.font_size,
            cursor_style: settings.cursor_style,
            cursor_visible: true,
            blink: None,
            pristine: true,
            bounds: Bounds::default(),
            column_width: px(settings.font_size * 0.6),
            scroll_remainder: 0.,
            anchor: None,
            selection: None,
            mouse_button: None,
            last_motion: None,
            suggestions: Default::default(),
            preedit: String::new(),
            preedit_selection: 0..0,
        }
    }

    pub fn set_settings(
        &mut self,
        font_family: &str,
        font_size: f32,
        cursor_style: &str,
        scrollback: usize,
        cx: &mut Context<Self>,
    ) {
        self.font = Self::resolve_font(font_family, cx);
        if font_size.is_finite() {
            self.font_size = font_size.clamp(10., 24.);
        }
        self.cursor_style = match cursor_style {
            "bar" | "underline" => cursor_style,
            _ => "block",
        }
        .to_owned();
        // vt100 fixes the history limit at construction. Never reset a live
        // parser to apply preferences: it may be mid-escape or inside a TUI.
        if self.pristine {
            let (columns, rows) = self.dimensions();
            self.engine = Engine::with_history(columns, rows, scrollback);
        }
        cx.notify();
    }

    fn line_height(&self) -> Pixels {
        px((self.font_size * 1.4).round())
    }

    pub fn set_theme(&mut self, name: &str, cx: &mut Context<Self>) {
        self.palette = Palette::named(name);
        cx.notify();
    }

    #[cfg(all(test, feature = "ui-tests"))]
    pub(crate) fn visible_text_for_test(&self) -> String {
        self.engine.screen().contents()
    }

    pub fn dimensions(&self) -> (u16, u16) {
        self.engine.dimensions()
    }

    #[cfg(all(test, feature = "ui-tests"))]
    pub fn feed(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        self.feed_chunks(bytes, 1, cx);
    }

    pub fn feed_chunks(&mut self, bytes: &[u8], chunks: u64, cx: &mut Context<Self>) {
        if bytes.is_empty() {
            return;
        }
        self.suggestions.displayed += chunks;
        self.pristine = false;
        let alternate = self.engine.screen().alternate_screen();
        let replies = self.engine.feed(bytes);
        if alternate != self.engine.screen().alternate_screen() {
            self.clear_selection();
            self.mouse_button = None;
            self.last_motion = None;
        }
        if !replies.is_empty() || alternate != self.engine.screen().alternate_screen() {
            self.suggestions.dismiss();
        }
        if !replies.is_empty() {
            cx.emit(TerminalEvent::Input(replies));
        }
        self.after_output(cx);
        cx.notify();
    }

    fn layout(&mut self, bounds: Bounds<Pixels>, window: &Window, cx: &mut Context<Self>) {
        self.bounds = bounds;
        let text = window.text_system();
        let id = text.resolve_font(&self.font);
        self.column_width = text.layout_width(id, px(self.font_size), 'M').max(px(1.));
        let columns = (bounds.size.width / self.column_width).floor() as u16;
        let rows = (bounds.size.height / self.line_height()).floor() as u16;
        if self.engine.resize(columns, rows) {
            self.suggestions.dismiss();
            self.clear_selection();
            cx.emit(TerminalEvent::Resize(columns, rows));
        }
    }

    fn clear_selection(&mut self) {
        self.anchor = None;
        self.selection = None;
    }

    fn input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if !bytes.is_empty() {
            self.before_input(&bytes);
            self.clear_selection();
            self.cursor_visible = true;
            self.blink = None;
            self.engine.bottom();
            cx.emit(TerminalEvent::Input(bytes));
            cx.notify();
        }
    }

    fn paste_clipboard(&mut self, item: ClipboardItem, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.input(self.engine.paste(&text), cx);
            self.suggestions.exclude_prediction();
        }
    }

    pub(crate) fn composing(&self) -> bool {
        !self.preedit.is_empty()
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let key = stroke.key.as_str();
        let m = stroke.modifiers;
        // While composing, let the platform handle Return, Backspace and
        // candidate navigation. Only replace_text_in_range commits to the PTY.
        if !self.preedit.is_empty() {
            return;
        }
        if self.suggestion_key(key, m, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let shortcut = !m.alt && (m.platform || m.control);
        if shortcut
            && key.eq_ignore_ascii_case("c")
            && (self.selection.is_some() || m.shift || m.platform)
        {
            if let Some((start, end)) = self.selection {
                let text = self.engine.selected_text(start, end);
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                self.clear_selection();
                cx.notify();
            }
        } else if (shortcut && key.eq_ignore_ascii_case("v"))
            || (m.shift && key == "insert" && !m.platform && !m.control && !m.alt)
        {
            if let Some(item) = cx.read_from_clipboard() {
                self.paste_clipboard(item, cx);
            }
        } else if m.platform || (shortcut && !m.shift && key == "o") {
            // Give application-level accelerators back to the workspace.
            return;
        } else if m.shift && !m.control && !m.alt && matches!(key, "pageup" | "pagedown") {
            self.suggestions.dismiss();
            let step = isize::try_from(self.dimensions().1).unwrap_or(1);
            self.engine
                .scroll(if key == "pageup" { step } else { -step });
            self.clear_selection();
            cx.notify();
        } else {
            // Preserve Option/AltGr text produced by the current keyboard layout.
            if m.alt
                && stroke
                    .key_char
                    .as_deref()
                    .is_some_and(|s| s != key && !s.is_empty())
            {
                return;
            }
            let Some(bytes) = self.engine.key(key, m.control, m.shift, m.alt) else {
                return;
            };
            self.input(bytes, cx);
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn cell_at(&self, point: Point<Pixels>) -> Position {
        let (cols, rows) = self.dimensions();
        let col = ((point.x - self.bounds.left()) / self.column_width).floor() as u16;
        let row = ((point.y - self.bounds.top()) / self.line_height()).floor() as u16;
        (row.min(rows - 1), col.min(cols - 1))
    }

    fn send_mouse(&self, cell: Position, code: u8, up: bool, m: Modifiers, cx: &mut Context<Self>) {
        let code = code | (u8::from(m.alt) << 3) | (u8::from(m.control) << 4);
        if let Some(bytes) = self.engine.mouse(cell, code, up) {
            cx.emit(TerminalEvent::Input(bytes));
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_suggestions(cx);
        let code = match event.button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            MouseButton::Navigate(_) => return,
        };
        window.focus(&self.focus, cx);
        let cell = self.cell_at(event.position);
        if self.engine.reports_mouse() && !event.modifiers.shift {
            self.clear_selection();
            self.mouse_button = Some(code);
            self.last_motion = Some(cell);
            self.send_mouse(cell, code, false, event.modifiers, cx);
        } else if event.button == MouseButton::Left {
            let cell = self.engine.leading_cell(cell);
            self.clear_selection();
            if event.click_count >= 3 {
                self.selection = Some(((cell.0, 0), (cell.0, self.dimensions().0 - 1)));
            } else if event.click_count == 2 {
                let word = |col| {
                    self.engine.screen().cell(cell.0, col).is_some_and(|c| {
                        c.is_wide_continuation()
                            || c.contents()
                                .chars()
                                .any(|ch| ch.is_alphanumeric() || ch == '_')
                    })
                };
                let (mut start, mut end) = (cell.1, cell.1);
                if word(cell.1) {
                    while start > 0 && word(start - 1) {
                        start -= 1;
                    }
                    while end + 1 < self.dimensions().0 && word(end + 1) {
                        end += 1;
                    }
                }
                self.selection = Some(((cell.0, start), (cell.0, end)));
            } else {
                self.anchor = Some(cell);
            }
        } else {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let cell = self.cell_at(event.position);
        if let Some(anchor) = self.anchor.filter(|_| event.dragging()) {
            let end = self.engine.leading_cell(cell);
            self.selection = (anchor != end).then_some((anchor, end));
            cx.notify();
        } else if self.engine.reports_mouse()
            && !event.modifiers.shift
            && (self.mouse_button.is_some() || self.bounds.contains(&event.position))
            && self.last_motion != Some(cell)
        {
            self.last_motion = Some(cell);
            self.send_mouse(
                cell,
                32 | self.mouse_button.unwrap_or(3),
                false,
                event.modifiers,
                cx,
            );
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.anchor = None;
        if let Some(code) = self.mouse_button.take() {
            self.send_mouse(
                self.cell_at(event.position),
                code,
                true,
                event.modifiers,
                cx,
            );
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_suggestions(cx);
        let height = self.line_height();
        self.scroll_remainder += event.delta.pixel_delta(height).y / height;
        let rows = self.scroll_remainder.trunc() as isize;
        self.scroll_remainder -= rows as f32;
        cx.stop_propagation();
        if rows == 0 {
            return;
        }
        if self.engine.reports_mouse() && !event.modifiers.shift {
            let code = if rows > 0 { 64 } else { 65 };
            for _ in 0..rows.unsigned_abs().min(64) {
                self.send_mouse(
                    self.cell_at(event.position),
                    code,
                    false,
                    event.modifiers,
                    cx,
                );
            }
        } else if self.engine.screen().alternate_screen() && !event.modifiers.shift {
            let arrow = if rows > 0 { "up" } else { "down" };
            if let Some(key) = self.engine.key(arrow, false, false, false) {
                self.input(key.repeat(rows.unsigned_abs().min(64)), cx);
            }
        } else {
            self.engine.scroll(if event.modifiers.alt {
                rows.saturating_mul(5)
            } else {
                rows
            });
            self.clear_selection();
            cx.notify();
        }
    }
}

impl Render for Terminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.track_suggestion_focus(window, cx);
        // One timer per visible, focused, blinking caret. Input, focus loss and
        // mode changes cancel it; a hidden or scrolled cursor never ticks.
        let blink = self.focus.is_focused(window)
            && window.is_window_active()
            && cx
                .try_global::<Preferences>()
                .is_some_and(|prefs| prefs.cursor_blink)
            && !self.engine.screen().hide_cursor()
            && self.engine.screen().scrollback() == 0;
        if !blink {
            self.blink = None;
            self.cursor_visible = true;
        } else if self.blink.is_none() {
            self.blink = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(550))
                    .await;
                let _ = weak.update(cx, |terminal, cx| {
                    terminal.cursor_visible = !terminal.cursor_visible;
                    terminal.blink = None;
                    cx.notify();
                });
            }));
        }
        let measure = cx.entity();
        let paint = measure.clone();
        let mut view = div()
            .size_full()
            .overflow_hidden()
            .key_context("Terminal")
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::key_down))
            .on_any_mouse_down(cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll(cx.listener(Self::scroll));
        for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
            view = view
                .on_mouse_up(button, cx.listener(Self::mouse_up))
                .on_mouse_up_out(button, cx.listener(Self::mouse_up));
        }
        view.child(
            canvas(
                move |bounds, window, cx| {
                    measure.update(cx, |term, cx| term.layout(bounds, window, cx));
                },
                move |bounds, (), window, cx| {
                    let focus = paint.focus_handle(cx);
                    window.handle_input(
                        &focus,
                        ElementInputHandler::new(bounds, paint.clone()),
                        cx,
                    );
                    paint.update(cx, |term, cx| term.paint(window, cx));
                },
            )
            .size_full(),
        )
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod tests;
