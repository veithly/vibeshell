//! Explicit, single-use binary sync review. Keep exact bytes, never a lossy
//! size/mtime comparison. Bound both the snapshot and the rendered manifest.
use super::*;
use crate::files::{document, observation, Backend, SftpCommand, SftpResponse};
use crate::session::{Session, SessionState};
use russh_sftp::{client::RawSftpSession as Raw, protocol::Packet};
use std::{
    sync::Weak,
    time::{Duration, Instant},
};

type Transport = tokio::sync::Mutex<Option<russh::client::Handle<crate::ssh::ClientHandler>>>;

const SNAPSHOT: u64 = 64 * 1024 * 1024;
const CHANGED: &str = "Sync changed. Compare again.";
const UNCONFIRMED: &str = "Publication unconfirmed. Check the destination before retrying.";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SyncAction {
    AddFolder,
    AddFile,
    Replace,
    Identical,
    Conflict,
}

struct Entry {
    item: Item,
    action: SyncAction,
    attrs: Option<FileAttributes>,
    source: Vec<u8>,
    previous: Vec<u8>,
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.item.local == other.item.local
            && self.item.remote == other.item.remote
            && self.item.kind == other.item.kind
            && self.action == other.action
            && self.source == other.source
            && self.previous == other.previous
            && match (&self.attrs, &other.attrs) {
                (None, None) => true,
                (Some(a), Some(b)) => document::same_meta(a, b),
                _ => false,
            }
    }
}

// Only this module can create a plan. It is never cloned or serialized and
// exposes no file contents, even through SftpResponse's Debug impl.
pub struct SyncReview {
    listing: Arc<AtomicU64>,
    revision: u64,
    transport: Weak<Transport>,
    expires: Instant,
    local: PathBuf,
    remote: String,
    rules: UploadIgnoreConfig,
    scopes: rules::Sources,
    entries: Vec<Entry>,
}

impl std::fmt::Debug for SyncReview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncReview")
            .field("count", &self.entries.len())
            .finish()
    }
}

impl SyncReview {
    pub fn entries(&self) -> impl Iterator<Item = (SyncAction, &str)> {
        self.entries
            .iter()
            .map(|e| (e.action, e.item.remote.as_str()))
    }

    async fn check(
        &self,
        transfer: &Transfer,
        backend: &Backend,
        session: &Arc<Session>,
    ) -> Result<()> {
        ensure!(
            session.get_state().await == SessionState::Connected
                && backend
                    .sessions
                    .get(&session.id)
                    .await
                    .is_some_and(|s| Arc::ptr_eq(&s, session))
                && session
                    .get_ssh_handle_arc()
                    .await
                    .is_some_and(|handle| self.transport.ptr_eq(&Arc::downgrade(&handle))),
            CHANGED
        );
        transfer.check()?;
        ensure!(
            self.listing.load(Ordering::Acquire) == self.revision
                && self.expires > Instant::now()
                && backend.upload_rules()? == self.rules,
            CHANGED
        );
        Ok(())
    }
}

