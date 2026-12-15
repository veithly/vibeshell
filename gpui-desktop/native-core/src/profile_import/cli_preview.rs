//! Read the result of an explicitly chosen legacy "import --dry-run --json".
//! Never run the CLI, look up its defaults, follow embedded paths, call tsh,
//! or invoke the legacy import routine (which restores automatic actions).
use super::{displayable, Endpoint, ImportList, Login, ProfileDraft, MAX_ROWS};
use crate::{
    ssh_import::ImportSourceKind as Kind,
    storage::{AuthType, ConnectionKind},
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Deserializer};
use std::{collections::HashSet, fs, io::Read, net::IpAddr, path::Path};
use zeroize::Zeroizing;

const LIMIT: u64 = 2 * 1024 * 1024;
const INVALID: &str = "Choose a trusted VibeShell CLI import --dry-run --json preview without warnings. Nothing was imported.";

// Keep the wire format strict. In particular a missing route field is not a
// declaration that a direct connection was intended. Unknown fields (including
// credential and trust records) must fail the entire read, not be ignored.
fn nullable<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(d)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    sources: Vec<Source>,
    servers: Vec<Candidate>,
    warnings: Vec<String>,
}

#[derive(Deserialize)]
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

#[derive(Deserialize)]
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

impl Candidate {
    fn project(self) -> Result<ProfileDraft> {
        // The old OpenSSH exporter can truncate a jump chain, user and port.
        // Even a matching alias cannot establish the intended route.
        ensure!(self.jump_host.is_none());
        ensure!(displayable(&self.name) && uuid::Uuid::parse_str(&self.name).is_err());
        ensure!(!self.name.contains("://") && !self.name.starts_with("enc:v1:"));
        ensure!(self.port != 0 && displayable(&self.username) && displayable(&self.host));
        ensure!(
            !self.username.contains(['@', ':', '/', '\\'])
                && !self.username.contains(char::is_whitespace)
        );
        let login = match (self.connection_kind, self.source) {
            (ConnectionKind::Teleport, Kind::Teleport) => {
                ensure!(
                    self.port == 22
                        && self.key_path.is_none()
                        && self.auth_type == AuthType::Password
                );
                let proxy = self.teleport_proxy.as_deref().unwrap_or_default();
                ensure!(displayable(proxy));
                crate::teleport::TeleportTarget::new(proxy, &self.username, &self.host)?;
                Login::Teleport
            }
            (ConnectionKind::Ssh, Kind::OpenSsh | Kind::Putty | Kind::Tabby) => {
                ensure!(self.teleport_proxy.is_none());
                ensure!(
                    self.host.parse::<IpAddr>().is_ok()
                        || (self.host.len() <= 253
                            && self.host.split('.').all(|part| {
                                !part.is_empty()
                                    && part.len() <= 63
                                    && !part.starts_with('-')
                                    && !part.ends_with('-')
                                    && part.bytes().all(|b| {
                                        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
                                    })
                            }))
                );
                match self.auth_type {
                    AuthType::Password if self.key_path.is_none() => Login::Password,
                    AuthType::Key | AuthType::KeyWithPassphrase => Login::Key,
                    _ => anyhow::bail!("Inconsistent authentication metadata"),
                }
            }
            _ => anyhow::bail!("Inconsistent transport metadata"),
        };
        Ok(ProfileDraft {
            target: Endpoint {
                name: self.name,
                host: self.host,
                username: self.username,
                port: self.port,
            },
            login,
            // Never carry arbitrary tags, free-form source metadata or legacy IDs.
            tags: vec![format!(
                "import:{}",
                self.source.label().to_ascii_lowercase()
            )],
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
        ensure!(source.kind != Kind::Auto && kinds.insert(source.kind));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ssh_import::{DetectedImportSource, ImportCandidate, ImportPreview},
        Backend,
    };
    use serde_json::{json, Value};

    fn preview(kind: Kind) -> ImportPreview {
        let teleport = kind == Kind::Teleport;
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
        for kind in [Kind::OpenSsh, Kind::Putty, Kind::Tabby, Kind::Teleport] {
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
            let teleport = kind == Kind::Teleport;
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
        let first = serde_json::to_value(preview(Kind::OpenSsh)).unwrap();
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
        let mut source = preview(Kind::OpenSsh);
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
}
