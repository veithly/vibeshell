//! Saved text lives in the profile database, never in shell history. Copy
//! requires its own click. Inserting a single line requires a fresh review
//! and the same visible session; do not submit or run the command.
use super::{Page, Panels, button, field, input, row};
use crate::i18n::{localized, tr};
use crate::{Workspace, theme::Palette};
use gpui::{App, ClipboardItem, Context, Div, Entity, WeakEntity, Window, div, prelude::*, px};
use gpui_base::input::{InputEvent, InputState, Textarea, TextareaState};
use vibeshell_native_core::{
    Backend,
    storage::{CommandHistoryEntry, CommandSnippet, Database},
};

#[cfg(all(test, feature = "ui-tests"))]
mod tests;

struct Destination {
    owner: WeakEntity<Workspace>,
    id: String,
    title: String,
    ssh: bool,
}

#[derive(Default)]
pub(super) struct Snippets {
    backend: Option<Backend>,
    target: Option<Destination>,
    items: Vec<CommandSnippet>,
    history: Option<Vec<String>>,
    persistent_history: Option<Vec<CommandHistoryEntry>>,
    favorites_only: bool,
    loading: Option<gpui::Task<()>>,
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
    History(String),
    StoredHistory(CommandHistoryEntry),
    DeleteHistory(CommandHistoryEntry),
    ClearHistory { include_favorites: bool },
}

