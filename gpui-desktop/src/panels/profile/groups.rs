//! Group changes are local metadata operations, never connection attempts.
//! Save profile membership separately; a group rename retains the original ID.
use super::*;
use crate::i18n::tr;
use vibeshell_native_core::storage::{Database, Group, GroupCard};

mod import;

pub(super) struct Manager {
    in_profile: bool,
    cards: Vec<GroupCard>,
    editing: Option<Edit>,
    delete: Option<Group>,
    notice: Option<String>,
    imported: Option<usize>,
    import: import::State,
}

struct Edit {
    previous: Option<Group>,
    name: Field,
    parent: Field,
    color: Field,
}

impl Panels {
    pub(crate) fn open_groups(
        &mut self,
        in_profile: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = &self.profile_backend else {
            return;
        };
        let profile = self
            .profile
            .get_or_insert_with(|| ProfileForm::new(window, cx));
        if profile.saving
            || profile.picking_import
            || profile.queue.is_some()
            || profile.export.active()
        {
            return;
        }
        let mut groups = Manager {
            in_profile,
            cards: Vec::new(),
            editing: None,
            delete: None,
            notice: None,
            imported: None,
            import: Default::default(),
        };
        groups.reload(backend.database());
        profile.groups = Some(groups);
        cx.notify();
    }

    pub(crate) fn managing_groups(&self) -> bool {
        self.profile.as_ref().is_some_and(|f| f.groups.is_some())
    }

    pub(crate) fn back_to_profile(&mut self) -> bool {
        if let Some(profile) = &mut self.profile
            && profile.groups.as_ref().is_some_and(|s| s.in_profile)
        {
            profile.groups = None;
            return true;
        }
        false
    }

    fn choose_group(&mut self, group: Option<&Group>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self
            .profile
            .as_mut()
            .filter(|f| f.groups.as_ref().is_some_and(|g| g.in_profile))
        else {
            return;
        };
        profile.selected_group = group.map(|g| (g.id.clone(), g.name.clone()));
        profile.group = field("Group", group.map_or("", |g| &g.name), false, window, cx);
        profile.advanced = true;
        profile.groups = None;
    }

    fn groups_mut(&mut self) -> Option<&mut Manager> {
        self.profile.as_mut()?.groups.as_mut()
    }

    fn start_group_edit(&mut self, old: Option<Group>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(manager) = self.groups_mut() else {
            return;
        };
        let parent = old
            .as_ref()
            .and_then(|s| s.parent_id.as_deref())
            .map(|id| manager.parent_name(id))
            .unwrap_or("");
        manager.editing = Some(Edit {
            name: field(
                "Group name",
                old.as_ref().map_or("", |s| &s.name),
                false,
                w,
                cx,
            ),
            parent: field("Parent group", parent, false, w, cx),
            color: field(
                "Group color",
                old.as_ref().map_or("", |s| &s.color),
                false,
                w,
                cx,
            ),
            previous: old,
        });
        manager.notice = None;
    }

    fn apply_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(backend), Some(profile)) = (&self.profile_backend, &mut self.profile) else {
            return;
        };
        let Some(manager) = &mut profile.groups else {
            return;
        };
        let db = backend.database();
        let result = if let Some(old) = manager.delete.take() {
            db.delete_empty_group_reviewed(&old)
                .map(|_| (Some(old), None))
                .map_err(|e| e.to_string())
        } else if let Some(form) = &manager.editing {
            let parent = form.parent.read(cx).value().trim().to_owned();
            let selected = manager
                .cards
                .iter()
                .find(|s| s.group.name == parent)
                .map(|s| &s.group);
            if !parent.is_empty() && selected.is_none() {
                manager.notice =
                    Some("Enter an existing parent group name or leave it blank.".into());
                return;
            }
            db.save_group_reviewed(
                form.previous.as_ref(),
                &form.name.read(cx).value(),
                selected,
                &form.color.read(cx).value(),
            )
            .map(|next| (form.previous.clone(), Some(next)))
            .map_err(|e| e.to_string())
        } else {
            return;
        };
        match result {
            Err(error) => manager.notice = Some(error),
            Ok((old, new)) => {
                if let Some(old) = old
                    && manager.in_profile
                    && profile.group.read(cx).value().trim() == old.name
                    && profile
                        .selected_group
                        .as_ref()
                        .is_none_or(|(id, name)| *id == old.id || *name != old.name)
                {
                    profile.selected_group = new.as_ref().map(|g| (g.id.clone(), g.name.clone()));
                    profile.group = field(
                        "Group",
                        new.as_ref().map_or("", |g| &g.name),
                        false,
                        window,
                        cx,
                    );
                }
                manager.reload(db);
            }
        }
    }
}

