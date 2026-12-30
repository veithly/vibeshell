//! Compact row index into the bounded unified diff. Keep file headers out of
//! the old/new columns, even when a line of actual code begins with ++ or --.
use crate::agent_services::visible;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(super) struct Index {
    rows: Vec<Row>,
    pub columns: usize,
    pub digits: u32,
}

struct Row {
    start: usize,
    old: u32,
    new: u32,
}

fn hunk_start(header: &str) -> Option<(u32, u32)> {
    let mut parts = header.strip_prefix("@@ -")?.split_whitespace();
    let old = parts.next()?.split(',').next()?.parse().ok()?;
    let new = parts
        .next()?
        .strip_prefix('+')?
        .split(',')
        .next()?
        .parse()
        .ok()?;
    (parts.next()? == "@@").then_some((old, new))
}

impl Index {
    pub fn parse(content: &str) -> Self {
        let mut index = Index::default();
        let mut position = None;
        let mut start = 0;
        for line in content.split_inclusive('\n') {
            let mut row = Row {
                start,
                old: 0,
                new: 0,
            };
            if line.starts_with("@@") {
                position = hunk_start(line);
            } else if let Some((old, new)) = &mut position {
                let marker = line.as_bytes()[0];
                if matches!(marker, b'-' | b' ') {
                    row.old = *old;
                    *old = old.saturating_add(1);
                }
                if matches!(marker, b'+' | b' ') {
                    row.new = *new;
                    *new = new.saturating_add(1);
                }
                if !matches!(marker, b' ' | b'-' | b'+' | b'\\') {
                    position = None;
                }
            }
            let number = row.old.max(row.new);
            if number > 0 {
                index.digits = index.digits.max(number.ilog10() + 1);
            }
            index.rows.push(row);
            start += line.len();
            let text = visible(line.trim_end_matches(['\n', '\r']));
            index.columns = index.columns.max(text.width());
        }
        index
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn line<'a>(&self, ix: usize, content: &'a str) -> (u32, u32, &'a str) {
        let row = &self.rows[ix];
        let end = self.rows.get(ix + 1).map_or(content.len(), |r| r.start);
        (
            row.old,
            row.new,
            content[row.start..end].trim_end_matches(['\n', '\r']),
        )
    }
}

#[test]
fn unified_line_numbers_follow_hunks_and_eof_markers() {
    let text = "--- a/f\n+++ b/f\n@@ -7,2 +8,2 @@ fn\n same\n---\n\\ No newline at end of file\n+++\n@@ -30,0 +31 @@\n+last";
    let index = Index::parse(text);
    let actual: Vec<_> = (0..index.len())
        .map(|ix| {
            let (old, new, _) = index.line(ix, text);
            (old, new)
        })
        .collect();
    assert_eq!(
        actual,
        [
            (0, 0),
            (0, 0),
            (0, 0),
            (7, 8),
            (8, 0),
            (0, 0),
            (0, 9),
            (0, 0),
            (0, 31)
        ]
    );
}