pub(in crate::files) async fn execute(
    command: SftpCommand,
    backend: &Backend,
    session: &Arc<Session>,
    listing: &Arc<AtomicU64>,
    cwd: Option<&str>,
    transfer: &Transfer,
) -> Result<SftpResponse> {
    ensure!(
        session.container.is_none() && session.teleport_target().await.is_none(),
        "Reviewed updates require direct SFTP"
    );
    let client = session
        .get_ssh_client()
        .await
        .context("SSH session closed")?;
    let transport = client.session_arc();
    let applying = matches!(command, SftpCommand::ApplyFolder(_));
    let mut review = match command {
        SftpCommand::CompareFolder {
            local,
            remote,
            revision,
        } => Box::new(SyncReview {
            local,
            remote,
            revision,
            listing: listing.clone(),
            transport: Arc::downgrade(&transport),
            expires: Instant::now() + Duration::from_secs(300),
            rules: backend.upload_rules()?,
            scopes: rules::Sources::default(),
            entries: Vec::new(),
        }),
        SftpCommand::ApplyFolder(plan) => plan,
        _ => unreachable!(),
    };
    ensure!(
        Arc::ptr_eq(&review.listing, listing)
            && review.transport.ptr_eq(&Arc::downgrade(&transport)),
        CHANGED
    );
    sync_target(cwd, &review.remote)?;
    review.check(transfer, backend, session).await?;
    let raw = Raw::new(client.open_sftp_channel().await?.into_stream());
    let version = raw.init().await?;
    ensure!(version.version == 3, "Expected SFTP v3");
    let supported = |name: &str| version.extensions.get(name).is_some_and(|v| v == "1");

    let (scan, scopes) = review.scan(&raw, transfer).await?;
    if scan.iter().any(|e| e.action == SyncAction::Replace) {
        ensure!(
            supported(document::RENAME),
            "Atomic replacement is unavailable; no files changed"
        );
    }
    review.check(transfer, backend, session).await?;
    if !applying {
        review.entries = scan;
        review.scopes = scopes;
        transfer.publish()?;
        return Ok(SftpResponse::FolderReview(review));
    }
    ensure!(review.entries == scan && review.scopes == scopes, CHANGED);
    drop((scan, scopes));
    let actions = || {
        review.entries.iter().filter(|e| {
            matches!(
                e.action,
                SyncAction::AddFolder | SyncAction::AddFile | SyncAction::Replace
            )
        })
    };
    transfer.0.total.store(
        actions().map(|e| e.source.len() as u64).sum(),
        Ordering::Release,
    );
    // Only preflight can return Err. Once publication starts, retain the
    // verified prefix even if cancellation wins during a later item.
    let mut written = Vec::new();
    let mut pending = actions();
    while let Some(entry) = pending.next() {
        // The full scan may predate minutes of staging. A new rule can
        // exclude this item or its parent even if both files are unchanged.
        let check = || async {
            if review.rules.respect_gitignore {
                review
                    .scopes
                    .verify(&review.local, &entry.item.local)
                    .await
                    .context("Cannot confirm .gitignore rules. Compare again.")?;
            }
            review.check(transfer, backend, session).await
        };
        let (unconfirmed, detail) = match entry
            .apply(&raw, supported(document::SYNC), transfer, &check)
            .await
        {
            Ok(Publication::Verified) => {
                written.push(entry.item.remote.clone());
                continue;
            }
            Ok(Publication::Unconfirmed(detail)) => (true, detail),
            Err(error) => (false, format!("{error:#}")),
        };
        return Ok(SftpResponse::FolderStopped {
            written,
            path: entry.item.remote.clone(),
            unconfirmed,
            remaining: pending.count(),
            detail,
        });
    }
    // A late cancel cannot undo the last verified rename or mkdir.
    let _ = transfer.publish();
    Ok(SftpResponse::FolderUpdated {
        written: written.len(),
    })
}

async fn stat(raw: &Raw, path: &str) -> Result<Option<FileAttributes>> {
    let attrs = match raw.lstat(path).await {
        Ok(reply) => reply.attrs,
        Err(Error::Status(s)) if s.status_code == StatusCode::NoSuchFile => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        document::regular(&attrs) || directory(&attrs),
        "Links or unknown file types cannot be synced"
    );
    observation::fixed_path(raw, path).await?;
    Ok(Some(attrs))
}

fn directory(attrs: &FileAttributes) -> bool {
    attrs.permissions.is_some_and(|m| m & 0o170000 == 0o040000)
}

async fn folder(raw: &Raw, path: &str) -> Result<()> {
    ensure!(
        stat(raw, if path.is_empty() { "/" } else { path })
            .await?
            .as_ref()
            .is_some_and(directory),
        CHANGED
    );
    Ok(())
}

async fn source(path: &Path, size: u64) -> Result<Vec<u8>> {
    ensure!(local_kind(path).await? == Kind::File(size), CHANGED);
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    options
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32);
    #[cfg(windows)]
    options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    let mut file = options.open(path).await?;
    let before = file.metadata().await?;
    ensure!(before.is_file() && before.len() == size, CHANGED);
    let mut data = vec![0; size as usize];
    file.read_exact(&mut data).await?;
    ensure!(
        file.read(&mut [0]).await? == 0
            && unchanged(&before, &file.metadata().await?)
            && local_kind(path).await? == Kind::File(size),
        CHANGED
    );
    Ok(data)
}

