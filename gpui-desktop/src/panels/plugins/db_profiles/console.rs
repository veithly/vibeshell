//! A console belongs to one visible profile revision. The editor, result,
//! review and pending response never migrate to another database or panel.
mod view;

use super::{DatabaseProfile, DbEngine, Palette, Panels, button, endpoint, row, stack};
use crate::i18n::localized;
use gpui::{Context, Div, Entity, Window, div, prelude::*};
use gpui_base::input::{InputEvent, TextareaState};
use vibeshell_native_core::database_console::{
    Failure, Grid, Operation, Request, Statement, Table,
};

pub(super) struct ProfilesChanged;
impl gpui::Global for ProfilesChanged {}

pub(in crate::panels::plugins) fn watch_profiles(cx: &mut Context<Panels>) {
    cx.observe_global::<ProfilesChanged>(|this, cx| {
        let d = &this.plugins.db_profiles;
        let expected = d
            .console
            .as_ref()
            .map(|c| (&c.saved.id, c.saved.revision))
            .or_else(|| d.edit.as_ref()?.selected.as_ref().map(|(id, r)| (id, *r)))
            .or_else(|| d.remove.as_ref().map(|r| (&r.id, r.revision)));
        let Some((id, revision)) = expected else {
            return;
        };
        if !this
            .plugins
            .host()
            .and_then(|b| b.database_profiles())
            .is_ok_and(|profiles| {
                profiles
                    .iter()
                    .any(|p| &p.id == id && p.revision == revision)
            })
        {
            this.open_database_profiles();
            this.plugins.db_profiles.notice = Some(Err(error(Failure::Profile, cx)));
            cx.notify();
        }
    })
    .detach();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Start,
    Databases,
    Tables,
    Columns,
    Page(u32),
    Sql,
}

// A new element identity for every approval keeps pending presses from
// surviving cancellation and a subsequent review of even identical text.
struct Review {
    sql: Statement,
    confirm: gpui::FocusHandle,
    pending_key: Option<gpui::KeyboardButton>,
}

pub(super) struct Console {
    saved: DatabaseProfile,
    database: Option<String>,
    table: Option<Table>,
    view: View,
    editor: Entity<TextareaState>,
    review: Option<Review>,
    result: Option<Grid>,
    databases: Option<Grid>,
    tables: Option<Grid>,
    version: Option<String>,
    show_tree: bool,
}

impl Console {
    pub(super) fn new(saved: DatabaseProfile, w: &mut Window, cx: &mut Context<Panels>) -> Self {
        let editor = cx.new(|cx| TextareaState::new(w, cx).rows(4).autocorrect(false));
        cx.subscribe(&editor, |this, owner, event: &InputEvent, cx| {
            let d = &mut this.plugins.db_profiles;
            if let Some(c) = &mut d.console
                && owner == c.editor
                && matches!(event, InputEvent::Change)
                && c.view == View::Sql
                && d.pending.is_none()
            {
                c.reset(View::Sql);
                d.notice = None;
                cx.notify();
            }
        })
        .detach();
        Self {
            saved,
            database: None,
            table: None,
            view: View::Start,
            editor,
            review: None,
            result: None,
            databases: None,
            tables: None,
            version: None,
            show_tree: true,
        }
    }

    fn reset(&mut self, view: View) {
        self.view = view;
        self.review = None;
        self.result = None;
    }

    fn target(&self, cx: &Context<Panels>) -> String {
        let r = &self.saved;
        let database = self
            .database
            .as_ref()
            .or(r.database.as_ref())
            .map(|s| format!("{s:?}"))
            .unwrap_or_else(|| {
                if r.engine == DbEngine::Postgres {
                    "postgres".into()
                } else {
                    localized!(cx, "No default database", "未指定默认库")
                }
            });
        format!(
            "{}  ·  {}\n{:?}  /  {}",
            r.engine.as_str(),
            endpoint(r),
            r.username,
            database
        )
    }
}

