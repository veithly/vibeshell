//! Explicit one-file preview. The CLI's discovery, Include expansion, key
//! probes and command-preserving import are intentionally NOT called here.
use super::{displayable, ensure_local_snapshot, Endpoint};
use crate::{
    legacy_recordings::{stamp, Directory, Stamp},
    ssh_import::{local_username, openssh, putty, tabby},
    storage::Database,
};
use anyhow::{ensure, Result};
use serde_yaml::Value;
use std::{
    collections::HashSet,
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
};
use zeroize::Zeroizing;

const LIMIT: u64 = 1024 * 1024;
const MAX: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    OpenSsh,
    Putty,
    Tabby,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenSsh => "OpenSSH",
            Self::Putty => "PuTTY",
            Self::Tabby => "Tabby",
        }
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Issue {
    Duplicate,
    Route,
    Invalid,
    NotSsh,
}

pub struct Row {
    pub name: String,
    pub endpoint: Option<Endpoint>,
    pub issue: Option<Issue>,
}

impl Row {
    fn skipped(name: String, issue: Issue) -> Self {
        Self {
            name: if safe_name(&name) {
                name
            } else {
                String::new()
            },
            endpoint: None,
            issue: Some(issue),
        }
    }

    fn direct(name: String, host: String, port: u16, username: String) -> Self {
        let target = Endpoint {
            name,
            host,
            port,
            username,
        };
        if !safe_name(&target.name)
            || target.validate_identity().is_err()
            || target.validate_ssh_host().is_err()
            || target.username.starts_with('-')
        {
            return Self::skipped(target.name, Issue::Invalid);
        }
        Self {
            name: target.name.clone(),
            endpoint: Some(target),
            issue: None,
        }
    }
}

fn safe_name(name: &str) -> bool {
    displayable(name)
        && !name.contains("://")
        && !name.starts_with("enc:v1:")
        && !name.contains(['@', '/', '\\', ':', '\u{fffd}'])
}

pub struct FileReview {
    path: PathBuf,
    origin: Stamp,
    format: Format,
    rows: Vec<Row>,
}

const BAD_FILE: &str =
    "Choose a local file up to 1 MiB with 1–512 profiles. Check the format and avoid links.";
const BAD_SCOPE: &str =
    "Use a standalone OpenSSH file without Include, Match or host patterns other than Host *.";
const CHANGED: &str = "Source changed or unavailable. Choose the file again.";
const FAILED: &str =
    "Could not save the selection. Refresh SSH and check for duplicates before trying again.";

fn open(path: &Path) -> Result<(File, Stamp)> {
    ensure_local_snapshot(path)?;
    ensure!(path.to_str().is_some_and(displayable));
    ensure!(!path.components().any(|c| matches!(c, Component::ParentDir)));
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    ensure!(!name.is_empty() && !name.contains([':', '\\']) && !name.ends_with([' ', '.']));
    let dir = Directory::root(path.parent().unwrap())?;
    let file = dir.file(name)?;
    let origin = stamp(&file, false)?;
    ensure!((1..=LIMIT).contains(&file.metadata()?.len()));
    Ok((file, origin))
}

