//! Read a user-selected, closed VibeShell desktop database. Do not call
//! Database::new_at here: even opening that store normally runs migrations and
//! accesses the original device key. There is deliberately no "discover" path.
mod cli_preview;
pub mod direct;
mod full;
mod selection;
pub use full::{BackupOptions, BackupReview, BackupSummary};
pub(crate) use selection::selected_dir;
pub use selection::StartupProfile;
mod groups;
pub use groups::GroupImport;
#[cfg(test)]
mod rollback_acceptance;
pub use cli_preview::ProfileExport;

use crate::{AddServerSpec, Backend};
use anyhow::{anyhow, ensure, Result};
use rusqlite::{config::DbConfig, Connection, OpenFlags};
use std::{collections::HashMap, fs, path::Path};

const MAX_ROWS: usize = 1000;
const BAD_SOURCE: &str =
    "Choose a closed VibeShell desktop database or an ordinary local copy, not a link. No data was imported.";

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Login {
    Password,
    Key,
    Teleport,
}

pub use crate::storage::database::ImportEndpoint as Endpoint;

/// Snapshot of exactly the non-secret fields the user will review.
/// No legacy IDs, file paths, commands, trust decisions or credentials.
#[derive(Clone)]
pub struct ProfileDraft {
    pub target: Endpoint,
    pub login: Login,
    pub group: Option<String>,
    pub tags: Vec<String>,
    pub jump: Option<Endpoint>,
    pub proxy: Option<String>,
}

pub struct ImportList {
    pub drafts: Vec<ProfileDraft>,
    pub skipped: usize,
}

// A Windows UNC URI is not supported by our bundled SQLite VFS. Reject
// explicit network and device prefixes before issuing even a metadata query.
// Drive syntax alone does not prove a drive is physically local.
fn ensure_local_snapshot(path: &Path) -> Result<()> {
    ensure!(path.is_absolute());
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        ensure!(matches!(
            path.components().next(),
            Some(Component::Prefix(p))
                if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        ));
    }
    Ok(())
}

pub(crate) fn check_snapshot(path: &Path) -> Result<fs::Metadata> {
    ensure_local_snapshot(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_file() && (100..=512 * 1024 * 1024).contains(&meta.len()));
    // A second hard-linked name can hide the original database's WAL or
    // rollback journal, invalidating the immutable-snapshot assumption.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.nlink() == 1);
    }
    #[cfg(windows)]
    ensure!(crate::backend::windows_single_link(path)?);
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        ensure!(matches!(
            fs::symlink_metadata(&sidecar),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        ));
    }
    Ok(meta)
}

/// No URI options are taken from the selected filename. Immutable read-only
/// mode prevents SQLite from creating WAL/SHM files beside the original.
pub(crate) fn open_projected_snapshot(path: &Path, tables: &[&str]) -> Result<Connection> {
    #[cfg(unix)]
    let path = &path.canonicalize()?;
    let mut url = reqwest::Url::from_file_path(path).map_err(|_| anyhow!("invalid path"))?;
    url.set_query(Some("mode=ro&immutable=1"));
    let conn = Connection::open_with_flags(
        url.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    ensure!(conn.is_readonly(rusqlite::MAIN_DB)?);
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
    conn.execute_batch("PRAGMA query_only=ON; PRAGMA temp_store=MEMORY;")?;
    // Never let a view or generated column redirect our allowlisted projection.
    for table in tables {
        let ordinary: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_list
             WHERE schema='main' AND name=?1 AND type='table')
             AND NOT EXISTS(SELECT 1 FROM pragma_table_xinfo(?1) WHERE hidden != 0)",
            [table],
            |r| r.get(0),
        )?;
        ensure!(ordinary);
    }
    Ok(conn)
}

fn displayable(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value.trim() == value
        && !value.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        })
}

struct Row {
    draft: ProfileDraft,
    via: Option<String>,
}