fn error(kind: Failure, cx: &gpui::App) -> String {
    match kind {
        Failure::Profile => localized!(
            cx,
            "Profile changed. Reopen the current profile.",
            "配置已变更，请重新打开。"
        ),
        Failure::Invalid => localized!(
            cx,
            "Check host, port, user and password. Replace or clear a saved password when changing the target.",
            "请检查主机、端口、用户名和密码。更改目标时请更换或清除已存密码。"
        ),
        Failure::Key => localized!(
            cx,
            "Saved password unavailable. Check the device key.",
            "无法读取已存密码，请检查设备密钥。"
        ),
        Failure::Connection => localized!(
            cx,
            "Connection failed. Check the route, database and credentials.",
            "连接失败，请检查网络路由、数据库和凭据。"
        ),
        Failure::Timeout => localized!(
            cx,
            "Timed out after 15 s. Verify the outcome before running again.",
            "15 秒后超时。再次运行前请核实执行结果。"
        ),
        Failure::Statement => localized!(
            cx,
            "Enter one statement up to 16 KiB. Only a final semicolon is allowed. Remove hidden controls.",
            "请输入一条不超过 16 KiB 的语句。仅末尾允许分号，请移除隐藏控制字符。"
        ),
        Failure::Query => localized!(
            cx,
            "Query failed. Check SQL, permissions and server state before retrying.",
            "查询失败，请先核实 SQL、权限与服务器状态。"
        ),
        Failure::Limit => localized!(
            cx,
            "Result exceeded 2 MiB or 256 columns. Check the outcome before narrowing the query.",
            "结果超过 2 MiB 或 256 列。请先核实执行结果，再缩小查询范围。"
        ),
        Failure::Metadata => localized!(
            cx,
            "Invalid database or table metadata.",
            "数据库或表信息无效。"
        ),
        Failure::Stopped => localized!(
            cx,
            "Stopped waiting. A sent statement may still finish.",
            "已停止等待，已发出的语句仍可能执行完成。"
        ),
    }
}

