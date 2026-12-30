//! Single-file importer. Source selection and save are separate gestures;
//! only a frozen selection can be submitted, never the surrounding form.
use super::*;
use crate::{i18n::localized, panels::Page};
use gpui::{FontWeight, Stateful};
use std::{collections::BTreeSet, sync::Arc};
use vibeshell_native_core::profile_import::direct::{FileReview, Format, Issue};

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
mod tests;

pub(super) enum Stage {
    Choose(Option<&'static str>),
    Picking(Arc<()>),
    Select(Selection),
    Saving,
    Saved(usize),
}

pub(super) struct Selection {
    file: FileReview,
    selected: BTreeSet<usize>,
    confirm: bool,
}

impl Panels {
    pub(crate) fn hide_direct_import(&mut self) {
        if let Some(form) = self.profile.as_mut().filter(|form| !form.saving) {
            form.direct = None;
        }
    }

    fn direct_stage(&mut self) -> Option<&mut Stage> {
        self.profile.as_mut()?.direct.as_mut()
    }

    fn picking_file(&mut self, owner: &Arc<()>, w: &Window) -> bool {
        self.page == Page::Connect
            && w.is_visible()
            && matches!(self.direct_stage(), Some(Stage::Picking(current)) if Arc::ptr_eq(current, owner))
    }

