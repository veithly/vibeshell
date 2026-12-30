//! Read the result of an explicitly chosen legacy "import --dry-run --json".
//! Never run the CLI, look up its defaults, follow embedded paths, call tsh,
//! or invoke the legacy import routine (which restores automatic actions).
use super::{displayable, Endpoint, ImportList, Login, ProfileDraft, MAX_ROWS};
use crate::{
    profile_edit::ProfileEdit,
    storage::{AuthType, ConnectionKind, Server},
    Backend,
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    net::IpAddr,
    path::Path,
};
use zeroize::Zeroizing;

const LIMIT: u64 = 2 * 1024 * 1024;
const INVALID: &str = "Choose a trusted VibeShell profile export or CLI import --dry-run --json preview without warnings. Nothing was imported.";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq, Hash)]
#[serde(rename_all = "snake_case")]
enum Kind {
    #[serde(rename = "openssh")]
    OpenSsh,
    Putty,
    Tabby,
    Teleport,
    Vibeshell,
}
impl Kind {
    fn tag(self) -> &'static str {
        match self {
            Self::OpenSsh => "import:openssh",
            Self::Putty => "import:putty",
            Self::Tabby => "import:tabby",
            Self::Teleport => "import:teleport",
            Self::Vibeshell => "import:vibeshell",
        }
    }
}

// Keep the wire format strict. In particular a missing route field is not a
// declaration that a direct connection was intended. Unknown fields (including
// credential and trust records) must fail the entire read, not be ignored.
fn nullable<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(d)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    sources: Vec<Source>,
    servers: Vec<Candidate>,
    warnings: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    kind: Kind,
    #[serde(rename = "label")]
    _label: String,
    #[serde(rename = "available")]
    _available: bool,
    #[serde(rename = "path", deserialize_with = "nullable")]
    _path: Option<String>,
    #[serde(rename = "detail")]
    _detail: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Candidate {
    source: Kind,
    #[serde(rename = "sourceName")]
    _alias: String,
    name: String,
    host: String,
    port: u16,
    username: String,
    auth_type: AuthType,
    #[serde(deserialize_with = "nullable")]
    key_path: Option<String>,
    #[serde(deserialize_with = "nullable")]
    jump_host: Option<String>,
    #[serde(rename = "postLoginCommand", deserialize_with = "nullable")]
    _command: Option<String>,
    #[serde(rename = "agentForwarding")]
    _forwarding: bool,
    #[serde(rename = "tags")]
    _tags: Vec<String>,
    connection_kind: ConnectionKind,
    #[serde(deserialize_with = "nullable")]
    teleport_proxy: Option<String>,
}

impl Endpoint {
    pub(super) fn validate_identity(&self) -> Result<()> {
        ensure!(displayable(&self.name) && uuid::Uuid::parse_str(&self.name).is_err());
        ensure!(!self.name.contains("://") && !self.name.starts_with("enc:v1:"));
        ensure!(self.port != 0 && displayable(&self.username) && displayable(&self.host));
        ensure!(
            !self.username.contains(['@', ':', '/', '\\'])
                && !self.username.contains(char::is_whitespace)
        );
        Ok(())
    }

    pub(super) fn validate_ssh_host(&self) -> Result<()> {
        ensure!(
            self.host.parse::<IpAddr>().is_ok()
                || (self.host.len() <= 253
                    && self.host.split('.').all(|part| {
                        !part.is_empty()
                            && part.len() <= 63
                            && !part.starts_with('-')
                            && !part.ends_with('-')
                            && part
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    }))
        );
        Ok(())
    }
}

