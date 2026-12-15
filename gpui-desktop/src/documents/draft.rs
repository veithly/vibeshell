//! Drafts are explicit, encrypted, device-local snapshots. They are not
//! workspace metadata, credentials, connection instructions or file writes.
use super::Document;
use crate::terminal::PreferenceStore;
use gpui::App;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use vibeshell_native_core::{session::session::DocumentEndpoint, storage::Crypto};

const MAX_ENVELOPE: u64 = 16 * 1024 * 1024;
const MAX_RECORDS: usize = 64;

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Origin {
    name: String,
    endpoint: Option<DocumentEndpoint>,
}

impl Origin {
    fn matches(&self, profile: &str, current: Option<&DocumentEndpoint>) -> bool {
        matches!((&self.endpoint, current), (Some(expected), Some(actual))
            if expected.profile_id == profile && expected == actual)
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Draft {
    version: u8,
    path: String,
    profile: Option<Origin>,
    original: String,
    pub text: String,
}

impl Draft {
    pub fn capture(doc: &Document, cx: &App) -> Result<Self, String> {
        if doc.preview.is_binary() {
            return Err("Cannot draft a read-only preview.".into());
        }
        let path = doc
            .remote
            .as_ref()
            .map(|r| r.path.as_str())
            .or_else(|| doc.path.to_str())
            .ok_or("This filename cannot be stored as a UTF-8 draft.")?;
        let draft = Self {
            version: 1,
            path: path.to_owned(),
            profile: doc.remote.as_ref().map(|r| Origin {
                name: r.title.clone(),
                endpoint: r
                    .queue
                    .document_endpoint()
                    .filter(|endpoint| endpoint.profile_id == r.profile)
                    .cloned(),
            }),
            original: doc.original.clone(),
            text: doc.editor.read(cx).value().to_string(),
        };
        draft.validate()?;
        Ok(draft)
    }

    fn validate(&self) -> Result<(), String> {
        if self.version != 1
            || self.path.is_empty()
            || self.path.len() > 32 * 1024
            || self.path.chars().any(char::is_control)
            || self.text.len() > 4 * 1024 * 1024
            || self.original.len() > 4 * 1024 * 1024
            || self.text.contains('\0')
            || self.original.contains('\0')
        {
            return Err("Only UTF-8 drafts up to 4 MiB with a valid path can be kept.".into());
        }
        Ok(())
    }

    pub fn title(&self) -> String {
        match &self.profile {
            Some(origin) => format!("SFTP · {} · {}", origin.name, self.path),
            None => format!("Local · {}", self.path),
        }
    }

    pub fn can_apply(&self, doc: &Document, cx: &App) -> bool {
        if doc.preview.is_binary()
            || doc.dirty
            || doc.saving
            || doc.remote_attempt.is_some()
            || doc.original != self.original
            || doc.editor.read(cx).value().as_ref() != self.original
        {
            return false;
        }
        match (&self.profile, &doc.remote) {
            (Some(origin), Some(remote)) => {
                remote.path == self.path
                    && origin.matches(&remote.profile, remote.queue.document_endpoint())
            }
            (None, None) => doc.path.to_str() == Some(self.path.as_str()),
            _ => false,
        }
    }
}

pub(super) fn root(cx: &App) -> Option<PathBuf> {
    cx.try_global::<PreferenceStore>()?
        .0
        .as_ref()
        .ok()
        .map(|p| p.join("file-drafts-v1"))
}

fn directory(path: &Path, create: bool) -> Result<bool, String> {
    if !path.is_absolute() {
        return Err("Invalid draft location.".into());
    }
    if create {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .recursive(true)
            .create(path)
            .map_err(|e| e.to_string())?;
    }
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !create => return Ok(false),
        _ => return Err("Draft location is not a private directory.".into()),
    }
    let mut keys = 0;
    for name in ["file_drafts.key", "file_drafts.salt", "file_drafts.lock"] {
        match fs::symlink_metadata(path.join(name)) {
            Ok(m) if m.is_file() && m.len() <= 4096 => {
                if name != "file_drafts.lock" {
                    keys += 1;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err("Draft key is missing or invalid.".into()),
        }
    }
    // A crash may leave a directory or lock before the first key is created.
    // Never create fresh key material over records from a prior identity.
    if keys == 0 {
        for item in fs::read_dir(path).map_err(|e| e.to_string())? {
            let p = item.map_err(|e| e.to_string())?.path();
            if p.extension().is_some_and(|e| e == "vsdraft") {
                return Err("Draft keys are missing. Recover the original keys first.".into());
            }
        }
        return Ok(create);
    }
    if keys != 2 {
        return Err("Draft key is incomplete. Recover the original keys first.".into());
    }
    Ok(true)
}

pub(super) fn list(root: &Path) -> Result<Vec<PathBuf>, String> {
    if !directory(root, false)? {
        return Ok(vec![]);
    }
    let mut paths = vec![];
    for item in fs::read_dir(root).map_err(|e| e.to_string())? {
        let path = item.map_err(|e| e.to_string())?.path();
        if path.extension().is_some_and(|e| e == "vsdraft") {
            paths.push(path);
        }
        if paths.len() > MAX_RECORDS {
            return Err("Too many drafts. Back up your draft directory before continuing.".into());
        }
    }
    paths.sort();
    Ok(paths)
}

pub(super) fn keep(root: &Path, draft: &Draft) -> Result<PathBuf, String> {
    draft.validate()?;
    // Never recreate vanished key material when existing records are present.
    if root.try_exists().map_err(|e| e.to_string())? && list(root)?.len() >= MAX_RECORDS {
        return Err("Delete an old draft before keeping another (64 maximum).".into());
    }
    directory(root, true)?;
    let encoded = serde_json::to_vec(draft).map_err(|_| "Cannot encode draft.")?;
    if encoded.len() as u64 + 28 > MAX_ENVELOPE {
        return Err("Draft is too large to store.".into());
    }
    let cipher = Crypto::for_document_drafts(root).map_err(|_| "Cannot load the draft key.")?;
    let bytes = cipher
        .encrypt(&encoded)
        .map_err(|_| "Cannot protect draft.")?;
    let mut tmp = NamedTempFile::new_in(root).map_err(|e| e.to_string())?;
    tmp.write_all(&bytes).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    let path = tmp.path().with_extension("vsdraft");
    tmp.persist_noclobber(&path)
        .map_err(|e| e.error.to_string())?;
    Ok(path)
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > MAX_ENVELOPE {
        return Err("Not a regular bounded draft.".into());
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| f.take(MAX_ENVELOPE + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_ENVELOPE {
        return Err("Draft is too large.".into());
    }
    Ok(bytes)
}

pub(super) struct Reviewed {
    pub draft: Draft,
    path: PathBuf,
    encrypted: Vec<u8>,
}

pub(super) fn load(root: &Path, path: PathBuf) -> Result<Reviewed, String> {
    if path.parent() != Some(root) || !directory(root, false)? {
        return Err("Draft not found in this profile.".into());
    }
    let encrypted = read(&path)?;
    let bytes = Crypto::for_document_drafts(root)
        .and_then(|k| k.decrypt(&encrypted))
        .map_err(|_| "Cannot authenticate this draft. Kept the original intact.")?;
    let draft: Draft = serde_json::from_slice(&bytes).map_err(|_| "Invalid draft record.")?;
    draft.validate()?;
    Ok(Reviewed {
        draft,
        path,
        encrypted,
    })
}

impl Reviewed {
    pub fn delete(&self, root: &Path) -> Result<(), String> {
        if self.path.parent() != Some(root)
            || !directory(root, false)?
            || read(&self.path)? != self.encrypted
        {
            return Err("Draft changed since review; not removed.".into());
        }
        fs::remove_file(&self.path).map_err(|e| e.to_string())
    }
}

pub(super) fn export(path: &Path, text: &str) -> Result<(), String> {
    let dir = path.parent().ok_or("Choose a new file.")?;
    let mut temp = NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    temp.write_all(text.as_bytes())
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    temp.persist_noclobber(path)
        .map_err(|e| e.error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_not_profile_name_or_id_alone_determines_restoration() {
        let endpoint = DocumentEndpoint {
            profile_id: "same".into(),
            host: "fixture.test".into(),
            port: 22,
            username: "reader".into(),
            jump_host_id: None,
            teleport_proxy: None,
        };
        let origin = Origin {
            name: "Name".into(),
            endpoint: Some(endpoint.clone()),
        };
        assert!(origin.matches("same", Some(&endpoint)));
        assert!(!origin.matches("same", None));
        assert!(!origin.matches("other", Some(&endpoint)));
        for changed in [
            DocumentEndpoint {
                host: "other.test".into(),
                ..endpoint.clone()
            },
            DocumentEndpoint {
                port: 2222,
                ..endpoint.clone()
            },
            DocumentEndpoint {
                username: "writer".into(),
                ..endpoint.clone()
            },
            DocumentEndpoint {
                jump_host_id: Some("hop".into()),
                ..endpoint.clone()
            },
            DocumentEndpoint {
                teleport_proxy: Some("proxy.test".into()),
                ..endpoint.clone()
            },
        ] {
            assert!(!origin.matches("same", Some(&changed)));
        }
        let unknown = Origin {
            name: origin.name,
            endpoint: None,
        };
        assert!(!unknown.matches("same", None));
    }

    #[test]
    fn interrupted_create_changed_records_and_copy_collisions_fail_safely() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("drafts");
        let d = Draft {
            version: 1,
            path: "/untouched.txt".into(),
            profile: None,
            original: "original".into(),
            text: "only in this draft".into(),
        };
        fs::create_dir(&root).unwrap();
        assert!(list(&root).unwrap().is_empty());
        let path = keep(&root, &d).unwrap();
        let encrypted = fs::read(&path).unwrap();
        assert!(
            !encrypted
                .windows(d.text.len())
                .any(|w| w == d.text.as_bytes())
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for private in [
                path.clone(),
                root.join("file_drafts.key"),
                root.join("file_drafts.salt"),
            ] {
                assert_eq!(
                    fs::metadata(private).unwrap().permissions().mode() & 0o077,
                    0
                );
            }
        }
        fs::write(root.join(".tmp-orphan"), b"incomplete").unwrap();
        assert_eq!(list(&root).unwrap(), vec![path.clone()]);
        let item = load(&root, path.clone()).unwrap();
        assert!(item.draft == d);
        assert!(load(dir.path(), path.clone()).is_err());
        let mut changed = encrypted;
        changed[0] ^= 1;
        fs::write(&path, changed).unwrap();
        assert!(load(&root, path.clone()).is_err());
        assert!(item.delete(&root).is_err() && path.exists());
        let out = dir.path().join("new-copy.txt");
        export(&out, &d.text).unwrap();
        assert!(export(&out, "do not overwrite").is_err());
        assert_eq!(fs::read_to_string(&out).unwrap(), d.text);
        fs::remove_file(root.join("file_drafts.salt")).unwrap();
        assert!(keep(&root, &d).is_err());
        fs::remove_file(root.join("file_drafts.key")).unwrap();
        assert!(keep(&root, &d).is_err());
        assert!(!root.join("file_drafts.key").exists());
        assert!(path.exists());
    }
}