impl FileReview {
    pub fn read(db: &Database, path: &Path, format: Format) -> Result<Self, &'static str> {
        let (mut file, origin) = open(path).map_err(|_| BAD_FILE)?;
        let mut bytes = Zeroizing::new(Vec::new());
        (&mut file)
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| BAD_FILE)?;
        if bytes.len() as u64 != file.metadata().map_err(|_| CHANGED)?.len()
            || bytes.len() as u64 > LIMIT
            || stamp(&file, false).map_err(|_| CHANGED)? != origin
            || open(path).map_err(|_| CHANGED)?.1 != origin
        {
            return Err(CHANGED);
        }
        let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
        let text = || std::str::from_utf8(bytes).map_err(|_| BAD_FILE);
        let mut rows = match format {
            Format::OpenSsh => ssh_rows(text()?)?,
            Format::Tabby => tabby_rows(text()?).map_err(|_| BAD_FILE)?,
            Format::Putty => putty_rows(bytes, path).map_err(|_| BAD_FILE)?,
        };
        if !(1..=MAX).contains(&rows.len()) {
            return Err(BAD_FILE);
        }
        let mut known = db.import_inventory().map_err(|_| FAILED)?;
        for row in &mut rows {
            if row
                .endpoint
                .as_ref()
                .is_some_and(|target| !known.reserve(target))
            {
                row.issue = Some(Issue::Duplicate);
            }
        }
        Ok(Self {
            path: path.into(),
            origin,
            format,
            rows,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn format(&self) -> Format {
        self.format
    }
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The file is checked by identity, not reparsed. Only the exact reviewed
    /// endpoints can be inserted, even if the path changes after this check.
    pub fn apply(&self, db: &Database, selected: &[usize]) -> Result<(), &'static str> {
        let targets = selected
            .iter()
            .map(|i| {
                self.rows
                    .get(*i)
                    .filter(|row| row.issue.is_none())
                    .and_then(|row| row.endpoint.as_ref())
                    .ok_or(FAILED)
            })
            .collect::<Result<Vec<_>, _>>()?;
        if open(&self.path).map_err(|_| CHANGED)?.1 != self.origin {
            return Err(CHANGED);
        }
        let tag = format!("import:{}", self.format.label().to_ascii_lowercase());
        db.import_direct_profiles(&targets, &tag)
            .map_err(|_| FAILED)
    }
}

// Keep the CLI lexer and first-obtained semantics, but never call expand_file,
// expand_identity_path or glob. Reject conditional scopes rather than assuming
// an omitted proxy is permission to connect directly.
fn ssh_rows(text: &str) -> Result<Vec<Row>, &'static str> {
    let mut aliases = Vec::new();
    let mut blocks = vec![(vec!["*".to_owned()], Vec::new())];
    for (n, line) in text.lines().enumerate() {
        if n >= 8192 || line.len() > 8192 || line.contains('\0') {
            return Err(BAD_FILE);
        }
        let clean = openssh::strip_unquoted_comment(line);
        let Some((key, mut args)) = openssh::directive_words(clean.trim()) else {
            continue;
        };
        // Also accept "Host = alias" or "Host =alias" without splitting
        // quoted or escaped arguments a second time.
        if let Some(first) = args.first_mut() {
            if first == "=" {
                args.remove(0);
            } else if first.starts_with('=') {
                first.remove(0);
            }
        }
        match key.as_str() {
            "include" | "match" | "canonicalizehostname" => return Err(BAD_SCOPE),
            "host" => {
                let names = args;
                if names.is_empty() {
                    return Err(BAD_FILE);
                }
                for name in &names {
                    if name == "*" {
                        continue;
                    }
                    if name.contains(['*', '?', '!', '[', ']']) {
                        return Err(BAD_SCOPE);
                    }
                    if aliases.len() >= MAX {
                        return Err(BAD_FILE);
                    }
                    aliases.push(name.clone());
                }
                blocks.push((names, Vec::new()));
            }
            "hostname" | "user" | "port" | "proxyjump" | "proxycommand" => {
                blocks.last_mut().unwrap().1.push((key, args.join(" ")));
            }
            _ => {}
        }
    }
    Ok(aliases
        .into_iter()
        .map(|alias| {
            let mut host = None;
            let mut user = None;
            let mut port = None;
            let mut direct_jump = false;
            let mut direct_command = false;
            for (names, directives) in &blocks {
                if !names
                    .iter()
                    .any(|name| name == "*" || name.eq_ignore_ascii_case(&alias))
                {
                    continue;
                }
                for (key, value) in directives {
                    match key.as_str() {
                        // The first ProxyJump wins, including an explicit
                        // "none" before Host * defaults. Never resolve mixed
                        // ProxyCommand/ProxyJump precedence as a direct route.
                        "proxyjump" if !direct_jump => {
                            if direct_command || !value.eq_ignore_ascii_case("none") {
                                return Row::skipped(alias, Issue::Route);
                            }
                            direct_jump = true;
                        }
                        "proxycommand" => {
                            if direct_jump || !value.eq_ignore_ascii_case("none") {
                                return Row::skipped(alias, Issue::Route);
                            }
                            direct_command = true;
                        }
                        "hostname" if host.is_none() => host = Some(value),
                        "user" if user.is_none() => user = Some(value),
                        "port" if port.is_none() => port = Some(value.parse().unwrap_or(0)),
                        _ => {}
                    }
                }
            }
            if !safe_name(&alias) || host.is_some_and(|h| h.len() > 512) {
                return Row::skipped(alias, Issue::Invalid);
            }
            let host = host.unwrap_or(&alias).replace("%h", &alias);
            Row::direct(
                alias,
                host,
                port.unwrap_or(22),
                user.cloned().unwrap_or_else(local_username),
            )
        })
        .collect())
}