fn parse_row(row: &rusqlite::Row<'_>, groups: &HashMap<String, String>) -> Result<Row> {
    // Check sizes before cloning cell values. In particular a stale or
    // malformed jump reference must not retain an arbitrarily large string.
    for i in [1, 2, 4, 5, 6, 7, 8, 9, 10] {
        match row.get_ref(i)? {
            rusqlite::types::ValueRef::Null => (),
            rusqlite::types::ValueRef::Text(bytes)
                if bytes.len() <= (if i == 7 { 8192 } else { 512 }) =>
            {
                ()
            }
            _ => anyhow::bail!("invalid profile field"),
        }
    }
    let target = Endpoint {
        name: row.get(1)?,
        host: row.get(2)?,
        port: row.get(3)?,
        username: row.get(4)?,
    };
    ensure!(
        displayable(&target.name) && displayable(&target.host) && displayable(&target.username)
    );
    ensure!(target.port != 0);
    let group = row
        .get::<_, Option<String>>(6)?
        .map(|id| {
            groups
                .get(&id)
                .filter(|s| displayable(s))
                .cloned()
                .ok_or_else(|| anyhow!("unknown group"))
        })
        .transpose()?;
    let tags_json: String = row.get(7)?;
    let tags: Vec<String> = serde_json::from_str(&tags_json)?;
    ensure!(tags.len() <= 128 && tags.iter().all(|tag| displayable(tag)));
    let via: Option<String> = row.get(8)?;
    ensure!(via.as_deref().is_none_or(displayable));
    let proxy: Option<String> = row.get(10)?;
    let login = match row.get::<_, String>(9)?.as_str() {
        "ssh" if proxy.is_none() => match row.get::<_, String>(5)?.as_str() {
            "password" => Login::Password,
            "key" | "key_with_passphrase" => Login::Key,
            _ => anyhow::bail!("unknown authentication type"),
        },
        "teleport" if via.is_none() && target.port == 22 => {
            let p = proxy
                .as_deref()
                .filter(|s| displayable(s))
                .ok_or_else(|| anyhow!("invalid proxy"))?;
            crate::teleport::TeleportTarget::new(p, &target.username, &target.host)?;
            Login::Teleport
        }
        _ => anyhow::bail!("unknown transport"),
    };
    Ok(Row {
        draft: ProfileDraft {
            target,
            login,
            group,
            tags,
            jump: None,
            proxy,
        },
        via,
    })
}

impl ImportList {
    pub fn read(path: &Path) -> Result<Self, String> {
        Self::scan(path).map_err(|_| BAD_SOURCE.to_string())
    }

    fn scan(path: &Path) -> Result<Self> {
        let before = check_snapshot(path)?;
        let conn = open_projected_snapshot(path, &["servers", "groups"])?;
        let mut groups = HashMap::new();
        let mut stmt = conn.prepare("SELECT id,name FROM main.groups LIMIT ?1")?;
        let mut rows = stmt.query([MAX_ROWS + 1])?;
        while let Some(row) = rows.next()? {
            let id = row.get_ref(0)?.as_str()?;
            let name = row.get_ref(1)?.as_str()?;
            ensure!(groups.len() < MAX_ROWS && displayable(id) && name.len() <= 512);
            let (id, name) = (id.to_owned(), name.to_owned());
            ensure!(groups.insert(id, name).is_none());
        }
        let mut source = HashMap::new();
        let mut stmt = conn.prepare(
            "SELECT id,name,host,port,username,auth_type,group_id,tags,jump_host_id,connection_kind,teleport_proxy
             FROM main.servers LIMIT ?1",
        )?;
        let mut rows = stmt.query([MAX_ROWS + 1])?;
        while let Some(row) = rows.next()? {
            let id = row.get_ref(0)?.as_str()?;
            ensure!(source.len() < MAX_ROWS && displayable(id));
            ensure!(source
                .insert(id.to_owned(), parse_row(row, &groups).ok())
                .is_none());
        }
        let after = check_snapshot(path)?;
        ensure!(before.len() == after.len() && before.modified()? == after.modified()?);
        let mut drafts = Vec::new();
        for row in source.values().flatten() {
            let mut draft = row.draft.clone();
            if let Some(id) = &row.via {
                // A dangling or multi-hop route must never silently become direct.
                let Some(Some(jump)) = source.get(id) else {
                    continue;
                };
                if jump.via.is_some() || jump.draft.login == Login::Teleport {
                    continue;
                }
                draft.jump = Some(jump.draft.target.clone());
            }
            drafts.push(draft);
        }
        drafts.sort_by(|a, b| {
            (a.jump.is_some(), &a.target.name).cmp(&(b.jump.is_some(), &b.target.name))
        });
        Ok(Self {
            skipped: source.len() - drafts.len(),
            drafts,
        })
    }
}

