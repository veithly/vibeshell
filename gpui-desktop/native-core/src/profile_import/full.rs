//! Copy a trusted, explicitly chosen *offline* Tauri backup into a new GPUI
//! profile. Only data rows cross the boundary, never source SQL or device keys.
use super::{
    check_snapshot, displayable, ensure_local_snapshot, open_projected_snapshot, parse_row,
    selection, StartupProfile,
};
use crate::{
    backend::check_preview_entry,
    legacy_recordings::{outside_profiles, stamp, Directory, Stamp},
    mcp::{guard::GUARD_CONFIG_KEY, server::AgentActivityEvent, GuardConfig},
    network::{ProxySettings, ProxySettingsInput},
    services,
    ssh::StoredFingerprint,
    storage::Crypto,
    ui_preferences_import::TauriUiPreferences,
    Backend, Database,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params_from_iter, types::Value, Connection, OptionalExtension};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;
use zeroize::Zeroizing;

const DB: &str = "vibeshell.db";
const TRUST: &str = "ssh_fingerprints.json";
const PROXY: &str = "outbound_proxy_v1";
const TABLES: &[&str] = &[
    "servers",
    "groups",
    "server_credentials",
    "command_snippets",
    "tunnel_configs",
    "plugin_installations",
    "command_history",
    "database_connections",
    "agent_activity",
    "settings",
    "credentials",
    "recordings",
];
const BAD: &str = "Choose a closed VibeShell 1.2.5 backup with Desktop/vibeshell.db and Project/ on local storage. Check the database, host keys and links.";
const CHANGED: &str = "The backup changed. Close the original app and select a fresh copy.";
const KEYS: &str = "Cannot unlock the backup. Check Project/ssh_credentials.key and .salt, and dbconn.key and .salt for saved database passwords.";
const LOGS: &str = "Recordings are missing, incomplete or ambiguous. Restore Project/recordings or import without logs.";
const INVALID: &str =
    "The backup contains incompatible or damaged records. No profile was activated.";

#[derive(Default, Clone, Copy)]
pub struct BackupOptions {
    pub logs: bool,
    pub key_paths: bool,
    pub external_grants: bool,
    pub name_only_logins: bool,
}

#[derive(Clone, Copy)]
struct LoginReview {
    by_name: bool,
    path_only: bool,
}
impl LoginReview {
    fn included(self, options: BackupOptions) -> bool {
        (!self.by_name || options.name_only_logins) && (!self.path_only || options.key_paths)
    }
}

pub struct BackupSummary {
    pub servers: usize,
    pub groups: usize,
    pub trust: usize,
    pub credentials: usize,
    pub databases: usize,
    pub snippets: usize,
    pub plugins: usize,
    pub tunnels: usize,
    pub commands: usize,
    pub activity: usize,
    pub recordings: usize,
    pub proxy: bool,
    pub preferences: bool,
    pub unlinked: usize,
    logins: HashMap<String, LoginReview>,
    pub hosts: Vec<String>,
    pub trusted_hosts: Vec<String>,
    pub name_only: Vec<String>,
    pub key_paths: Vec<String>,
    pub external_plugins: Vec<String>,
    pub login_commands: Vec<String>,
    pub forwarding: Vec<String>,
}

impl BackupSummary {
    pub fn included_logins(&self, options: BackupOptions) -> usize {
        self.logins
            .values()
            .filter(|item| item.included(options))
            .count()
    }
}

pub struct BackupReview {
    pub summary: BackupSummary,
    root: PathBuf,
    home: PathBuf,
    origin: Stamp,
    desktop: Stamp,
    project: Stamp,
    database: Stamp,
    // Hold the reviewed source independently of the picker path. The private
    // temporary DB is never initialized as an application profile.
    copy: tempfile::TempDir,
    trust: Vec<u8>,
}

fn entry(dir: &Directory, name: &str, limit: u64) -> Result<Zeroizing<Vec<u8>>> {
    let file = dir.file(name)?;
    let before = stamp(&file, false)?;
    let len = file.metadata()?.len();
    ensure!(len <= limit);
    let mut data = Zeroizing::new(Vec::new());
    (&file).take(limit + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 == len && stamp(&file, false)? == before);
    Ok(data)
}

