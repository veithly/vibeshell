//! Adapters for the formats declared in plugins/builtin. Unexpected rows
//! stay visible as text. Output is never used as a command or an action id.
use super::{Item, LIMIT, Tone};
use serde_json::Value;

pub(super) fn items(plugin: &str, action: &str, output: &str) -> Vec<Item> {
    if (plugin, action) == ("systemd-services", "list")
        && let Ok(Value::Array(units)) = serde_json::from_str::<Value>(output)
    {
        return units
            .iter()
            .take(LIMIT + 1)
            .map(|unit| {
                let Some(name) = unit["unit"].as_str() else {
                    return Item::new(unit.to_string(), "");
                };
                let active = unit["active"].as_str().unwrap_or("unknown");
                let sub = unit["sub"].as_str().unwrap_or("-");
                let description = unit["description"].as_str().unwrap_or("");
                Item::new(name, format!("{active} · {sub} · {description}"))
                    .tone(state(active))
                    .form("status", "Status", &[("service", name)])
            })
            .collect();
    }
    if plugin == "database-inspector"
        && matches!(
            action,
            "postgres-query-csv" | "sqlite-query-csv" | "mysql-query-batch"
        )
        && let Some(rows) = query(output, action == "mysql-query-batch")
    {
        return rows;
    }
    output
        .lines()
        .filter(|s| !s.trim().is_empty())
        .filter(|line| !match (plugin, action) {
            ("disk-usage", "filesystems") => line.starts_with("Filesystem "),
            ("network-inspector", "sockets") => line.starts_with("Netid "),
            ("process-explorer", "top-cpu" | "top-memory") => line.trim_start().starts_with("PID "),
            ("kubernetes-pods", "pods" | "deployments") => line.starts_with("NAMESPACE "),
            _ => false,
        })
        .take(LIMIT + 1)
        .map(|line| row(plugin, action, line).unwrap_or_else(|| Item::new(line, "")))
        .collect()
}

fn state(s: &str) -> Tone {
    match s.to_ascii_lowercase().as_str() {
        "active" | "running" | "completed" | "succeeded" => Tone::Good,
        "failed" | "error" | "crashloopbackoff" | "dead" => Tone::Error,
        "exited" | "pending" | "paused" | "restarting" | "inactive" => Tone::Caution,
        _ => Tone::Plain,
    }
}

