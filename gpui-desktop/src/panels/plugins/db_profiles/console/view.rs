use super::*;
use crate::{
    i18n::tr,
    icon::{self, icon},
};
use gpui::{FontWeight, KeyDownEvent, Role, Stateful, px, relative, uniform_list};
use gpui_base::input::Textarea;
use vibeshell_native_core::database_console::PAGE_SIZE;

const MONO: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(windows) {
    "Consolas"
} else {
    "monospace"
};
const NEXT: &str = "M9 6l6 6-6 6";
const PREV: &str = "M15 6l-6 6 6 6";
const TABLE: &str = "M5 3h14q2 0 2 2v14q0 2-2 2H5q-2 0-2-2V5q0-2 2-2M3 9h18M3 15h18M9 9v12";

fn tool(
    label: &'static str,
    path: &'static str,
    enabled: bool,
    p: Palette,
    cx: &Context<Panels>,
    action: impl Fn(&mut Panels, &mut Window, &mut Context<Panels>) + 'static,
) -> Stateful<Div> {
    div()
        .id(label)
        .role(Role::Button)
        .aria_label(tr(cx, label))
        .size(px(28.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .child(icon(path, 14., p.fg_dark))
        .when(!enabled, |d| d.opacity(0.4))
        .when(enabled, |d| {
            d.debug_selector(|| label.into())
                .cursor_pointer()
                .hover(move |d| d.bg(p.bg_hl))
                .on_click(cx.listener(move |this, _, w, cx| {
                    cx.stop_propagation();
                    action(this, w, cx);
                    cx.notify();
                }))
        })
}

fn confirm_sql(review: &Review, p: Palette, cx: &Context<Panels>) -> Stateful<Div> {
    use gpui::{ClickEvent, KeyboardButton, MouseButton};
    let confirm = review.confirm.clone();
    let label = tr(cx, "Run SQL once");
    div()
        .id(&confirm)
        .track_focus(&confirm)
        .debug_selector(|| "Run SQL once".into())
        .role(Role::Button)
        .aria_label(label)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .h(px(28.))
        .px(px(10.))
        .rounded_md()
        .bg(p.red)
        .text_color(p.on_accent)
        .cursor_pointer()
        .hover(move |d| d.bg(p.red.alpha(0.85)))
        .focus_visible(move |d| d.border_2().border_color(p.fg))
        .child(label)
        // The framework matches a key release to the same focus generation.
        // Also require the same key, without any intervening repeat.
        .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, _| {
            let Some(review) = this
                .plugins
                .db_profiles
                .console
                .as_mut()
                .and_then(|c| c.review.as_mut())
            else {
                return;
            };
            review.pending_key = if event.is_held
                || !review.confirm.is_focused(window)
                || event.keystroke.modifiers.modified()
            {
                None
            } else {
                match event.keystroke.key.as_str() {
                    "enter" => Some(KeyboardButton::Enter),
                    "space" => Some(KeyboardButton::Space),
                    _ => None,
                }
            };
        }))
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            let deliberate = match event {
                ClickEvent::Mouse(m) => {
                    m.down.button == MouseButton::Left
                        && m.up.button == MouseButton::Left
                        && !m.down.first_mouse
                        && m.down.click_count == 1
                        && m.up.click_count == 1
                }
                ClickEvent::Touch(t) => !t.long_press && t.tap_count == 1,
                ClickEvent::Keyboard(key) => {
                    confirm.is_focused(window)
                        && this
                            .plugins
                            .db_profiles
                            .console
                            .as_mut()
                            .and_then(|c| c.review.as_mut())
                            .and_then(|r| r.pending_key.take())
                            == Some(key.button)
                }
            };
            if deliberate {
                this.run_reviewed_sql(&confirm, cx);
                cx.notify();
            }
        }))
}

fn table_at(g: &Grid, i: usize, engine: DbEngine) -> Option<Table> {
    let pg = engine == DbEngine::Postgres;
    Some(Table {
        schema: if pg {
            Some(g.cell(i, 0)?.to_owned())
        } else {
            None
        },
        name: g.cell(i, usize::from(pg))?.to_owned(),
    })
}

