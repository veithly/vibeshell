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