fn row(plugin: &str, action: &str, line: &str) -> Option<Item> {
    // Bound the cost of tokenizing any one line. Keep its full unmodified
    // version in the raw runner.
    if line.len() > 16_384 {
        return None;
    }
    let fields = || line.split_whitespace().collect::<Vec<_>>();
    let item = match (plugin, action) {
        ("disk-usage", "filesystems") => {
            let f = fields();
            let [dev, size, used, free, percent, mount @ ..] = &f[..] else {
                return None;
            };
            let usage = percent.strip_suffix('%')?.parse::<u32>().ok()?;
            let mut item = Item::new(
                mount.join(" "),
                format!("{dev} · {used} of {size} used · {free} free"),
            );
            item.usage = Some(usage);
            item
        }
        ("disk-usage", "current-directory") => {
            let (size, path) = line.split_once(char::is_whitespace)?;
            Item::new(path.trim_start(), size)
        }
        ("system-logs", _)
        | ("docker-containers", "logs")
        | ("kubernetes-pods", "pod-logs" | "events") => {
            let lower = line.to_ascii_lowercase();
            let tone = if ["error", "failed", "crit", "fatal"]
                .iter()
                .any(|s| lower.contains(s))
            {
                Tone::Error
            } else if lower.contains("warn") {
                Tone::Caution
            } else {
                Tone::Plain
            };
            Item::new(line, "").tone(tone)
        }
        ("git-workspace", "status") if line.as_bytes().get(2) == Some(&b' ') => {
            let (code, path) = line.split_at_checked(2)?;
            let tone = match code {
                "##" => Tone::Good,
                "UU" | "AA" | "DD" | "AU" | "UA" | "DU" | "UD" => Tone::Error,
                _ => Tone::Caution,
            };
            Item::new(&path[1..], code).tone(tone)
        }
        ("git-workspace", "branches" | "history") => {
            let (name, detail) = line.trim_start_matches(['*', ' ']).split_once(' ')?;
            Item::new(name, detail.trim_start()).tone(if line.starts_with('*') {
                Tone::Good
            } else {
                Tone::Plain
            })
        }
        ("process-explorer", "top-cpu" | "top-memory") => {
            let f = fields();
            let [pid, ppid, user, a, b, rss, elapsed, name @ ..] = &f[..] else {
                return None;
            };
            if pid.parse::<u32>().ok()? == 0 || name.is_empty() {
                return None;
            }
            let (cpu, memory) = if action == "top-cpu" { (a, b) } else { (b, a) };
            Item::new(
                format!("{} · PID {pid} · {user}", name.join(" ")),
                format!(
                    "CPU {cpu}% · Memory {memory}% · RSS {rss} KiB · {elapsed} · Parent {ppid}"
                ),
            )
            .form("process-detail", "Details", &[("pid", pid)])
        }
        ("cron-scheduler", "crontab-list" | "crontab-file" | "cron-d") => {
            let f = fields();
            let schedule = if f.first()?.starts_with('@') {
                1
            } else {
                if !f.first()?.starts_with('*') && !f.first()?.as_bytes().first()?.is_ascii_digit()
                {
                    return None;
                }
                5
            };
            if f.len() <= schedule {
                return None;
            }
            Item::new(f[..schedule].join(" "), f[schedule..].join(" "))
        }
        ("network-inspector", "sockets") => {
            let f = fields();
            let [protocol, status, rx, tx, local, peer, process @ ..] = &f[..] else {
                return None;
            };
            Item::new(
                format!("{protocol} · {local} · {status}"),
                format!(
                    "Peer {peer} · Queued RX {rx} / TX {tx} · {}",
                    process.join(" ")
                ),
            )
        }
        ("network-inspector", "routes" | "addresses" | "dns") => {
            let (name, detail) = line.trim().split_once(' ')?;
            Item::new(name, detail.trim_start())
        }
        ("docker-containers", "running-containers" | "exited-containers" | "containers") => {
            let f = line.split('\t').collect::<Vec<_>>();
            let [id, name, image, rest @ ..] = &f[..] else {
                return None;
            };
            if rest.len() < 2 {
                return None;
            }
            Item::new(
                format!("{name} · {image}"),
                format!("{} · {id}", rest.join(" · ")),
            )
            .tone(state(rest[0]))
            .form("logs", "Logs", &[("container", id)])
        }
        ("docker-containers", "container-inventory") => {
            let data = serde_json::from_str::<Value>(line).ok()?;
            let field = |key: &str| data[key].as_str();
            Item::new(
                field("Names")?,
                format!(
                    "{} · {} · {}",
                    field("Image")?,
                    field("Status")?,
                    field("ID")?
                ),
            )
            .tone(state(field("State")?))
            .form("logs", "Logs", &[("container", field("ID")?)])
        }
        ("docker-containers", "stats" | "images" | "networks" | "volumes") => {
            let (name, rest) = line.split_once('\t')?;
            let detail = rest.split('\t').collect::<Vec<_>>();
            let detail = if action == "stats" && detail.len() == 4 {
                format!(
                    "CPU {} · RAM {} · Network {} · Disk {}",
                    detail[0], detail[1], detail[2], detail[3]
                )
            } else {
                detail.join(" · ")
            };
            Item::new(name, detail)
        }
        ("kubernetes-pods", "pods" | "deployments") => {
            let f = fields();
            let [namespace, name, ready, status, rest @ ..] = &f[..] else {
                return None;
            };
            let item = Item::new(
                format!("{namespace} / {name}"),
                format!("Ready {ready} · {status} · {}", rest.join(" ")),
            );
            if action == "pods" {
                item.tone(state(status)).form(
                    "describe-pod",
                    "Details",
                    &[("namespace", namespace), ("pod", name)],
                )
            } else {
                item
            }
        }
        ("redis-inspector", "info" | "keyspace") => {
            let (key, value) = line.split_once(':')?;
            Item::new(key, value)
        }
        ("redis-inspector", "clients") => {
            let address = line
                .split_whitespace()
                .find_map(|part| part.strip_prefix("addr="))?;
            Item::new(address, line)
        }
        ("database-inspector", "postgres-databases" | "mysql-databases") => {
            Item::new(line, "Database")
        }
        ("database-inspector", "postgres-tables" | "mysql-tables") => Item::new(line, "Table"),
        ("database-inspector", "sqlite-files") => Item::new(line, "SQLite file"),
        _ => return None,
    };
    Some(item)
}