impl Manager {
    fn reload(&mut self, db: &Database) {
        self.delete = None;
        self.notice = None;
        self.editing = None;
        self.imported = None;
        self.cards.clear();
        match db.group_cards() {
            Ok(items) => self.cards = items,
            Err(error) => self.notice = Some(error.to_string()),
        }
    }
    fn parent_name(&self, id: &str) -> &str {
        self.cards
            .iter()
            .find(|s| s.group.id == id)
            .map_or("(missing parent)", |s| s.group.name.as_str())
    }
    pub(super) fn view(&self, p: Palette, cx: &Context<Panels>) -> gpui::Stateful<Div> {
        let mut pane = div()
            .id("server-groups")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(14.))
            .gap(px(10.));
        if let Some(message) = &self.notice {
            pane = pane.child(div().flex_none().text_color(p.red).child(message.clone()));
        }
        if self.import.active() {
            return self.import.view(pane, p, cx);
        }
        if let Some(count) = self.imported {
            pane = pane.child(
                div()
                    .flex_none()
                    .child(format!("Imported {count} new groups.")),
            );
        }
        let cancel = button(cx, p, "Cancel", |this, _, _| {
            if let Some(m) = this.groups_mut() {
                m.editing = None;
                m.delete = None;
                m.notice = None;
            }
        });
        if let Some(old) = &self.delete {
            return pane
                .child(format!(
                    "Delete empty group “{}”? No servers, credentials or routes will be removed.",
                    old.name
                ))
                .child(
                    row()
                        .child(
                            button(cx, p, "Delete empty group", |this, w, cx| {
                                this.apply_group(w, cx)
                            })
                            .text_color(p.red),
                        )
                        .child(cancel),
                );
        }
        if let Some(edit) = &self.editing {
            return pane.child(item(cx,"Group name",&edit.name,p))
                .child(item(cx,"Parent group",&edit.parent,p)).child(item(cx,"Group color",&edit.color,p))
                .child(tr(cx, "Parent: exact group name or blank for top level. Color: #RRGGBB or blank for default."))
                .child(row().child(button(cx,p,"Save group",|this,w,cx|this.apply_group(w,cx))).child(cancel));
        }
        pane=pane.child(row().flex_none()
            .child(button(cx,p,"New group",|this,w,cx|this.start_group_edit(None,w,cx)))
            .when(!self.in_profile,|r| r.child(button(cx,p,"Import Tauri groups…",|this,w,cx|this.pick_group_import(w,cx))))
            .child(button(cx,p,"Refresh",|this,_,_|{
                if let Some(backend)=this.profile_backend.clone() && let Some(m)=this.groups_mut() {
                    m.reload(backend.database());
                }
            }))
            .when(self.in_profile,|r|r.child(button(cx,p,"Back to profile",|this,_,_|{this.back_to_profile();}))
                .child(button(cx,p,"No group",|this,w,cx|this.choose_group(None,w,cx)))))
            .child(tr(cx, "Only empty groups can be deleted. Group changes are saved immediately; save the profile to change its membership."));
        if self.cards.is_empty() {
            return pane.child(tr(cx, "No server groups."));
        }
        for (index, card) in self.cards.iter().enumerate() {
            let g = &card.group;
            let choose = g.clone();
            let edit = g.clone();
            let remove = g.clone();
            let title = match &g.parent_id {
                Some(id) => format!("{} / {}", self.parent_name(id), g.name),
                None => g.name.clone(),
            };
            pane = pane.child(
                div()
                    .id(("server-group", index))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .rounded_md()
                    .p(px(10.))
                    .bg(p.bg_hl)
                    .child(title)
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.fg_dark)
                            .child(format!(
                                "{} servers · {} child groups · {}",
                                card.members, card.children, g.color
                            )),
                    )
                    .child(
                        row()
                            .when(self.in_profile, |r| {
                                r.child(
                                    button(cx, p, "Use group", move |this, w, cx| {
                                        this.choose_group(Some(&choose), w, cx)
                                    })
                                    .id(("choose-group", index))
                                    .debug_selector(move || format!("group-use-{index}")),
                                )
                            })
                            .child(
                                button(cx, p, "Edit", move |this, w, cx| {
                                    this.start_group_edit(Some(edit.clone()), w, cx)
                                })
                                .id(("edit-group", index))
                                .debug_selector(move || format!("group-edit-{index}")),
                            )
                            .when(card.members == 0 && card.children == 0, |r| {
                                r.child(
                                    button(cx, p, "Delete", move |this, _, _| {
                                        if let Some(m) = this.groups_mut() {
                                            m.notice = None;
                                            m.delete = Some(remove.clone());
                                        }
                                    })
                                    .id(("delete-group", index))
                                    .debug_selector(move || format!("group-delete-{index}")),
                                )
                            }),
                    ),
            );
        }
        pane
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod tests;
