//! Shell suggestions are a view over the *echoed* command, not an input
//! buffer. Never infer text from a password field, the clipboard or IME preedit.
use super::{Engine, Terminal, TerminalEvent};
use gpui::{AppContext, Context, Modifiers, Subscription, Task, Window, WindowId};
use serde::Deserialize;
use std::{
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthStr;
use vibeshell_native_core::{CompletionSource, ReviewedLine, mcp::guard::printable_command};

use vibeshell_native_core::{Backend, prediction::Prediction};

#[derive(Default)]
pub(crate) struct PredictionSession(pub Option<(Arc<Prediction>, Backend)>);
impl gpui::Global for PredictionSession {}

impl PredictionSession {
    pub(crate) fn active(cx: &gpui::App) -> Option<&(Arc<Prediction>, Backend)> {
        cx.try_global::<Self>()?.0.as_ref()
    }
}

#[derive(Deserialize)]
struct Token {
    text: String,
    #[serde(default)]
    subcommands: Vec<String>,
}
#[derive(Deserialize)]
struct Variable {
    name: String,
}
#[derive(Deserialize)]
struct Catalog {
    commands: Vec<Token>,
    environment: Vec<Variable>,
    wrappers: Vec<String>,
}
static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../src/components/Terminal/completionCatalog.json"
    ))
    .expect("invalid built-in command catalog")
});