fn putty_rows(bytes: &[u8], path: &Path) -> Result<Vec<Row>> {
    use putty::putty_value;
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        ensure!(bytes.len() % 2 == 0);
    }
    let text = Zeroizing::new(putty::decode_text(bytes, path)?);
    ensure!(!text.contains(['\u{fffd}', '\0']));
    let sessions = if path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("reg"))
    {
        putty::parse_reg_text(&text, true)?
    } else {
        let mut keys = HashSet::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (key, _) = line
                .split_once('=')
                .ok_or_else(|| anyhow::anyhow!("session"))?;
            ensure!(keys.insert(key.trim().to_ascii_lowercase()));
        }
        // An OpenSSH file written entirely with key=value separators
        // must not be mistaken for a PuTTY session with default routing.
        ensure!(![
            "host",
            "user",
            "port",
            "include",
            "match",
            "proxyjump",
            "proxycommand"
        ]
        .iter()
        .any(|key| keys.contains(*key)));
        let values = putty::parse_session_text(&text);
        ensure!(putty_value(&values, "HostName").is_some());
        vec![(
            putty::decode_session_name(path.file_name().unwrap().to_str().unwrap()),
            values,
        )]
    };
    ensure!(sessions.len() <= MAX);
    Ok(sessions
        .into_iter()
        .map(|(name, values)| {
            let get = |key| putty_value(&values, key);
            if name.eq_ignore_ascii_case("Default Settings")
                || !get("Protocol").unwrap_or("ssh").eq_ignore_ascii_case("ssh")
            {
                return Row::skipped(name, Issue::NotSsh);
            }
            // PuTTY writes a default ProxyHost even when ProxyMethod is zero.
            if get("ProxyMethod").map_or_else(
                || get("ProxyHost").is_some_and(|h| !h.is_empty()),
                |m| m != "0",
            ) || get("ProxyType").is_some_and(|m| m != "0")
            {
                return Row::skipped(name, Issue::Route);
            }
            let mut host = get("HostName").unwrap_or_default();
            let mut user = get("UserName").filter(|u| !u.is_empty());
            if user.is_none() {
                if let Some((u, h)) = host.split_once('@') {
                    host = h;
                    user = Some(u);
                }
            }
            Row::direct(
                name,
                host.to_owned(),
                get("PortNumber").unwrap_or("22").parse().unwrap_or(0),
                user.map(str::to_owned).unwrap_or_else(local_username),
            )
        })
        .collect())
}

fn tabby_route(value: &Value) -> bool {
    match value {
        Value::Mapping(map) => map.iter().any(|(key, value)| {
            let key = key.as_str().unwrap_or_default().to_ascii_lowercase();
            if key.contains("proxy") || key.contains("jump") || key == "<<" {
                !matches!(value, Value::Null | Value::Bool(false)) && value.as_str() != Some("")
            } else {
                tabby_route(value)
            }
        }),
        Value::Sequence(values) => values.iter().any(tabby_route),
        Value::Tagged(_) => true,
        _ => false,
    }
}