fn trust_list(dir: &Directory) -> Result<(Vec<u8>, Vec<String>)> {
    if !dir.names(&mut 4096)?.iter().any(|s| s == TRUST) {
        return Ok((vec![], vec![]));
    }
    let data = entry(dir, TRUST, 8 * 1024 * 1024)?;
    let items: HashMap<String, StoredFingerprint> = serde_json::from_slice(&data)?;
    let mut ids = HashSet::new();
    for (key, v) in &items {
        ensure!(
            ids.insert(&v.id)
                && displayable(&v.id)
                && displayable(&v.host)
                && v.port != 0
                && displayable(&v.fingerprint)
                && displayable(&v.algorithm)
        );
        ensure!(key == &format!("{}:{}", v.host.to_lowercase(), v.port));
    }
    let mut hosts = items
        .iter()
        .map(|(k, v)| format!("{k} · {} · {}", v.algorithm, v.fingerprint))
        .collect::<Vec<_>>();
    hosts.sort();
    Ok((serde_json::to_vec(&items)?, hosts))
}

fn has_setting(db: &Connection, key: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.settings WHERE key=?1)",
        [key],
        |r| r.get(0),
    )?)
}

// Full-profile migrations preserve IDs, unlike individual imports. Validate
// parent chains in linear time instead of applying the 128-row picker limit.
fn validate_routes(db: &Connection) -> Result<()> {
    let mut groups = HashMap::new();
    let mut parents = HashMap::new();
    let mut query = db.prepare("SELECT id,name,parent_id,color FROM main.groups")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let name: String = row.get(1)?;
        ensure!(groups.len() < 50_000 && displayable(&id) && displayable(&name));
        ensure!(crate::storage::valid_group_import_color(
            row.get_ref(3)?.as_str()?
        ));
        ensure!(groups.insert(id.clone(), name).is_none());
        parents.insert(id, row.get::<_, Option<String>>(2)?);
    }
    let mut checked = HashSet::new();
    for id in parents.keys() {
        let mut chain = HashSet::new();
        let mut at = Some(id);
        while let Some(current) = at {
            if checked.contains(current) {
                break;
            }
            ensure!(chain.insert(current));
            at = parents.get(current).context("group parent")?.as_ref();
        }
        checked.extend(chain);
    }
    let mut query=db.prepare("SELECT id,name,host,port,username,auth_type,group_id,tags,jump_host_id,connection_kind,teleport_proxy FROM main.servers")?;
    let mut rows = query.query([])?;
    let mut jumps = HashSet::new();
    let mut direct = HashSet::new();
    while let Some(row) = rows.next()? {
        let id = row.get::<_, String>(0)?;
        ensure!(displayable(&id));
        let route = parse_row(row, &groups)?;
        if let Some(jump) = route.via {
            jumps.insert(jump);
        } else if route.draft.login != super::Login::Teleport {
            direct.insert(id);
        }
    }
    ensure!(jumps.is_subset(&direct));
    Ok(())
}

// Tauri may leave credentials after a sync deletion. A matching name alone
// is not proof that a later server with that name is the intended recipient.
fn logins(db: &Connection) -> Result<(HashSet<String>, HashSet<String>)> {
    let mut matched = HashSet::new();
    let mut by_name = HashSet::new();
    let mut query=db.prepare("SELECT c.id,s.credential_id FROM main.server_credentials c
        JOIN main.servers s ON c.server_name=s.name AND s.connection_kind='ssh'
        WHERE (s.auth_type=c.auth_type OR (s.auth_type IN ('key','key_with_passphrase') AND c.auth_type IN ('key','key_with_passphrase')))
        AND (s.credential_id IS NULL OR s.credential_id=c.id)")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let id = row.get::<_, String>(0)?;
        if row.get::<_, Option<String>>(1)?.is_none() {
            by_name.insert(id.clone());
        }
        ensure!(matched.insert(id));
    }
    Ok((matched, by_name))
}