impl SyncReview {
    async fn scan(&self, raw: &Raw, transfer: &Transfer) -> Result<(Vec<Entry>, rules::Sources)> {
        let mut filter = rules::Filter::new(&self.local, self.rules.clone())?;
        let mut queue = VecDeque::from([(self.local.clone(), self.remote.clone(), 0usize, true)]);
        let mut remaining = SNAPSHOT;
        let mut paths = 0;
        let mut entries = Vec::new();
        let mut seen = 0;
        while let Some((dir, remote, depth, exists)) = queue.pop_front() {
            transfer.check()?;
            if exists {
                folder(raw, &remote).await?;
            }
            let names = filter.entries(transfer, &dir, seen + 1).await?;
            seen += names.len();
            ensure!(
                seen <= 512 && (depth < MAX_DEPTH || names.is_empty()),
                "Review up to 512 items and 32 levels at once"
            );
            for name in names {
                transfer.check()?;
                let local = dir.join(&name);
                let path = join_remote_child(&remote, &name);
                paths += path.len();
                ensure!(
                    path.len() <= 4096 && local.as_os_str().len() <= 4096 && paths <= 65536,
                    "Paths exceed the sync review limit"
                );
                let kind = local_kind(&local).await?;
                let attrs = if exists {
                    stat(raw, &path).await?
                } else {
                    None
                };
                let mut previous = Vec::new();
                let mut data = Vec::new();
                let action = match (kind, attrs.as_ref()) {
                    (Kind::Folder, Some(a)) if !directory(a) => SyncAction::Conflict,
                    (Kind::Folder, _) => {
                        queue.push_back((local.clone(), path.clone(), depth + 1, attrs.is_some()));
                        if attrs.is_some() {
                            continue;
                        }
                        SyncAction::AddFolder
                    }
                    (Kind::File(_), Some(a)) if directory(a) => SyncAction::Conflict,
                    (Kind::File(size), original) => {
                        remaining = remaining
                            .checked_sub(size)
                            .context("Sync review exceeds 64 MiB")?;
                        data = source(&local, size).await?;
                        if let Some(meta) = original {
                            let (checked, bytes) = observation::snapshot(raw, &path, remaining)
                                .await
                                .with_context(|| format!("Cannot compare {path}"))?;
                            ensure!(document::same_meta(meta, &checked), CHANGED);
                            remaining -= bytes.len() as u64;
                            previous = bytes;
                            if data == previous {
                                SyncAction::Identical
                            } else {
                                ensure!(meta.uid.is_some() && meta.gid.is_some()
                                    && meta.permissions.is_some_and(|m| m & 0o7200 == 0o200),
                                    "Cannot safely replace {path}: owner, mode or write access unavailable");
                                SyncAction::Replace
                            }
                        } else {
                            SyncAction::AddFile
                        }
                    }
                };
                entries.push(Entry {
                    item: Item {
                        local,
                        remote: path,
                        kind,
                        depth: depth + 1,
                    },
                    action,
                    attrs,
                    source: data,
                    previous,
                });
            }
        }
        Ok((entries, filter.sources()))
    }
}

enum Publication {
    Verified,
    Unconfirmed(String),
}

impl Entry {
    async fn unchanged(&self, raw: &Raw) -> Result<()> {
        match self.item.kind {
            Kind::Folder => ensure!(local_kind(&self.item.local).await? == Kind::Folder, CHANGED),
            Kind::File(size) => ensure!(
                source(&self.item.local, size).await? == self.source,
                CHANGED
            ),
        }
        let path = self.item.remote.as_str();
        folder(raw, path.rsplit_once('/').unwrap().0).await?;
        if let Some(previous) = &self.attrs {
            let (attrs, bytes) =
                observation::snapshot(raw, path, self.previous.len() as u64).await?;
            ensure!(
                document::same_meta(previous, &attrs) && bytes == self.previous,
                CHANGED
            );
        } else {
            ensure!(stat(raw, path).await?.is_none(), CHANGED);
        }
        Ok(())
    }