// SQL clients emit a header then either CSV or batch TSV. For a malformed
// result, prefer literal text to pairing values with the wrong column.
fn query(text: &str, batch: bool) -> Option<Vec<Item>> {
    let sep = if batch { '\t' } else { ',' };
    let mut chars = text.chars().peekable();
    let mut columns: Vec<String> = Vec::new();
    let mut items = Vec::new();
    while chars.peek().is_some() && items.len() <= LIMIT {
        let mut row = Vec::new();
        loop {
            if row.len() >= 128 {
                return None;
            }
            let mut value = String::new();
            if !batch && chars.peek() == Some(&'"') {
                chars.next();
                loop {
                    let c = chars.next()?;
                    if c == '"' {
                        if chars.peek() != Some(&'"') {
                            break;
                        }
                        chars.next();
                    }
                    value.push(c);
                }
            } else {
                while let Some(&c) = chars.peek() {
                    if c == sep || matches!(c, '\n' | '\r') {
                        break;
                    }
                    if !batch && c == '"' {
                        return None;
                    }
                    value.push(chars.next()?);
                }
            }
            row.push(value);
            match chars.next() {
                Some(c) if c == sep => continue,
                Some('\r') => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    break;
                }
                Some('\n') | None => break,
                _ => return None,
            }
        }
        if columns.is_empty() {
            // A repeated header may otherwise amplify large, untrusted labels.
            if row.iter().map(String::len).sum::<usize>() > 1024 {
                return None;
            }
            columns = row;
        } else {
            if columns.len() != row.len() {
                return None;
            }
            let labels = columns
                .iter()
                .zip(row)
                .map(|(k, v)| format!("{k}: {v}"))
                .collect::<Vec<_>>();
            items.push(Item::new(
                format!("Row {}", items.len() + 1),
                labels.join(" · "),
            ));
        }
    }
    if items.is_empty() && !columns.is_empty() {
        items.push(Item::new("Columns · no records", columns.join(" · ")));
    }
    Some(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_views_preserve_context_and_unicode() {
        let row = &items(
            "disk-usage",
            "filesystems",
            "Filesystem Size Used Avail Use% Mounted on\n/dev/vol 10G 9G 1G 90% /mnt/工作 资料",
        )[0];
        assert_eq!(row.title, "/mnt/工作 资料");
        assert_eq!(row.usage, Some(90));
        let rows = items("system-logs", "service", "WARNING: warm\nError: cold");
        assert!(rows[0].tone == Tone::Caution && rows[1].tone == Tone::Error);
        let row = &items("git-workspace", "status", "UU 场景.rs")[0];
        assert!(row.title == "场景.rs" && row.tone == Tone::Error);
        let row = &items(
            "cron-scheduler",
            "crontab-list",
            "*/5 * * * * check service",
        )[0];
        assert_eq!(row.title, "*/5 * * * *");
        assert_eq!(row.detail, "check service");
        let row = &items(
            "network-inspector",
            "sockets",
            "tcp LISTEN 0 4096 [::1]:6250 [::]:* test",
        )[0];
        assert!(row.title.contains("[::1]:6250"));
        assert!(row.detail.contains("test"));
        let row = &items("redis-inspector", "info", "host:node:6379\r\n")[0];
        assert_eq!(row.detail, "node:6379");
    }

    #[test]
    fn inspect_only_forms_and_result_safety() {
        let rows = items(
            "process-explorer",
            "top-memory",
            "PID PPID USER %MEM %CPU RSS ELAPSED COMMAND\n45 2 rick 1.5 2.8 930 01:02 demo app\n? 2 user 1.1 2.3 80 00:03 unknown",
        );
        assert_eq!(rows.len(), 2);
        assert!(rows[0].detail.contains("CPU 2.8% · Memory 1.5%"));
        assert_eq!(
            rows[0].next.as_ref().unwrap().values,
            [("pid", "45".into())]
        );
        assert!(rows[1].next.is_none());
        let rows = items(
            "systemd-services",
            "list",
            r#"[{"unit":"app.service","active":"failed","sub":"failed"},{"unit":"--unknown"},{"unit":"extra words"}]"#,
        );
        assert!(rows[0].tone == Tone::Error);
        assert_eq!(rows[0].next.as_ref().unwrap().action, "status");
        assert!(rows[1].next.is_none() && rows[2].next.is_none());
        let rows = items(
            "docker-containers",
            "running-containers",
            "e341\tweb\tweb:latest\trunning\tUp 2 hours\t127.0.0.1:3000",
        );
        assert_eq!(rows[0].next.as_ref().unwrap().action, "logs");
        assert!(rows[0].tone == Tone::Good);
        let rows = items(
            "kubernetes-pods",
            "pods",
            "NAMESPACE NAME READY STATUS\nqa server-1 1/1 Running 0 5d",
        );
        let next = rows[0].next.as_ref().unwrap();
        assert_eq!(next.action, "describe-pod");
        assert_eq!(
            next.values,
            [("namespace", "qa".into()), ("pod", "server-1".into())]
        );
        assert!(rows[0].matches("server"));
        let text = "one record\n".repeat(LIMIT + 500);
        assert_eq!(items("system-logs", "recent", &text).len(), LIMIT + 1);
    }

    #[test]
    fn query_results_keep_quoted_multiline_fields_and_fall_back_on_bad_rows() {
        let rows = items(
            "database-inspector",
            "postgres-query-csv",
            "id,note\r\n1,\"a,\"\"b\"\"\n文\"\r\n2,\"\"\r\n",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].detail, "id: 1 · note: a,\"b\"\n文");
        assert_eq!(rows[1].detail, "id: 2 · note: ");
        let rows = items(
            "database-inspector",
            "mysql-query-batch",
            "key\tvalue\nalpha\t\"literal\"\n",
        );
        assert_eq!(rows[0].detail, "key: alpha · value: \"literal\"");
        let bad = items(
            "database-inspector",
            "sqlite-query-csv",
            "id,note\n1,\"unfinished",
        );
        assert_eq!(bad[1].title, "1,\"unfinished");
    }
}