fn history_meta(entry: &CommandHistoryEntry) -> String {
    let used = if entry.use_count == 1 {
        "Used once".to_owned()
    } else {
        format!("Used {} times", entry.use_count)
    };
    let timestamp = chrono::DateTime::from_timestamp(entry.last_used_at, 0)
        .map(|value| {
            value
                .with_timezone(&chrono::Local)
                .format("%b %-d, %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "unknown time".into());
    format!("{used} · {timestamp}")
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
        self.close_history();
        self.target = None;
        self.form = None;
    }

    fn close_history(&mut self) {
        self.history = None;
        self.persistent_history = None;
        self.favorites_only = false;
        self.loading = None;
        self.query = None;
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
        target: Option<(String, String, bool)>,
    ) {
        self.snippets = Snippets {
            backend: backend.clone().ok(),
            target: target.map(|(id, title, ssh)| Destination {
                owner,
                id,
                title,
                ssh,
            }),
            notice: backend.as_ref().err().cloned(),
            ..Default::default()
        };
        self.snippets.refresh();
    }

    pub(crate) fn open_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.snippets;
        let Some(target) = state.target.as_ref().filter(|t| t.ssh) else {
            return;
        };
        let Some(backend) = state.backend.clone() else {
            return;
        };
        let id = target.id.clone();
        state.notice = None;
        state.review = None;
        state.history = Some(Vec::new());
        state.persistent_history = None;
        if state.query.is_none() {
            let search = field("Search recent commands", "", false, window, cx);
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            state.query = Some(search);
        }
        if let Some(query) = &state.query {
            gpui::Focusable::focus_handle(query, cx).focus(window, cx);
        }
        state.loading = Some(cx.spawn(async move |weak, cx| {
            let session = id.clone();
            let entries = cx
                .background_spawn(async move { backend.recent_commands(&session) })
                .await;
            let _ = weak.update(cx, |panel, cx| {
                let s = &mut panel.snippets;
                if panel.page != Page::Snippets
                    || s.history.is_none()
                    || s.target.as_ref().is_none_or(|target| target.id != id)
                {
                    return;
                }
                s.loading = None;
                match entries {
                    Ok(items) => s.history = Some(items),
                    Err(error) => s.notice = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn open_command_history(&mut self, window: &mut Window, cx: &mut Context<Panels>) {
        let state = &mut self.snippets;
        let Some(target) = state.target.as_ref().filter(|t| t.ssh) else {
            state.notice = Some("Connect to an SSH profile before opening command history.".into());
            return;
        };
        let Some(backend) = state.backend.clone() else {
            state.notice = Some("Profile store unavailable.".into());
            return;
        };
        let id = target.id.clone();
        state.notice = None;
        state.review = None;
        state.history = None;
        state.persistent_history = Some(Vec::new());
        state.favorites_only = false;
        if state.query.is_none() {
            let search = field("Search command history", "", false, window, cx);
            cx.subscribe(&search, |panel, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    panel.refresh_command_history(cx);
                }
            })
            .detach();
            state.query = Some(search);
        }
        if let Some(query) = &state.query {
            gpui::Focusable::focus_handle(query, cx).focus(window, cx);
        }
        let query = state
            .query
            .as_ref()
            .map(|q| q.read(cx).value().trim().to_owned());
        let request_id = id.clone();
        state.loading = Some(cx.spawn(async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    backend.command_history(&request_id, query.as_deref(), false, 200)
                })
                .await;
            let _ = weak.update(cx, |panel, cx| {
                let s = &mut panel.snippets;
                if panel.page != Page::Snippets
                    || s.persistent_history.is_none()
                    || s.target.as_ref().is_none_or(|target| target.id != id)
                {
                    return;
                }
                s.loading = None;
                match result {
                    Ok(items) => s.persistent_history = Some(items),
                    Err(error) => s.notice = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn refresh_command_history(&mut self, cx: &mut Context<Panels>) {
        let Some(target) = self.snippets.target.as_ref().filter(|t| t.ssh) else {
            return;
        };
        let Some(backend) = self.snippets.backend.clone() else {
            return;
        };
        let id = target.id.clone();
        let query = self
            .snippets
            .query
            .as_ref()
            .map(|q| q.read(cx).value().trim().to_owned());
        let favorites = self.snippets.favorites_only;
        let request_id = id.clone();
        self.snippets.loading = Some(cx.spawn(async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    backend.command_history(&request_id, query.as_deref(), favorites, 200)
                })
                .await;
            let _ = weak.update(cx, |panel, cx| {
                let s = &mut panel.snippets;
                if s.persistent_history.is_none()
                    || s.target.as_ref().is_none_or(|target| target.id != id)
                {
                    return;
                }
                s.loading = None;
                match result {
                    Ok(items) => s.persistent_history = Some(items),
                    Err(error) => s.notice = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn toggle_history_favorite(&mut self, entry: CommandHistoryEntry, cx: &mut Context<Panels>) {
        let Some(target) = self.snippets.target.as_ref().filter(|t| t.ssh) else {
            return;
        };
        let Some(backend) = self.snippets.backend.clone() else {
            return;
        };
        let session_id = target.id.clone();
        let favorite = !entry.is_favorite;
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    backend.command_history_set_favorite(&session_id, &entry.id, favorite)
                })
                .await;
            let _ = weak.update(cx, |panel, cx| match result {
                Ok(()) => panel.refresh_command_history(cx),
                Err(error) => panel.snippets.notice = Some(error),
            });
        })
        .detach();
    }

    pub(crate) fn cancel_snippet_review(&mut self, cx: &mut Context<Self>) {
        if self.snippets.review.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn snippet_disconnected(&mut self, cx: &mut Context<Self>) {
        self.snippets.target = None;
        self.snippets.close_history();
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
            Review::DeleteHistory(item) => {
                let session_id = state
                    .target
                    .as_ref()
                    .map(|target| target.id.clone())
                    .ok_or("Command history target is no longer connected.")?;
                let backend = state.backend.as_ref().ok_or("Profile store unavailable.")?;
                backend.command_history_delete(&session_id, &item.id)?;
                state.notice = Some("Command history entry deleted.".into());
                self.refresh_command_history(cx);
            }
            Review::ClearHistory { include_favorites } => {
                let session_id = state
                    .target
                    .as_ref()
                    .map(|target| target.id.clone())
                    .ok_or("Command history target is no longer connected.")?;
                let backend = state.backend.as_ref().ok_or("Profile store unavailable.")?;
                backend.command_history_clear(&session_id, include_favorites)?;
                state.notice = Some(if include_favorites {
                    "All command history cleared.".into()
                } else {
                    "Non-favorite command history cleared.".into()
                });
                self.refresh_command_history(cx);
            }
            Review::Insert(_) | Review::History(_) | Review::StoredHistory(_) => {
                let command = match &review {
                    Review::Insert(item) => {
                        db.snippet_is_current(item).map_err(|e| e.to_string())?;
                        &item.command
                    }
                    Review::History(line)
                        if state
                            .history
                            .as_ref()
                            .is_some_and(|items| items.contains(line)) =>
                    {
                        line
                    }
                    Review::StoredHistory(entry) => {
                        let session_id = state
                            .target
                            .as_ref()
                            .map(|target| target.id.clone())
                            .ok_or("Command history target is no longer connected.")?;
                        let backend = state.backend.as_ref().ok_or("Profile store unavailable.")?;
                        let current = backend.command_history(
                            &session_id,
                            Some(&entry.command),
                            false,
                            500,
                        )?;
                        if !current
                            .iter()
                            .any(|item| item.id == entry.id && item.command == entry.command)
                        {
                            return Err("Command history entry changed. Refresh the list.".into());
                        }
                        &entry.command
                    }
                    _ => return Err("Command selection expired.".into()),
                };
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
                    session.insert_snippet(&target.id, command, window, cx)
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
                .child(div().flex_none().text_color(p.fg_dark).child(tr(
                    cx,
                    "Saved as plain text. Do not include passwords or tokens.",
                )))
                .child(labeled(cx, "Name", &form.name, p))
                .child(div().flex_none().child(tr(cx, "Command")))
                .child(
                    div()
                        .id("snippet-command")
                        .debug_selector(|| "snippet-command".into())
                        .flex_none()
                        .h(px(90.))
                        .p(px(6.))
                        .rounded_md()
                        .bg(p.bg_dark)
                        .child(Textarea::new(&form.command)),
                )
                .child(labeled(cx, "Category", &form.category, p))
                .child(labeled(cx, "Tags (comma)", &form.tags, p))
                .child(labeled(cx, "Description", &form.description, p));
            return pane;
        }
        if let Some(review) = &state.review {
            let (command, question, label) = match review {
                Review::Delete(s) => (
                    s.command.as_str(),
                    localized!(
                        cx,
                        "Delete saved snippet “{}”?",
                        "删除已保存的命令片段“{}”？",
                        s.name
                    ),
                    "Delete snippet",
                ),
                Review::Insert(CommandSnippet { command, .. })
                | Review::History(command)
                | Review::StoredHistory(CommandHistoryEntry { command, .. }) => {
                    let Some(target) = &state.target else {
                        return pane;
                    };
                    (
                        command.as_str(),
                        localized!(
                            cx,
                            "Send text to {} without pressing Enter? Check that the terminal is at an empty shell prompt.",
                            "将文本插入 {}，不发送回车？请确认终端正停在空白命令行。",
                            target.title
                        ),
                        "Insert text",
                    )
                }
                Review::DeleteHistory(entry) => (
                    entry.command.as_str(),
                    "Delete this command history entry?".into(),
                    "Delete history",
                ),
                Review::ClearHistory { include_favorites } => (
                    "",
                    if *include_favorites {
                        "Clear all command history?"
                    } else {
                        "Clear non-favorite command history? Favorites will be kept."
                    }
                    .into(),
                    "Clear history",
                ),
            };
            return pane
                .child(div().flex_none().child(question))
                .when(!command.is_empty(), |pane| {
                    pane.child(
                        div()
                            .flex_none()
                            .bg(p.bg_dark)
                            .rounded_md()
                            .p(px(10.))
                            .child(crate::agent_services::visible(command)),
                    )
                })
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
        if let Some(entries) = &state.persistent_history {
            let filter = query.read(cx).value().trim().to_lowercase();
            pane = pane
                .child(
                    row()
                        .flex_none()
                        .child(button(cx, p, "Saved snippets", |s, _, _| {
                            s.snippets.close_history();
                            s.snippets.notice = None;
                        }))
                        .child(button(cx, p, "Refresh", |s, _, cx| {
                            s.refresh_command_history(cx)
                        }))
                        .child(button(
                            cx,
                            p,
                            if state.favorites_only {
                                "All history"
                            } else {
                                "Favorites"
                            },
                            |s, _, cx| {
                                s.snippets.favorites_only = !s.snippets.favorites_only;
                                s.refresh_command_history(cx);
                            },
                        ))
                        .child(button(cx, p, "Clear old", |s, _, _| {
                            s.snippets.review = Some(Review::ClearHistory {
                                include_favorites: false,
                            });
                        }))
                        .child(button(cx, p, "Clear all", |s, _, _| {
                            s.snippets.review = Some(Review::ClearHistory {
                                include_favorites: true,
                            });
                        })),
                )
                .child(labeled(cx, "Search", query, p))
                .child(div().text_size(px(12.)).text_color(p.fg_dark).child(tr(
                    cx,
                    "Persistent command history · review before inserting. Enter is never sent.",
                )));
            if state.loading.is_some() {
                return pane.child(tr(cx, "Loading history…"));
            }
            let mut count = 0usize;
            for entry in entries
                .iter()
                .filter(|entry| filter.is_empty() || entry.command.to_lowercase().contains(&filter))
            {
                let entry = entry.clone();
                let i = count;
                count += 1;
                let review = entry.clone();
                let favorite = entry.clone();
                let delete = entry.clone();
                let meta = history_meta(&entry);
                pane = pane.child(
                    row()
                        .flex_none()
                        .id(("persistent-command-history", i))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(entry.command.clone()))
                                .child(div().text_size(px(11.)).text_color(p.fg_dark).child(meta)),
                        )
                        .child(
                            button(
                                cx,
                                p,
                                if entry.is_favorite { "★" } else { "☆" },
                                move |s, _, cx| s.toggle_history_favorite(favorite.clone(), cx),
                            )
                            .debug_selector(move || format!("history-favorite-{i}")),
                        )
                        .child(
                            button(cx, p, "Review", move |s, _, _| {
                                s.snippets.review = Some(Review::StoredHistory(review.clone()));
                            })
                            .debug_selector(move || format!("persistent-history-review-{i}")),
                        )
                        .child(
                            button(cx, p, "Delete", move |s, _, _| {
                                s.snippets.review = Some(Review::DeleteHistory(delete.clone()));
                            })
                            .debug_selector(move || format!("persistent-history-delete-{i}")),
                        ),
                );
            }
            if count == 0 && state.notice.is_none() {
                pane = pane.child(tr(cx, "No matching command history."));
            }
            return pane;
        }
        if let Some(items) = &state.history {
            let filter = query.read(cx).value().trim().to_lowercase();
            pane = pane
                .child(
                    row()
                        .flex_none()
                        .child(button(cx, p, "Saved snippets", |s, _, _| {
                            s.snippets.close_history();
                            s.snippets.notice = None;
                        }))
                        .child(button(cx, p, "Refresh", |s, w, cx| s.open_history(w, cx))),
                )
                .child(labeled(cx, "Search", query, p))
                .child(div().text_size(px(12.)).text_color(p.fg_dark).child(tr(
                    cx,
                    "Recent commands · review before inserting. Enter is never sent.",
                )));
            if state.loading.is_some() {
                return pane.child(tr(cx, "Loading history…"));
            }
            let mut count = 0usize;
            for line in items.iter().filter(|s| s.to_lowercase().contains(&filter)) {
                let command = line.clone();
                let i = count;
                count += 1;
                pane = pane.child(
                    row()
                        .flex_none()
                        .id(("command-history", i))
                        .child(div().flex_1().min_w_0().truncate().child(line.clone()))
                        .child(
                            button(cx, p, "Review", move |s, _, _| {
                                s.snippets.review = Some(Review::History(command.clone()));
                            })
                            .debug_selector(move || format!("history-review-{i}")),
                        ),
                );
            }
            if count == 0 && state.notice.is_none() {
                pane = pane.child(tr(cx, "No matching commands for this SSH session."));
            }
            return pane;
        }
        pane = pane
            .child(
                row()
                    .flex_none()
                    .when(state.target.as_ref().is_some_and(|t| t.ssh), |d| {
                        d.child(button(cx, p, "Recent commands", |s, w, cx| {
                            s.snippets.query = None;
                            s.open_history(w, cx);
                        }))
                        .child(button(
                            cx,
                            p,
                            "Command history",
                            |s, w, cx| {
                                s.snippets.query = None;
                                s.open_command_history(w, cx);
                            },
                        ))
                    })
                    .child(button(cx, p, "Add snippet", |this, w, cx| {
                        this.snippets.notice = None;
                        this.snippets.form = Some(Form::new(None, w, cx));
                    }))
                    .child(button(cx, p, "Refresh", |this, _, _| {
                        this.snippets.notice = None;
                        this.snippets.refresh()
                    })),
            )
            .child(labeled(cx, "Search", query, p));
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
            pane = pane.child(tr(cx, "No matching snippets."));
        }
        pane
    }
}

fn labeled(cx: &gpui::App, name: &'static str, field: &Entity<InputState>, p: Palette) -> Div {
    row()
        .flex_none()
        .child(div().w(px(104.)).child(tr(cx, name)))
        .child(input(field, p).debug_selector(move || format!("snippet-{name}")))
}