fn summary(db: &Connection, trusted_hosts: Vec<String>) -> Result<BackupSummary> {
    let count = |table: &'static str| -> Result<usize> {
        let n: usize = db.query_row(&format!("SELECT count(*) FROM main.{table}"), [], |r| {
            r.get(0)
        })?;
        ensure!(n <= 1_000_000);
        Ok(n)
    };
    ensure!(
        count("credentials")? == 0,
        "Unsupported legacy credential storage"
    );
    let mut summary = BackupSummary {
        servers: count("servers")?,
        groups: count("groups")?,
        trust: trusted_hosts.len(),
        hosts: vec![],
        trusted_hosts,
        credentials: count("server_credentials")?,
        databases: count("database_connections")?,
        snippets: count("command_snippets")?,
        plugins: count("plugin_installations")?,
        tunnels: count("tunnel_configs")?,
        commands: count("command_history")?,
        activity: count("agent_activity")?,
        recordings: count("recordings")?,
        proxy: has_setting(db, PROXY)?,
        preferences: has_setting(db, "app_settings")?,
        unlinked: 0,
        logins: HashMap::new(),
        name_only: vec![],
        key_paths: vec![],
        external_plugins: vec![],
        login_commands: vec![],
        forwarding: vec![],
    };
    ensure!(summary.servers <= 50_000 && summary.groups <= 50_000 && summary.credentials <= 50_000);
    let (matched, by_name) = logins(db)?;
    summary.unlinked = summary
        .credentials
        .checked_sub(matched.len())
        .context("login count")?;
    summary.credentials = matched.len();
    let mut query=db.prepare("SELECT s.name,s.host,s.port,s.username,s.post_login_command IS NOT NULL,s.agent_forwarding,c.id,c.auth_type IN ('key','key_with_passphrase') AND c.credential='',c.key_path,c.auth_type FROM main.servers s LEFT JOIN main.server_credentials c ON c.server_name=s.name ORDER BY s.name")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let label = format!(
            "{} · {}@{}:{}",
            row.get_ref(0)?.as_str()?,
            row.get_ref(3)?.as_str()?,
            row.get_ref(1)?.as_str()?,
            row.get::<_, u16>(2)?
        );
        summary.hosts.push(label.clone());
        if row.get::<_, bool>(4)? {
            summary.login_commands.push(label.clone());
        }
        if row.get::<_, bool>(5)? {
            summary.forwarding.push(label.clone());
        }
        let Some(id) = row.get::<_, Option<String>>(6)? else {
            continue;
        };
        if !matched.contains(&id) {
            continue;
        }
        let review = LoginReview {
            by_name: by_name.contains(&id),
            path_only: row.get(7)?,
        };
        if review.by_name {
            summary.name_only.push(label.clone());
        }
        let path = row.get::<_, Option<String>>(8)?.filter(|s| !s.is_empty());
        ensure!(!review.path_only || path.is_some());
        let key = matches!(row.get_ref(9)?.as_str()?, "key" | "key_with_passphrase");
        if let Some(path) = path.filter(|_| key) {
            ensure!(path.len() <= 4096);
            let also = if review.by_name {
                " · also requires name match approval"
            } else {
                ""
            };
            summary.key_paths.push(format!("{label} · {path}{also}"));
        }
        ensure!(summary.logins.insert(id, review).is_none());
    }
    let mut query=db.prepare("SELECT plugin_id,granted_permissions_json FROM main.plugin_installations WHERE source='external' AND (enabled=1 OR granted_permissions_json!='[]') ORDER BY plugin_id")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let name = row.get_ref(0)?.as_str()?;
        let grants = row.get_ref(1)?.as_str()?;
        ensure!(displayable(name) && grants.len() <= 4096);
        summary.external_plugins.push(format!("{name} · {grants}"));
    }
    ensure!(summary.logins.len() == summary.credentials);
    Ok(summary)
}

impl Backend {
    /// This first step reads metadata and trust decisions, not key material.
    pub fn review_backup(&self, root: &Path) -> Result<BackupReview, String> {
        BackupReview::inspect(root, &self.home_root).map_err(|_| BAD.to_owned())
    }
}

impl BackupReview {
    pub fn source(&self) -> &Path {
        &self.root
    }

