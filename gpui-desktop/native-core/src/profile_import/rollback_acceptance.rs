//! Rehearsal of side-by-side rollback, never an in-place migration.
//! No app, IPC, SSH peer, SDK, OS credential store, or existing profile.
use super::{ImportList, Login};
use crate::{
    backend::runtime,
    services::{plugin, server},
    ssh::{FingerprintStore, FingerprintVerificationResult},
    storage::{crypto::CredentialScope, CommandSnippet, Group, Recording, SyncStatus},
    ui_preferences_import::TauriUiPreferences,
    AddServerSpec, Backend, Database,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

const PASSWORD: &str = "  synthetic legacy credential  ";
const FRESH: &str = "  fresh GPUI fixture credential  ";
const ORIGIN_KEY: &str = "SHA256:LegacyFixtureFingerprint";
const GPUI_KEY: &str = "SHA256:GPUIFixtureFingerprint";
const ALGORITHM: &str = "ssh-ed25519";
const POLICY: &str = crate::mcp::approval::AUTO_APPROVE_UNTIL_KEY;

#[derive(PartialEq, Eq)]
struct FileReceipt {
    digest: [u8; 32],
    bytes: u64,
    modified: SystemTime,
    read_only: bool,
    #[cfg(unix)]
    mode: u32,
}

/// Use exactly the Tauri storage open path, which performs built-in schema
/// setup, then inject the historic *fixture* device key location. A current,
/// closed schema is seeded here; this is not testing first-run app migration.
fn open_legacy(db: &Path, keys: &Path) -> Database {
    let mut legacy = Database::new_at(db).unwrap();
    legacy.credentials = CredentialScope::isolated(keys.to_owned());
    legacy
}

fn closed_receipt(root: &Path) -> BTreeMap<PathBuf, FileReceipt> {
    fn collect(root: &Path, dir: &Path, result: &mut BTreeMap<PathBuf, FileReceipt>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let metadata = path.symlink_metadata().unwrap();
            if metadata.is_dir() {
                collect(root, &path, result);
                continue;
            }
            assert!(
                metadata.is_file(),
                "fixture must not contain filesystem aliases"
            );
            let name = path.file_name().unwrap().to_str().unwrap();
            assert!(![".db-journal", ".db-wal", ".db-shm"]
                .iter()
                .any(|suffix| name.ends_with(suffix)));
            #[cfg(unix)]
            use std::os::unix::fs::MetadataExt;
            let receipt = FileReceipt {
                digest: Sha256::digest(fs::read(&path).unwrap()).into(),
                bytes: metadata.len(),
                modified: metadata.modified().unwrap(),
                read_only: metadata.permissions().readonly(),
                #[cfg(unix)]
                mode: metadata.mode(),
            };
            assert!(result
                .insert(path.strip_prefix(root).unwrap().into(), receipt)
                .is_none());
        }
    }
    let mut result = BTreeMap::new();
    collect(root, root, &mut result);
    result
}

