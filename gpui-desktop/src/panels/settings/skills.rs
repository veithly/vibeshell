//! Explicit installation controls for the bundled VibeShell skill.
//!
//! Detection and writes use the existing native installer. The settings page
//! never edits an AI tool configuration file or starts an external agent.
use super::{Panels, Section, button, group, heading, note, row};
use crate::i18n::tr;
use crate::theme::Palette;
use gpui::{Context, Div, div, prelude::*, px};
use vibeshell_native_core::{Backend, install::AiTool};

#[derive(Default)]
pub(super) struct State {
    pub(super) backend: Option<Backend>,
    tools: Vec<AiTool>,
    busy: Option<String>,
    error: Option<String>,
    loaded: bool,
    generation: u64,
}

impl State {
    pub(super) fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.tools.clear();
        self.busy = None;
        self.error = None;
        self.loaded = false;
    }

    fn status(tool: &AiTool) -> (&'static str, bool) {
        if tool.vibeshell_installed {
            ("Skill installed", true)
        } else if tool.installed {
            ("Ready to install", true)
        } else {
            ("Path known", false)
        }
    }
}

impl Panels {
    pub(crate) fn set_skills_backend(&mut self, backend: Option<&Backend>) {
        self.settings.skills.backend = backend.cloned();
    }

    fn refresh_skills(&mut self) {
        let state = &mut self.settings.skills;
        state.error = None;
        state.tools = state
            .backend
            .as_ref()
            .map(Backend::ai_tools)
            .unwrap_or_default();
        state.loaded = true;
    }

    fn change_skill(&mut self, id: String, install: bool, cx: &mut Context<Self>) {
        let state = &mut self.settings.skills;
        if state.busy.is_some() || self.settings.section != Section::Skills {
            return;
        }
        let Some(backend) = state.backend.clone() else {
            state.error = Some("Skill installation is unavailable.".into());
            return;
        };
        let generation = state.generation;
        let tool_id = id.clone();
        state.busy = Some(id.clone());
        state.error = None;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    let result = if install {
                        backend.install_skill(&tool_id)
                    } else {
                        backend.uninstall_skill(&tool_id)
                    };
                    result.map(|()| backend.ai_tools())
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                let state = &mut this.settings.skills;
                if state.generation != generation || state.busy.as_deref() != Some(id.as_str()) {
                    return;
                }
                state.busy = None;
                match result {
                    Ok(tools) => {
                        state.tools = tools;
                        state.loaded = true;
                    }
                    Err(error) => state.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn skills_view(&mut self, p: Palette, cx: &mut Context<Panels>) -> Div {
        if !self.settings.skills.loaded && self.settings.skills.busy.is_none() {
            self.refresh_skills();
        }
        let state = &self.settings.skills;
        let mut pane = group()
            .child(
                row()
                    .child(heading(cx, "VibeShell skill"))
                    .child(button(cx, p, "Refresh tools", |this, _, cx| {
                        this.settings.skills.loaded = false;
                        this.refresh_skills();
                        cx.notify();
                    })),
            )
            .child(note(
                p,
                tr(
                    cx,
                    "Install the native VibeShell skill into a known user-level AI tool directory. No agent is started.",
                ),
            ));
        if let Some(error) = &state.error {
            pane = pane.child(div().text_color(p.red).child(error.clone()));
        }
        if state.tools.is_empty() {
            return pane.child(note(p, tr(cx, "No supported AI tools were detected.")));
        }
        for (index, tool) in state.tools.iter().enumerate() {
            let id = tool.id.clone();
            let (status, actionable) = State::status(tool);
            let busy = state.busy.as_deref() == Some(id.as_str());
            let installed = tool.vibeshell_installed;
            let action = if installed {
                "Uninstall skill"
            } else {
                "Install skill"
            };
            let action_id = id.clone();
            let mut card = group()
                .id(("skill-tool", index))
                .border_1()
                .border_color(p.bg_hl)
                .rounded_md()
                .p(px(10.))
                .child(
                    row()
                        .child(div().flex_1().child(tool.name.clone()))
                        .child(note(p, status)),
                );
            if !actionable && !installed {
                card = card.child(note(
                    p,
                    tr(
                        cx,
                        "The directory is known; installation will create it if needed.",
                    ),
                ));
            }
            card = card.child(
                button(cx, p, action, move |this, _, cx| {
                    this.change_skill(action_id.clone(), !installed, cx);
                })
                .when(busy, |button| button.opacity(0.5))
                .when(busy, |button| button.cursor_default()),
            );
            pane = pane.child(card);
        }
        pane
    }
}

#[cfg(test)]
mod tests {
    use super::State;
    use std::path::PathBuf;
    use vibeshell_native_core::install::AiTool;

    fn fixture(installed: bool, skill: bool) -> AiTool {
        AiTool {
            id: "fixture".into(),
            name: "Inert fixture".into(),
            config_path: PathBuf::from("/tmp/inert-vibeshell-skill"),
            installed,
            vibeshell_installed: skill,
        }
    }

    #[test]
    fn skill_status_is_derived_without_touching_the_filesystem() {
        assert_eq!(State::status(&fixture(false, false)), ("Path known", false));
        assert_eq!(
            State::status(&fixture(true, false)),
            ("Ready to install", true)
        );
        assert_eq!(
            State::status(&fixture(true, true)),
            ("Skill installed", true)
        );
    }
}