impl Panels {
    fn send_database_request(&mut self, request: Request, cx: &mut Context<Self>) {
        let s = &mut self.plugins;
        if !s.db_profiles.open || s.db_profiles.pending.is_some() || s.db_profiles.saving {
            return;
        }
        let Ok(host) = s.host().cloned() else { return };
        let test = matches!(
            &request,
            Request::TestDraft { .. }
                | Request::Saved {
                    operation: Operation::Test,
                    ..
                }
        );
        s.generation = s.generation.wrapping_add(1);
        let generation = s.generation;
        s.db_profiles.notice = None;
        s.db_profiles.pending = Some(cx.spawn(async move |this, cx| {
            let result = host.database_request(request).await;
            let _ = this.update(cx, |this, cx| {
                let s = &mut this.plugins;
                let d = &mut s.db_profiles;
                if s.generation != generation || d.pending.take().is_none() {
                    return;
                }
                match result {
                    Err(failure) => {
                        if failure == Failure::Profile {
                            this.open_database_profiles();
                        }
                        this.plugins.db_profiles.notice = Some(Err(error(failure, cx)));
                    }
                    Ok(grid) if test => {
                        let ms = grid.elapsed_ms;
                        let version = grid
                            .cell(0, 0)
                            .map(|v| format!(" · v{v}"))
                            .unwrap_or_default();
                        if let Some(c) = &mut d.console {
                            c.version =
                                Some(format!("{} · {ms} ms", grid.cell(0, 0).unwrap_or("OK")));
                        }
                        d.notice = Some(Ok(localized!(
                            cx,
                            "Connected{version} · {ms} ms",
                            "连接成功{version} · {ms} 毫秒"
                        )));
                    }
                    Ok(grid) => {
                        if let Some(c) = &mut d.console {
                            match c.view {
                                View::Databases => c.databases = Some(grid),
                                View::Tables => c.tables = Some(grid),
                                _ => c.result = Some(grid),
                            }
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    fn database_read(&mut self, op: Operation, cx: &mut Context<Self>) {
        let d = &mut self.plugins.db_profiles;
        let Some(c) = &mut d.console else { return };
        if d.pending.is_some() {
            return;
        }
        let view = match &op {
            Operation::Test => {
                c.version = None;
                View::Start
            }
            Operation::Databases => View::Databases,
            Operation::Tables => View::Tables,
            Operation::Columns(_) => View::Columns,
            Operation::Page(_, page) => View::Page(*page),
            Operation::Sql(_) => View::Sql,
        };
        c.reset(view);
        let request = Request::Saved {
            profile: c.saved.clone(),
            database: c.database.clone(),
            operation: op,
        };
        self.send_database_request(request, cx);
    }

    pub(super) fn database_pending(&self, p: Palette, cx: &Context<Self>) -> Div {
        stack()
            .child(localized!(
                cx,
                "Waiting for database…",
                "正在等待数据库响应…"
            ))
            .child(row().child(button(cx, p, "Stop waiting", |this, _, cx| {
                let d = &mut this.plugins.db_profiles;
                d.pending = None;
                d.notice = Some(Err(error(Failure::Stopped, cx)));
            })))
    }

    pub(super) fn database_test_controls(&self, p: Palette, cx: &Context<Self>) -> Div {
        stack()
            .child(div().text_color(p.fg_dark).child(localized!(
                cx,
                "Direct protocol, no TLS. Use a trusted route.",
                "数据库协议不使用 TLS，请使用可信路由。"
            )))
            .child(row().child(button(cx, p, "Test connection", |this, _, cx| {
                if let Some(form) = &this.plugins.db_profiles.edit {
                    let request = Request::TestDraft {
                        original: form.selected.clone(),
                        input: form.collect(cx),
                    };
                    this.send_database_request(request, cx);
                } else {
                    this.database_read(Operation::Test, cx);
                }
            })))
    }

    fn browse_databases(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = &mut self.plugins.db_profiles.console else {
            return;
        };
        let version = c.version.take();
        *c = Console::new(c.saved.clone(), w, cx);
        c.version = version;
        self.database_read(Operation::Databases, cx);
    }

    fn review_sql(&mut self, cx: &mut Context<Self>) {
        let d = &mut self.plugins.db_profiles;
        let Some(c) = &mut d.console else { return };
        if c.view != View::Sql
            || d.pending.is_some()
            || c.review.is_some()
            || c.editor.read(cx).is_composing()
        {
            return;
        }
        d.notice = None;
        c.reset(View::Sql);
        match Statement::review(c.editor.read(cx).value().to_string()) {
            Ok(sql) => {
                c.review = Some(Review {
                    sql,
                    confirm: cx.focus_handle().tab_stop(true),
                    pending_key: None,
                })
            }
            Err(e) => d.notice = Some(Err(error(e, cx))),
        }
        cx.notify();
    }

    fn select_database(&mut self, name: String, w: &mut Window, cx: &mut Context<Self>) {
        let d = &mut self.plugins.db_profiles;
        let Some(c) = &mut d.console else { return };
        if d.pending.is_some() || c.review.is_some() {
            return;
        }
        let collapse = c.database.as_ref() == Some(&name);
        let mut next = Console::new(c.saved.clone(), w, cx);
        next.version = c.version.take();
        next.databases = c.databases.take();
        next.view = View::Databases;
        *c = next;
        d.notice = None;
        if !collapse {
            c.database = Some(name);
            self.database_read(Operation::Tables, cx);
        }
    }

    fn select_table(&mut self, table: Table, cx: &mut Context<Self>) {
        let d = &mut self.plugins.db_profiles;
        let Some(c) = &mut d.console else { return };
        if d.pending.is_some() || c.review.is_some() {
            return;
        }
        // Selecting a table exposes Data / Structure actions, without
        // issuing a speculative SELECT or running the user's SQL.
        c.table = Some(table);
        c.reset(View::Tables);
        d.notice = None;
        cx.notify();
    }

    fn run_reviewed_sql(&mut self, confirm: &gpui::FocusHandle, cx: &mut Context<Self>) {
        let d = &mut self.plugins.db_profiles;
        let Some(c) = &mut d.console else { return };
        if d.pending.is_some() || c.view != View::Sql {
            return;
        }
        let Some(Review { sql, .. }) = c.review.take_if(|review| &review.confirm == confirm) else {
            return;
        };
        if sql.text() != c.editor.read(cx).value().as_ref() {
            return;
        }
        self.database_read(Operation::Sql(sql), cx);
    }
}

#[cfg(all(test, feature = "ui-tests"))]
mod tests;
