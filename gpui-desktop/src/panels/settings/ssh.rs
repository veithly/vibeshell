//! One draft, validated and saved together. No live transport is mutated.
use super::*;
use gpui_base::input::InputEvent;
use std::time::Duration;

pub(super) const EDIT_PAUSE: Duration = Duration::from_millis(200);
use vibeshell_native_core::SshTiming;

type Defaults = (u16, SshTiming, String);

fn defaults(prefs: &Preferences) -> Defaults {
    (
        prefs.default_port,
        prefs.ssh_timing,
        prefs.default_username.clone(),
    )
}

#[derive(Clone)]
pub(super) struct Form {
    saved: Defaults,
    pub(super) port: Entity<InputState>,
    pub(super) timeout: Entity<InputState>,
    pub(super) keepalive: Entity<InputState>,
    pub(super) username: Entity<InputState>,
}

impl Form {
    fn new(w: &mut Window, cx: &mut Context<Panels>) -> Self {
        let prefs = cx.global::<Preferences>().clone();
        let form = Self {
            saved: defaults(&prefs),
            port: field(
                "Default port",
                &prefs.default_port.to_string(),
                false,
                w,
                cx,
            ),
            timeout: field(
                "Connection Timeout",
                &prefs.ssh_timing.timeout_secs.to_string(),
                false,
                w,
                cx,
            ),
            keepalive: field(
                "Keepalive Interval",
                &prefs.ssh_timing.keepalive_secs.to_string(),
                false,
                w,
                cx,
            ),
            username: field("Default username", &prefs.default_username, false, w, cx),
        };
        form.username
            .update(cx, |s, cx| s.set_placeholder("e.g., root", w, cx));
        for input in form.fields() {
            cx.subscribe(input, |s, owner, event: &InputEvent, cx| {
                if s.page != crate::panels::Page::Settings
                    || !s
                        .settings
                        .ssh
                        .as_ref()
                        .is_some_and(|f| f.fields().into_iter().any(|field| field == &owner))
                {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        // A burst like 65536 must not persist its valid 6553
                        // prefix. Blur, navigation and close flush synchronously.
                        s.settings.confirm = false;
                        s.settings.ssh_save = Some(cx.spawn(async move |weak, cx| {
                            cx.background_executor().timer(EDIT_PAUSE).await;
                            let _ = weak.update(cx, |s, cx| {
                                if !owner.read(cx).is_composing() {
                                    s.save_ssh_defaults(cx);
                                }
                            });
                        }));
                        cx.notify();
                    }
                    InputEvent::Blur => {
                        s.save_ssh_defaults(cx);
                    }
                    _ => {}
                }
            })
            .detach();
        }
        form
    }

    fn fields(&self) -> [&Entity<InputState>; 4] {
        [&self.port, &self.timeout, &self.keepalive, &self.username]
    }

    fn read(&self, cx: &App) -> Result<Defaults, String> {
        if self.fields().iter().any(|f| f.read(cx).is_composing()) {
            return Err(localized!(
                cx,
                "Finish composing before leaving SSH Defaults.",
                "请先完成 SSH 默认设置中的输入。"
            ));
        }
        let number = |input: &Entity<InputState>| input.read(cx).value().trim().parse::<u16>().ok();
        let port = number(&self.port)
            .filter(|n| *n > 0)
            .ok_or_else(|| tr(cx, "Enter a port between 1 and 65535.").to_string())?;
        let timeout_secs = number(&self.timeout)
            .filter(|n| SshTiming::TIMEOUT.contains(n))
            .ok_or_else(|| {
                localized!(
                    cx,
                    "Enter a connection timeout of 5–120 seconds.",
                    "连接超时须为 5–120 秒的整数。"
                )
            })?;
        let keepalive_secs = number(&self.keepalive)
            .filter(|n| SshTiming::KEEPALIVE.contains(n))
            .ok_or_else(|| {
                localized!(
                    cx,
                    "Enter a keepalive interval of 0–300 seconds.",
                    "心跳间隔须为 0–300 秒的整数。"
                )
            })?;
        let user = self.username.read(cx).value().to_string();
        if user.len() > 128 || user.chars().any(char::is_control) {
            return Err(localized!(
                cx,
                "Enter a username of at most 128 bytes, without control characters.",
                "用户名不得超过 128 字节，且不能包含控制字符。"
            ));
        }
        Ok((
            port,
            SshTiming {
                timeout_secs,
                keepalive_secs,
            },
            user,
        ))
    }
}

