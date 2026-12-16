//! Transport-independent PTY state. Coordinates in this module are (row, column),
//! except at the public boundary, where we follow SSH's (columns, rows).
use std::io::Write;

use vt100::{Callbacks, MouseProtocolEncoding, MouseProtocolMode, Parser, Screen};

pub(super) const HISTORY_LINES: usize = 10_000;
pub(super) type Position = (u16, u16);

#[derive(Default)]
struct Replies(Vec<u8>);

impl Callbacks for Replies {
    // Only answer device queries. In particular, OSC 52 must not allow remote
    // output to read or replace the user's clipboard.
    fn unhandled_csi(
        &mut self,
        screen: &mut Screen,
        first: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        command: char,
    ) {
        if self.0.len() >= 4096 || first.is_some() || second.is_some() {
            return;
        }
        match (command, params) {
            ('n', [[5]]) => self.0.extend_from_slice(b"\x1b[0n"),
            ('n', [[6]]) => {
                let (row, col) = screen.cursor_position();
                let _ = write!(
                    self.0,
                    "\x1b[{};{}R",
                    row + 1,
                    (col + 1).min(screen.size().1)
                );
            }
            ('c', [[0]] | []) => self.0.extend_from_slice(b"\x1b[?1;2c"),
            _ => {}
        }
    }
}

pub(super) struct Engine(Parser<Replies>);

impl Default for Engine {
    fn default() -> Self {
        Self::with_history(80, 24, HISTORY_LINES)
    }
}

impl Engine {
    pub fn with_history(columns: u16, rows: u16, lines: usize) -> Self {
        Self(Parser::new_with_callbacks(
            rows,
            columns,
            lines.clamp(1_000, 100_000),
            Replies::default(),
        ))
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.0.process(bytes);
        std::mem::take(&mut self.0.callbacks_mut().0)
    }

    pub fn screen(&self) -> &Screen {
        self.0.screen()
    }

    pub fn dimensions(&self) -> (u16, u16) {
        let (rows, columns) = self.screen().size();
        (columns, rows)
    }

    pub fn resize(&mut self, columns: u16, rows: u16) -> bool {
        // A partially hidden split is not a new PTY size. A double-width
        // character must always fit on a line.
        if rows == 0 || columns < 2 || self.dimensions() == (columns, rows) {
            return false;
        }
        self.0.screen_mut().set_size(rows, columns);
        true
    }

    pub fn scroll(&mut self, delta: isize) {
        let offset = self.screen().scrollback().saturating_add_signed(delta);
        self.0.screen_mut().set_scrollback(offset);
    }

    pub fn bottom(&mut self) {
        self.0.screen_mut().set_scrollback(0);
    }

    pub fn paste(&self, text: &str) -> Vec<u8> {
        let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
        if self.screen().bracketed_paste() && !normalized.is_empty() {
            // A literal ESC inside the paste can prematurely close the bracket.
            let safe = normalized.replace(['\x1b', '\u{9b}'], "");
            format!("\x1b[200~{safe}\x1b[201~").into_bytes()
        } else {
            normalized.into_bytes()
        }
    }

    pub fn leading_cell(&self, (row, col): Position) -> Position {
        if self
            .screen()
            .cell(row, col)
            .is_some_and(|c| c.is_wide_continuation())
        {
            (row, col.saturating_sub(1))
        } else {
            (row, col)
        }
    }

    pub fn selected_text(&self, start: Position, end: Position) -> String {
        let (r1, c1) = self.leading_cell(start.min(end));
        let (r2, c2) = self.leading_cell(start.max(end));
        let width = if self.screen().cell(r2, c2).is_some_and(|c| c.is_wide()) {
            2
        } else {
            1
        };
        self.screen()
            .contents_between(r1, c1, r2, (c2 + width).min(self.dimensions().0))
    }

    pub fn reports_mouse(&self) -> bool {
        self.screen().mouse_protocol_mode() != MouseProtocolMode::None
    }

    /// xterm mouse codes: 0..2 = button, 32 = motion, 64/65 = wheel.
    pub fn mouse(&self, (row, col): Position, code: u8, released: bool) -> Option<Vec<u8>> {
        use MouseProtocolMode as Mode;
        let mode = self.screen().mouse_protocol_mode();
        if mode == Mode::None
            || (released && mode == Mode::Press)
            || (code & 32 != 0 && !matches!(mode, Mode::AnyMotion | Mode::ButtonMotion))
            || (code & 35 == 35 && mode == Mode::ButtonMotion)
        {
            return None;
        }
        let (x, y) = (col + 1, row + 1);
        let encoding = self.screen().mouse_protocol_encoding();
        if encoding == MouseProtocolEncoding::Sgr {
            let suffix = if released { 'm' } else { 'M' };
            return Some(format!("\x1b[<{code};{x};{y}{suffix}").into_bytes());
        }
        let button = if released { code | 3 } else { code };
        let mut bytes = b"\x1b[M".to_vec();
        bytes.push(button + 32);
        for coord in [x, y] {
            if encoding == MouseProtocolEncoding::Utf8 {
                let c = char::from_u32(u32::from(coord) + 32)?;
                bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            } else {
                bytes.push(u8::try_from(coord + 32).ok()?);
            }
        }
        Some(bytes)
    }