/// Separate plain shell words and stop at quoted or escaped content. Only
/// propose literal extensions, never replace even one byte of the user's line.
fn words(input: &str) -> Option<Vec<&str>> {
    let mut result = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    let mut start = 0;
    for (i, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if quote == Some(ch) {
            quote = None;
            continue;
        }
        if quote.is_some() {
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '|' | ';' | '&' => {
                result.clear();
                start = i + 1;
            }
            ' ' => {
                if start < i {
                    result.push(&input[start..i]);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    if escaped || quote.is_some() {
        return None;
    }
    result.push(&input[start..]);
    Some(result)
}

fn builtins(input: &str) -> Vec<&'static str> {
    let Some(mut tokens) = words(input) else {
        return vec![];
    };
    let Some(last) = tokens.pop() else {
        return vec![];
    };
    if let Some((_, name)) = last.rsplit_once('$') {
        return CATALOG
            .environment
            .iter()
            .filter_map(|v| v.name.strip_prefix(name))
            .collect();
    }
    let mut words = tokens.into_iter().peekable();
    while words
        .peek()
        .is_some_and(|cmd| CATALOG.wrappers.iter().any(|w| w == cmd))
    {
        words.next();
        while let Some(flag) = words.next_if(|word| word.starts_with('-')) {
            if matches!(flag, "-u" | "--user" | "-g" | "--group" | "-n") && words.next().is_none() {
                return vec![];
            }
        }
        while words.next_if(|word| word.contains('=')).is_some() {}
    }
    if let Some(command) = words.next() {
        let Some(entry) = CATALOG.commands.iter().find(|c| c.text == command) else {
            return vec![];
        };
        let mut options = entry
            .subcommands
            .iter()
            .filter_map(|arg| arg.strip_prefix(last))
            .collect::<Vec<_>>();
        options.sort_unstable();
        options
    } else if !last.is_empty() {
        CATALOG
            .commands
            .iter()
            .filter_map(|cmd| cmd.text.strip_prefix(last))
            .collect()
    } else {
        vec![]
    }
}

fn choices(history: &[String], prefix: &str, columns: usize) -> Vec<String> {
    let mut candidates = Vec::new();
    for suffix in history
        .iter()
        .filter_map(|s| s.strip_prefix(prefix))
        .chain(builtins(prefix))
    {
        if printable_command(suffix)
            && suffix.width() <= columns
            && !candidates.iter().any(|s| s == suffix)
        {
            candidates.push(suffix.to_owned());
            if candidates.len() == 12 {
                break;
            }
        }
    }
    candidates
}

fn visible_row(engine: &Engine) -> Option<String> {
    let screen = engine.screen();
    let (row, col) = screen.cursor_position();
    let (cols, _) = engine.dimensions();
    if col >= cols
        || col < 2
        || screen.alternate_screen()
        || screen.hide_cursor()
        || screen.scrollback() != 0
        || engine.reports_mouse()
        || screen.application_cursor()
        || screen.row_wrapped(row)
        || (row > 0 && screen.row_wrapped(row - 1))
    {
        return None;
    }
    if (col..cols).any(|c| {
        screen
            .cell(row, c)
            .is_some_and(|v| v.has_contents() || v.is_wide_continuation())
    }) {
        return None;
    }
    let text = screen.contents_between(row, 0, row, col);
    if text.width() != usize::from(col) {
        return None;
    }
    Some(text)
}

fn visible_prefix(engine: &Engine) -> Option<String> {
    let text = visible_row(engine)?;
    let prefix = text.char_indices().find_map(|(i, ch)| {
        if !matches!(ch, '$' | '#' | '%' | '>' | '❯' | '➜' | 'λ' | '›') {
            return None;
        }
        let after = text[i + ch.len_utf8()..].strip_prefix(' ')?;
        Some(after)
    })?;
    if prefix.starts_with(' ') || !printable_command(prefix) {
        return None;
    }
    Some(prefix.into())
}

// A fresh shell can establish a prompt only on startup, before any keyboard
// input. Never learn one from a replay, a later line or the command echo.
// For shells without explicit prompt metadata, recognize only conventional
// primary PS1 forms. E.g. a continuation ">" or a label ending in " #" is
// insufficient. Exact matching deliberately excludes changing directories.
#[derive(Default)]
struct PrimaryPrompt {
    starting: bool,
    text: Option<String>,
}

impl PrimaryPrompt {
    fn observe(&mut self, engine: &Engine) {
        if !self.starting {
            return;
        }
        if engine.screen().alternate_screen() || engine.reports_mouse() {
            self.starting = false;
            return;
        }
        let Some(row) = visible_row(engine) else {
            return;
        };
        let Some(body) = row.strip_suffix(' ') else {
            return;
        };
        let Some(mark) = body.chars().last() else {
            return;
        };
        if !matches!(mark, '$' | '#' | '%') {
            return;
        }
        let label = &body[..body.len() - 1];
        let host = label.strip_suffix(' ').unwrap_or(label);
        let primary = label.is_empty()
            || (!host.is_empty()
                && host.len() <= 128
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.:/@~".contains(&b))
                && (host.contains('@') || mark == '$'));
        self.starting = false;
        if primary {
            self.text = Some(row);
        }
    }

    fn matches(&self, engine: &Engine, input: &str) -> bool {
        self.text.as_ref().is_some_and(|prompt| {
            visible_row(engine).is_some_and(|row| row.strip_prefix(prompt) == Some(input))
        })
    }
}

// This is a closed vocabulary, not a secret-pattern blacklist. Never include
// history, arbitrary arguments, prompts, wrappers, paths or environment values.
// A completed subcommand can still receive a novel extension, e.g. git log →
// " --oneline". Only the extension comes from the model.
fn catalog_prefix(prefix: &str) -> bool {
    let mut parts = prefix.split(' ');
    let Some(command) = parts.next().filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(verb) = parts.next() else {
        return CATALOG.commands.iter().any(|c| c.text.starts_with(command));
    };
    let Some(entry) = CATALOG.commands.iter().find(|c| c.text == command) else {
        return false;
    };
    match (parts.next(), parts.next()) {
        (None, None) => verb.is_empty() || entry.subcommands.iter().any(|v| v.starts_with(verb)),
        (Some(""), None) => entry.subcommands.iter().any(|v| v == verb),
        _ => false,
    }
}

pub(super) struct Menu {
    pub line: ReviewedLine,
    pub items: Vec<String>,
    pub selected: usize,
    pub expanded: bool,
    pub predicted: Option<usize>,
}

#[derive(Default)]
pub(super) struct Suggestions {
    pub displayed: u64,
    enabled: bool,
    source: Option<CompletionSource>,
    echo_deadline: Option<Instant>,
    delay: Option<Task<()>>,
    prediction: Option<Task<()>>,
    // Count only direct edits. No second copy of typed text (or passwords).
    typed: Option<usize>,
    primary: PrimaryPrompt,
    loading: Option<Task<()>>,
    history: Vec<String>,
    menu: Option<Menu>,
    watch: Option<(WindowId, Subscription, Subscription)>,
}

impl Suggestions {
    pub fn dismiss(&mut self) {
        self.echo_deadline = None;
        self.delay = None;
        self.prediction = None;
        self.menu = None;
    }
    pub(super) fn reset_prediction(&mut self) {
        self.typed = Some(0);
        self.prediction = None;
    }
    pub(super) fn exclude_prediction(&mut self) {
        self.typed = None;
        self.prediction = None;
    }
    fn clear(&mut self) {
        self.dismiss();
        self.reset_prediction();
        self.loading = None;
        self.history.clear();
    }
    fn remember(&mut self, command: String) {
        self.history.retain(|s| *s != command);
        self.history.insert(0, command);
        self.history.truncate(500);
    }
}

impl Terminal {
    pub(crate) fn bind_suggestions(
        &mut self,
        source: Option<CompletionSource>,
        cx: &mut Context<Self>,
    ) {
        self.suggestions.clear();
        self.suggestions.primary = PrimaryPrompt {
            starting: source.as_ref().is_some_and(|s| !s.is_attachment()),
            text: None,
        };
        self.suggestions.source = source;
        self.load_history(cx);
        cx.notify();
    }

    pub(crate) fn set_suggestions(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.suggestions.enabled == enabled {
            return;
        }
        self.suggestions.enabled = enabled;
        self.suggestions.clear();
        self.load_history(cx);
        cx.notify();
    }

    fn load_history(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self
            .suggestions
            .source
            .clone()
            .filter(|_| self.suggestions.enabled)
        else {
            return;
        };
        self.suggestions.loading = Some(cx.spawn(async move |weak, cx| {
            let entries = cx.background_spawn(async move { source.history() }).await;
            let _ = weak.update(cx, |term, cx| {
                let s = &mut term.suggestions;
                s.loading = None;
                if let Ok(entries) = entries {
                    for item in entries {
                        if !s.history.contains(&item) && s.history.len() < 500 {
                            s.history.push(item);
                        }
                    }
                    if s.echo_deadline.is_some() {
                        term.after_output(cx);
                    }
                }
            });
        }));
    }

    pub(crate) fn dismiss_suggestions(&mut self, cx: &mut Context<Self>) {
        let visible = self.suggestions.menu.is_some();
        self.suggestions.dismiss();
        if visible {
            cx.notify();
        }
    }

    pub(super) fn track_suggestion_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = window.window_handle().window_id();
        if self
            .suggestions
            .watch
            .as_ref()
            .is_none_or(|(old, ..)| *old != id)
        {
            self.suggestions.dismiss();
            let focus = cx.on_blur(&self.focus, window, |t, _, cx| t.dismiss_suggestions(cx));
            let active = cx.observe_window_activation(window, |t, w, cx| {
                if !w.is_window_active() {
                    t.dismiss_suggestions(cx);
                }
            });
            self.suggestions.watch = Some((id, focus, active));
        }
        if !self.focus.is_focused(window) || !window.is_window_active() {
            self.suggestions.dismiss();
        }
    }

    fn review_line(&self) -> Option<ReviewedLine> {
        let source = self.suggestions.source.as_ref()?;
        if !self.suggestions.enabled || self.selection.is_some() || self.composing() {
            return None;
        }
        source.review(self.suggestions.displayed, &visible_prefix(&self.engine)?)
    }

    pub(super) fn before_input(&mut self, data: &[u8]) {
        self.suggestions.dismiss();
        self.suggestions.primary.starting = false;
        if !self.suggestions.enabled || self.suggestions.source.is_none() {
            return;
        }
        let s = &mut self.suggestions;
        s.typed = match data {
            [b'\r' | 3] => Some(0),
            [8 | 127] => s.typed.and_then(|n| n.checked_sub(1)),
            [b' '..=b'~'] if s.typed == Some(0) && !s.primary.matches(&self.engine, "") => None,
            [b' '..=b'~'] => s.typed.map(|n| n + 1),
            _ => None,
        };
        if data == b"\r" {
            if let Some(line) = self.review_line() {
                self.suggestions.remember(line.prefix().into());
            }
        } else if data == [127]
            || data == [8]
            || std::str::from_utf8(data).is_ok_and(|s| !s.chars().any(char::is_control))
        {
            // A stream of unrelated output (e.g. a full-screen program)
            // must not keep scheduling suggestions indefinitely.
            self.suggestions.echo_deadline = Some(Instant::now() + Duration::from_secs(3));
        }
    }

    pub(super) fn after_output(&mut self, cx: &mut Context<Self>) {
        let s = &mut self.suggestions;
        s.primary.observe(&self.engine);
        s.menu = None;
        s.prediction = None;
        let Some(deadline) = s.echo_deadline else {
            return;
        };
        if Instant::now() >= deadline {
            s.dismiss();
            return;
        }
        // Debounce from the last echo, not the last local keystroke: latency
        // and arbitrary network packet boundaries must not complete old input.
        s.delay = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(90))
                .await;
            let _ = weak.update(cx, |term, cx| {
                term.suggestions.delay = None;
                if term.show_suggestions(false, cx) {
                    cx.notify();
                }
            });
        }));
    }

    fn schedule_prediction(&mut self, line: &ReviewedLine, manual: bool, cx: &mut Context<Self>) {
        let Some((config, backend)) = PredictionSession::active(cx).cloned() else {
            return;
        };
        let input = line.prefix();
        if self.suggestions.typed != Some(input.len())
            || input.trim().len() < config.min_chars()
            || !catalog_prefix(input)
            || !self.suggestions.primary.matches(&self.engine, input)
        {
            return;
        }
        let line = line.clone();
        self.suggestions.prediction = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(config.delay()).await;
            let current = |term: &Terminal, cx: &gpui::App| {
                PredictionSession::active(cx)
                    .is_some_and(|(active, _)| Arc::ptr_eq(active, &config))
                    && term
                        .suggestions
                        .source
                        .as_ref()
                        .is_some_and(|source| source.current(&line))
                    && term.suggestions.typed == Some(line.prefix().len())
                    && !term.composing()
                    && term.selection.is_none()
            };
            if !weak
                .update(cx, |term, cx| current(term, cx))
                .unwrap_or(false)
            {
                return;
            }
            let Some(suffix) = config
                .clone()
                .predict(backend, line.prefix().to_owned())
                .await
            else {
                return;
            };
            let _ = weak.update(cx, |term, cx| {
                if !current(term, cx) {
                    return;
                }
                let remaining = term
                    .dimensions()
                    .0
                    .saturating_sub(term.engine.screen().cursor_position().1);
                if suffix.width() > usize::from(remaining) {
                    return;
                }
                // Preserve local order, selection and any expanded popup.
                let menu = term.suggestions.menu.get_or_insert_with(|| Menu {
                    line: line.clone(),
                    items: Vec::new(),
                    selected: 0,
                    expanded: manual,
                    predicted: None,
                });
                if !menu.items.contains(&suffix) {
                    menu.predicted = Some(menu.items.len());
                    menu.items.push(suffix);
                    cx.notify();
                }
            });
        }));
    }

    fn show_suggestions(&mut self, manual: bool, cx: &mut Context<Self>) -> bool {
        let Some(line) = self.review_line() else {
            return false;
        };
        self.schedule_prediction(&line, manual, cx);
        let prefix = line.prefix();
        if !manual && prefix.trim().chars().count() < 2 {
            return false;
        }
        let remaining = self
            .dimensions()
            .0
            .saturating_sub(self.engine.screen().cursor_position().1);
        let items = choices(&self.suggestions.history, prefix, remaining as usize);
        self.suggestions.echo_deadline = None;
        self.suggestions.delay = None;
        if items.is_empty() {
            return manual && self.suggestions.prediction.is_some();
        }
        self.suggestions.menu = Some(Menu {
            line,
            items,
            selected: 0,
            expanded: manual,
            predicted: None,
        });
        true
    }

    pub(super) fn active_menu(&self) -> Option<&Menu> {
        let s = &self.suggestions;
        let menu = s.menu.as_ref()?;
        if self.selection.is_some() || self.composing() || !s.source.as_ref()?.current(&menu.line) {
            return None;
        }
        Some(menu)
    }

    pub(super) fn suggestion_key(
        &mut self,
        key: &str,
        m: Modifiers,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.focus.is_focused(window)
            || !window.is_window_active()
            || m.shift
            || m.alt
            || m.platform
            || m.function
        {
            return false;
        }
        if self.active_menu().is_none() {
            if key == "escape" {
                self.suggestions.dismiss();
            }
            if m.control && key == "space" && self.show_suggestions(true, cx) {
                cx.notify();
                return true;
            }
            return false;
        }
        if m.control && key != "space" {
            return false;
        }
        let Some(menu) = self.suggestions.menu.as_mut() else {
            return false;
        };
        match key {
            "right" | "tab" => {
                let suffix = menu.items[menu.selected].clone();
                cx.emit(TerminalEvent::Complete(menu.line.clone(), suffix));
                self.suggestions.dismiss();
            }
            "escape" => self.suggestions.dismiss(),
            "space" if m.control => {
                if menu.expanded {
                    self.suggestions.dismiss();
                } else {
                    menu.expanded = true;
                }
            }
            "up" | "down" if menu.expanded || menu.items.len() > 1 => {
                let n = menu.items.len();
                menu.selected = (menu.selected + if key == "up" { n - 1 } else { 1 }) % n;
                menu.expanded = true;
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    #[cfg(all(test, feature = "ui-tests"))]
    pub(crate) fn suggestion_for_test(&self) -> Option<&str> {
        self.active_menu().map(|m| m.items[m.selected].as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_suggestions_only_offer_literally_appendable_text() {
        assert!(!CATALOG.commands.is_empty());
        assert!(builtins("sudo -u alice env LANG=C sy").contains(&"stemctl"));
        assert!(builtins("echo 'hi && ok' | gi").contains(&"t"));
        assert_eq!(builtins("git ch"), ["eckout", "erry-pick"]);
        assert!(builtins("echo $HO").contains(&"ME"));
        assert!(builtins("echo 'gi").is_empty());
        let history = vec!["gi中文".into(), "git".into(), "gi\nno".into(), "git".into()];
        assert_eq!(choices(&history, "gi", 4), ["中文", "t"]);
        assert_eq!(choices(&history, "gi", 3), ["t"]);
        assert!(choices(&history, "GI", 4).is_empty());
    }

    #[test]
    fn prediction_prompt_is_anchored_before_the_first_edit_and_cannot_be_relearned() {
        for startup in [
            "Username> ",
            "Account # ",
            "Name: ",
            "> ",
            "PS2> ",
            "$ git",
            "read a $ ",
        ] {
            let mut engine = Engine::default();
            let mut primary = PrimaryPrompt {
                starting: true,
                text: None,
            };
            engine.feed(startup.as_bytes());
            primary.observe(&engine);
            assert!(!primary.matches(&engine, ""));
        }
        for startup in ["$ ", "# ", "% ", "build $ ", "user@host:~$ "] {
            let mut engine = Engine::default();
            let mut primary = PrimaryPrompt {
                starting: true,
                text: None,
            };
            engine.feed(startup.as_bytes());
            primary.observe(&engine);
            assert!(primary.matches(&engine, ""));
            engine.feed(b"git");
            assert!(primary.matches(&engine, "git"));
            engine.feed(b"\r\nother $ ");
            primary.observe(&engine);
            engine.feed(b"git");
            assert!(!primary.matches(&engine, "git"));
            assert!(!PrimaryPrompt::default().matches(&engine, "git"));
        }
    }

    #[test]
    fn prediction_never_includes_free_form_arguments() {
        for allowed in ["gi", "git ", "git lo", "git log", "git log ", "docker ps"] {
            assert!(catalog_prefix(allowed), "{allowed}");
        }
        for denied in [
            " git",
            "git  ",
            "curl -H Authorization",
            "git clone https://user@host",
            "git log private",
            "git log --token",
            "secret=value",
            "env TOKEN=x git",
            "cat /private",
            "echo $HOME",
            "git;pwd",
            "not-a-command",
            "sudo git",
        ] {
            assert!(!catalog_prefix(denied), "{denied}");
        }
    }

    #[test]
    fn require_a_visible_single_unwrapped_prompt_at_end_of_line() {
        let mut e = Engine::default();
        e.feed("\x1b[32muser@host:~$ \x1b[0mecho 中".as_bytes());
        assert_eq!(visible_prefix(&e).as_deref(), Some("echo 中"));
        for seq in [
            "Password: gi",
            "$  gi",
            "$ gi\x1b[D",
            "$ gi\x1b[?25l",
            "$ gi\x1b[?1049h$ gi",
            "$ gi\x1b[?1000h",
            "$ gi\x1b[?1h",
        ] {
            let mut e = Engine::default();
            e.feed(seq.as_bytes());
            assert!(visible_prefix(&e).is_none(), "{seq:?}");
        }
        let mut e = Engine::default();
        e.feed(format!("{}$ gi", "x".repeat(80)).as_bytes());
        assert!(visible_prefix(&e).is_none());
    }
}