impl Candidate {
    fn project(self) -> Result<ProfileDraft> {
        // The old OpenSSH exporter can truncate a jump chain, user and port.
        // Even a matching alias cannot establish the intended route.
        ensure!(self.jump_host.is_none());
        let target = Endpoint {
            name: self.name,
            host: self.host,
            username: self.username,
            port: self.port,
        };
        target.validate_identity()?;
        let login = match (self.connection_kind, self.source) {
            (ConnectionKind::Teleport, Kind::Teleport) => {
                ensure!(
                    target.port == 22
                        && self.key_path.is_none()
                        && self.auth_type == AuthType::Password
                );
                let proxy = self.teleport_proxy.as_deref().unwrap_or_default();
                ensure!(displayable(proxy));
                crate::teleport::TeleportTarget::new(proxy, &target.username, &target.host)?;
                Login::Teleport
            }
            (ConnectionKind::Ssh, Kind::OpenSsh | Kind::Putty | Kind::Tabby | Kind::Vibeshell) => {
                ensure!(self.teleport_proxy.is_none());
                target.validate_ssh_host()?;
                match self.auth_type {
                    AuthType::Password if self.key_path.is_none() => Login::Password,
                    AuthType::Key | AuthType::KeyWithPassphrase => Login::Key,
                    _ => anyhow::bail!("Inconsistent authentication metadata"),
                }
            }
            _ => anyhow::bail!("Inconsistent transport metadata"),
        };
        Ok(ProfileDraft {
            target,
            login,
            // Never carry arbitrary tags, free-form source metadata or legacy IDs.
            tags: vec![self.source.tag().into()],
            proxy: self.teleport_proxy,
            jump: None,
            group: None,
        })
    }
}

impl ImportList {
    pub fn read_cli_preview(path: &Path) -> Result<Self, String> {
        read(path).map_err(|_| INVALID.to_string())
    }
}

fn read(path: &Path) -> Result<ImportList> {
    ensure!(path.is_absolute());
    let info = path.symlink_metadata()?;
    ensure!(info.is_file() && (1..=LIMIT).contains(&info.len()));
    let mut file = fs::File::open(path)?;
    let opened = file.metadata()?;
    ensure!(opened.is_file() && opened.len() == info.len());
    let mut data = Zeroizing::new(Vec::new());
    (&mut file).take(LIMIT + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 == info.len() && file.metadata()?.modified()? == info.modified()?);
    let preview: Preview = serde_json::from_slice(&data)?;
    ensure!(preview.warnings.is_empty());
    ensure!(
        (1..=4).contains(&preview.sources.len()) && (1..=MAX_ROWS).contains(&preview.servers.len())
    );
    let mut kinds = HashSet::new();
    for source in preview.sources {
        ensure!(kinds.insert(source.kind));
    }
    let mut names = HashSet::new();
    let mut drafts = Vec::new();
    let total = preview.servers.len();
    for server in preview.servers {
        ensure!(kinds.contains(&server.source));
        ensure!(names.insert(server.name.to_lowercase()));
        if let Ok(draft) = server.project() {
            drafts.push(draft);
        }
    }
    drafts.sort_by(|a, b| a.target.name.cmp(&b.target.name));
    Ok(ImportList {
        skipped: total - drafts.len(),
        drafts,
    })
}

/// Frozen, allowlisted metadata plus a local-only comparison token.
pub struct ProfileExport {
    id: String,
    revision: [u8; 32],
    draft: ProfileDraft,
    json: Vec<u8>,
}

fn revision(server: &Server) -> Result<[u8; 32]> {
    let bytes = Zeroizing::new(serde_json::to_vec(server)?);
    Ok(Sha256::digest(&*bytes).into())
}

impl Backend {
    pub fn review_profile_export(&self, edit: &ProfileEdit) -> Result<ProfileExport, String> {
        if edit.server.jump_host_id.is_some() {
            return Err(
                "JSON export cannot preserve a jump route; keep this profile local.".into(),
            );
        }
        self.database()
            .with_server_route(
                &edit.server.id,
                rusqlite::TransactionBehavior::Deferred,
                |server, jump, _| {
                    ensure!(server == edit.server && jump.is_none());
                    ProfileExport::from_saved(&server)
                },
            )
            .map_err(|_| {
                "This profile changed or cannot be exported safely. Review the saved profile again."
                    .into()
            })
    }
}