// Keep empty or out-of-range intermediate text editable; only ↑/↓ clamp.
fn number_editor(
    input: &Entity<InputState>,
    id: &'static str,
    range: std::ops::RangeInclusive<u16>,
    p: Palette,
    cx: &Context<Panels>,
) -> Div {
    let field = input.clone();
    let (min, max) = range.into_inner();
    common::editor(input, 96., p, cx)
        .debug_selector(move || id.into())
        .font_family("Menlo")
        .capture_key_down(move |event, w, cx| {
            if event.keystroke.modifiers.modified() || field.read(cx).is_composing() {
                return;
            }
            let step = match event.keystroke.key.as_str() {
                "up" => 1,
                "down" => -1,
                _ => return,
            };
            let current = field.read(cx).value().trim().parse::<u16>().ok();
            let next = current.map_or(min, |n| n.saturating_add_signed(step).clamp(min, max));
            if current != Some(next) {
                field.update(cx, |input, cx| input.replace_all(next.to_string(), w, cx));
            }
            w.prevent_default();
            cx.stop_propagation();
        })
}

impl Panels {
    // Each committed edit applies the entire valid tuple. Never replace the
    // field entity on success: typing 1 → 12 → 120 must retain selection/IME.
    pub(super) fn save_ssh_defaults(&mut self, cx: &mut Context<Self>) -> bool {
        self.settings.ssh_save = None;
        let Some(form) = &mut self.settings.ssh else {
            return true;
        };
        let result = form.read(cx).and_then(|draft| {
            let prefs = cx.global::<Preferences>();
            if draft == form.saved || draft == defaults(prefs) {
                form.saved = draft;
                return Ok(());
            }
            if form.saved != defaults(prefs) {
                return Err(localized!(
                    cx,
                    "SSH defaults changed in another window. Reload to continue.",
                    "其他窗口已更改 SSH 默认设置，请重新加载。"
                ));
            }
            let mut next = prefs.clone();
            (next.default_port, next.ssh_timing, next.default_username) = draft.clone();
            let store = cx.try_global::<PreferenceStore>().ok_or_else(|| {
                localized!(cx, "No settings directory configured.", "未配置设置目录。")
            })?;
            next.save(store)
                .map_err(|error| localized!(cx, "Not saved: {error}", "保存失败：{error}"))?;
            form.saved = draft;
            cx.set_global(next);
            Ok(())
        });
        let error = result.err();
        if self.settings.ssh_error != error {
            self.settings.ssh_error = error;
            cx.notify();
        }
        self.settings.ssh_error.is_none()
    }

    pub(crate) fn flush_settings(&mut self, cx: &mut Context<Self>) -> bool {
        if self.page != crate::panels::Page::Settings {
            return true;
        }
        let invalid = if !self.save_ssh_defaults(cx) {
            Section::Ssh
        } else if !self.save_folders(None, cx) {
            Section::Files
        } else {
            return true;
        };
        self.settings.confirm = false;
        self.settings.scroll.scroll_to_top_of_item(invalid.index());
        cx.notify();
        false
    }

    pub(super) fn ssh_defaults(
        &mut self,
        window: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let form = self
            .settings
            .ssh
            .get_or_insert_with(|| Form::new(window, cx));
        let seconds = |field: &Entity<InputState>, id: &'static str, range| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(number_editor(field, id, range, p, cx))
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(p.fg_dark)
                        .child("seconds"),
                )
        };
        div()
            .child(common::setting(
                p,
                localized!(cx, "Default Port", "默认端口"),
                localized!(
                    cx,
                    "Default SSH port for new connections",
                    "新连接的默认 SSH 端口"
                ),
                number_editor(&form.port, "ssh-port", 1..=u16::MAX, p, cx),
                false,
            ))
            .child(common::setting(
                p,
                tr(cx, "Connection Timeout").into(),
                localized!(
                    cx,
                    "Maximum time to wait for connection",
                    "等待连接的最长时间"
                ),
                seconds(&form.timeout, "ssh-timeout", SshTiming::TIMEOUT),
                false,
            ))
            .child(common::setting(
                p,
                tr(cx, "Keepalive Interval").into(),
                localized!(
                    cx,
                    "Interval between keepalive packets (0 to disable)",
                    "心跳包发送间隔（0 为禁用）"
                ),
                seconds(&form.keepalive, "ssh-keepalive", SshTiming::KEEPALIVE),
                false,
            ))
            .child(common::setting(
                p,
                localized!(cx, "Default Username", "默认用户名"),
                localized!(
                    cx,
                    "Pre-filled username for new connections",
                    "新连接的预填用户名"
                ),
                common::editor(&form.username, 192., p, cx)
                    .debug_selector(|| "ssh-username".into()),
                true,
            ))
            .when(self.settings.ssh_error.is_some(), |body| {
                body.child(
                    row().justify_end().child(
                        button(cx, p, "Discard SSH edits", |s, _, _| {
                            s.settings.ssh_save = None;
                            s.settings.ssh = None;
                            s.settings.ssh_error = None;
                        })
                        .debug_selector(|| "discard-ssh".into()),
                    ),
                )
            })
    }
}
