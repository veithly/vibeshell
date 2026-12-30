//! A device-local profile manager. Connection testing and SQL are not implicit
//! in editing, saving, selecting or removing a profile.
mod console;
use super::{Panels, button, chip, field, input, row, stack};
use crate::i18n::tr;
use crate::theme::Palette;
use console::Console;
use gpui::{Context, Div, Entity, FontWeight, Window, div, prelude::*};
use gpui_base::input::{InputEvent, InputState};
use vibeshell_native_core::{
    Backend, DatabaseCredential, DatabaseProfile, DatabaseProfileInput, dbconn::DbEngine,
};

#[derive(Default)]
pub(super) struct Profiles {
    pub(super) open: bool,
    rows: Vec<DatabaseProfile>,
    edit: Option<Form>,
    remove: Option<DatabaseProfile>,
    pub(super) notice: Option<Result<String, String>>,
    saving: bool,
    pending: Option<gpui::Task<()>>,
    activation: Option<gpui::Subscription>,
    console: Option<Console>,
}

impl Profiles {
    pub(super) fn watch_window(&mut self, w: &mut Window, cx: &mut Context<Panels>) {
        if self.open && self.activation.is_none() {
            self.activation = Some(cx.observe_window_activation(w, |this, w, cx| {
                if !w.is_window_active() {
                    this.plugins.suspend();
                    cx.notify();
                }
            }));
        }
    }