impl ProfileDraft {
    /// Rebuild the destination from the reviewed snapshot, never a source path.
    /// Only fresh, user-supplied material can enter the normal encrypted save.
    pub fn save(
        &self,
        backend: &Backend,
        name: String,
        credential: Option<String>,
        passphrase: Option<String>,
        key_path: Option<String>,
    ) -> Result<(), String> {
        let mut spec = AddServerSpec {
            name,
            host: self.target.host.clone(),
            port: self.target.port,
            username: self.target.username.clone(),
            tags: self.tags.clone(),
            group_name: self.group.clone(),
            auth_type: "password".into(),
            ..Default::default()
        };
        match self.login {
            Login::Teleport => {
                spec.connection_kind = Some("teleport".into());
                spec.teleport_proxy = self.proxy.clone();
            }
            Login::Password | Login::Key => {
                spec.credential = Some(
                    credential
                        .filter(|s| !s.is_empty())
                        .ok_or("Enter new credentials.")?,
                );
                if self.login == Login::Key {
                    spec.auth_type = "key_with_passphrase".into();
                    spec.key_path = key_path;
                    spec.passphrase = passphrase;
                }
            }
        }
        let jump = self.review_destination_jump(backend)?;
        spec.jump_host_id = jump.as_ref().map(|server| server.id.clone());
        crate::services::server::add_server_spec_reviewed_jump(
            backend.database(),
            spec,
            jump.as_ref(),
        )
        .map(|_| ())
    }