    async fn stage(
        &self,
        raw: &Raw,
        staged: &str,
        sync: bool,
        transfer: &Transfer,
    ) -> Result<FileAttributes> {
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(0o600);
        let handle = raw
            .open(
                staged,
                OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
                attrs,
            )
            .await?
            .handle;
        let prepared = async {
            let initial = raw.fstat(&handle).await?.attrs;
            ensure!(
                document::regular(&initial)
                    && initial.size == Some(0)
                    && initial.permissions == Some(0o100600),
                "Cannot verify private staging file"
            );
            let mut offset = 0;
            for bytes in self.source.chunks(32 * 1024) {
                transfer.check()?;
                raw.write(&handle, offset, bytes.to_vec()).await?;
                offset += bytes.len() as u64;
                transfer
                    .0
                    .copied
                    .fetch_add(bytes.len() as u64, Ordering::Release);
            }
            if let Some(original) = &self.attrs {
                ensure!(
                    original.uid == initial.uid && original.gid == initial.gid,
                    "Staging owner or group changed"
                );
                if initial.permissions != original.permissions {
                    let mut mode = FileAttributes::empty();
                    mode.permissions = original.permissions.map(|m| m & 0o777);
                    raw.fsetstat(&handle, mode).await?;
                }
            }
            if sync {
                raw.fsync(&handle).await?;
            }
            Ok::<_, anyhow::Error>(initial)
        }
        .await;
        let closed = raw.close(handle).await;
        let initial = prepared?;
        closed?;
        let (meta, bytes) = observation::snapshot(raw, staged, self.source.len() as u64).await?;
        let expected = self.attrs.as_ref().unwrap_or(&initial);
        ensure!(
            bytes == self.source
                && meta.permissions == expected.permissions
                && meta.uid == expected.uid
                && meta.gid == expected.gid,
            "Stage verification failed"
        );
        Ok(meta)
    }

    async fn apply<F: std::future::Future<Output = Result<()>>>(
        &self,
        raw: &Raw,
        sync: bool,
        transfer: &Transfer,
        check: &impl Fn() -> F,
    ) -> Result<Publication> {
        check().await?;
        self.unchanged(raw).await?;
        check().await?;
        let path = self.item.remote.as_str();
        let (parent, _) = path.rsplit_once('/').unwrap();
        // Cancellation can win until this individual publication. Once sent,
        // never retry it or unlink either name, including on a lost reply.
        let begin = || -> Result<()> {
            let child = Transfer::default();
            let mut current = transfer
                .0
                .child
                .lock()
                .map_err(|_| anyhow!("Transfer unavailable"))?;
            transfer.check()?;
            *current = Some(child.clone());
            drop(current);
            child.publish()
        };
        if self.action == SyncAction::AddFolder {
            begin()?;
            let result = async {
                raw.mkdir(path, FileAttributes::empty()).await?;
                folder(raw, path).await
            }
            .await;
            return Ok(match result {
                Ok(()) => Publication::Verified,
                Err(error) => Publication::Unconfirmed(format!("{error:#}")),
            });
        }
        let staged = format!("{parent}/.vibeshell-{}.part", uuid::Uuid::new_v4());
        let prepared = async {
            let meta = self.stage(raw, &staged, sync, transfer).await?;
            self.unchanged(raw).await?;
            ensure!(
                stat(raw, &staged)
                    .await?
                    .is_some_and(|s| document::same_meta(&s, &meta)),
                CHANGED
            );
            check().await?;
            begin()?;
            Ok::<_, anyhow::Error>(meta)
        }
        .await
        .with_context(|| format!("Not published. Check staging file: {staged}"))?;
        let publication = async {
            if self.action == SyncAction::Replace {
                let reply = raw
                    .extended(document::RENAME, document::payload(&staged, path))
                    .await?;
                ensure!(
                    matches!(reply, Packet::Status(s) if s.status_code == StatusCode::Ok),
                    UNCONFIRMED
                );
            } else {
                raw.rename(&staged, path).await?;
            }
            let (after, bytes) = observation::snapshot(raw, path, self.source.len() as u64).await?;
            ensure!(
                bytes == self.source
                    && after.permissions == prepared.permissions
                    && after.uid == prepared.uid
                    && after.gid == prepared.gid,
                UNCONFIRMED
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        Ok(match publication {
            Ok(()) => Publication::Verified,
            Err(error) => {
                Publication::Unconfirmed(format!("Check staging file: {staged}. {error:#}"))
            }
        })
    }
}