    fn inspect(root: &Path, home: &Path) -> Result<Self> {
        ensure_local_snapshot(root)?;
        let base = directories::BaseDirs::new().context("base")?;
        let historic =
            directories::ProjectDirs::from("com", "vibeshell", "VibeShell").context("project")?;
        let backup = Directory::root(root)?;
        let origin = backup.stamp()?;
        outside_profiles(
            root,
            &[
                crate::platform::default_app_data_dir()?,
                historic.data_dir().into(),
                base.data_dir().join("com.vibeshell.gpui"),
                home.to_owned(),
            ],
        )?;
        let desktop = backup.child("Desktop")?;
        let project = backup.child("Project")?;
        let file = desktop.file(DB)?;
        let database = stamp(&file, false)?;
        let path = root.join("Desktop").join(DB);
        let len = check_snapshot(&path)?.len();
        let copy = private_dir(home, ".offline-review-")?;
        let closed = copy.path().join(DB);
        let mut output = private_file(&closed)?;
        ensure!(io::copy(&mut (&file).take(len + 1), &mut output)? == len);
        drop(output);
        ensure!(stamp(&file, false)? == database);
        let (trust, n) = trust_list(&desktop)?;
        let db = open_projected_snapshot(&closed, TABLES)?;
        let summary = summary(&db, n)?;
        validate_routes(&db)?;
        let result = Self {
            root: root.to_owned(),
            home: home.to_owned(),
            origin,
            desktop: desktop.stamp()?,
            project: project.stamp()?,
            database,
            copy,
            trust,
            summary,
        };
        result.check()?;
        Ok(result)
    }

    fn check(&self) -> Result<(Directory, Directory)> {
        let root = Directory::root(&self.root)?;
        ensure!(root.stamp()? == self.origin);
        let desktop = root.child("Desktop")?;
        let project = root.child("Project")?;
        ensure!(desktop.stamp()? == self.desktop && project.stamp()? == self.project);
        check_snapshot(&self.root.join("Desktop").join(DB))?;
        ensure!(stamp(&desktop.file(DB)?, false)? == self.database);
        Ok((root, project))
    }

    /// Consume a single explicit authorization. Creating and choosing a
    /// profile are separate actions so a failure cannot switch the desktop.
    pub fn import(
        self,
        options: BackupOptions,
        preferences: impl FnOnce(&Path, TauriUiPreferences) -> Result<(), String>,
    ) -> Result<StartupProfile, String> {
        self.build(options, preferences).map_err(|e| {
            // Never propagate arbitrary SQLite, serde or filesystem values to
            // the UI. They may contain private fields from the selected copy.
            let reason = e.to_string();
            if [CHANGED, KEYS, LOGS].contains(&reason.as_str()) {
                reason
            } else {
                INVALID.into()
            }
        })
    }

    fn build(
        self,
        options: BackupOptions,
        preferences: impl FnOnce(&Path, TauriUiPreferences) -> Result<(), String>,
    ) -> Result<StartupProfile> {
        let (_backup, project) = self.check().context(CHANGED)?;
        let id = Uuid::new_v4().to_string();
        check_preview_entry(&self.home, "profiles", true)?;
        let parent = self.home.join("profiles");
        fs::create_dir_all(&parent)?;
        check_preview_entry(&self.home, "profiles", true)?;
        let dest = parent.join(&id);
        let stage = private_dir(&parent, ".import-")?;
        let root = stage.path();
        let closed = self.copy.path().join(DB);
        let source = open_projected_snapshot(&closed, TABLES)?;
        let db = root.join(DB);
        drop(private_file(&db)?);
        drop(Database::new_isolated_at(&db)?);
        let mut keys = Keys::new(&project, root);
        {
            let mut database = Connection::open(&db)?;
            database.pragma_update(None, "foreign_keys", "ON")?;
            let tx = database.transaction()?;
            transfer_rows(&source, &tx, &mut keys, options, &self.summary.logins)?;
            if options.logs && self.summary.recordings > 0 {
                transfer_logs(&source, &tx, &project, root, &dest).context(LOGS)?;
            }
            tx.commit()?;
        }
        if !self.trust.is_empty() {
            private_file(&root.join(TRUST))?.write_all(&self.trust)?;
        }
        if self.summary.preferences {
            preferences(
                root,
                TauriUiPreferences::read(&closed).map_err(anyhow::Error::msg)?,
            )
            .map_err(anyhow::Error::msg)?;
        }
        {
            let backend = Backend::open_at(root).map_err(anyhow::Error::msg)?;
            transfer_settings(&source, backend.database(), &mut keys)?;
            self.verify(&backend, options)?;
        }
        self.check().context(CHANGED)?;
        selection::publish(root, &dest)?;
        Ok(selection::imported(id))
    }

