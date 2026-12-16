//! Structured preview of output already returned by a reviewed action.
//! Parsing and paging never invoke the database client.
use super::{LIMIT, PAGE, filter_bar, pager};
use crate::{panels::Panels, theme::Palette};
use gpui::{Context, Div, Entity, FontWeight, div, prelude::*, px};
use gpui_base::input::InputState;
use vibeshell_native_core::plugins::PluginExecutionResult;

const MAX_COLUMNS: usize = 128;
const MAX_HEADER_BYTES: usize = 1024;
const CELL_WIDTH: f32 = 150.;

pub(super) enum Grid {
    Empty,
    Invalid,
    Truncated,
    Rows {
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
        limited: bool,
    },
}

impl Grid {
    pub(super) fn for_result(result: &PluginExecutionResult) -> Option<Self> {
        if result.plugin_id != "database-inspector" {
            return None;
        }
        let tsv = match result.action_id.as_str() {
            "mysql-query-batch" => true,
            "sqlite-query-csv" | "postgres-query-csv" => false,
            _ => return None,
        };
        Some(if result.truncated {
            Self::Truncated
        } else {
            Self::parse(&result.output, tsv).unwrap_or(Self::Invalid)
        })
    }

    fn parse(output: &str, tsv: bool) -> Option<Self> {
        if output.is_empty() {
            return Some(Self::Empty);
        }
        let separator = if tsv { '\t' } else { ',' };
        let mut chars = output.chars().peekable();
        let mut columns = None::<Vec<String>>;
        let mut rows = Vec::new();
        while chars.peek().is_some() && rows.len() < LIMIT {
            let mut row = Vec::new();
            loop {
                if row.len() >= MAX_COLUMNS {
                    return None;
                }
                let mut value = String::new();
                if !tsv && chars.next_if_eq(&'"').is_some() {
                    loop {
                        let c = chars.next()?;
                        if c == '"' && chars.next_if_eq(&'"').is_none() {
                            break;
                        }
                        value.push(c);
                    }
                } else {
                    while let Some(&c) = chars.peek() {
                        if c == separator || matches!(c, '\n' | '\r') {
                            break;
                        }
                        if !tsv && c == '"' {
                            return None;
                        }
                        value.push(chars.next()?);
                    }
                }
                row.push(value);
                match chars.next() {
                    Some(c) if c == separator => continue,
                    Some('\r') => {
                        chars.next_if_eq(&'\n');
                        break;
                    }
                    Some('\n') | None => break,
                    _ => return None,
                }
            }
            if let Some(cols) = &columns {
                if row.len() != cols.len() {
                    return None;
                }
                rows.push(row);
            } else {
                if row.iter().map(String::len).sum::<usize>() > MAX_HEADER_BYTES {
                    return None;
                }
                columns = Some(row);
            }
        }
        Some(Self::Rows {
            columns: columns?,
            rows,
            limited: chars.peek().is_some(),
        })
    }

    pub(super) fn render(
        &self,
        filter: &Entity<InputState>,
        page: usize,
        p: Palette,
        cx: &Context<Panels>,
    ) -> Div {
        let info = |selector: &'static str, message: &'static str| {
            div()
                .debug_selector(|| selector.into())
                .text_color(p.fg_dark)
                .child(message)
        };
        let (columns, rows, limited) = match self {
            Self::Empty => return info("query-empty", "The client returned no output."),
            Self::Invalid => {
                return info(
                    "query-invalid",
                    "This result doesn't match the expected table format. Use Raw mode to inspect the client output.",
                );
            }
            Self::Truncated => {
                return info(
                    "query-truncated",
                    "Received output was truncated. Cells may be incomplete, so the table is unavailable. Raw mode and Copy output show only what was received.",
                );
            }
            Self::Rows {
                columns,
                rows,
                limited,
            } => (columns, rows, *limited),
        };
        let query = filter.read(cx).value().trim().to_lowercase();
        let matching = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                query.is_empty() || row.iter().any(|cell| cell.to_lowercase().contains(&query))
            })
            .collect::<Vec<_>>();
        let count = matching.len();
        let mut pane = super::stack()
            .debug_selector(|| "query-grid".into())
            .child(filter_bar(filter, count, rows.len(), p));
        if limited {
            pane = pane.child(info(
                "query-limit",
                "Showing and filtering the first 2,000 rows. Raw mode shows the client output.",
            ));
        }
        if let Some(nav) = pager(page, count, p, cx) {
            pane = pane.child(nav);
        }
        let mut lines = div().flex().flex_col().child(
            line(0, columns, p)
                .bg(p.bg_hl)
                .font_weight(FontWeight::SEMIBOLD),
        );
        for (index, values) in matching.into_iter().skip(page * PAGE).take(PAGE) {
            lines = lines.child(line(index + 1, values, p));
        }
        pane = pane.child(
            div()
                .id("query-result-horizontal-scroll")
                .w_full()
                .min_w_0()
                .overflow_x_scroll()
                .child(lines),
        );
        if rows.is_empty() {
            pane = pane.child(info(
                "query-header-only",
                "The client returned no data rows. Raw mode shows the exact output.",
            ));
        } else if count == 0 {
            pane = pane.child(info("query-no-matches", "No matching rows."));
        }
        pane
    }
}