    // Printable characters are committed by the platform's text input/IME.
    pub fn key(&self, key: &str, ctrl: bool, shift: bool, alt: bool) -> Option<Vec<u8>> {
        let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
        let final_char = match key {
            "up" => 'A',
            "down" => 'B',
            "right" => 'C',
            "left" => 'D',
            "home" => 'H',
            "end" => 'F',
            "f1" => 'P',
            "f2" => 'Q',
            "f3" => 'R',
            "f4" => 'S',
            _ => '\0',
        };
        if final_char != '\0' {
            return Some(if modifier != 1 {
                format!("\x1b[1;{modifier}{final_char}").into_bytes()
            } else {
                let ss3 = key.starts_with('f') || self.screen().application_cursor();
                vec![27, if ss3 { b'O' } else { b'[' }, final_char as u8]
            });
        }
        let tilde_code = match key {
            "insert" => 2,
            "delete" => 3,
            "pageup" => 5,
            "pagedown" => 6,
            "f5" => 15,
            "f6" => 17,
            "f7" => 18,
            "f8" => 19,
            "f9" => 20,
            "f10" => 21,
            "f11" => 23,
            "f12" => 24,
            _ => 0,
        };
        if tilde_code != 0 {
            let suffix = if modifier == 1 {
                String::new()
            } else {
                format!(";{modifier}")
            };
            return Some(format!("\x1b[{tilde_code}{suffix}~").into_bytes());
        }
        let byte = match key {
            "enter" | "return" => b'\r',
            "backspace" => {
                if ctrl {
                    8
                } else {
                    127
                }
            }
            "escape" => 27,
            "tab" if shift => return Some(b"\x1b[Z".to_vec()),
            "tab" => b'\t',
            "space" | "@" | "2" if ctrl => 0,
            "[" | "3" if ctrl => 27,
            "\\" | "4" if ctrl => 28,
            "]" | "5" if ctrl => 29,
            "^" | "6" if ctrl => 30,
            "_" | "-" | "7" if ctrl => 31,
            "?" | "8" if ctrl => 127,
            _ if ctrl && key.len() == 1 && key.as_bytes()[0].is_ascii_alphabetic() => {
                key.as_bytes()[0] & 31
            }
            _ if alt && key.len() == 1 && key.is_ascii() => {
                let byte = key.as_bytes()[0];
                if shift {
                    byte.to_ascii_uppercase()
                } else {
                    byte
                }
            }
            _ => return None,
        };
        Some(if alt { vec![27, byte] } else { vec![byte] })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vt100::Color;

    #[test]
    fn split_ssh_frames_preserve_ansi_utf8_and_combining_characters() {
        let mut e = Engine::default();
        for &byte in "\x1b[1;38;2;20;39;127m你好e\u{301}".as_bytes() {
            assert!(e.feed(&[byte]).is_empty());
        }
        let first = e.screen().cell(0, 0).unwrap();
        assert!(first.bold() && first.is_wide());
        assert_eq!(first.fgcolor(), Color::Rgb(20, 39, 127));
        assert_eq!(e.selected_text((0, 4), (0, 1)), "你好e\u{301}");
        assert_eq!(e.selected_text((0, 3), (0, 3)), "好");
        e.feed(b"\r\x1b[Knew");
        assert_eq!(e.screen().contents(), "new");
    }

    #[test]
    fn dimensions_and_scrollback_follow_pane_and_alt_screen() {
        let mut e = Engine::default();
        assert!(!e.resize(0, 0));
        assert!(e.resize(5, 2));
        assert!(!e.resize(5, 2));
        assert_eq!(e.screen().size(), (2, 5));
        e.feed(b"1234567");
        assert_eq!(e.selected_text((0, 0), (1, 1)), "1234567");
        e.feed(b"\r\nnext");
        e.scroll(10);
        assert_eq!(e.screen().scrollback(), 1);
        e.bottom();
        let before = e.screen().contents();
        e.feed(b"\x1b[?1049h\x1b[2J");
        assert!(e.screen().alternate_screen());
        e.feed(b"\x1b[?1049l");
        assert_eq!(e.screen().contents(), before);
    }

    #[test]
    fn keyboard_modes_and_clipboard() {
        let mut e = Engine::default();
        assert_eq!(e.key("c", true, false, false), Some(vec![3]));
        assert_eq!(e.key("a", false, false, false), None);
        assert_eq!(e.key("up", false, false, false).unwrap(), b"\x1b[A");
        assert_eq!(e.key("left", true, true, false).unwrap(), b"\x1b[1;6D");
        assert_eq!(e.key("f12", false, false, false).unwrap(), b"\x1b[24~");
        assert_eq!(e.paste("a\r\nb\nc"), b"a\rb\rc");
        e.feed(b"\x1b[?2004h\x1b[?1h");
        assert_eq!(e.key("up", false, false, false).unwrap(), b"\x1bOA");
        assert_eq!(e.paste("a\n\x1b[201~b"), b"\x1b[200~a\r[201~b\x1b[201~");
    }

    #[test]
    fn cursor_reports_not_clipboard_access() {
        let mut e = Engine::default();
        assert!(e.feed(b"\x1b]52;c;?\x07\x1b]52;c;Zm9v\x07").is_empty());
        assert_eq!(e.feed(b"foo\r\nbar\x1b[6n"), b"\x1b[2;4R");
    }

    #[test]
    fn mouse_tracking_is_opt_in_and_one_based() {
        let mut e = Engine::default();
        assert!(!e.reports_mouse());
        assert_eq!(e.mouse((2, 3), 0, false), None);
        e.feed(b"\x1b[?1000h\x1b[?1006h");
        assert!(e.reports_mouse());
        assert_eq!(e.mouse((2, 3), 0, false).unwrap(), b"\x1b[<0;4;3M");
        assert_eq!(e.mouse((2, 3), 32, false), None);
        assert_eq!(e.mouse((2, 3), 0, true).unwrap(), b"\x1b[<0;4;3m");
    }
}