    fn verify(&self, b: &Backend, options: BackupOptions) -> Result<()> {
        let db = b.database();
        let n = &self.summary;
        ensure!(b.profiles().map_err(anyhow::Error::msg)?.len() == n.servers);
        let mut imported = 0;
        for s in db.server_list(None, None)? {
            services::server::validate_transport(&s).map_err(anyhow::Error::msg)?;
            let auth = db.credential_get(&s.name)?;
            ensure!(s.credential_id.is_none() || auth.is_some());
            if let Some(login) = auth {
                imported += 1;
                ensure!(options.key_paths || login.key_path.is_none());
                if matches!(login.auth_type.as_str(), "key" | "key_with_passphrase")
                    && login.credential.trim().is_empty()
                {
                    // Only a reviewed path-only row can ever fall through to
                    // a local key. Never reinterpret encrypted whitespace.
                    ensure!(
                        login.credential.is_empty()
                            && options.key_paths
                            && login.key_path.is_some()
                    );
                    ensure!(n.logins.get(&login.id).is_some_and(|item| item.path_only));
                }
            }
        }
        ensure!(imported == n.included_logins(options));
        ensure!(b.trusted_hosts().map_err(anyhow::Error::msg)?.len() == n.trust);
        ensure!(b.database_profiles().map_err(anyhow::Error::msg)?.len() == n.databases);
        ensure!(db.snippet_list(None)?.len() == n.snippets);
        ensure!(db.recording_list(None)?.len() == if options.logs { n.recordings } else { 0 });
        ensure!(
            services::plugin::list_plugins(db)
                .map_err(anyhow::Error::msg)?
                .iter()
                .filter(|p| p.installed)
                .count()
                == n.plugins
        );
        ensure!(db.activity_page(None, None, 1, false)?.len() == n.activity.min(1));
        ProxySettings::load(db)?;
        Ok(())
    }
}

fn private_dir(parent: &Path, prefix: &str) -> Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir_in(parent)?;
    #[cfg(windows)]
    restrict_private_folder(dir.path())?;
    Ok(dir)
}

// Install an inheritable, protected ACL on the empty directory before any
// sensitive files are created. Keep it intact when publishing the directory.
#[cfg(windows)]
fn restrict_private_folder(path: &Path) -> Result<()> {
    use interprocess::os::windows::security_descriptor::{
        AsSecurityDescriptorExt, SecurityDescriptor,
    };
    use std::ptr::{null, null_mut};
    use widestring::U16CString;
    use windows_sys::Win32::Security::{
        Authorization::{SetNamedSecurityInfoW, SE_FILE_OBJECT},
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    };
    let user = crate::ipc::socket::windows_pipe::process_user_sid()?;
    let policy = U16CString::from_str(format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{user})"))?;
    let descriptor = SecurityDescriptor::deserialize(&policy)?;
    let (acl, defaulted) = descriptor.dacl()?.context("no DACL")?;
    ensure!(!acl.is_null() && !defaulted);
    let name = U16CString::from_os_str(path.as_os_str())?;
    // SAFETY: the descriptor and NUL-terminated path live across the call.
    let status = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl.cast(),
            null(),
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32).into());
    }
    Ok(())
}

fn private_file(path: &Path) -> Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(path)?)
}

struct Keys<'a> {
    project: &'a Directory,
    dest: &'a Path,
    ssh: Option<(Crypto, Crypto)>,
    db: Option<(Crypto, Crypto)>,
}

impl<'a> Keys<'a> {
    fn new(project: &'a Directory, dest: &'a Path) -> Self {
        Self {
            project,
            dest,
            ssh: None,
            db: None,
        }
    }

    fn pair(&mut self, database: bool) -> Result<&(Crypto, Crypto)> {
        let (pair, old, new) = if database {
            (&mut self.db, "dbconn", "gpui_dbconn")
        } else {
            (&mut self.ssh, "ssh_credentials", "ssh_credentials")
        };
        if pair.is_none() {
            let key = entry(self.project, &format!("{old}.key"), 256)?;
            let salt = entry(self.project, &format!("{old}.salt"), 256)?;
            let original = Crypto::from_backup_material(std::str::from_utf8(&key)?, &salt)?;
            let target = Crypto::from_profile_key_files(self.dest, new, true)?;
            *pair = Some((original, target));
        }
        pair.as_ref().context("missing keys")
    }