fn line(index: usize, values: &[String], p: Palette) -> Div {
    let mut line = div()
        .flex_none()
        .flex()
        .border_b_1()
        .border_color(p.bg_hl)
        .child(
            div()
                .w(px(48.))
                .flex_none()
                .px_1()
                .text_color(p.fg_dark)
                .child(if index == 0 {
                    "#".to_owned()
                } else {
                    index.to_string()
                }),
        );
    for (column, value) in values.iter().enumerate() {
        line = line.child(
            div()
                .debug_selector(|| format!("query-cell-{index}-{column}"))
                .w(px(CELL_WIDTH))
                .flex_none()
                .px_2()
                .py_1()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(preview_cell(value)),
        );
    }
    line
}

fn preview_cell(text: &str) -> String {
    let mut out = String::new();
    for (index, c) in text.chars().enumerate() {
        if index >= 160 {
            out.push('…');
            break;
        }
        if c.is_control()
            || matches!(c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(output: &str, truncated: bool) -> PluginExecutionResult {
        PluginExecutionResult {
            plugin_id: "database-inspector".into(),
            action_id: "postgres-query-csv".into(),
            output: output.into(),
            truncated,
            duration_ms: 0,
        }
    }

    #[test]
    fn cells_preserve_csv_and_tsv_data_without_guessing_types() {
        let csv = Grid::for_result(&fixture(
            "id,note\r\n1,\"a,\"\"b\"\"\n文\"\r\n2,\"\"\r\n3,NULL",
            false,
        ))
        .unwrap();
        let Grid::Rows {
            columns,
            rows,
            limited: false,
        } = csv
        else {
            panic!("Expected CSV rows")
        };
        assert_eq!(columns, ["id", "note"]);
        assert_eq!(rows[0], ["1", "a,\"b\"\n文"]);
        assert_eq!(rows[1], ["2", ""]);
        assert_eq!(rows[2], ["3", "NULL"]);
        let mut batch = fixture("key\tvalue\nalpha\t\"literal\\ttext\"\n", false);
        batch.action_id = "mysql-query-batch".into();
        let Some(Grid::Rows { rows, .. }) = Grid::for_result(&batch) else {
            panic!("Expected TSV cells")
        };
        assert_eq!(rows[0], ["alpha", "\"literal\\ttext\""]);
        assert_eq!(preview_cell("甲\n乙\u{202e}"), "甲\\n乙\\u{202e}");
    }

    #[test]
    fn incomplete_parse_is_not_a_table_and_limits_are_explicit() {
        for output in [
            "id,note\n1,\"unfinished",
            "id,note\n1",
            "id,note\n1,\"ok\"BAD",
        ] {
            assert!(matches!(
                Grid::for_result(&fixture(output, false)),
                Some(Grid::Invalid)
            ));
        }
        assert!(matches!(
            Grid::for_result(&fixture("id,note\n1,okay", true)),
            Some(Grid::Truncated)
        ));
        assert!(matches!(
            Grid::for_result(&fixture("", false)),
            Some(Grid::Empty)
        ));
        let many = format!("n\n{}", "1\n".repeat(LIMIT + 1));
        let Some(Grid::Rows {
            rows,
            limited: true,
            ..
        }) = Grid::for_result(&fixture(&many, false))
        else {
            panic!("Expected capped rows")
        };
        assert_eq!(rows.len(), LIMIT);
    }
}