#[test]
fn reopen_legacy_and_preview_after_explicit_import() {
    let temp = tempfile::tempdir().unwrap();
    let original = temp.path().join("A legacy");
    let desktop = original.join("Desktop 旧档 #1 %20");
    let historic_keys = original.join("Project");
    let legacy_db = desktop.join("vibeshell.db");
    let legacy_trust = desktop.join("ssh_fingerprints.json");
    let preview = temp.path().join("B GPUI");
    let webview = original.join("WebView");
    fs::create_dir_all(&webview).unwrap();
    fs::write(
        webview.join("layout-and-draft.sentinel"),
        b"untouched synthetic WebView state",
    )
    .unwrap();
    let transcript = historic_keys.join("recordings/fixture-output.log");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(&transcript, b"untouched synthetic recording").unwrap();

    let legacy = open_legacy(&legacy_db, &historic_keys);
    let mut group = Group {
        id: String::new(),
        name: "合成分组".into(),
        parent_id: None,
        color: "#123456".into(),
    };
    legacy.group_add(&mut group).unwrap();
    let old = server::add_server_spec(
        &legacy,
        AddServerSpec {
            name: "Fixture origin".into(),
            host: "legacy-fixture.invalid".into(),
            port: 2222,
            username: "fixture".into(),
            auth_type: "password".into(),
            group_id: Some(group.id.clone()),
            tags: vec!["可验证".into()],
            credential: Some(PASSWORD.into()),
            post_login_command: Some("echo fixture-never-run".into()),
            agent_forwarding: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut recording = Recording {
        id: String::new(),
        session_id: "synthetic-session".into(),
        server_id: old.id.clone(),
        started_at: 1,
        ended_at: Some(2),
        file_path: transcript.to_str().unwrap().into(),
        sync_status: SyncStatus::Local,
    };
    legacy.recording_add(&mut recording).unwrap();
    legacy.set_setting("app_settings", r#"{"terminal":{"fontFamily":"Monaco","fontSize":17},"aiPrediction":{"apiKey":"excluded-test-value"}}"#).unwrap();
    legacy.set_setting(POLICY, "1").unwrap(); // Never activate or launch a service.
    let old_plugin = plugin::install_builtin(&legacy, "server-performance").unwrap();
    let mut old_snippet = snippet("Tauri-only fixture");
    legacy.snippet_add(&mut old_snippet).unwrap();
    let trust = FingerprintStore::new_at(&legacy_trust).unwrap();
    let old_key = trust
        .save(&old.host, old.port, ORIGIN_KEY, ALGORITHM, Some(&old.name))
        .unwrap();
    // Assert rather than print even synthetic credentials.
    assert!(
        legacy
            .credential_get(&old.name)
            .unwrap()
            .unwrap()
            .credential
            == PASSWORD
    );
    drop(trust);
    drop(legacy);
    let before = closed_receipt(&original);

    let dest = Backend::open_at(&preview).unwrap();
    assert!(dest.profiles().unwrap().is_empty());
    assert!(dest.trusted_hosts().unwrap().is_empty());
    let review = ImportList::read(&legacy_db).unwrap();
    assert_eq!(review.skipped, 0);
    let [draft] = review.drafts.as_slice() else {
        panic!("expected only the fixture")
    };
    assert!(draft.login == Login::Password);
    assert!(draft
        .save(&dest, old.name.clone(), None, None, None)
        .is_err());
    assert!(dest.profiles().unwrap().is_empty());
    assert!(!preview.join("ssh_credentials.key").exists());
    // Settings projection is explicit and does not itself apply the settings.
    let prefs = TauriUiPreferences::read(&legacy_db).unwrap();
    assert_eq!(prefs.font_family.as_deref(), Some("Monaco"));
    assert_eq!(prefs.font_size, Some(17.));
    draft
        .save(&dest, old.name.clone(), Some(FRESH.into()), None, None)
        .unwrap();

    let local = dest
        .database()
        .server_get_by_name(&old.name)
        .unwrap()
        .unwrap();
    assert_ne!(local.id, old.id);
    assert_eq!(
        (&local.host, local.port, &local.username, &local.tags),
        (&old.host, old.port, &old.username, &old.tags)
    );
    assert!(!local.agent_forwarding && local.post_login_command.is_none());
    let groups = dest.database().group_list().unwrap();
    let copied_group = groups
        .iter()
        .find(|g| Some(&g.id) == local.group_id.as_ref())
        .unwrap();
    assert_eq!(copied_group.name, group.name);
    assert_ne!(copied_group.id, group.id);
    assert_ne!(copied_group.color, group.color);
    assert!(dest.trusted_hosts().unwrap().is_empty());
    assert!(dest.database().get_setting(POLICY).unwrap().is_none());
    assert!(dest
        .database()
        .get_setting("app_settings")
        .unwrap()
        .is_none());
    assert!(dest.database().recording_list(None).unwrap().is_empty());
    assert!(dest.database().snippet_list(None).unwrap().is_empty());
    assert!(dest
        .database()
        .plugin_installation_list()
        .unwrap()
        .is_empty());
    assert!(runtime().unwrap().block_on(dest.sessions.list()).is_empty());
    assert!(
        dest.database()
            .credential_get(&old.name)
            .unwrap()
            .unwrap()
            .credential
            == FRESH
    );
    assert!(
        fs::read(historic_keys.join("ssh_credentials.key")).unwrap()
            != fs::read(preview.join("ssh_credentials.key")).unwrap()
    );
    for (db, secret) in [
        (&legacy_db, PASSWORD),
        (&preview.join("vibeshell.db"), FRESH),
    ] {
        assert!(!fs::read(db)
            .unwrap()
            .windows(secret.len())
            .any(|w| w == secret.as_bytes()));
    }
    // Explicitly create independent GPUI edits after import, without a
    // connection. Reopening Tauri must neither read nor delete these.
    let gpui_trust = FingerprintStore::new_at(preview.join("ssh_fingerprints.json")).unwrap();
    gpui_trust
        .save(&old.host, old.port, GPUI_KEY, ALGORITHM, None)
        .unwrap();
    let mut added = snippet("GPUI-only fixture");
    dest.database().snippet_add(&mut added).unwrap();
    drop(gpui_trust);
    drop(dest);
    assert!(
        closed_receipt(&original) == before,
        "preview changed the closed Tauri fixture"
    );
    let preview_closed = closed_receipt(&preview);

    // Revert to Tauri by opening its own state, not by copying files from GPUI.
    let restored = open_legacy(&legacy_db, &historic_keys);
    let restored_key = FingerprintStore::new_at(&legacy_trust).unwrap();
    assert_eq!(restored.server_get(&old.id).unwrap(), Some(old.clone()));
    assert_eq!(restored.group_list().unwrap()[0].color, group.color);
    assert_eq!(restored.recording_list(None).unwrap()[0].id, recording.id);
    assert_eq!(restored.snippet_list(None).unwrap()[0].id, old_snippet.id);
    let installed = restored.plugin_installation_list().unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].plugin_id, old_plugin.manifest.id);
    assert_eq!(restored.get_setting(POLICY).unwrap().as_deref(), Some("1"));
    assert!(
        restored
            .credential_get(&old.name)
            .unwrap()
            .unwrap()
            .credential
            == PASSWORD
    );
    assert_eq!(
        restored_key.get(&old.host, old.port).unwrap().id,
        old_key.id
    );
    assert!(matches!(
        restored_key.verify(&old.host, old.port, ORIGIN_KEY, ALGORITHM),
        FingerprintVerificationResult::Trusted
    ));
    assert!(matches!(
        restored_key.verify(&old.host, old.port, GPUI_KEY, ALGORITHM),
        FingerprintVerificationResult::Changed { .. }
    ));
    drop(restored_key);
    drop(restored);
    assert!(
        closed_receipt(&preview) == preview_closed,
        "legacy reopen changed the closed GPUI fixture"
    );

    let reopen = Backend::open_at(&preview).unwrap();
    assert_eq!(
        reopen.database().server_get(&local.id).unwrap(),
        Some(local)
    );
    assert!(
        reopen
            .database()
            .credential_get(&old.name)
            .unwrap()
            .unwrap()
            .credential
            == FRESH
    );
    assert_eq!(reopen.trusted_hosts().unwrap()[0].fingerprint, GPUI_KEY);
    assert_eq!(
        reopen.database().snippet_list(None).unwrap()[0].id,
        added.id
    );
    assert!(runtime()
        .unwrap()
        .block_on(reopen.sessions.list())
        .is_empty());
}

fn snippet(name: &str) -> CommandSnippet {
    CommandSnippet {
        id: String::new(),
        name: name.into(),
        command: "echo fixture-never-run".into(),
        category: "Synthetic".into(),
        description: String::new(),
        tags: vec![],
        created_at: 0,
        updated_at: 0,
    }
}

fn full_source(original: &Path) -> (String, String) {
    use crate::{
        network::{ProxyMode, ProxySettings, ProxySettingsInput},
        storage::{Crypto, DatabaseConnection, TunnelConfig, TunnelType},
    };
    let desktop = original.join("Desktop");
    let keys = original.join("Project");
    fs::create_dir_all(&keys).unwrap();
    let database = open_legacy(&desktop.join("vibeshell.db"), &keys);
    let mut parent = Group {
        id: String::new(),
        name: "Region".into(),
        parent_id: None,
        color: "#023456".into(),
    };
    database.group_add(&mut parent).unwrap();
    let mut group = Group {
        id: String::new(),
        name: "子组".into(),
        parent_id: Some(parent.id.clone()),
        color: "#123456".into(),
    };
    database.group_add(&mut group).unwrap();
    let jump = server::add_server_spec(
        &database,
        AddServerSpec {
            name: "Jump".into(),
            host: "jump.invalid".into(),
            username: "u".into(),
            port: 22,
            auth_type: "password".into(),
            credential: Some(PASSWORD.into()),
            group_id: Some(parent.id),
            ..Default::default()
        },
    )
    .unwrap();
    let app = server::add_server_spec(
        &database,
        AddServerSpec {
            name: "App".into(),
            host: "app.invalid".into(),
            username: "me".into(),
            port: 2222,
            auth_type: "key_with_passphrase".into(),
            jump_host_id: Some(jump.id.clone()),
            group_id: Some(group.id),
            post_login_command: Some("echo NEVER_RUN".into()),
            ..Default::default()
        },
    )
    .unwrap();
    // A legacy path-only credential must survive, but the import must never
    // open that path or require it to exist on this machine.
    database
        .credential_save(
            "App",
            "key_with_passphrase",
            "",
            Some(PASSWORD),
            Some("/not-a-real-file/key"),
        )
        .unwrap();
    let key = FingerprintStore::new_at(desktop.join("ssh_fingerprints.json"))
        .unwrap()
        .save(&app.host, app.port, ORIGIN_KEY, ALGORITHM, Some(&app.name))
        .unwrap();
    database.history_record(&app.id, "echo archive").unwrap();
    database
        .record_history_action("user", "input", "original-session", "echo old", true)
        .unwrap();
    database
        .agent_activity_record(&crate::mcp::server::AgentActivityEvent {
            id: "log".into(),
            tool: "list".into(),
            status: crate::mcp::server::AgentActivityStatus::Succeeded,
            summary: "old".into(),
            session_id: None,
            timestamp: 1000,
        })
        .unwrap();
    database
        .tunnel_config_add(&mut TunnelConfig {
            id: String::new(),
            server_id: app.id.clone(),
            tunnel_type: TunnelType::Dynamic,
            local_host: "127.0.0.1".into(),
            local_port: 23456,
            remote_host: None,
            remote_port: None,
            auto_start: true,
            enabled: true,
        })
        .unwrap();
    database.snippet_add(&mut snippet("Archive")).unwrap();
    plugin::install_builtin(&database, "server-performance").unwrap();
    database
        .set_setting(
            "app_settings",
            r#"{"terminal":{"fontSize":17},"aiPrediction":{"apiKey":"excluded-test-value"}}"#,
        )
        .unwrap();
    database.set_setting(POLICY, "424242").unwrap();
    database.set_setting("agent_guard_config",r#"{"customPatterns":["review"],"allowPatterns":["*"],"enabled":false,"requireForExec":false}"#).unwrap();
    ProxySettings::save(
        &database,
        ProxySettingsInput {
            mode: ProxyMode::Custom,
            url: "socks5://127.0.0.1:12601".into(),
            username: "alice".into(),
            password: Some(PASSWORD.into()),
        },
    )
    .unwrap();
    let old = Crypto::from_profile_key_files(&keys, "dbconn", true).unwrap();
    database
        .database_connection_upsert(&DatabaseConnection {
            id: "db-id".into(),
            name: "Inventory".into(),
            engine: "postgres".into(),
            host: "db.invalid".into(),
            port: 5432,
            username: "alice".into(),
            password_encrypted: old.encrypt_base64(PASSWORD.as_bytes()).unwrap(),
            default_database: None,
            created_at: 100,
            updated_at: 101,
            last_connected_at: Some(102),
        })
        .unwrap();
    let session = uuid::Uuid::new_v4().to_string();
    let dir = keys.join("recordings").join(&session);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("1970-01-01_00-00-01.log"), vec![0xaf; 270_000]).unwrap();
    database
        .recording_add(&mut Recording {
            id: String::new(),
            session_id: session,
            server_id: app.id.clone(),
            started_at: 1,
            ended_at: Some(2),
            file_path: "/never-follow-db-path".into(),
            sync_status: SyncStatus::Local,
        })
        .unwrap();
    (app.id, key.id)
}

#[test]
fn full_backup_creates_a_separate_restartable_profile_and_preserves_rollback() {
    use crate::{mcp::GuardConfig, storage::Crypto};
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().canonicalize().unwrap().join("Backup 旧版 #1");
    let home = tmp.path().join("GPUI");
    let (id, key_id) = full_source(&a);
    let before = closed_receipt(&a);
    let first = Backend::open_selected(&home).unwrap();
    let review = first.review_backup(&a).unwrap();
    assert_eq!(review.summary.key_paths.len(), 1);
    assert_eq!(review.summary.name_only.len(), 1);
    assert_eq!(review.summary.login_commands.len(), 1);
    let s = &review.summary;
    assert_eq!(s.included_logins(Default::default()), 1);
    assert_eq!(
        s.included_logins(super::BackupOptions {
            key_paths: true,
            ..Default::default()
        }),
        1
    );
    assert_eq!(
        s.included_logins(super::BackupOptions {
            name_only_logins: true,
            ..Default::default()
        }),
        1
    );
    assert_eq!(
        s.included_logins(super::BackupOptions {
            key_paths: true,
            name_only_logins: true,
            ..Default::default()
        }),
        2
    );
    assert_eq!(
        (
            s.servers,
            s.groups,
            s.credentials,
            s.trust,
            s.plugins,
            s.activity,
            s.commands,
            s.tunnels,
            s.databases,
            s.recordings
        ),
        (2, 2, 2, 1, 1, 2, 1, 1, 1, 1)
    );
    assert!(s.proxy && s.preferences);
    let fresh = review
        .import(
            super::BackupOptions {
                logs: true,
                key_paths: true,
                name_only_logins: true,
                ..Default::default()
            },
            |_, prefs| {
                assert_eq!(prefs.font_size, Some(17.));
                Ok(())
            },
        )
        .unwrap();
    assert!(first
        .startup_profiles()
        .unwrap()
        .iter()
        .any(|p| p.current && p.selected));
    first.select_on_restart(&fresh).unwrap();
    assert!(first.profiles().unwrap().is_empty());
    assert!(home.join("pending-profile").exists() && !home.join("active-profile").exists());
    let host = first.start_agent_services().unwrap();
    assert!(Backend::open_selected(&home).is_err());
    drop(host);
    let dest = home
        .join("profiles")
        .join(fs::read_to_string(home.join("pending-profile")).unwrap());
    for name in ["ssh_credentials.key", "gpui_dbconn.salt", "vibeshell.db"] {
        let file = dest.join(name);
        let prior = fs::read(&file).unwrap();
        fs::write(&file, []).unwrap();
        assert!(Backend::open_selected(&home).is_err());
        assert_eq!(fs::metadata(&file).unwrap().len(), 0);
        assert!(home.join("pending-profile").exists() && !home.join("active-profile").exists());
        fs::write(file, prior).unwrap();
    }
    let b = Backend::open_selected(&home).unwrap();
    assert!(home.join("active-profile").exists() && !home.join("pending-profile").exists());
    assert!(first.start_agent_services().is_err());
    let db = b.database();
    assert!(b.live_sessions().unwrap().is_empty());
    assert_eq!(b.profiles().unwrap().len(), 2);
    let app = db.server_get(&id).unwrap().unwrap();
    let jump = db
        .server_get(app.jump_host_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(jump.name, "Jump");
    assert_eq!(app.post_login_command.as_deref(), Some("echo NEVER_RUN"));
    let c = db.credential_get("App").unwrap().unwrap();
    assert!(
        c.credential.is_empty()
            && c.key_path.as_deref() == Some("/not-a-real-file/key")
            && c.passphrase.as_deref() == Some(PASSWORD)
    );
    assert!(db.credential_get("Jump").unwrap().unwrap().credential == PASSWORD);
    assert_eq!(b.trusted_hosts().unwrap()[0].id, key_id);
    let profile = b.profile_path();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(profile).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(profile.join("vibeshell.db"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    assert!(
        fs::read(profile.join("ssh_credentials.key")).unwrap()
            != fs::read(a.join("Project/ssh_credentials.key")).unwrap()
    );
    let saved = db.database_connection_get("db-id").unwrap().unwrap();
    assert_eq!(saved.last_connected_at, Some(102));
    let key = Crypto::from_profile_key_files(profile, "gpui_dbconn", false).unwrap();
    assert!(key.decrypt_base64(&saved.password_encrypted).unwrap() == PASSWORD.as_bytes());
    let proxy: serde_json::Value =
        serde_json::from_str(&db.get_setting("outbound_proxy_v1").unwrap().unwrap()).unwrap();
    assert!(
        db.credentials
            .get()
            .unwrap()
            .decrypt_base64(proxy["encryptedPassword"].as_str().unwrap())
            .unwrap()
            == PASSWORD.as_bytes()
    );
    let events = db.activity_page(None, None, 10, false).unwrap();
    assert_eq!(events.len(), 2);
    assert!(
        events[0].origin.is_none()
            && events[1].origin.as_deref() == Some("user")
            && events[1].event.summary == "echo old"
    );
    assert_eq!(db.tunnel_config_list(&id).unwrap().len(), 1);
    let logs = db.recording_list(None).unwrap();
    assert!(Path::new(&logs[0].file_path).starts_with(profile.join("recordings")));
    assert_eq!(fs::metadata(&logs[0].file_path).unwrap().len(), 270_000);
    assert!(
        db.get_setting(POLICY).unwrap().is_none()
            && db.get_setting("app_settings").unwrap().is_none()
    );
    let guard =
        GuardConfig::from_stored_json(db.get_setting("agent_guard_config").unwrap().as_deref());
    assert!(
        guard.enabled
            && guard.require_for_exec
            && guard.allow_patterns.is_empty()
            && guard.custom_patterns == ["review"]
    );
    assert!(!profile.join("agent-services").exists());
    b.select_on_restart(&b.startup_profiles().unwrap()[0])
        .unwrap();
    assert!(Backend::open_selected(&home)
        .unwrap()
        .profiles()
        .unwrap()
        .is_empty());
    assert!(before == closed_receipt(&a));
    let original = open_legacy(&a.join("Desktop/vibeshell.db"), &a.join("Project"));
    assert!(original.credential_get("Jump").unwrap().unwrap().credential == PASSWORD);
}

#[test]
fn full_backup_never_assigns_orphans_or_unconfirmed_local_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().canonicalize().unwrap().join("Backup");
    let home = tmp.path().join("GPUI");
    full_source(&a);
    let b = Backend::open_selected(&home).unwrap();
    let old = open_legacy(&a.join("Desktop/vibeshell.db"), &a.join("Project"));
    old.credential_save("Removed by sync", "password", PASSWORD, None, None)
        .unwrap();
    old.credential_save(
        "Jump",
        "password",
        PASSWORD,
        None,
        Some("/not-a-real-file/unused"),
    )
    .unwrap();
    for i in 0..130 {
        old.group_add(&mut Group {
            id: String::new(),
            name: format!("Group {i}"),
            parent_id: None,
            color: "#cdef01".into(),
        })
        .unwrap();
    }
    drop(old);
    let review = b.review_backup(&a).unwrap();
    assert_eq!((review.summary.unlinked, review.summary.groups), (1, 132));
    let profile = review.import(Default::default(), |_, _| Ok(())).unwrap();
    b.select_on_restart(&profile).unwrap();
    let next = Backend::open_selected(&home).unwrap();
    let db = next.database();
    assert!(db.credential_get("Removed by sync").unwrap().is_none());
    assert!(db.credential_get("App").unwrap().is_none());
    assert!(db
        .credential_get("Jump")
        .unwrap()
        .unwrap()
        .key_path
        .is_none());
    assert!(db.credential_get("Jump").unwrap().unwrap().credential == PASSWORD);
    assert!(db.recording_list(None).unwrap().is_empty());
    assert_eq!(db.group_list().unwrap().len(), 132);
}

#[test]
fn full_backup_does_not_turn_an_encrypted_blank_key_into_a_path_login() {
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().canonicalize().unwrap().join("Backup");
    full_source(&a);
    let b = Backend::open_selected(&tmp.path().join("GPUI")).unwrap();
    let old = open_legacy(&a.join("Desktop/vibeshell.db"), &a.join("Project"));
    old.credential_save(
        "App",
        "key_with_passphrase",
        "   ",
        None,
        Some("/never/read"),
    )
    .unwrap();
    drop(old);
    let review = b.review_backup(&a).unwrap();
    let selected = super::BackupOptions {
        name_only_logins: true,
        key_paths: true,
        ..Default::default()
    };
    assert!(review.import(selected, |_, _| Ok(())).is_err());
    assert_eq!(b.startup_profiles().unwrap().len(), 1);
}

#[test]
fn full_backup_rejects_changed_damaged_or_aliased_sources_without_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().canonicalize().unwrap().join("Backup");
    let home = tmp.path().join("GPUI");
    full_source(&a);
    let b = Backend::open_selected(&home).unwrap();
    let review = b.review_backup(&a).unwrap();
    fs::write(a.join("Desktop/vibeshell.db-wal"), "not closed").unwrap();
    assert!(review.import(Default::default(), |_, _| Ok(())).is_err());
    assert!(b.review_backup(&a).is_err());
    fs::remove_file(a.join("Desktop/vibeshell.db-wal")).unwrap();
    let key = a.join("Project/ssh_credentials.key");
    fs::write(&key, "00".repeat(32)).unwrap();
    let review = b.review_backup(&a).unwrap();
    assert!(review.import(Default::default(), |_, _| Ok(())).is_err());
    assert_eq!(fs::read_dir(home.join("profiles")).unwrap().count(), 0);
    let trust = a.join("Desktop/ssh_fingerprints.json");
    fs::write(&trust, b"broken").unwrap();
    assert!(b.review_backup(&a).is_err());
    fs::write(&trust, b"{}").unwrap();
    fs::hard_link(&trust, tmp.path().join("alias")).unwrap();
    assert!(b.review_backup(&a).is_err());
    assert_eq!(b.startup_profiles().unwrap().len(), 1);
    fs::write(home.join("active-profile"), "../backup").unwrap();
    assert!(Backend::open_selected(&home).is_err());
    b.select_on_restart(&b.startup_profiles().unwrap()[0])
        .unwrap();
    assert!(Backend::open_selected(&home)
        .unwrap()
        .profiles()
        .unwrap()
        .is_empty());
}