    fn rewrap(&mut self, value: &mut Value, database: bool, event: bool) -> Result<()> {
        let Value::Text(ciphertext) = value else {
            ensure!(!event && !database && *value == Value::Null);
            return Ok(());
        };
        if ciphertext.is_empty() && !event {
            return Ok(());
        }
        let prefix = if database { "" } else { "enc:v1:" };
        let encrypted = ciphertext
            .strip_prefix(prefix)
            .context("expected encrypted field")?;
        let (old, new) = self.pair(database)?;
        let bytes = Zeroizing::new(old.decrypt_base64(encrypted)?);
        std::str::from_utf8(&bytes)?;
        if event {
            let item: AgentActivityEvent = serde_json::from_slice(&bytes)?;
            ensure!(item.summary.len() <= 256 * 1024);
        }
        *ciphertext = format!("{prefix}{}", new.encrypt_base64(&bytes)?);
        Ok(())
    }
}

// Only compile-time table/column names enter SQL. Never attach the original
// database to a writable connection or import its triggers or sync state.
fn transfer_rows(
    source: &Connection,
    dest: &Connection,
    keys: &mut Keys<'_>,
    options: BackupOptions,
    logins: &HashMap<String, LoginReview>,
) -> Result<()> {
    for (table,columns) in [
        ("groups","id,name,parent_id,color"),
        ("servers","id,name,host,port,username,auth_type,credential_id,group_id,tags,created_at,updated_at,jump_host_id,post_login_command,agent_forwarding,connection_kind,teleport_proxy"),
        ("server_credentials","id,server_name,auth_type,credential,passphrase,key_path,created_at"),
        ("command_snippets","id,name,command,category,description,tags,created_at,updated_at"),
        ("command_history","id,server_id,command,is_favorite,use_count,last_used_at,created_at"),
        ("tunnel_configs","id,server_id,tunnel_type,local_host,local_port,remote_host,remote_port,auto_start,enabled"),
        ("plugin_installations","plugin_id,version,manifest_json,source,enabled,granted_permissions_json,settings_json,installed_at,updated_at"),
        ("agent_activity","sequence,payload,origin"),
        ("database_connections","id,name,engine,host,port,username,password_encrypted,default_database,created_at,updated_at,last_connected_at"),
    ] {
        let mut select=source.prepare(&format!("SELECT {columns} FROM main.{table}"))?;
        let n=select.column_count();
        let placeholders=vec!["?";n].join(",");
        let mut insert=dest.prepare(&format!("INSERT INTO {table}({columns}) VALUES({placeholders})"))?;
        let mut rows=select.query([])?;
        while let Some(row)=rows.next()? {
            let mut cells=Vec::with_capacity(n);
            for i in 0..n {
                use rusqlite::types::ValueRef;
                match row.get_ref(i)? {
                    ValueRef::Integer(_) | ValueRef::Null => (),
                    ValueRef::Text(s) if s.len() <= 8*1024*1024 => {std::str::from_utf8(s)?;},
                    _ => anyhow::bail!("invalid field"),
                }
                cells.push(row.get::<_,Value>(i)?);
            }
            ensure!(cells[0]!=Value::Null);
            match table {
                "server_credentials"=>{
                    let id=row.get_ref(0)?.as_str()?;
                    if !logins.get(id).is_some_and(|item|item.included(options)) {continue;}
                    if !options.key_paths || !matches!(row.get_ref(2)?.as_str()?,"key"|"key_with_passphrase") {
                        cells[5]=Value::Null;
                    }
                    keys.rewrap(&mut cells[3],false,false).context(KEYS)?;
                    keys.rewrap(&mut cells[4],false,false).context(KEYS)?;
                }
                "plugin_installations" if row.get_ref(3)?.as_str()?=="external" && !options.external_grants=>{
                    cells[4]=Value::Integer(0);
                    cells[5]=Value::Text("[]".into());
                }
                "agent_activity"=>{
                    ensure!(matches!(cells[0],Value::Integer(i) if i>0));
                    ensure!(cells[2]==Value::Null || matches!(&cells[2],Value::Text(o) if matches!(o.as_str(),"cli"|"user"|"legacy")));
                    keys.rewrap(&mut cells[1],false,true).context(KEYS)?;
                }
                "database_connections"=>{
                    ensure!(matches!(cells[4],Value::Integer(1..=65535)));
                    keys.rewrap(&mut cells[6],true,false).context(KEYS)?;
                }
                _=>(),
            }
            ensure!(insert.execute(params_from_iter(cells.iter()))?==1);
        }
    }
    dest.execute("UPDATE servers SET credential_id=NULL WHERE credential_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM server_credentials c WHERE c.server_name=servers.name AND c.id=servers.credential_id)",[])?;
    let orphan:bool=dest.query_row("SELECT EXISTS(SELECT 1 FROM server_credentials c LEFT JOIN servers s ON c.server_name=s.name WHERE s.id IS NULL OR s.connection_kind!='ssh' OR (s.credential_id IS NOT NULL AND s.credential_id!=c.id))",[],|r|r.get(0))?;
    ensure!(!orphan);
    Ok(())
}