impl ProfileExport {
    fn from_saved(server: &Server) -> Result<Self> {
        ensure!(server.jump_host_id.is_none());
        let kind = if server.is_teleport() {
            Kind::Teleport
        } else {
            Kind::Vibeshell
        };
        let candidate = Candidate {
            source: kind,
            _alias: "exported profile".into(),
            name: server.name.clone(),
            host: server.host.clone(),
            port: server.port,
            username: server.username.clone(),
            auth_type: server.auth_type.clone(),
            key_path: None,
            jump_host: None,
            _command: None,
            _forwarding: false,
            _tags: vec![],
            connection_kind: server.connection_kind,
            teleport_proxy: server.teleport_proxy.clone(),
        };
        let envelope = Preview {
            sources: vec![Source {
                kind,
                _label: "VibeShell".into(),
                _available: true,
                _path: None,
                _detail: "Single reviewed profile".into(),
            }],
            servers: vec![candidate],
            warnings: vec![],
        };
        let json = serde_json::to_vec_pretty(&envelope)?;
        ensure!((1..=LIMIT).contains(&(json.len() as u64)));
        let draft = envelope
            .servers
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("Empty export"))?
            .project()?;
        Ok(Self {
            id: server.id.clone(),
            revision: revision(server)?,
            draft,
            json,
        })
    }

    pub fn draft(&self) -> &ProfileDraft {
        &self.draft
    }

    /// Stage complete bytes, then recheck the reviewed source under the
    /// writer gate while publishing. Never overwrite a file or follow a
    /// target symlink, even when the native picker offered "replace".
    pub fn save(self, backend: &Backend, path: &Path) -> Result<(), String> {
        let parent = path
            .parent()
            .filter(|_| path.is_absolute() && path.file_name().is_some())
            .ok_or("Choose a new JSON file.")?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)
            .map_err(|_| "Cannot create a file in the chosen folder.")?;
        temp.write_all(&self.json)
            .and_then(|_| temp.as_file().sync_all())
            .map_err(|_| "Cannot write export bytes.")?;
        backend.database().with_server_route(
            &self.id,
            rusqlite::TransactionBehavior::Immediate,
            |server, jump, _| {
                ensure!(jump.is_none() && revision(&server)? == self.revision);
                temp.persist_noclobber(path).map_err(|_| anyhow::anyhow!("publish refused"))?;
                Ok(())
            },
        ).map_err(|_| "Export refused: the profile changed or the output file already exists or cannot be created.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ssh_import::{
            DetectedImportSource, ImportCandidate, ImportPreview, ImportSourceKind as LegacyKind,
        },
        Backend,
    };
    use serde_json::{json, Value};

    fn preview(kind: LegacyKind) -> ImportPreview {
        let teleport = kind == LegacyKind::Teleport;
        ImportPreview {
            sources: vec![DetectedImportSource {
                kind,
                label: kind.label().to_string(),
                available: true,
                path: Some("ignored-source-path".into()),
                detail: "ignored-source-detail".into(),
            }],
            servers: vec![ImportCandidate {
                source: kind,
                source_name: "602b698f-af92-46be-bfbd-f24c9d608261".into(),
                name: "lab".into(),
                host: "node.invalid".into(),
                port: if teleport { 22 } else { 2200 },
                username: "tester".into(),
                auth_type: AuthType::Password,
                key_path: None,
                jump_host: None,
                agent_forwarding: !teleport,
                post_login_command: (!teleport).then(|| "ignored-source-command".into()),
                tags: vec!["ignored-source-tag".into()],
                connection_kind: if teleport {
                    ConnectionKind::Teleport
                } else {
                    ConnectionKind::Ssh
                },
                teleport_proxy: teleport.then(|| "proxy.invalid:443".into()),
            }],
            warnings: Vec::new(),
        }
    }

    #[test]
    fn legacy_serializer_preserves_only_reviewed_endpoint_and_never_trust() {
        for kind in [
            LegacyKind::OpenSsh,
            LegacyKind::Putty,
            LegacyKind::Tabby,
            LegacyKind::Teleport,
        ] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("preview.json");
            let source = preview(kind);
            let json = serde_json::to_vec_pretty(&source).unwrap();
            fs::write(&path, &json).unwrap();
            let mut list = ImportList::read_cli_preview(&path).unwrap();
            assert_eq!(list.skipped, 0);
            assert_eq!(list.drafts.len(), 1);
            let draft = list.drafts.pop().unwrap();
            assert!(draft.tags == [format!("import:{}", kind.label().to_ascii_lowercase())]);
            assert_eq!(fs::read(&path).unwrap(), json);
            // Change the source after preview. Save must consume only the
            // reviewed snapshot; neither the CLI nor the file should reopen.
            fs::write(&path, b"changed").unwrap();
            let data = root.path().join("destination");
            let dest = Backend::open_at(&data).unwrap();
            let save = |credential| draft.save(&dest, "new".into(), credential, None, None);
            assert!(dest.profiles().unwrap().is_empty());
            let teleport = kind == LegacyKind::Teleport;
            if !teleport {
                assert!(save(None).is_err());
                assert!(dest.profiles().unwrap().is_empty());
            }
            save((!teleport).then(|| "  synthetic-fresh  ".into())).unwrap();
            drop(dest);
            let dest = Backend::open_at(&data).unwrap();
            assert!(dest.trusted_hosts().unwrap().is_empty());
            let host = dest.database().server_get_by_name("new").unwrap().unwrap();
            assert_eq!(host.host, "node.invalid");
            assert_ne!(host.id, source.servers[0].source_name);
            assert!(
                host.post_login_command.is_none()
                    && !host.agent_forwarding
                    && host.jump_host_id.is_none()
            );
            assert_eq!(host.is_teleport(), teleport);
            let secret = dest.database().credential_get("new").unwrap();
            if teleport {
                assert_eq!(host.teleport_proxy.as_deref(), Some("proxy.invalid:443"));
                assert!(secret.is_none());
            } else {
                let secret = secret.unwrap();
                assert!(secret.credential == "  synthetic-fresh  " && secret.key_path.is_none());
            }
            assert_eq!(fs::read(&path).unwrap(), b"changed");
        }
    }

    #[test]
    fn rejects_unknown_secret_or_trust_fields_and_missing_route_fields() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("preview.json");
        let first = serde_json::to_value(preview(LegacyKind::OpenSsh)).unwrap();
        let reject = |input: Value| {
            fs::write(&path, serde_json::to_vec(&input).unwrap()).unwrap();
            assert_eq!(
                ImportList::read_cli_preview(&path).err().as_deref(),
                Some(INVALID)
            );
        };
        for name in [
            "password",
            "privateKey",
            "id",
            "fingerprint",
            "knownHosts",
            "proxyCommand",
        ] {
            let mut invalid = first.clone();
            invalid["servers"][0][name] = json!("never-return-secret");
            reject(invalid);
        }
        for name in [
            "jumpHost",
            "teleportProxy",
            "connectionKind",
            "agentForwarding",
        ] {
            let mut invalid = first.clone();
            invalid["servers"][0].as_object_mut().unwrap().remove(name);
            reject(invalid);
        }
        let mut invalid = first.clone();
        invalid["sources"][0]["secret"] = json!("never-return-secret");
        reject(invalid);
        let mut invalid = first.clone();
        invalid["warnings"] = json!(["omitted route details"]);
        reject(invalid);
        let mut invalid = first.clone();
        invalid["servers"]
            .as_array_mut()
            .unwrap()
            .push(first["servers"][0].clone());
        reject(invalid);
        fs::write(&path, vec![0u8; LIMIT as usize + 1]).unwrap();
        assert!(ImportList::read_cli_preview(&path).is_err());
        #[cfg(unix)]
        {
            fs::write(&path, serde_json::to_vec(&first).unwrap()).unwrap();
            let other = root.path().join("alias");
            std::os::unix::fs::symlink(path, &other).unwrap();
            assert!(ImportList::read_cli_preview(&other).is_err());
        }
    }

    #[test]
    fn never_downgrades_an_unsupported_route_or_follows_a_key_reference() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("preview.json");
        let mut source = preview(LegacyKind::OpenSsh);
        let key = &mut source.servers[0];
        key.key_path = Some("ignored-source-file".into());
        key.auth_type = AuthType::KeyWithPassphrase;
        let first = key.clone();
        for (index, case) in ["jump", "proxy", "transport", "endpoint", "alias"]
            .into_iter()
            .enumerate()
        {
            let mut bad = first.clone();
            bad.name = format!("bad-{index}");
            match case {
                "jump" => bad.jump_host = Some("lab".into()),
                "proxy" => bad.teleport_proxy = Some("proxy.invalid".into()),
                "transport" => bad.connection_kind = ConnectionKind::Teleport,
                "endpoint" => bad.host = "user:secret@node.invalid".into(),
                "alias" => bad.name = first.source_name.clone(),
                _ => unreachable!(),
            }
            source.servers.push(bad);
        }
        fs::write(&path, serde_json::to_vec(&source).unwrap()).unwrap();
        let list = ImportList::read_cli_preview(&path).unwrap();
        assert_eq!(list.skipped, 5);
        assert_eq!(list.drafts.len(), 1);
        let key = &list.drafts[0];
        assert_eq!(key.target.name, "lab");
        assert!(key.login == Login::Key);
        let dest = Backend::open_at(&root.path().join("dest")).unwrap();
        assert!(key.save(&dest, "fresh".into(), None, None, None).is_err());
        assert!(dest.profiles().unwrap().is_empty() && dest.trusted_hosts().unwrap().is_empty());
    }

    #[test]
    fn profile_json_round_trip_is_private_and_no_clobber() {
        use crate::AddServerSpec;
        let root = tempfile::tempdir().unwrap();
        let source = Backend::open_at(&root.path().join("src")).unwrap();
        let spec = AddServerSpec {
            name: "lab".into(),
            host: "lab.invalid".into(),
            port: 2222,
            username: "testing".into(),
            auth_type: "password".into(),
            credential: Some("secret-not-for-export".into()),
            agent_forwarding: true,
            post_login_command: Some("login-not-for-export".into()),
            tags: vec!["tags-not-for-export".into()],
            group_name: Some("group-not-for-export".into()),
            ..Default::default()
        };
        let saved = source.add_profile(spec.clone()).unwrap();
        let edit = source.edit_profile(&saved.id).unwrap();
        let review = || source.review_profile_export(&edit).unwrap();
        let path = root.path().join("profile.json");
        fs::write(&path, b"unchanged").unwrap();
        assert!(review().save(&source, &path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"unchanged");
        #[cfg(unix)]
        {
            let alias = root.path().join("symlink");
            std::os::unix::fs::symlink(&path, &alias).unwrap();
            assert!(review().save(&source, &alias).is_err());
            assert_eq!(fs::read(&path).unwrap(), b"unchanged");
        }
        let path = root.path().join("new.json");
        review().save(&source, &path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let data = fs::read_to_string(&path).unwrap();
        assert!(!data.contains("-not-for-export") && !data.contains(&saved.id));
        let json: Value = serde_json::from_str(&data).unwrap();
        assert_eq!(json["servers"][0]["agentForwarding"], false);
        assert!(json["servers"][0]["postLoginCommand"].is_null());
        assert!(json["servers"][0]["keyPath"].is_null());
        assert!(json["servers"][0]["jumpHost"].is_null());
        assert_eq!(json["servers"][0]["tags"], json!([]));
        let dest = Backend::open_at(&root.path().join("dest")).unwrap();
        let draft = ImportList::read_cli_preview(&path)
            .unwrap()
            .drafts
            .pop()
            .unwrap();
        assert!(draft.save(&dest, "lab".into(), None, None, None).is_err());
        draft
            .save(&dest, "lab".into(), Some("fresh".into()), None, None)
            .unwrap();
        assert_eq!(dest.profiles().unwrap()[0].host, "lab.invalid");
        assert_ne!(dest.profiles().unwrap()[0].id, saved.id);
        assert!(dest.trusted_hosts().unwrap().is_empty());
        let frozen = review();
        let path = root.path().join("never-written.json");
        let mut modified = spec.clone();
        modified.host = "other.invalid".into();
        source.update_profile(edit.clone(), modified).unwrap();
        assert!(source.review_profile_export(&edit).is_err());
        assert!(frozen.save(&source, &path).is_err());
        assert!(!path.exists());
        let jump = source
            .add_profile(AddServerSpec {
                name: "jumping".into(),
                jump_host_id: Some(saved.id.clone()),
                group_name: None,
                ..spec
            })
            .unwrap();
        assert!(source
            .review_profile_export(&source.edit_profile(&jump.id).unwrap())
            .is_err());
    }
}