    fn pick_direct(&mut self, format: Format, w: &mut Window, cx: &mut Context<Self>) {
        let Some(backend) = self.profile_backend.clone() else {
            return;
        };
        let Some(stage @ Stage::Choose(_)) = self.direct_stage() else {
            return;
        };
        let owner = Arc::new(());
        *stage = Stage::Picking(owner.clone());
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(format.label().into()),
        });
        cx.spawn_in(w, async move |weak, cx| {
            let response = picker.await;
            // Discard an abandoned picker before doing any I/O.
            if !matches!(
                weak.update_in(cx, |this, w, _| this.picking_file(&owner, w)),
                Ok(true)
            ) {
                return;
            }
            let next = match response {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    match cx
                        .background_spawn(async move {
                            FileReview::read(backend.database(), &paths[0], format)
                        })
                        .await
                    {
                        Ok(file) => Stage::Select(Selection {
                            file,
                            selected: BTreeSet::new(),
                            confirm: false,
                        }),
                        Err(message) => Stage::Choose(Some(message)),
                    }
                }
                Ok(Ok(None)) => Stage::Choose(None),
                _ => Stage::Choose(Some("The system file picker is unavailable.")),
            };
            let _ = weak.update_in(cx, |this, w, cx| {
                if this.picking_file(&owner, w) {
                    *this.direct_stage().unwrap() = next;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn apply_direct(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Connect || !w.is_visible() {
            return;
        }
        let (Some(backend), Some(form)) = (self.profile_backend.clone(), self.profile.as_mut())
        else {
            return;
        };
        if form.saving
            || !matches!(&form.direct, Some(Stage::Select(s)) if s.confirm && !s.selected.is_empty())
        {
            return;
        }
        let Some(Stage::Select(selection)) = form.direct.replace(Stage::Saving) else {
            unreachable!()
        };
        let owner = form.name.entity_id();
        form.saving = true;
        let selected = selection.selected.into_iter().collect::<Vec<_>>();
        let count = selected.len();
        cx.spawn_in(w, async move |weak, cx| {
            let result = cx
                .background_spawn(
                    async move { selection.file.apply(backend.database(), &selected) },
                )
                .await;
            let _ = weak.update_in(cx, |this, w, cx| {
                let Some(form) = this.profile.as_mut().filter(|f| {
                    f.saving
                        && f.name.entity_id() == owner
                        && matches!(f.direct, Some(Stage::Saving))
                }) else {
                    return;
                };
                form.saving = false;
                form.direct = Some(match result {
                    Ok(()) => {
                        *form = ProfileForm::new(w, cx);
                        Stage::Saved(count)
                    }
                    Err(message) => Stage::Choose(Some(message)),
                });
                cx.notify();
            });
        })
        .detach();
    }
}

impl Stage {
    pub(super) fn view(&self, p: Palette, cx: &Context<Panels>) -> Stateful<Div> {
        let pane = div()
            .id("ssh-file-import")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.));
        let note = |label| {
            div()
                .flex_none()
                .whitespace_normal()
                .text_color(p.fg_dark)
                .child(tr(cx, label))
        };
        match self {
            Self::Choose(error) => {
                let back = button(cx, p, "Back to profile", |this, _, _| {
                    this.hide_direct_import()
                });
                let mut pane = pane.overflow_y_scroll()
                    .child(row().flex_none().child(back))
                    .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(tr(cx, "Choose an SSH file")))
                    .child(note("Preview one local file. No passwords, keys or commands are imported. No connections are opened."));
                if let Some(message) = error {
                    pane = pane.child(div().flex_none().text_color(p.red).child(tr(cx, message)));
                }
                for (format, label) in [
                    (Format::OpenSsh, "Standalone config"),
                    (Format::Putty, "Session file or .reg export"),
                    (Format::Tabby, "config.yaml · SSH profiles"),
                ] {
                    pane = pane.child(
                        row()
                            .flex_none()
                            .child(
                                button(cx, p, format.label(), move |this, w, cx| {
                                    this.pick_direct(format, w, cx)
                                })
                                .w(px(94.)),
                            )
                            .child(note(label)),
                    );
                }
                pane
            }
            Self::Picking(_) => pane.child(note("Reading profiles…")).child(button(
                cx,
                p,
                "Cancel",
                |this, _, _| this.hide_direct_import(),
            )),
            Self::Saving => pane.child(note("Saving…")),
            Self::Saved(count) => pane
                .child(localized!(
                    cx,
                    "SSH profiles added: {count}",
                    "已添加 {count} 个 SSH 配置。"
                ))
                .child(note("Edit a server to add credentials, or sign in once."))
                .child(row().child(button(cx, p, "Done", |this, _, cx| this.close(cx)))),
            Self::Select(selection) => selection.view(pane, p, cx),
        }
    }
}

impl Selection {
    fn view(&self, pane: Stateful<Div>, p: Palette, cx: &Context<Panels>) -> Stateful<Div> {
        let rows = self.file.rows();
        let count = self.selected.len();
        let skipped = rows.iter().filter(|r| r.issue.is_some()).count();
        let available = rows.len() - skipped;
        let format = self.file.format().label();
        let title = if self.confirm {
            localized!(
                cx,
                "{format} · Add {count} to SSH?",
                "{format} · 确认添加 {count} 个 SSH 配置？"
            )
        } else {
            localized!(
                cx,
                "{format} · {count} selected · {skipped} skipped",
                "{format} · 已选 {count} 个 · 跳过 {skipped} 个"
            )
        };
        let mut actions = row().flex_none();
        if self.confirm {
            actions = actions
                .child(button(cx, p, "Back to list", |this, _, _| {
                    if let Some(Stage::Select(s)) = this.direct_stage() {
                        s.confirm = false;
                    }
                }))
                .child(div().flex_1())
                .child(
                    button(cx, p, "Import selected", |this, w, cx| {
                        this.apply_direct(w, cx)
                    })
                    .bg(p.accent)
                    .text_color(p.on_accent),
                );
        } else {
            actions = actions.child(button(cx, p, "Change file", |this, _, _| {
                if let Some(stage @ Stage::Select(_)) = this.direct_stage() {
                    *stage = Stage::Choose(None);
                }
            }));
            if available > 0 {
                actions = actions.child(button(
                    cx,
                    p,
                    if available == count {
                        "Clear selection"
                    } else {
                        "Select all"
                    },
                    |this, _, _| {
                        if let Some(Stage::Select(s)) = this.direct_stage() {
                            let all = s
                                .file
                                .rows()
                                .iter()
                                .enumerate()
                                .filter_map(|(i, r)| r.issue.is_none().then_some(i))
                                .collect::<BTreeSet<_>>();
                            if s.selected == all {
                                s.selected.clear();
                            } else {
                                s.selected = all;
                            }
                        }
                    },
                ));
            }
            if count > 0 {
                actions = actions.child(
                    button(cx, p, "Review selection", |this, _, _| {
                        if let Some(Stage::Select(s)) = this.direct_stage() {
                            s.confirm = true;
                        }
                    })
                    .bg(p.accent)
                    .text_color(p.on_accent),
                );
            }
        }
        let path = div()
            .flex_none()
            .whitespace_normal()
            .text_size(px(12.))
            .text_color(p.fg_dark)
            .child(self.file.path().display().to_string());
        let scope = tr(
            cx,
            "Direct SSH only. Saves name, address, user and source tag. No credentials or automatic actions.",
        );
        let mut list = div()
            .id(("ssh-targets", self.confirm as usize))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(path)
            .child(div().flex_none().py_2().whitespace_normal().child(scope));
        for (i, source) in rows.iter().enumerate() {
            let selected = self.selected.contains(&i);
            if self.confirm && !selected {
                continue;
            }
            let mut item = div()
                .id(("ssh-item", i))
                .flex_none()
                .flex()
                .gap_2()
                .py_2()
                .items_center()
                .border_t_1()
                .border_color(p.bg_hl);
            let title = if source.name.is_empty() {
                localized!(cx, "Profile {}", "配置 {}", i + 1)
            } else {
                source.name.clone()
            };
            let mut info = div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()));
            if let Some(target) = &source.endpoint {
                info = info.child(div().text_color(p.fg_dark).child(import::address(target)));
            }
            if let Some(issue) = source.issue {
                let label = match issue {
                    Issue::Duplicate => "Name or endpoint already used",
                    Issue::NotSsh => "Not an SSH session",
                    Issue::Invalid => "Invalid profile",
                    Issue::Route => "Proxy or jump required",
                };
                info = info.child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.red)
                        .child(tr(cx, label)),
                );
            }
            item = item.child(info);
            if !self.confirm && source.issue.is_none() {
                let label = if selected { "Selected" } else { "Select" };
                item = item.child(
                    button(cx, p, label, move |this, _, _| {
                        let Some(Stage::Select(s)) = this.direct_stage() else {
                            return;
                        };
                        if s.confirm || !s.file.rows().get(i).is_some_and(|r| r.issue.is_none()) {
                            return;
                        }
                        if !s.selected.remove(&i) {
                            s.selected.insert(i);
                        }
                    })
                    .id(("toggle-ssh", i))
                    .debug_selector(move || format!("select-ssh-{i}"))
                    .aria_label(format!("{} · {title}", tr(cx, label)))
                    .w(px(84.))
                    .when(selected, |b| {
                        b.text_color(p.accent).border_1().border_color(p.accent)
                    }),
                );
            }
            list = list.child(item);
        }
        let pane = pane.child(
            div()
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        );
        // Keep confirmation away from the Review button, including double clicks.
        if self.confirm {
            pane.child(list).child(actions)
        } else {
            pane.child(actions).child(list)
        }
    }
}
