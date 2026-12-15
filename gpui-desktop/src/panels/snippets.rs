//! Saved text lives in the profile database, never in shell history. Copy
//! requires its own click. Inserting a single line requires a fresh review
//! and the same visible session; do not submit or run the command.
use super::{Page, Panels, button, field, input, row};
use crate::{Workspace, theme::Palette};
use gpui::{App, ClipboardItem, Context, Div, Entity, WeakEntity, Window, div, prelude::*, px};
use gpui_base::input::{InputEvent, InputState, Textarea, TextareaState};
use vibeshell_native_core::{
    Backend,
    storage::{CommandSnippet, Database},
};

#[cfg(all(test, feature = "ui-tests"))]
mod tests;

struct Destination {
    owner: WeakEntity<Workspace>,
    id: String,
    title: String,
}

#[derive(Default)]
pub(super) struct Snippets {
    backend: Option<Backend>,
    target: Option<Destination>,
    items: Vec<CommandSnippet>,
    query: Option<Entity<InputState>>,
    category: Option<String>,
    form: Option<Form>,
    review: Option<Review>,
    notice: Option<String>,
}

struct Form {
    name: Entity<InputState>,
    command: Entity<TextareaState>,
    category: Entity<InputState>,
    tags: Entity<InputState>,
    description: Entity<InputState>,
    previous: Option<CommandSnippet>,
}

enum Review {
    Delete(CommandSnippet),
    Insert(CommandSnippet),
}

impl Form {
    fn new(
        previous: Option<CommandSnippet>,
        window: &mut Window,
        cx: &mut Context<Panels>,
    ) -> Self {
        let old = previous.as_ref();
        let command = old.map(|s| s.command.clone()).unwrap_or_default();
        Self {
            name: field(
                "Snippet name",
                old.map_or("", |s| &s.name),
                false,
                window,
                cx,
            ),
            category: field(
                "Category",
                old.map_or("", |s| &s.category),
                false,
                window,
                cx,
            ),
            description: field(
                "Description",
                old.map_or("", |s| &s.description),
                false,
                window,
                cx,
            ),
            tags: field(
                "Tags",
                &old.map(|s| s.tags.join(", ")).unwrap_or_default(),
                false,
                window,
                cx,
            ),
            command: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(4)
                    .default_value(command)
                    .autocorrect(false)
            }),
            previous,
        }
    }

    fn save(&self, db: &Database, cx: &App) -> Result<(), String> {
        let text = |f: &Entity<InputState>| f.read(cx).value().trim().to_owned();
        let name = text(&self.name);
        let command = self.command.read(cx).value().to_string();
        if name.is_empty() || command.trim().is_empty() {
            return Err("Name and command text are required.".into());
        }
        let tags = text(&self.tags);
        let tags = match &self.previous {
            Some(saved) if saved.tags.join(", ") == tags => saved.tags.clone(),
            _ => tags
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
        };
        let mut entry = CommandSnippet {
            id: self
                .previous
                .as_ref()
                .map(|s| s.id.clone())
                .unwrap_or_default(),
            name,
            command,
            tags,
            category: text(&self.category),
            description: text(&self.description),
            created_at: self.previous.as_ref().map_or(0, |s| s.created_at),
            updated_at: 0,
        };
        match &self.previous {
            Some(old) => db.snippet_update_reviewed(&entry, Some(old)),
            None => db.snippet_add(&mut entry),
        }
        .map_err(|e| e.to_string())
    }
}

impl Snippets {
    pub(super) fn hide(&mut self) {
        self.review = None;
        self.target = None;
        self.form = None;
    }

    fn refresh(&mut self) {
        self.review = None;
        self.items.clear();
        let Some(backend) = &self.backend else { return };
        match backend.database().snippet_list(None) {
            Ok(items) => self.items = items,
            Err(error) => self.notice = Some(error.to_string()),
        }
        if !self
            .items
            .iter()
            .any(|s| Some(&s.category) == self.category.as_ref())
        {
            self.category = None;
        }
    }

    fn visible(&self, item: &CommandSnippet, query: &str) -> bool {
        self.category.as_ref().is_none_or(|c| *c == item.category)
            && [&item.name, &item.command, &item.category, &item.description]
                .into_iter()
                .chain(&item.tags)
                .any(|s| s.to_lowercase().contains(query))
    }
}

impl Panels {
    pub(crate) fn set_snippets(
        &mut self,
        backend: &Result<Backend, String>,
        owner: WeakEntity<Workspace>,
        target: Option<(String, String)>,
    ) {
        self.snippets = Snippets {
            backend: backend.clone().ok(),
            target: target.map(|(id, title)| Destination { owner, id, title }),
            notice: backend.as_ref().err().cloned(),
            ..Default::default()
        };
        self.snippets.refresh();
    }