    pub(super) fn showing_console(&self) -> bool {
        self.open && self.console.is_some()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Password {
    Keep,
    Replace,
    Clear,
}

struct Form {
    selected: Option<(String, i64)>,
    engine: DbEngine,
    password: Password,
    saved: bool,
    entries: [Entity<InputState>; 6],
}

const LABELS: [&str; 6] = [
    "Profile name",
    "Hostname or IP address",
    "Port",
    "Username",
    "Default database",
    "New password",
];

fn endpoint(profile: &DatabaseProfile) -> String {
    if profile.host.contains(':') {
        format!("[{}]:{}", profile.host, profile.port)
    } else {
        format!("{}:{}", profile.host, profile.port)
    }
}

impl Form {
    fn new(saved: Option<&DatabaseProfile>, w: &mut Window, cx: &mut Context<Panels>) -> Self {
        let values = if let Some(row) = saved {
            [
                row.name.clone(),
                row.host.clone(),
                row.port.to_string(),
                row.username.clone(),
                row.database.clone().unwrap_or_default(),
                String::new(),
            ]
        } else {
            Default::default()
        };
        let entries = std::array::from_fn(|i| Self::entry(i, &values[i], w, cx));
        Self {
            selected: saved.map(|r| (r.id.clone(), r.revision)),
            engine: saved.map_or(DbEngine::Postgres, |r| r.engine),
            password: Password::Keep,
            saved: saved.is_some_and(|r| r.has_password),
            entries,
        }
    }

    fn entry(
        i: usize,
        value: &str,
        w: &mut Window,
        cx: &mut Context<Panels>,
    ) -> Entity<InputState> {
        let editor = field(LABELS[i], value, i == 5, w, cx);
        cx.subscribe_in(&editor, w, move |this, owner, event: &InputEvent, w, cx| {
            let d = &mut this.plugins.db_profiles;
            if !matches!(event, InputEvent::Change) || d.saving {
                return;
            }
            if let Some(form) = &mut d.edit
                && &form.entries[i] == owner
            {
                d.notice = None;
                if matches!(i, 1..=3) {
                    // Replace the editor itself so Undo cannot restore a
                    // draft password entered for a different destination.
                    form.entries[5] = Self::entry(5, "", w, cx);
                }
                cx.notify();
            }
        })
        .detach();
        editor
    }

    fn collect(&self, cx: &Context<Panels>) -> DatabaseProfileInput {
        let value = |i: usize| self.entries[i].read(cx).value().to_string();
        DatabaseProfileInput {
            name: value(0),
            engine: self.engine,
            host: value(1),
            port: value(2),
            username: value(3),
            database: value(4),
            credential: match self.password {
                Password::Keep => DatabaseCredential::Keep,
                Password::Clear => DatabaseCredential::Clear,
                Password::Replace => DatabaseCredential::replace(value(5)),
            },
        }
    }
}

impl Panels {
    pub(super) fn open_database_profiles(&mut self) {
        let s = &mut self.plugins;
        s.generation = s.generation.wrapping_add(1);
        s.db_profiles = Profiles {
            open: true,
            ..Default::default()
        };
        match s.host().and_then(Backend::database_profiles) {
            Ok(profiles) => s.db_profiles.rows = profiles,
            Err(error) => s.db_profiles.notice = Some(Err(error)),
        }
    }

    fn database_write(
        &mut self,
        op: impl FnOnce(&Backend) -> Result<&'static str, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let s = &mut self.plugins;
        if s.db_profiles.saving || !s.db_profiles.open {
            return;
        }
        let host = match s.host() {
            Ok(host) => host.clone(),
            Err(error) => {
                s.db_profiles.notice = Some(Err(error));
                return;
            }
        };
        let generation = s.generation;
        s.db_profiles.saving = true;
        s.db_profiles.notice = None;
        cx.spawn(async move |this, cx| {
            let (result, profiles) = cx
                .background_spawn(async move {
                    let result = op(&host);
                    (result, host.database_profiles())
                })
                .await;
            let changed = result.is_ok();
            let _ = this.update(cx, |this, cx| {
                let s = &mut this.plugins;
                if s.generation != generation || !s.db_profiles.open || !s.db_profiles.saving {
                    return;
                }
                let state = &mut s.db_profiles;
                state.saving = false;
                match result {
                    Ok(msg) => {
                        state.edit = None;
                        state.remove = None;
                        state.notice = Some(Ok(tr(cx, msg).into()));
                    }
                    Err(error) => {
                        state.notice = Some(Err(error));
                    }
                }
                match profiles {
                    Ok(rows) => state.rows = rows,
                    Err(error) => state.notice = Some(Err(error)),
                }
                cx.notify();
            });
            // The source window might already have closed. Other windows
            // must still drop stale reviews and stop waiting for old results.
            if changed {
                cx.update(|cx| cx.set_global(console::ProfilesChanged));
            }
        })
        .detach();
    }

    fn save_database(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.plugins.db_profiles;
        if state.pending.is_some() || state.saving || !state.open {
            return;
        }
        let Some(edit) = &mut state.edit else { return };
        let selected = edit.selected.clone();
        let input = edit.collect(cx);
        edit.entries[5] = Form::entry(5, "", w, cx);
        self.database_write(
            move |host| {
                host.save_database_profile(
                    selected.as_ref().map(|(id, r)| (id.as_str(), *r)),
                    input,
                )?;
                Ok("Database profile saved locally. No connection was opened.")
            },
            cx,
        );
    }

    pub(super) fn database_profiles_view(&self, p: Palette, cx: &Context<Self>) -> Div {
        let d = &self.plugins.db_profiles;
        let mut pane = stack()
            .child(
                row()
                    .child(button(cx, p, "‹ Database inspector", |this, _, _| {
                        if !this.plugins.db_profiles.saving {
                            this.plugins.db_profiles = Default::default();
                        }
                    }))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr(cx, "Database profiles")),
                    ),
            )
            .child(tr(
                cx,
                "Saved only on this device. Saving a profile never opens a connection.",
            ));
        if d.pending.is_some() {
            return pane.child(self.database_pending(p, cx));
        }
        if let Some(result) = &d.notice {
            pane = pane.child(
                match result {
                    Ok(msg) => div().text_color(p.green).child(msg.clone()),
                    Err(msg) => div().text_color(p.red).child(msg.clone()),
                }
                .debug_selector(|| "database-notice".into()),
            );
        }
        if d.saving {
            return pane.child(tr(cx, "Saving profile changes…"));
        }
        if let Some(remove) = &d.remove {
            return pane
                .child(crate::i18n::localized!(
                    cx,
                    "Remove the local profile “{}” for {}? No server data will change.",
                    "移除本机配置“{}”（{}）？服务器数据不受影响。",
                    remove.name,
                    endpoint(remove)
                ))
                .child(
                    row()
                        .child(button(cx, p, "Cancel removal", |this, _, _| {
                            this.plugins.db_profiles.remove = None
                        }))
                        .child(
                            button(cx, p, "Remove profile", |this, _, cx| {
                                if let Some(old) = this.plugins.db_profiles.remove.take() {
                                    this.database_write(
                                        move |host| {
                                            host.delete_database_profile(&old.id, old.revision)?;
                                            Ok("Local database profile removed.")
                                        },
                                        cx,
                                    );
                                }
                            })
                            .text_color(p.red),
                        ),
                );
        }
        if let Some(form) = &d.edit {
            pane = pane.child(
                row()
                    .child(tr(cx, "Engine"))
                    .child(chip(
                        ("db-engine", 0),
                        "PostgreSQL".into(),
                        form.engine == DbEngine::Postgres,
                        p,
                        cx,
                        |this, w, cx| {
                            let d = &mut this.plugins.db_profiles;
                            if let Some(form) = &mut d.edit
                                && form.engine != DbEngine::Postgres
                            {
                                form.engine = DbEngine::Postgres;
                                form.entries[5] = Form::entry(5, "", w, cx);
                                d.notice = None;
                            }
                        },
                    ))
                    .child(chip(
                        ("db-engine", 1),
                        "MySQL".into(),
                        form.engine == DbEngine::Mysql,
                        p,
                        cx,
                        |this, w, cx| {
                            let d = &mut this.plugins.db_profiles;
                            if let Some(form) = &mut d.edit
                                && form.engine != DbEngine::Mysql
                            {
                                form.engine = DbEngine::Mysql;
                                form.entries[5] = Form::entry(5, "", w, cx);
                                d.notice = None;
                            }
                        },
                    )),
            );
            for (i, editor) in form.entries.iter().take(5).enumerate() {
                let label = if i == 2 {
                    crate::i18n::localized!(
                        cx,
                        "Port (blank defaults to {})",
                        "端口（留空使用 {}）",
                        form.engine.default_port()
                    )
                } else {
                    tr(cx, LABELS[i]).to_owned()
                };
                pane = pane.child(label).child(
                    row()
                        .debug_selector(|| format!("db-field-{i}"))
                        .child(input(editor, p)),
                );
            }
            let mut choices = row();
            for (idx, (mode, label)) in [
                (
                    Password::Keep,
                    if form.saved {
                        "Keep password"
                    } else {
                        "No password"
                    },
                ),
                (Password::Replace, "Replace password"),
                (Password::Clear, "Clear password"),
            ]
            .into_iter()
            .enumerate()
            {
                if mode == Password::Clear && !form.saved {
                    continue;
                }
                choices = choices.child(chip(
                    ("db-secret", idx),
                    tr(cx, label).into(),
                    form.password == mode,
                    p,
                    cx,
                    move |this, w, cx| {
                        if let Some(form) = &mut this.plugins.db_profiles.edit {
                            this.plugins.db_profiles.notice = None;
                            form.password = mode;
                            if mode != Password::Replace {
                                form.entries[5] = Form::entry(5, "", w, cx);
                            }
                        }
                    },
                ));
            }
            pane = pane.child(choices);
            if form.password == Password::Replace {
                pane = pane.child(tr(cx, "New password")).child(
                    row()
                        .debug_selector(|| "db-field-5".into())
                        .child(input(&form.entries[5], p)),
                );
            }
            return pane
                .child(
                    row()
                        .child(button(cx, p, "Cancel edit", |this, _, _| {
                            let state = &mut this.plugins.db_profiles;
                            state.edit = None;
                            state.notice = None;
                        }))
                        .child(
                            button(cx, p, "Save database profile", |this, w, cx| {
                                this.save_database(w, cx)
                            })
                            .text_color(p.accent),
                        ),
                )
                .child(self.database_test_controls(p, cx));
        }
        pane = pane.child(
            row()
                .child(button(cx, p, "New database profile", |this, w, cx| {
                    this.plugins.db_profiles.edit = Some(Form::new(None, w, cx));
                    this.plugins.db_profiles.notice = None;
                }))
                .child(button(cx, p, "Refresh profiles", |this, _, _| {
                    this.open_database_profiles()
                })),
        );
        if d.rows.is_empty() {
            pane = pane.child(tr(cx, "No saved database profiles."));
        }
        for (index, profile) in d.rows.iter().enumerate() {
            let for_console = profile.clone();
            let for_edit = profile.clone();
            let for_remove = profile.clone();
            pane = pane.child(
                stack()
                    .bg(p.bg_dark)
                    .rounded_md()
                    .p_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(profile.name.clone()),
                    )
                    .child(format!(
                        "{} · {} · {}",
                        profile.engine.as_str(),
                        endpoint(profile),
                        profile.username
                    ))
                    .when_some(profile.database.as_ref(), |card, name| {
                        card.child(format!("{}: {}", tr(cx, "Default database"), name))
                    })
                    .child(tr(
                        cx,
                        if profile.has_password {
                            "Password stored"
                        } else {
                            "No password stored"
                        },
                    ))
                    .child(
                        row()
                            .child(
                                chip(
                                    ("db-console", index),
                                    tr(cx, "Console").into(),
                                    false,
                                    p,
                                    cx,
                                    move |this, w, cx| {
                                        let d = &mut this.plugins.db_profiles;
                                        d.console = Some(Console::new(for_console.clone(), w, cx));
                                        d.notice = None;
                                    },
                                )
                                .text_color(p.accent),
                            )
                            .child(chip(
                                ("db-edit", index),
                                tr(cx, "Edit").into(),
                                false,
                                p,
                                cx,
                                move |this, w, cx| {
                                    this.plugins.db_profiles.edit =
                                        Some(Form::new(Some(&for_edit), w, cx));
                                    this.plugins.db_profiles.notice = None;
                                },
                            ))
                            .child(chip(
                                ("db-remove", index),
                                tr(cx, "Remove…").into(),
                                false,
                                p,
                                cx,
                                move |this, _, _| {
                                    this.plugins.db_profiles.remove = Some(for_remove.clone());
                                    this.plugins.db_profiles.notice = None;
                                },
                            )),
                    ),
            );
        }
        pane
    }
}

pub(super) use console::watch_profiles;
