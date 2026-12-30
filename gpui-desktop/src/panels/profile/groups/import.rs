//! Explicit group-only picker → review → apply. No profile, credentials or
//! network operation is opened by the importer.
use super::*;
use crate::i18n::tr;
use crate::panels::Page;
use std::sync::Arc;
use vibeshell_native_core::profile_import::GroupImport;

#[derive(Default)]
pub(super) struct State {
    owner: Arc<()>,
    stage: Stage,
}

#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    Picking,
    Review(GroupImport),
    Applying,
}

impl Panels {
    pub(crate) fn hide_group_import_review(&mut self) {
        if let Some(manager) = self.groups_mut() {
            if matches!(manager.import.stage, Stage::Picking | Stage::Review(_)) {
                manager.import = State::default();
            }
        }
    }

    fn group_picker_alive(
        &mut self,
        owner: &Arc<()>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let visible = self.page == Page::Connect && window.is_visible();
        self.groups_mut().is_some_and(|m| {
            if !Arc::ptr_eq(owner, &m.import.owner) || !matches!(m.import.stage, Stage::Picking) {
                return false;
            }
            if !visible {
                m.import = State::default();
                cx.notify();
            }
            visible
        })
    }

    pub(super) fn pick_group_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(manager) = self
            .groups_mut()
            .filter(|m| !m.in_profile && matches!(m.import.stage, Stage::Idle))
        else {
            return;
        };
        manager.notice = None;
        manager.imported = None;
        manager.import.owner = Arc::new(());
        manager.import.stage = Stage::Picking;
        let owner = manager.import.owner.clone();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Read SSH groups from a closed Tauri database copy".into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let choice = picker.await;
            if !matches!(
                weak.update_in(cx, |this, window, cx| this
                    .group_picker_alive(&owner, window, cx)),
                Ok(true)
            ) {
                return;
            }
            let result = match choice {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    cx.background_spawn(async move { GroupImport::read(&paths[0]).map(Some) })
                        .await
                }
                Ok(Ok(None)) => Ok(None),
                _ => Err("The system file picker is unavailable.".into()),
            };
            let _ = weak.update_in(cx, |this, window, cx| {
                if !this.group_picker_alive(&owner, window, cx) {
                    return;
                }
                let manager = this.groups_mut().unwrap();
                manager.import.stage = Stage::Idle;
                match result {
                    Ok(Some(review)) => manager.import.stage = Stage::Review(review),
                    Ok(None) => (),
                    Err(error) => manager.notice = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_group_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(backend), Some(profile)) = (self.profile_backend.clone(), &mut self.profile)
        else {
            return;
        };
        if profile.saving || !window.is_visible() || self.page != Page::Connect {
            return;
        }
        let Some(manager) = profile.groups.as_mut().filter(|m| !m.in_profile) else {
            return;
        };
        if !matches!(&manager.import.stage, Stage::Review(review) if !review.rows().is_empty()) {
            return;
        }
        let Stage::Review(review) = std::mem::replace(&mut manager.import.stage, Stage::Applying)
        else {
            unreachable!();
        };
        let owner = manager.import.owner.clone();
        profile.saving = true;
        cx.spawn_in(window, async move |weak, cx| {
            let operation_backend = backend.clone();
            let result = cx
                .background_spawn(async move { review.apply(operation_backend.database()) })
                .await;
            let _ = weak.update_in(cx, |this, _, cx| {
                let Some(form) = this.profile.as_mut().filter(|f| f.saving) else {
                    return;
                };
                let Some(manager) = form
                    .groups
                    .as_mut()
                    .filter(|m| Arc::ptr_eq(&owner, &m.import.owner))
                else {
                    return;
                };
                form.saving = false;
                manager.import.stage = Stage::Idle;
                manager.reload(backend.database());
                match result {
                    Ok(count) => manager.imported = Some(count),
                    Err(error) => manager.notice = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl State {
    pub(super) fn active(&self) -> bool {
        !matches!(self.stage, Stage::Idle)
    }

    pub(super) fn view(
        &self,
        pane: gpui::Stateful<Div>,
        p: Palette,
        cx: &Context<Panels>,
    ) -> gpui::Stateful<Div> {
        match &self.stage {
            Stage::Idle => pane,
            Stage::Picking => pane.child(tr(cx, "Choose a closed Tauri database copy.")),
            Stage::Applying => pane.child(tr(cx, "Importing groups…")),
            Stage::Review(review) => {
                let rows = review.rows();
                let mut view = pane.child(format!("Review {} SSH groups", rows.len()))
                    .child(tr(cx, "Only names, parents and colors are copied. No profiles, credentials or existing groups are changed."))
                    .child(row().flex_none()
                        .when(!rows.is_empty(), |r| r.child(button(cx, p, "Import reviewed groups", |this, w, cx| this.apply_group_import(w, cx))))
                        .child(button(cx, p, "Cancel group import", |this, _, _| {
                            if let Some(m) = this.groups_mut() {
                                m.import.stage = Stage::Idle;
                            }
                        })));
                for (index, draft) in rows.iter().enumerate() {
                    let parent = draft.parent.map(|i| rows[i].name.as_str());
                    view = view.child(
                        div()
                            .id(("reviewed-group", index))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .p(px(8.))
                            .bg(p.bg_hl)
                            .child(format!("Group: {}", draft.name))
                            .child(match parent {
                                Some(parent) => format!("Parent group: {parent}"),
                                None => "Top-level group".into(),
                            })
                            .child(format!("Color: {}", draft.color)),
                    );
                }
                view
            }
        }
    }
}