    pub(crate) fn cancel_snippet_review(&mut self, cx: &mut Context<Self>) {
        if self.snippets.review.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn snippet_disconnected(&mut self, cx: &mut Context<Self>) {
        self.snippets.target = None;
        self.cancel_snippet_review(cx);
        cx.notify();
    }

    fn save_snippet(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.snippets;
        let (Some(form), Some(backend)) = (&state.form, &state.backend) else {
            return;
        };
        match form.save(backend.database(), cx) {
            Err(e) => state.notice = Some(e),
            Ok(()) => {
                state.form = None;
                state.category = None;
                state.query = None;
                state.notice = Some("Snippet saved.".into());
                state.refresh();
            }
        }
    }

    fn confirm_snippet(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let state = &mut self.snippets;
        let Some(review) = state.review.take() else {
            return Err("Review expired.".into());
        };
        let db = state
            .backend
            .as_ref()
            .ok_or("Profile store unavailable.")?
            .database();
        match review {
            Review::Delete(item) => {
                db.snippet_delete_reviewed(&item.id, Some(&item))
                    .map_err(|e| e.to_string())?;
                state.notice = Some("Snippet deleted.".into());
                state.refresh();
            }
            Review::Insert(item) => {
                db.snippet_is_current(&item).map_err(|e| e.to_string())?;
                let stale = "Session changed. Reopen snippets on the intended tab.";
                let target = state.target.as_ref().ok_or(stale)?;
                let owner = target.owner.upgrade().ok_or(stale)?;
                let workspace = owner.read(cx);
                if self.page != Page::Snippets || workspace.dialog.is_some() {
                    return Err(stale.into());
                }
                let active = workspace.current().cloned().ok_or(stale)?;
                if active.read(cx).panels.entity_id() != cx.entity_id() {
                    return Err(stale.into());
                }
                active.update(cx, |session, cx| {
                    session.insert_snippet(&target.id, &item.command, window, cx)
                })?;
                state.hide();
            }
        }
        Ok(())
    }

    pub(super) fn snippet_view(
        &mut self,
        window: &mut Window,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let state = &mut self.snippets;
        let mut pane = div()
            .id("snippets-scroll")
            .size_full()
            .overflow_y_scroll()
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(10.));
        if let Some(notice) = &state.notice {
            pane = pane.child(div().flex_none().text_color(p.accent).child(notice.clone()));
        }
        if state.backend.is_none() {
            return pane;
        }
        if let Some(form) = &state.form {
            pane = pane
                .child(
                    row()
                        .flex_none()
                        .child(button(cx, p, "Save snippet", |this, _, cx| {
                            this.save_snippet(cx)
                        }))
                        .child(button(cx, p, "Cancel", |this, _, _| {
                            this.snippets.form = None;
                            this.snippets.notice = None;
                        })),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(p.fg_dark)
                        .child("Saved as plain text. Do not include passwords or tokens."),
                )
                .child(labeled("Name", &form.name, p))
                .child(div().flex_none().child("Command"))
                .child(
                    div()
                        .id("snippet-command")
                        .debug_selector(|| "snippet-command".into())
                        .flex_none()
                        .h(px(102.))
                        .p(px(6.))
                        .rounded_md()
                        .bg(p.bg_dark)
                        .child(Textarea::new(&form.command)),
                )
                .child(labeled("Category", &form.category, p))
                .child(labeled("Tags (comma)", &form.tags, p))
                .child(labeled("Description", &form.description, p));
            return pane;
        }
        if let Some(review) = &state.review {
            let (item, question, label) = match review {
                Review::Delete(s) => (
                    s,
                    format!("Delete saved snippet “{}”?", s.name),
                    "Delete snippet",
                ),
                Review::Insert(s) => {
                    let Some(target) = &state.target else {
                        return pane;
                    };
                    (
                        s,
                        format!(
                            "Send text to {} without pressing Enter? Check that the terminal is at an empty shell prompt.",
                            target.title
                        ),
                        "Insert text",
                    )
                }
            };
            return pane
                .child(div().flex_none().child(question))
                .child(
                    div()
                        .flex_none()
                        .bg(p.bg_dark)
                        .rounded_md()
                        .p(px(10.))
                        .child(item.command.clone()),
                )
                .child(
                    row()
                        .flex_none()
                        .child(button(cx, p, label, |this, w, cx| {
                            if let Err(e) = this.confirm_snippet(w, cx) {
                                this.snippets.notice = Some(e)
                            }
                        }))
                        .child(button(cx, p, "Cancel", |this, _, _| {
                            this.snippets.review = None
                        })),
                );
        }
        let query = state.query.get_or_insert_with(|| {
            let input = field("Search snippets", "", false, window, cx);
            cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify()
                }
            })
            .detach();
            input
        });
        pane = pane
            .child(
                row()
                    .flex_none()
                    .child(button(cx, p, "Add snippet", |this, w, cx| {
                        this.snippets.notice = None;
                        this.snippets.form = Some(Form::new(None, w, cx));
                    }))
                    .child(button(cx, p, "Refresh", |this, _, _| {
                        this.snippets.notice = None;
                        this.snippets.refresh()
                    })),
            )
            .child(labeled("Search", query, p));
        let query = query.read(cx).value().trim().to_lowercase();
        let categories = state
            .items
            .iter()
            .map(|s| &s.category)
            .filter(|s| !s.is_empty())
            .collect::<std::collections::BTreeSet<_>>();
        if !categories.is_empty() {
            let mut filters = row().flex_none().child(button(cx, p, "All", |this, _, _| {
                this.snippets.category = None
            }));
            for (index, category) in categories.into_iter().enumerate() {
                let label = category.clone();
                filters = filters.child(
                    button(cx, p, "Category", move |this, _, _| {
                        this.snippets.category = Some(label.clone())
                    })
                    .id(("category", index))
                    .debug_selector(move || format!("snippet-category-{index}"))
                    .aria_label(category.clone())
                    .child(format!(": {category}"))
                    .text_color(
                        if state.category.as_ref() == Some(category) {
                            p.accent
                        } else {
                            p.fg
                        },
                    ),
                );
            }
            pane = pane.child(filters);
        }
        let mut count = 0;
        for (i, item) in state
            .items
            .iter()
            .enumerate()
            .filter(|(_, s)| state.visible(s, &query))
        {
            count += 1;
            let edit = item.clone();
            let copy = item.clone();
            let delete = item.clone();
            let insert = item.clone();
            let mut actions = row()
                .child(
                    button(cx, p, "Copy", move |this, _, cx| {
                        let Some(db) = this.snippets.backend.as_ref().map(Backend::database) else {
                            return;
                        };
                        if db.snippet_is_current(&copy).is_err() {
                            this.snippets.notice =
                                Some("Snippet changed. Refresh the list.".into());
                            return;
                        }
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.command.clone()));
                        this.snippets.notice = Some("Copied to clipboard.".into());
                    })
                    .id(("copy", i))
                    .debug_selector(move || format!("snippet-copy-{i}")),
                )
                .child(
                    button(cx, p, "Edit", move |this, w, cx| {
                        this.snippets.notice = None;
                        this.snippets.form = Some(Form::new(Some(edit.clone()), w, cx));
                    })
                    .id(("edit", i))
                    .debug_selector(move || format!("snippet-edit-{i}")),
                )
                .child(
                    button(cx, p, "Delete", move |this, _, _| {
                        this.snippets.notice = None;
                        this.snippets.review = Some(Review::Delete(delete.clone()));
                    })
                    .id(("delete", i))
                    .debug_selector(move || format!("snippet-delete-{i}")),
                );
            if state.target.is_some() {
                actions = actions.child(
                    button(cx, p, "Review", move |this, _, _| {
                        this.snippets.notice = None;
                        this.snippets.review = Some(Review::Insert(insert.clone()));
                    })
                    .id(("review", i))
                    .debug_selector(move || format!("snippet-review-{i}")),
                );
            }
            pane = pane.child(
                div()
                    .id(("snippet", i))
                    .flex_none()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .rounded_md()
                    .p(px(10.))
                    .bg(p.bg_hl)
                    .child(item.name.clone())
                    .child(
                        div().text_size(px(12.)).text_color(p.fg_dark).child(
                            [
                                item.category.clone(),
                                item.description.clone(),
                                item.tags.join(", "),
                            ]
                            .into_iter()
                            .filter(|t| !t.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · "),
                        ),
                    )
                    .child(div().truncate().child(item.command.clone()))
                    .child(actions),
            );
        }
        if count == 0 {
            pane = pane.child("No matching snippets.");
        }
        pane
    }
}

fn labeled(name: &'static str, field: &Entity<InputState>, p: Palette) -> Div {
    row()
        .flex_none()
        .child(div().w(px(104.)).child(name))
        .child(input(field, p).debug_selector(move || format!("snippet-{name}")))
}