fn tabby_rows(text: &str) -> Result<Vec<Row>> {
    use tabby::{yaml_get, yaml_string, yaml_u16};
    let root: Value = serde_yaml::from_str(text)?;
    let profiles = yaml_get(&root, "profiles")
        .and_then(Value::as_sequence)
        .filter(|v| v.len() <= MAX)
        .ok_or_else(|| anyhow::anyhow!("profiles"))?;
    // Inherited routes cannot be resolved by a single-profile projection.
    let inherited_route = [
        "profileDefaults",
        "defaults",
        "groups",
        "ssh",
        "profileGroups",
    ]
    .iter()
    .any(|key| yaml_get(&root, key).is_some_and(tabby_route));
    let defaults = yaml_get(&root, "profileDefaults")
        .and_then(|defaults| yaml_get(defaults, "ssh"))
        .and_then(|ssh| yaml_get(ssh, "options"));
    Ok(profiles
        .iter()
        .map(|profile| {
            let options = yaml_get(profile, "options").unwrap_or(&Value::Null);
            let host = yaml_string(options, "host").unwrap_or_default();
            let name = yaml_string(profile, "name").unwrap_or_else(|| host.clone());
            if !yaml_string(profile, "type").is_some_and(|kind| kind.eq_ignore_ascii_case("ssh")) {
                return Row::skipped(name, Issue::NotSsh);
            }
            if inherited_route || tabby_route(profile) {
                return Row::skipped(name, Issue::Route);
            }
            // Resolve each field separately. Explicit but invalid data must
            // not silently fall through to a different login or port.
            let source = |key| {
                [Some(options), defaults]
                    .into_iter()
                    .flatten()
                    .find(|map| yaml_get(map, key).is_some())
            };
            let user = match source("user") {
                Some(map) => yaml_get(map, "user")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                None => local_username(),
            };
            let port = match source("port") {
                Some(map) => yaml_u16(map, "port").unwrap_or(0),
                None => 22,
            };
            Row::direct(name, host, port, user)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AddServerSpec, Backend};
    use std::fs;

    #[test]
    fn ssh_alias_boundaries_and_explicit_direct_exception() {
        let rows = ssh_rows(
            r#"Host "two words"
 User qa
Host = one two
 ProxyJump none
Host=other
Host "qa lab" escaped\ name
 HostName fixed.invalid
 ProxyJump NONE
Host *
 ProxyJump gateway
"#,
        )
        .unwrap();
        let names: Vec<_> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(
            names,
            ["two words", "one", "two", "other", "qa lab", "escaped name"]
        );
        assert_eq!(rows[0].issue, Some(Issue::Route));
        assert_eq!(rows[1].endpoint.as_ref().unwrap().host, "one");
        assert_eq!(rows[2].endpoint.as_ref().unwrap().host, "two");
        assert_eq!(rows[3].issue, Some(Issue::Route));
        assert_eq!(rows[4].endpoint.as_ref().unwrap().host, "fixed.invalid");
        let invalid = ssh_rows("Host \"two words\"\n User qa").unwrap();
        assert_eq!(invalid.len(), 1);
        assert_eq!(invalid[0].issue, Some(Issue::Invalid));
        for directives in [
            "ProxyJump gateway\n ProxyJump none",
            "ProxyJump none\n ProxyCommand ignored",
            "ProxyCommand none\n ProxyJump gateway",
            "ProxyCommand ignored\n ProxyJump none",
        ] {
            let rows = ssh_rows(&format!("Host mixed\n {directives}\n")).unwrap();
            assert_eq!(rows[0].issue, Some(Issue::Route));
        }
    }

    #[test]
    fn ipv6_identity_in_preview_existing_database_and_late_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let b = Backend::open_at(&tmp.path().join("db")).unwrap();
        let db = b.database();
        let file = tmp.path().join("config");
        fs::write(&file,"Host short\n HostName 2001:db8::1\nHost long\n HostName 2001:0db8:0:0:0:0:0:1\nHost diff\n HostName 2001:db8::1\n Port 2200\nHost *\n User qa\n").unwrap();
        let read = || FileReview::read(db, &file, Format::OpenSsh).unwrap();
        let preview = read();
        assert_eq!(preview.rows()[0].issue, None);
        assert_eq!(preview.rows()[1].issue, Some(Issue::Duplicate));
        assert_eq!(preview.rows()[2].issue, None);
        b.add_profile(AddServerSpec {
            name: "late".into(),
            host: "2001:0DB8:0:0:0:0:0:1".into(),
            port: 22,
            username: "qa".into(),
            auth_type: "password".into(),
            ..Default::default()
        })
        .unwrap();
        assert!(preview.apply(db, &[2, 0]).is_err());
        assert_eq!(b.profiles().unwrap().len(), 1);
        let next = read();
        assert_eq!(next.rows()[0].issue, Some(Issue::Duplicate));
        assert_eq!(next.rows()[1].issue, Some(Issue::Duplicate));
        assert_eq!(next.rows()[2].issue, None);
    }

    #[test]
    fn tabby_resolves_user_and_port_independently_without_invalid_fallback() {
        let rows = tabby_rows(
            r#"profileDefaults:
  ssh:
    options: {user: audit, port: 2244}
profiles:
  - {type: ssh, options: {host: a.invalid}}
  - {type: ssh, options: {host: b.invalid, port: 22}}
  - {type: ssh, options: {host: c.invalid, user: explicit}}
  - {type: ssh, options: {host: d.invalid, user: explicit, port: 2201}}
  - {type: ssh, options: {host: e.invalid, port: bad}}
  - {type: ssh, options: {host: f.invalid, user: null}}
"#,
        )
        .unwrap();
        for (row, expected) in rows.iter().zip([
            ("audit", 2244),
            ("audit", 22),
            ("explicit", 2244),
            ("explicit", 2201),
        ]) {
            let ep = row.endpoint.as_ref().unwrap();
            assert_eq!((ep.username.as_str(), ep.port), expected);
        }
        assert_eq!(rows[4].issue, Some(Issue::Invalid));
        assert_eq!(rows[5].issue, Some(Issue::Invalid));
        let bad=tabby_rows("profileDefaults: {ssh: {options: {user: qa, port: 99999}}}\nprofiles: [{type: ssh, options: {host: test.invalid}}]").unwrap();
        assert_eq!(bad[0].issue, Some(Issue::Invalid));
    }

    #[test]
    fn mid_batch_failure_leaves_no_profile_or_sync_entry_and_preserves_ciphertext() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("db");
        let b = Backend::open_at(&root).unwrap();
        b.add_profile(AddServerSpec {
            name: "old".into(),
            host: "old.invalid".into(),
            username: "fixture".into(),
            auth_type: "password".into(),
            credential: Some(" synthetic ".into()),
            port: 22,
            ..Default::default()
        })
        .unwrap();
        let inspect = rusqlite::Connection::open(root.join("vibeshell.db")).unwrap();
        let ciphertext = || {
            inspect
                .query_row(
                    "SELECT credential FROM server_credentials WHERE server_name='old'",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .unwrap()
        };
        let pending = || {
            inspect
                .query_row("SELECT count(*) FROM sync_outbox", [], |row| {
                    row.get::<_, usize>(0)
                })
                .unwrap()
        };
        let before = ciphertext();
        assert!(before.starts_with("enc:v1:"));
        let queued = pending();
        inspect
            .execute_batch(
                "CREATE TRIGGER deny_second BEFORE INSERT ON servers
            WHEN NEW.name='two' BEGIN SELECT RAISE(ABORT, 'fixture refusal'); END;",
            )
            .unwrap();
        let path = tmp.path().join("config");
        fs::write(&path, "Host one two OLD\n User fixture\n").unwrap();
        let file = FileReview::read(b.database(), &path, Format::OpenSsh).unwrap();
        assert_eq!(file.rows()[2].issue, Some(Issue::Duplicate));
        assert!(file.apply(b.database(), &[0, 1]).is_err());
        assert_eq!(b.profiles().unwrap().len(), 1);
        assert_eq!(pending(), queued);
        assert!(ciphertext() == before);
        file.apply(b.database(), &[0]).unwrap();
        assert_eq!(pending(), queued + 1);
        assert!(ciphertext() == before);
    }

    #[test]
    fn stale_selection_or_late_name_collision_rolls_back_the_entire_batch() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config");
        fs::write(&path, "Host one two\n User fixture\n Port 2200").unwrap();
        let b = Backend::open_at(&tmp.path().join("db")).unwrap();
        let db = b.database();
        let review = || FileReview::read(db, &path, Format::OpenSsh).unwrap();
        let original = review();
        assert!(original.apply(db, &[0, 0]).is_err());
        assert!(original.apply(db, &[2]).is_err());
        assert!(b.profiles().unwrap().is_empty());
        fs::rename(&path, tmp.path().join("old")).unwrap();
        fs::write(&path, "Host one two\n User fixture\n Port 2201").unwrap();
        assert_eq!(original.apply(db, &[0, 1]), Err(CHANGED));
        let fresh = review();
        db.credential_save("Two", "password", " disposable ", None, None)
            .unwrap();
        assert!(fresh.apply(db, &[0, 1]).is_err());
        assert!(b.profiles().unwrap().is_empty());
        assert_eq!(review().rows()[1].issue, Some(Issue::Duplicate));
        assert!(db.credential_get("Two").unwrap().unwrap().credential == " disposable ");
        b.add_profile(AddServerSpec {
            name: "new".into(),
            host: "ONE".into(),
            port: 2201,
            username: "fixture".into(),
            auth_type: "password".into(),
            ..Default::default()
        })
        .unwrap();
        assert!(fresh.apply(db, &[0]).is_err());
        assert_eq!(review().rows()[0].issue, Some(Issue::Duplicate));
    }

    #[test]
    fn one_file_only_and_no_route_downgrades() {
        let tmp = tempfile::tempdir().unwrap();
        let b = Backend::open_at(&tmp.path().join("db")).unwrap();
        let path = tmp.path().join("sample");
        let read = |format| FileReview::read(b.database(), &path, format);
        for directive in ["Include outside", "MATCH exec ignored", "Host *.invalid"] {
            fs::write(&path, format!("Host lab\n User fixture\n{directive}\n")).unwrap();
            assert_eq!(read(Format::OpenSsh).err(), Some(BAD_SCOPE));
        }
        fs::write(&path,"Host lab\n HostName=test.invalid\n User qa\n Port=8022\nHost hidden\n ProxyCommand echo ignored\nHost bad\n Port abc\nHost *\n Port 2200\n").unwrap();
        let list = read(Format::OpenSsh).unwrap();
        assert_eq!(list.rows()[0].endpoint.as_ref().unwrap().port, 8022);
        assert_eq!(list.rows()[1].issue, Some(Issue::Route));
        assert_eq!(list.rows()[2].issue, Some(Issue::Invalid));
        assert!(list.apply(b.database(), &[0, 1]).is_err());
        fs::write(&path, "HostName=fixture@host.invalid\nProxyMethod=3\n").unwrap();
        assert_eq!(
            read(Format::Putty).unwrap().rows()[0].issue,
            Some(Issue::Route)
        );
        fs::write(
            &path,
            "HostName=fixture@host.invalid\nProxyMethod=0\nPublicKeyFile=ignored.ppk\n",
        )
        .unwrap();
        let list = read(Format::Putty).unwrap();
        let target = list.rows()[0].endpoint.as_ref().unwrap();
        assert_eq!(target.username, "fixture");
        assert_eq!(target.host, "host.invalid");
        fs::write(&path,"profiles:\n  - type: ssh\n    options: {host: host.invalid, user: qa, jumpHost: gateway}\n  - type: ssh\n    options: {host: host.invalid, user: qa, port: 65536}\n").unwrap();
        let list = read(Format::Tabby).unwrap();
        assert_eq!(list.rows()[0].issue, Some(Issue::Route));
        assert_eq!(list.rows()[1].issue, Some(Issue::Invalid));
        fs::write(&path, "profileDefaults:\n  ssh:\n    options: {proxyCommand: ignored}\nprofiles:\n  - type: ssh\n    options: {host: host.invalid, user: qa}").unwrap();
        assert_eq!(
            read(Format::Tabby).unwrap().rows()[0].issue,
            Some(Issue::Route)
        );
        fs::write(&path, "Host=name\nHostName=host.invalid\nProxyJump=gate").unwrap();
        assert!(read(Format::Putty).is_err());
        fs::write(&path, vec![0; LIMIT as usize + 1]).unwrap();
        assert!(read(Format::Tabby).is_err());
        #[cfg(unix)]
        {
            fs::rename(&path, tmp.path().join("large")).unwrap();
            fs::write(tmp.path().join("target"), "Host extra\n").unwrap();
            std::os::unix::fs::symlink(tmp.path().join("target"), &path).unwrap();
            assert!(read(Format::OpenSsh).is_err());
        }
        assert!(b.profiles().unwrap().is_empty());
    }
}