impl Panels {
    pub(in crate::panels::plugins) fn database_console_view(
        &self,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let d = &self.plugins.db_profiles;
        let Some(c) = &d.console else { return div() };
        let database = icon::plugin("database-inspector", "");
        let navigation = d.pending.is_none() && c.review.is_none();
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(45.))
            .px(px(12.))
            .bg(p.fg.alpha(0.06))
            .border_b_1()
            .border_color(p.fg.alpha(0.13))
            .child(icon(database, 16., p.fg))
            .child(
                div()
                    .flex_none()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr(cx, "Databases")),
            )
            .when_some(c.table.as_ref(), |h, t| {
                h.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(p.bg_hl)
                        .px(px(6.))
                        .py(px(2.))
                        .text_size(px(10.))
                        .text_color(p.fg_dark)
                        .bg(p.bg_dark)
                        .child(format!(
                            "{} · {}",
                            c.database.as_deref().unwrap_or_default(),
                            t.name
                        )),
                )
            })
            .child(div().flex_1())
            .child(
                button(cx, p, "‹ Profiles", |this, _, _| {
                    this.open_database_profiles()
                })
                .bg(p.bg.alpha(0.))
                .text_color(p.fg_dark),
            )
            .when(navigation, |h| {
                h.child(tool(
                    "Database profiles",
                    icon::LIST,
                    true,
                    p,
                    cx,
                    |this, _, _| {
                        if let Some(c) = &mut this.plugins.db_profiles.console {
                            c.show_tree = !c.show_tree;
                        }
                    },
                ))
            })
            .when(
                navigation && c.table.is_some() && matches!(c.view, View::Page(_) | View::Columns),
                |h| {
                    h.child(tool(
                        "Refresh",
                        icon::RECONNECT,
                        true,
                        p,
                        cx,
                        |this, _, cx| {
                            let Some(c) = &this.plugins.db_profiles.console else {
                                return;
                            };
                            let Some(table) = c.table.clone() else { return };
                            let op = match c.view {
                                View::Page(page) => Operation::Page(table, page),
                                View::Columns => Operation::Columns(table),
                                _ => return,
                            };
                            this.database_read(op, cx);
                        },
                    ))
                },
            );
        let mut body = div().flex().flex_1().min_h_0().overflow_hidden();
        if navigation && c.show_tree {
            body = body.child(self.connection_tree(c, p, cx));
        }
        let tint =
            p.bg.blend(p.fg.alpha(if p.is_light() { 0.055 } else { 0.05 }));
        let mut main =
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .bg(gpui::linear_gradient(
                    if p.is_light() { 125. } else { 150. },
                    gpui::linear_color_stop(if p.is_light() { tint } else { p.bg }, 0.),
                    gpui::linear_color_stop(if p.is_light() { p.bg } else { tint }, 1.),
                ));
        if let Some(message) = &d.notice {
            let (text, color) = match message {
                Ok(s) => (s, p.green),
                Err(s) => (s, p.red),
            };
            main = main.child(
                div()
                    .id("db-notice")
                    .debug_selector(|| "database-notice".into())
                    .flex_none()
                    .max_h(px(68.))
                    .overflow_y_scroll()
                    .p_2()
                    .text_color(color)
                    .child(text.clone()),
            );
        }
        if d.pending.is_some() {
            main = main.child(self.database_pending(p, cx).p_3());
        } else if let Some(approval) = &c.review {
            let warning = localized!(
                cx,
                "May change data. Check the target and statement. The 500-row display limit does not limit writes.",
                "可能修改数据。请核对目标和语句。显示上限 500 行，不限制写入。"
            );
            let review = stack()
                .min_h(relative(1.))
                .p_3()
                .child(div().text_color(p.red).child(warning))
                .child(div().font_family(MONO).child(c.target(cx)))
                .child(
                    div()
                        .debug_selector(|| "db-reviewed-sql".into())
                        .font_family(MONO)
                        .bg(p.bg_dark)
                        .p_2()
                        .rounded_md()
                        .child(approval.sql.text().to_owned()),
                )
                .child(div().flex_1())
                .child(
                    row()
                        .flex_none()
                        .justify_end()
                        .child(button(cx, p, "Edit SQL", |this, _, _| {
                            if let Some(c) = &mut this.plugins.db_profiles.console {
                                c.review = None;
                            }
                        }))
                        .child(confirm_sql(approval, p, cx)),
                );
            main = main.child(
                div()
                    .id("db-review")
                    .flex_1()
                    .min_h_0()
                    .overflow_scroll()
                    .child(review),
            );
        } else {
            if c.table.is_some() || c.view == View::Sql {
                main = main.child(self.data_tabs(c, p, cx));
            }
            if c.view == View::Sql {
                main = main.child(self.sql_input(c, p, cx));
            }
            if let Some(g) = &c.result {
                if g.more && !matches!(c.view, View::Page(_)) {
                    let n = g.rows.len();
                    main = main.child(
                        div()
                            .debug_selector(|| "db-truncated".into())
                            .text_color(p.red)
                            .px_2()
                            .child(localized!(
                                cx,
                                "Only the first {n} rows are shown.",
                                "结果已截断，仅显示前 {n} 行。"
                            )),
                    );
                }
                main = main.child(self.result_grid(g, c.view == View::Columns, p, cx));
            } else if c.view == View::Sql {
                main = main.child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(p.fg_dark)
                        .child(localized!(
                            cx,
                            "Run a query to see results.",
                            "执行一条查询以查看结果。"
                        )),
                );
            } else {
                let hint = if c.table.is_some() {
                    localized!(
                        cx,
                        "Choose Data or Structure to load this table.",
                        "请选择数据或结构以加载此表。"
                    )
                } else {
                    localized!(
                        cx,
                        "Choose Databases to load the tree. Select a table, then Data or Structure.",
                        "点击“数据库”加载目录。选中表后，点击“数据”或“结构”。"
                    )
                };
                let controls = stack()
                    .p_3()
                    .child(div().font_family(MONO).child(c.target(cx)))
                    .when(c.table.is_none(), |s| {
                        s.child(self.database_test_controls(p, cx)).child(
                            row()
                                .child(button(cx, p, "Databases", Self::browse_databases))
                                .child(button(cx, p, "SQL", Self::show_sql)),
                        )
                    })
                    .child(div().text_color(p.fg_dark).child(hint));
                main = main.child(
                    div()
                        .id("db-start")
                        .flex_1()
                        .min_h_0()
                        .overflow_scroll()
                        .child(controls),
                );
            }
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_w_0()
            .overflow_hidden()
            .text_size(px(12.))
            .line_height(px(16.))
            .bg(p.bg)
            .font_weight(if p.is_light() {
                FontWeight::NORMAL
            } else {
                FontWeight::LIGHT
            })
            .text_color(p.fg)
            .child(header)
            .child(body.child(main))
    }

    fn connection_tree(&self, c: &Console, p: Palette, cx: &Context<Self>) -> Div {
        let d = &self.plugins.db_profiles;
        let count = d.rows.len();
        let tree = div()
            .flex_none()
            .w(relative(0.34))
            .max_w(px(224.))
            .h_full()
            .bg(p.bg_dark.alpha(0.14))
            .border_r_1()
            .border_color(p.fg.alpha(0.13))
            .p_2()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .h(px(24.))
                    .px_1()
                    .mb_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_dark)
                            .text_size(px(10.))
                            .child(localized!(cx, "CONNECTIONS ({count})", "连接 ({count})")),
                    )
                    .child(
                        tool(
                            "New database profile",
                            icon::ADD,
                            true,
                            p,
                            cx,
                            |this, w, cx| {
                                let d = &mut this.plugins.db_profiles;
                                d.console = None;
                                d.notice = None;
                                d.edit = Some(super::super::Form::new(None, w, cx));
                            },
                        )
                        .size(px(24.)),
                    ),
            );
        let mut list = stack().gap_0();
        for (index, profile) in d.rows.iter().enumerate() {
            let current = c.saved.id == profile.id;
            let saved = profile.clone();
            list = list.child(
                div()
                    .id(("db-profile", index))
                    .debug_selector(|| format!("db-profile-{index}"))
                    .role(Role::Button)
                    .aria_label(profile.name.clone())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .h(px(28.))
                    .px(px(6.))
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.bg_hl))
                    .when(current && c.table.is_some(), |s| s.bg(p.bg_hl))
                    .child(icon(
                        if current { icon::CHEVRON_DOWN } else { NEXT },
                        12.,
                        p.fg_dark,
                    ))
                    .child(div().size(px(8.)).rounded_full().bg(
                        if current && c.version.is_some() {
                            p.green
                        } else {
                            p.fg_dark
                        },
                    ))
                    .child(icon(
                        icon::plugin("database-inspector", ""),
                        14.,
                        if profile.engine == DbEngine::Postgres {
                            p.ink()
                        } else {
                            p.orange
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(profile.name.clone()),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        let d = &mut this.plugins.db_profiles;
                        d.console = Some(Console::new(saved.clone(), w, cx));
                        d.notice = None;
                        cx.notify();
                    })),
            );
            if !current {
                continue;
            }
            let mut branch = stack()
                .gap_0()
                .ml(px(20.))
                .pl_1()
                .border_l_1()
                .border_color(p.bg_hl);
            if let Some(version) = &c.version {
                branch = branch.child(
                    div()
                        .px_2()
                        .h(px(19.))
                        .text_size(px(10.))
                        .text_color(p.fg_dark)
                        .truncate()
                        .child(version.clone()),
                );
            }
            if let Some(dbs) = &c.databases {
                branch = branch
                    .when(dbs.rows.is_empty(), |b| {
                        b.child(localized!(cx, "No databases", "没有数据库"))
                    })
                    .when(dbs.more, |b| {
                        b.child(localized!(cx, "First 1,000 only", "仅显示前 1,000 个库"))
                    });
                for i in 0..dbs.rows.len() {
                    let Some(name) = dbs.cell(i, 0) else { continue };
                    let expanded = c.database.as_deref() == Some(name);
                    let database = name.to_owned();
                    branch = branch.child(
                        div()
                            .id(("db-name", i))
                            .debug_selector(|| format!("db-name-{i}"))
                            .role(Role::Button)
                            .aria_label(name.to_owned())
                            .h(px(24.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .rounded_md()
                            .px(px(6.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.bg_hl))
                            .child(icon(
                                if expanded { icon::CHEVRON_DOWN } else { NEXT },
                                12.,
                                p.fg_dark,
                            ))
                            .child(icon(icon::plugin("database-inspector", ""), 12., p.fg_dark))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(MONO)
                                    .text_color(p.fg_dark)
                                    .child(name.to_owned()),
                            )
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.select_database(database.clone(), w, cx);
                                cx.notify();
                            })),
                    );
                    if expanded && let Some(tables) = &c.tables {
                        let mut children = stack()
                            .gap_0()
                            .ml(px(16.))
                            .pl_1()
                            .border_l_1()
                            .border_color(p.bg_hl)
                            .when(tables.rows.is_empty(), |t| {
                                t.child(localized!(cx, "No tables", "没有数据表"))
                            })
                            .when(tables.more, |t| {
                                t.child(localized!(cx, "First 5,000 only", "仅显示前 5,000 张表"))
                            });
                        for k in 0..tables.rows.len() {
                            let Some(table) = table_at(tables, k, c.saved.engine) else {
                                continue;
                            };
                            let selected = c.table.as_ref() == Some(&table);
                            let label = match table.schema.as_deref() {
                                Some(s) if s != "public" => table.quoted(),
                                _ => table.name.clone(),
                            };
                            children = children.child(
                                div()
                                    .id(("db-table", k))
                                    .debug_selector(|| format!("db-table-{k}"))
                                    .role(Role::Button)
                                    .aria_label(table.quoted())
                                    .h(px(24.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .rounded_md()
                                    .px(px(6.))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(p.bg_hl))
                                    .when(selected, |s| s.bg(p.bg_hl))
                                    .child(icon(
                                        TABLE,
                                        12.,
                                        if selected { p.ink() } else { p.fg_dark },
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .font_family(MONO)
                                            .text_color(if selected { p.ink() } else { p.fg_dark })
                                            .child(label),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select_table(table.clone(), cx)
                                    })),
                            );
                        }
                        branch = branch.child(children);
                    }
                }
            }
            list = list.child(branch);
        }
        tree.child(
            div()
                .id("db-tree")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(list),
        )
    }

    pub(super) fn show_sql(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let d = &mut self.plugins.db_profiles;
        if let Some(c) = &mut d.console
            && c.view != View::Sql
        {
            c.reset(View::Sql);
            d.notice = None;
            cx.notify();
        }
    }

    fn data_tabs(&self, c: &Console, p: Palette, cx: &Context<Self>) -> Div {
        let mut tabs = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded_lg()
            .bg(p.fg.alpha(0.08))
            .border_1()
            .border_color(p.fg.alpha(0.13));
        for label in ["Data", "Structure", "SQL"] {
            if c.table.is_none() && label != "SQL" {
                continue;
            }
            let selected = matches!(
                (c.view, label),
                (View::Page(_), "Data") | (View::Columns, "Structure") | (View::Sql, "SQL")
            );
            tabs = tabs.child(
                button(cx, p, label, move |this, w, cx| {
                    if label == "SQL" {
                        this.show_sql(w, cx);
                        return;
                    }
                    if let Some(table) = this
                        .plugins
                        .db_profiles
                        .console
                        .as_ref()
                        .and_then(|c| c.table.clone())
                    {
                        this.database_read(
                            if label == "Data" {
                                Operation::Page(table, 0)
                            } else {
                                Operation::Columns(table)
                            },
                            cx,
                        );
                    }
                })
                .role(Role::Tab)
                .aria_selected(selected)
                .h(px(25.))
                .px(px(9.))
                .border_1()
                .border_color(p.ink().alpha(if selected { 0.34 } else { 0. }))
                .rounded(px(4.))
                .text_color(if selected { p.fg } else { p.fg_dark })
                .bg(p.ink().alpha(if selected { 0.18 } else { 0. })),
            );
        }
        let mut target = format!(
            "{} · {}",
            c.saved.name,
            c.database
                .as_deref()
                .or(c.saved.database.as_deref())
                .unwrap_or_default()
        );
        if let Some(t) = &c.table {
            target.push_str(" · ");
            if let Some(schema) = &t.schema {
                target.push_str(schema);
                target.push('.');
            }
            target.push_str(&t.name);
        }
        let mut line = row()
            .min_h(px(36.))
            .px(px(12.))
            .gap(px(8.))
            .flex_none()
            .border_b_1()
            .border_color(p.bg_hl)
            .child(tabs)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(MONO)
                    .text_size(px(11.))
                    .text_color(p.fg_dark)
                    .child(target),
            );
        if let (View::Page(page), Some(table), Some(g)) = (c.view, c.table.as_ref(), &c.result) {
            let prev = table.clone();
            let next = table.clone();
            let start = u64::from(page) * PAGE_SIZE as u64;
            let count = g.rows.len() as u64;
            let range = if count == 0 {
                "0–0".to_owned()
            } else {
                format!("{}–{}", start + 1, start + count)
            };
            line = line.child(
                row()
                    .gap_1()
                    .flex_none()
                    .child(tool(
                        "Previous page",
                        PREV,
                        page > 0,
                        p,
                        cx,
                        move |this, _, cx| {
                            this.database_read(
                                Operation::Page(prev.clone(), page.saturating_sub(1)),
                                cx,
                            );
                        },
                    ))
                    .child(
                        div()
                            .debug_selector(|| "db-page-range".into())
                            .text_size(px(11.))
                            .text_color(p.fg_dark)
                            .child(range),
                    )
                    .child(tool(
                        "Next page",
                        NEXT,
                        g.more && page < u32::MAX,
                        p,
                        cx,
                        move |this, _, cx| {
                            this.database_read(
                                Operation::Page(next.clone(), page.saturating_add(1)),
                                cx,
                            );
                        },
                    )),
            );
        }
        line
    }

    fn sql_input(&self, c: &Console, p: Palette, cx: &Context<Self>) -> Div {
        let mut controls = row()
            .gap(px(8.))
            .mt(px(12.))
            .child(
                button(cx, p, "Review SQL", |this, _, cx| this.review_sql(cx))
                    .bg(p.ink())
                    .text_color(p.on_accent),
            )
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(p.fg_dark)
                    .child("⌘/Ctrl + Enter"),
            );
        if let Some(g) = &c.result {
            let n = g.rows.len();
            let ms = g.elapsed_ms;
            let summary = if let Some(affected) = g.affected {
                localized!(
                    cx,
                    "{affected} rows affected · {ms} ms",
                    "影响 {affected} 行 · {ms} 毫秒"
                )
            } else {
                localized!(cx, "{n} rows · {ms} ms", "{n} 行 · {ms} 毫秒")
            };
            controls = controls.child(div().flex_1()).child(
                div()
                    .debug_selector(|| "db-result-summary".into())
                    .text_size(px(10.))
                    .text_color(p.fg_dark)
                    .child(summary),
            );
        }
        div()
            .flex_none()
            .p_2()
            .border_b_1()
            .border_color(p.bg_hl)
            .child(
                div()
                    .h(px(80.))
                    .p(px(10.))
                    .border_1()
                    .border_color(p.bg_hl)
                    .rounded_lg()
                    .bg(p.bg)
                    .font_family(MONO)
                    .debug_selector(|| "db-sql-editor".into())
                    .capture_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                        let k = &e.keystroke;
                        if k.key == "enter" && (k.modifiers.control || k.modifiers.platform) {
                            w.prevent_default();
                            cx.stop_propagation();
                            if !e.is_held {
                                this.review_sql(cx);
                            }
                        }
                    }))
                    .child(Textarea::new(&c.editor)),
            )
            .child(controls)
    }

    fn result_grid(&self, g: &Grid, structure: bool, p: Palette, cx: &Context<Self>) -> Div {
        if g.columns.is_empty() {
            return div();
        }
        let labels = if structure {
            vec![
                localized!(cx, "Column", "列名"),
                localized!(cx, "Type", "类型"),
                "NULL".to_owned(),
                localized!(cx, "Default", "默认值"),
            ]
        } else {
            g.columns.clone()
        };
        let n = labels.len();
        let widths: Vec<_> = labels
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let max = g
                    .rows
                    .iter()
                    .take(100)
                    .map(
                        |row| match (structure, i, row.get(i).and_then(Option::as_deref)) {
                            (true, 2, Some("NO")) => 8, // NOT NULL
                            (true, 3, None) => 1,
                            (_, _, None) => 4,
                            (_, _, Some(v)) => v.len(),
                        },
                    )
                    .max()
                    .unwrap_or_default();
                let title = unicode_width::UnicodeWidthStr::width(name.as_str());
                24. + 7.2 * title.max(max).min(36) as f32
            })
            .collect();
        let mut header = div()
            .flex()
            .flex_none()
            .h(px(35.))
            .items_center()
            .bg(p.bg.blend(p.bg_dark.alpha(0.20)))
            .border_b_1()
            .border_color(p.fg.alpha(0.13))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.fg_dark);
        for (i, label) in labels.iter().enumerate() {
            header = header.child(cell(widths[i]).child(preview(label)));
        }
        let mut grid = div()
            .flex()
            .flex_col()
            .min_w(px(110. * n as f32))
            .w_full()
            .h_full()
            .child(header);
        if g.rows.is_empty() {
            grid = grid.child(div().p_3().text_color(p.fg_dark).child(localized!(
                cx,
                "No rows returned.",
                "没有返回数据。"
            )));
        } else {
            grid = grid.child(
                uniform_list(
                    ("db-grid", self.plugins.generation as usize),
                    g.rows.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, _| {
                        let Some(g) = this
                            .plugins
                            .db_profiles
                            .console
                            .as_ref()
                            .and_then(|c| c.result.as_ref())
                        else {
                            return vec![];
                        };
                        range
                            .map(|i| {
                                let mut line = div()
                                    .h(px(29.))
                                    .flex()
                                    .items_center()
                                    .w_full()
                                    .font_family(MONO)
                                    .border_b_1()
                                    .border_color(p.fg.alpha(0.13))
                                    .hover(move |s| s.bg(p.bg_hl.alpha(0.4)));
                                for (j, &width) in widths.iter().enumerate() {
                                    let v = g.cell(i, j);
                                    let (value, color) = match (structure, j, v) {
                                        (true, 2, Some("YES")) => ("NULL", p.fg_dark),
                                        (true, 2, Some("NO")) => ("NOT NULL", p.yellow),
                                        (true, 3, None) => ("-", p.fg),
                                        (_, _, None) => ("NULL", p.fg_dark),
                                        (true, 0, Some(s)) => (s, p.ink()),
                                        (_, _, Some(s)) => (s, p.fg),
                                    };
                                    line = line.child(
                                        cell(width)
                                            .debug_selector(move || format!("db-cell-{i}-{j}"))
                                            .text_color(color)
                                            .when(v.is_none() && !structure, |c| c.italic())
                                            .child(preview(value)),
                                    );
                                }
                                line
                            })
                            .collect()
                    }),
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            );
        }
        div().flex_1().min_h_0().min_w_0().child(
            div()
                .id(("db-scroll", self.plugins.generation as usize))
                .debug_selector(|| "db-result-grid".into())
                .size_full()
                .overflow_x_scroll()
                .child(grid),
        )
    }
}

fn cell(width: f32) -> Div {
    div()
        .flex_1()
        .flex_grow(width)
        .min_w_0()
        .px(px(12.))
        .truncate()
}

fn preview(s: &str) -> String {
    let end = s.floor_char_boundary(512);
    let mut text = s[..end].replace(['\r', '\n'], " ");
    if end < s.len() {
        text.push('…');
    }
    text
}