fn transfer_settings(source: &Connection, target: &Database, keys: &mut Keys<'_>) -> Result<()> {
    let read = |name: &str| {
        source
            .query_row(
                "SELECT value FROM main.settings WHERE key=?1",
                [name],
                |r| r.get::<_, String>(0),
            )
            .optional()
    };
    if let Some(encoded) = read(PROXY)? {
        let saved: ProxySettings = serde_json::from_str(&encoded)?;
        let data: serde_json::Value = serde_json::from_str(&encoded)?;
        let password = if saved.view().has_password {
            let encrypted = data["encryptedPassword"].as_str().context(KEYS)?;
            let bytes = Zeroizing::new(
                keys.pair(false)
                    .context(KEYS)?
                    .0
                    .decrypt_base64(encrypted)
                    .context(KEYS)?,
            );
            Some(std::str::from_utf8(&bytes)?.to_owned())
        } else {
            None
        };
        ProxySettings::save(
            target,
            ProxySettingsInput {
                mode: saved.mode,
                url: saved.url,
                username: saved.username,
                password,
            },
        )?;
    }
    if let Some(encoded) = read(GUARD_CONFIG_KEY)? {
        let guard: GuardConfig = serde_json::from_str(&encoded)?;
        let safe = GuardConfig {
            custom_patterns: guard.custom_patterns,
            ..Default::default()
        };
        target.set_setting(GUARD_CONFIG_KEY, &serde_json::to_string(&safe)?)?;
    }
    Ok(())
}

fn transfer_logs(
    source: &Connection,
    dest: &Connection,
    project: &Directory,
    stage: &Path,
    final_root: &Path,
) -> Result<()> {
    let folder = project.child("recordings")?;
    let mut stmt = source
        .prepare("SELECT id,session_id,server_id,started_at,ended_at FROM main.recordings")?;
    let mut rows = stmt.query([])?;
    let mut seen = HashSet::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let session: String = row.get(1)?;
        let server: String = row.get(2)?;
        let start: i64 = row.get(3)?;
        let end: i64 = row.get(4)?;
        ensure!(
            Uuid::parse_str(&id)?.to_string() == id
                && Uuid::parse_str(&session)?.to_string() == session
                && end >= start
        );
        ensure!(seen.insert((session.clone(), start)));
        // Never open the absolute path in SQLite. Derive the only valid old
        // basename from the format used by the 1.2.5 logger.
        let time = chrono::DateTime::from_timestamp(start, 0)
            .context("time")?
            .format("%Y-%m-%d_%H-%M-%S")
            .to_string();
        let dir = folder.child(&session)?;
        let input = dir.file(&format!("{time}.log"))?;
        let before = stamp(&input, false)?;
        let len = input.metadata()?.len();
        let relative = Path::new("recordings")
            .join(session.as_str())
            .join(format!("{time}_{id}.log"));
        let target = stage.join(&relative);
        fs::create_dir_all(target.parent().context("folder")?)?;
        let mut output = private_file(&target)?;
        ensure!(
            io::copy(&mut (&input).take(len), &mut output)? == len
                && stamp(&input, false)? == before
        );
        output.sync_all()?;
        let path = final_root.join(relative);
        dest.execute("INSERT INTO recordings(id,session_id,server_id,started_at,ended_at,file_path,sync_status) VALUES(?1,?2,?3,?4,?5,?6,'local')",rusqlite::params![id,session,server,start,end,path.to_str().context("path")?])?;
    }
    Ok(())
}