    fn review_destination_jump(
        &self,
        backend: &Backend,
    ) -> Result<Option<crate::storage::Server>, String> {
        let Some(jump) = &self.jump else {
            return Ok(None);
        };
        backend
            .database()
            .server_get_by_name(&jump.name)
            .map_err(|_| "Could not verify the jump host.".to_owned())?
            .filter(|server| {
                server.connection_kind == crate::storage::ConnectionKind::Ssh
                    && server.teleport_proxy.is_none()
                    && server.jump_host_id.is_none()
                    && server.post_login_command.is_none()
                    && !server.agent_forwarding
                    && server.name == jump.name
                    && server.host == jump.host
                    && server.port == jump.port
                    && server.username == jump.username
            })
            .map(Some)
            .ok_or_else(|| {
                "First save a matching direct SSH jump host with its original name and address, without automatic actions.".to_owned()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str) -> AddServerSpec {
        AddServerSpec {
            name: name.into(),
            host: format!("{name}.invalid"),
            username: "tester".into(),
            port: 2222,
            auth_type: "password".into(),
            group_name: Some("开发".into()),
            tags: vec!["one,two".into(), "test".into()],
            credential: Some("old-fixture-token".into()),
            agent_forwarding: true,
            post_login_command: Some("never-migrate".into()),
            ..Default::default()
        }
    }

    #[test]
    fn immutable_projection_keeps_source_pristine_and_requires_new_secrets() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("原来 #1 %20");
        let db = src.join("vibeshell.db");
        let source = Backend::open_at(&src).unwrap();
        let original = source.add_profile(spec("primary")).unwrap();
        drop(source);
        // A legacy credential cannot be decrypted here: no source key lookup,
        // migration or full-table credential read may be required.
        Connection::open(&db)
            .unwrap()
            .execute(
                "UPDATE server_credentials SET credential='enc:v1:invalid'",
                [],
            )
            .unwrap();
        let before = fs::read(&db).unwrap();
        let before_entries = fs::read_dir(&src).unwrap().count();
        let list = ImportList::scan(&db).unwrap();
        assert_eq!(list.skipped, 0);
        assert_eq!(list.drafts.len(), 1);
        let draft = &list.drafts[0];
        assert_eq!(draft.group.as_deref(), Some("开发"));
        assert_eq!(draft.tags, ["one,two", "test"]);
        assert!(draft.login == Login::Password);
        let dest = Backend::open_at(&root.path().join("new")).unwrap();
        let save = |secret| draft.save(&dest, "primary".into(), secret, None, None);
        assert!(save(None).is_err());
        assert!(dest.profiles().unwrap().is_empty());
        save(Some("  new-fixture-password  ".into())).unwrap();
        assert!(save(Some("other".into())).is_err());
        let host = dest
            .database()
            .server_get_by_name("primary")
            .unwrap()
            .unwrap();
        assert_ne!(host.id, original.id);
        assert_eq!(host.host, original.host);
        assert_eq!(host.port, original.port);
        assert_eq!(host.username, original.username);
        assert_eq!(host.tags, draft.tags);
        assert!(!host.agent_forwarding && host.post_login_command.is_none());
        assert!(dest
            .database()
            .group_list()
            .unwrap()
            .iter()
            .any(|g| Some(&g.id) == host.group_id.as_ref() && g.name == "开发"));
        let secret = dest
            .database()
            .credential_get("primary")
            .unwrap()
            .unwrap()
            .credential;
        assert!(secret == "  new-fixture-password  ");
        let db_bytes = fs::read(root.path().join("new/vibeshell.db")).unwrap();
        assert!(!db_bytes
            .windows(secret.len())
            .any(|w| w == secret.as_bytes()));
        assert!(before == fs::read(&db).unwrap());
        assert_eq!(before_entries, fs::read_dir(&src).unwrap().count());
    }

    #[test]
    fn jump_binds_by_verified_endpoint_not_legacy_id_or_name_alone() {
        let root = tempfile::tempdir().unwrap();
        let source = Backend::open_at(&root.path().join("source")).unwrap();
        let original = source.add_profile(spec("proxy")).unwrap();
        let mut target = spec("target");
        target.jump_host_id = Some(original.id.clone());
        source.add_profile(target).unwrap();
        drop(source);
        let list = ImportList::read(&root.path().join("source/vibeshell.db")).unwrap();
        assert_eq!(list.drafts.len(), 2);
        let proxy = &list.drafts[0];
        let target = &list.drafts[1];
        assert_eq!(target.jump.as_ref().unwrap().name, "proxy");
        let dest = Backend::open_at(&root.path().join("dest")).unwrap();
        let save = |b: &Backend| target.save(b, "target".into(), Some("new".into()), None, None);
        assert!(save(&dest).is_err());
        let other = Backend::open_at(&root.path().join("other")).unwrap();
        let mut wrong = spec("proxy");
        wrong.port = 22;
        other.add_profile(wrong).unwrap();
        assert!(save(&other).is_err());
        assert_eq!(other.profiles().unwrap().len(), 1);
        proxy
            .save(&dest, "proxy".into(), Some("new".into()), None, None)
            .unwrap();
        save(&dest).unwrap();
        let jump = dest
            .database()
            .server_get_by_name("proxy")
            .unwrap()
            .unwrap();
        let imported = dest
            .database()
            .server_get_by_name("target")
            .unwrap()
            .unwrap();
        assert_ne!(jump.id, original.id);
        assert_eq!(imported.jump_host_id, Some(jump.id));
    }

    #[test]
    fn imported_jump_stays_bound_to_the_reviewed_destination_row_through_insert() {
        let root = tempfile::tempdir().unwrap();
        let dest = Backend::open_at(root.path()).unwrap();
        let other = Backend::open_at(root.path()).unwrap();
        let mut jump = spec("Jump");
        jump.group_name = None;
        jump.post_login_command = None;
        jump.agent_forwarding = false;
        let saved = dest.add_profile(jump.clone()).unwrap();
        let mut dependent = spec("Dependent");
        dependent.jump_host_id = Some(saved.id.clone());
        dependent.group_name = Some("Only created on success".into());
        dependent.agent_forwarding = false;
        dependent.post_login_command = None;
        let endpoint = |s: &AddServerSpec| Endpoint {
            name: s.name.clone(),
            host: s.host.clone(),
            port: s.port,
            username: s.username.clone(),
        };
        let draft = ProfileDraft {
            target: endpoint(&dependent),
            login: Login::Password,
            group: dependent.group_name.clone(),
            tags: vec![],
            jump: Some(endpoint(&jump)),
            proxy: None,
        };
        let frozen = draft.review_destination_jump(&dest).unwrap().unwrap();
        let change = |next| other.update_profile(other.edit_profile(&saved.id).unwrap(), next);
        let insert = || {
            crate::services::server::add_server_spec_reviewed_jump(
                dest.database(),
                dependent.clone(),
                Some(&frozen),
            )
        };
        // The separate SQLite writer commits exactly in the former window
        // between resolution and insertion; not a probabilistic thread race.
        let mut changed = jump.clone();
        changed.host = "different.invalid".into();
        change(changed).unwrap();
        assert!(insert().is_err());
        let mut hidden = jump.clone();
        hidden.post_login_command = Some("unexpected-fixture".into());
        hidden.agent_forwarding = true;
        change(hidden).unwrap();
        assert!(draft.review_destination_jump(&dest).is_err());
        assert!(insert().is_err());
        change(jump).unwrap();
        // Even a restored tuple is stale until explicitly resolved again.
        assert!(insert().is_err());
        assert!(dest
            .database()
            .server_get_by_name("Dependent")
            .unwrap()
            .is_none());
        assert!(dest
            .database()
            .credential_get("Dependent")
            .unwrap()
            .is_none());
        assert!(dest.database().group_list().unwrap().is_empty());
        assert!(dest.trusted_hosts().unwrap().is_empty());
        draft
            .save(
                &dest,
                "Dependent".into(),
                Some("fixture-new".into()),
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            dest.database()
                .server_get_by_name("Dependent")
                .unwrap()
                .unwrap()
                .jump_host_id,
            Some(saved.id)
        );
    }

    #[test]
    fn malformed_routes_and_misleading_labels_are_skipped_without_downgrade() {
        let root = tempfile::tempdir().unwrap();
        let source = Backend::open_at(root.path()).unwrap();
        for name in ["missing", "cycle", "hidden", "invalid", "key", "teleport"] {
            let mut spec = spec(name);
            if name == "key" {
                spec.auth_type = "key".into();
                spec.credential = None;
            }
            if name == "teleport" {
                spec.port = 22;
                spec.connection_kind = Some("teleport".into());
                spec.teleport_proxy = Some("proxy.invalid:443".into());
                spec.credential = None;
                spec.agent_forwarding = false;
            }
            source.add_profile(spec).unwrap();
        }
        drop(source);
        let db = root.path().join("vibeshell.db");
        Connection::open(&db)
            .unwrap()
            .execute_batch(
                "UPDATE servers SET jump_host_id='not-found' WHERE name='missing';
             UPDATE servers SET jump_host_id=id WHERE name='cycle';
             UPDATE servers SET host=char(8238)||host WHERE name='hidden';
             UPDATE servers SET port=65536 WHERE name='invalid';",
            )
            .unwrap();
        let list = ImportList::read(&db).unwrap();
        assert_eq!(list.skipped, 4);
        assert_eq!(list.drafts.len(), 2);
        assert!(list.drafts[0].login == Login::Key);
        assert!(list.drafts[1].login == Login::Teleport);
        let dest = Backend::open_at(&root.path().join("dest")).unwrap();
        use russh::keys::ssh_key::{private::Ed25519Keypair, LineEnding};
        let private: russh::keys::PrivateKey = Ed25519Keypair::from_seed(&rand::random()).into();
        let fresh = private.to_openssh(LineEnding::LF).unwrap().to_string();
        assert!(list.drafts[0]
            .save(&dest, "key".into(), Some("invalid".into()), None, None)
            .is_err());
        list.drafts[0]
            .save(
                &dest,
                "key".into(),
                Some(fresh.clone()),
                None,
                Some("selected.key".into()),
            )
            .unwrap();
        let saved = dest.database().credential_get("key").unwrap().unwrap();
        assert!(saved.credential == fresh && saved.key_path.as_deref() == Some("selected.key"));
        list.drafts[1]
            .save(&dest, "portal".into(), None, None, None)
            .unwrap();
        let portal = dest
            .database()
            .server_get_by_name("portal")
            .unwrap()
            .unwrap();
        assert!(portal.is_teleport());
        assert_eq!(portal.teleport_proxy.as_deref(), Some("proxy.invalid:443"));
        assert!(dest.database().credential_get("portal").unwrap().is_none());
    }

    #[cfg(windows)]
    #[test]
    fn windows_snapshot_prefix_check_is_lexical_only() {
        for path in [
            r"\\server\share\closed.db",
            r"\\?\UNC\server\share\closed.db",
            r"\\.\pipe\not-a-file",
            r"C:relative.db",
        ] {
            assert!(ensure_local_snapshot(Path::new(path)).is_err());
        }
        for path in [r"C:\旧版 #1%20\closed.db", r"\\?\C:\旧版 #1%20\closed.db"] {
            assert!(ensure_local_snapshot(Path::new(path)).is_ok());
        }
    }

    #[test]
    fn closed_snapshot_and_writable_preview_refuse_a_second_database_link() {
        let parent = tempfile::tempdir().unwrap();
        let source = parent.path().join("旧版 #1%20");
        let preview = parent.path().join("gpui");
        drop(Backend::open_at(&source).unwrap());
        let original = source.join("vibeshell.db");
        let before = fs::read(&original).unwrap();
        fs::create_dir(&preview).unwrap();
        let alias = preview.join("vibeshell.db");
        fs::hard_link(&original, &alias).unwrap();
        assert!(ImportList::read(&alias).is_err());
        assert!(ImportList::read(&original).is_err());
        assert!(Backend::open_at(&preview).is_err());
        assert_eq!(fs::read_dir(&preview).unwrap().count(), 1);
        fs::remove_file(&alias).unwrap();
        assert!(ImportList::read(&original).is_ok());
        assert_eq!(fs::read(&original).unwrap(), before);
    }

    #[test]
    fn reject_sidecars_missing_file_redirected_query_and_oversize_lists() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("vibeshell.db");
        assert!(ImportList::read(&db).is_err() && !db.exists());
        drop(Backend::open_at(root.path()).unwrap());
        let sidecar = root.path().join("vibeshell.db-wal");
        fs::write(&sidecar, b"fixture").unwrap();
        assert!(ImportList::read(&db).is_err());
        assert!(fs::read(&sidecar).unwrap() == b"fixture");
        fs::remove_file(sidecar).unwrap();
        Connection::open(&db)
            .unwrap()
            .execute_batch(
                "WITH RECURSIVE x(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM x WHERE i<1001)
             INSERT INTO groups(id,name) SELECT 'id'||i,'name'||i FROM x;",
            )
            .unwrap();
        assert!(ImportList::read(&db).is_err());
        Connection::open(&db)
            .unwrap()
            .execute_batch(
                "DELETE FROM groups; ALTER TABLE servers RENAME TO originals;
             CREATE VIEW servers AS SELECT * FROM originals;",
            )
            .unwrap();
        assert!(ImportList::read(&db).is_err());
    }
}
