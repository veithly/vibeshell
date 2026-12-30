//! Two phases on the original browser queue. The first is read-only; the
//! irreversible phase consumes one exact tree and never discovers new victims.
use super::{Sftp, SftpCommand, SftpEntry, SftpResponse, Transfer};
use russh_sftp::client::SftpSession;
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
mod local;
pub(crate) use local::identity;
mod remote;

const MAX_ENTRIES: usize = 4096;
const MAX_DEPTH: usize = 32;
const MAX_PATH: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    Link,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    Changed,
    Unsafe,
    Limit,
    Denied,
    Unavailable,
    Failed,
    Unconfirmed,
}

#[derive(Debug)]
pub struct Fault {
    pub path: String,
    pub issue: Issue,
}

#[derive(Debug)]
pub enum Outcome {
    Deleted,
    Failed {
        fault: Fault,
        removed: usize,
        remaining: usize,
    },
    Skipped,
}

#[derive(Debug)]
pub struct Report {
    pub outcomes: Vec<Outcome>,
    pub refreshed: Option<Vec<SftpEntry>>,
}

// Device, inode and change time on Unix. Windows records the creation time
// and attributes separately from the last-write time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Identity(u64, u64, i64, i64);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    kind: Kind,
    identity: Option<Identity>,
    size: u64,
    modified: Option<u32>,
    mode: Option<u32>,
}

impl Stamp {
    fn matches_entry(&self, entry: &SftpEntry) -> bool {
        let kind = if entry.is_dir {
            Some(Kind::Folder)
        } else {
            match entry.permissions.map(|mode| mode & 0o170000) {
                Some(0o120000) => Some(Kind::Link),
                Some(0o100000) => Some(Kind::File),
                None if entry.identity.is_some() => Some(Kind::File),
                _ => None,
            }
        };
        kind == Some(self.kind)
            && entry.identity == self.identity
            && entry.size == self.size
            && entry.modified == self.modified
    }

    fn same_directory(&self, other: &Self) -> bool {
        let key = |s: &Self| s.identity.map(|Identity(dev, ino, ..)| (dev, ino));
        self.kind == Kind::Folder && other.kind == Kind::Folder && key(self) == key(other)
    }
}

#[derive(Debug)]
pub struct Selection {
    listing: Arc<AtomicU64>,
    revision: u64,
    directory: String,
    entries: Vec<SftpEntry>,
}

impl Selection {
    fn valid(&self) -> bool {
        self.listing.load(Ordering::Acquire) == self.revision
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Node {
    path: String,
    stamp: Stamp,
}

impl Node {
    fn matches(&self, current: &Stamp) -> bool {
        // Removing children changes folder size and modification times.
        self.stamp == *current || self.stamp.same_directory(current)
    }
}

#[derive(Debug)]
pub struct Plan {
    selection: Selection,
    parent: Stamp,
    // Child before parent, in deterministic order, one branch per selection.
    branches: Vec<Vec<Node>>,
}

impl Plan {
    pub fn items(&self) -> impl Iterator<Item = (Kind, usize)> + '_ {
        self.branches
            .iter()
            .map(|nodes| (nodes.last().unwrap().stamp.kind, nodes.len() - 1))
    }

    pub fn current(&self, queue: &Sftp) -> bool {
        Arc::ptr_eq(&self.selection.listing, &queue.listing)
            && self.selection.valid()
            && queue.cwd().as_ref() == Some(&self.selection.directory)
    }
}

pub enum Operation {
    Review(Selection),
    Apply(Plan),
}

impl Operation {
    pub(super) fn selection(&self) -> &Selection {
        match self {
            Self::Review(s) => s,
            Self::Apply(p) => &p.selection,
        }
    }

    pub(super) fn for_queue(&self, queue: &Sftp) -> bool {
        Arc::ptr_eq(&self.selection().listing, &queue.listing) && self.selection().valid()
    }
}

fn safe_name(value: &str) -> bool {
    !matches!(value, "" | "." | "..")
        && !value.contains(['/', '\\'])
        && !value.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn child(parent: &str, name: &str) -> Result<String, Issue> {
    if !safe_name(name) {
        return Err(Issue::Unsafe);
    }
    let path = format!("{}/{name}", parent.trim_end_matches('/'));
    if path.len() > MAX_PATH {
        return Err(Issue::Limit);
    }
    Ok(path)
}

impl Sftp {
    pub const MAX_DELETE_SELECTION: usize = 256;

    pub fn listing_revision(&self) -> u64 {
        self.listing.load(Ordering::Acquire)
    }

    pub fn same_queue(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.listing, &other.listing)
    }

    pub fn review_delete(
        &self,
        directory: &str,
        entries: Vec<SftpEntry>,
    ) -> Result<(std::sync::mpsc::Receiver<super::Response>, Transfer), Issue> {
        let revision = self.listing_revision();
        if entries.is_empty() || entries.len() > Self::MAX_DELETE_SELECTION {
            return Err(Issue::Limit);
        }
        if self.cwd().as_deref() != Some(directory) {
            return Err(Issue::Changed);
        }
        let mut prefix = directory;
        if cfg!(windows) && self.is_local() {
            if !directory
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
                || directory.as_bytes().get(1) != Some(&b':')
            {
                return Err(Issue::Unsafe);
            }
            prefix = &directory[2..];
        }
        if !prefix.starts_with('/') || (prefix != "/" && !prefix[1..].split('/').all(safe_name)) {
            return Err(Issue::Unsafe);
        }
        let mut seen = HashSet::new();
        for entry in &entries {
            if child(directory, &entry.name)? != entry.path || !seen.insert(&entry.path) {
                return Err(Issue::Unsafe);
            }
        }
        let request = Operation::Review(Selection {
            listing: self.listing.clone(),
            revision,
            directory: directory.into(),
            entries,
        });
        let cancel = Transfer::default();
        let rx = self
            .send(SftpCommand::Delete(request), cancel.clone())
            .map_err(|_| Issue::Unavailable)?;
        Ok((rx, cancel))
    }
}

impl SftpCommand {
    pub fn confirm_delete(plan: Plan) -> Self {
        Self::Delete(Operation::Apply(plan))
    }
}

pub(super) enum Store<'a> {
    Local,
    Remote(&'a SftpSession),
}

impl Store<'_> {
    async fn stat(&self, path: &str) -> Result<Stamp, Issue> {
        match self {
            Self::Local => local::stat(path),
            Self::Remote(sftp) => remote::stat(sftp, path).await,
        }
    }

    async fn names(&self, path: &str, limit: usize) -> Result<Vec<String>, Issue> {
        match self {
            Self::Local => local::names(path, limit),
            Self::Remote(sftp) => remote::names(sftp, path, limit).await,
        }
    }

    async fn refresh(&self, path: &str) -> Option<Vec<SftpEntry>> {
        match self {
            Self::Local => crate::local_files::entries(std::path::Path::new(path)).ok(),
            Self::Remote(sftp) => super::remote_entries(sftp, path).await.ok(),
        }
    }
}

fn fault(path: &str, issue: Issue) -> Fault {
    Fault {
        path: path.into(),
        issue,
    }
}

struct Scan<'a> {
    selection: &'a Selection,
    cancel: &'a Transfer,
    deadline: Instant,
}

impl Scan<'_> {
    fn check(&self) -> Result<(), Issue> {
        if !self.selection.valid() || self.cancel.canceled() {
            return Err(Issue::Changed);
        }
        if Instant::now() >= self.deadline {
            return Err(Issue::Limit);
        }
        Ok(())
    }

    async fn tree(&self, store: &Store<'_>) -> Result<(Stamp, Vec<Vec<Node>>), (usize, Fault)> {
        let dir = &self.selection.directory;
        self.check().map_err(|e| (0, fault(dir, e)))?;
        let parent = store.stat(dir).await.map_err(|e| (0, fault(dir, e)))?;
        if parent.kind != Kind::Folder {
            return Err((0, fault(dir, Issue::Changed)));
        }
        let mut left = MAX_ENTRIES - self.selection.entries.len();
        let mut branches = Vec::new();
        for (index, entry) in self.selection.entries.iter().enumerate() {
            let mut nodes = Vec::new();
            let mut pending = vec![(entry.path.clone(), 1, None)];
            while let Some((path, depth, visited)) = pending.pop() {
                let failed = |e| (index, fault(&path, e));
                self.check().map_err(failed)?;
                if let Some(stamp) = visited {
                    nodes.push(Node { path, stamp });
                    continue;
                }
                let stamp = store.stat(&path).await.map_err(failed)?;
                if depth == 1 && !stamp.matches_entry(entry) {
                    return Err(failed(Issue::Changed));
                }
                if let (Some(Identity(dev, ..)), Some(Identity(root, ..))) =
                    (stamp.identity, parent.identity)
                {
                    if dev != root {
                        return Err(failed(Issue::Unsafe));
                    }
                }
                if stamp.kind == Kind::Folder {
                    let mut names = store.names(&path, left).await.map_err(failed)?;
                    if depth >= MAX_DEPTH && !names.is_empty() {
                        return Err(failed(Issue::Limit));
                    }
                    names.sort_unstable();
                    if names.windows(2).any(|pair| pair[0] == pair[1]) {
                        return Err(failed(Issue::Unsafe));
                    }
                    left -= names.len();
                    pending.push((path.clone(), depth, Some(stamp)));
                    for name in names.into_iter().rev() {
                        pending.push((child(&path, &name).map_err(failed)?, depth + 1, None));
                    }
                } else {
                    nodes.push(Node { path, stamp });
                }
            }
            branches.push(nodes);
        }
        Ok((parent, branches))
    }
}

pub(super) async fn execute<F, Fut>(
    operation: Operation,
    cwd: Option<String>,
    store: Store<'_>,
    cancel: &Transfer,
    connected: F,
) -> SftpResponse
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let selection = operation.selection();
    let scan = Scan {
        selection,
        cancel,
        deadline: Instant::now() + Duration::from_secs(120),
    };
    let dir = &selection.directory;
    let tree = if cwd.as_ref() != Some(dir) || !connected().await {
        Err((0, fault(dir, Issue::Changed)))
    } else {
        scan.tree(&store).await
    };
    let Operation::Apply(plan) = &operation else {
        let Operation::Review(selection) = operation else {
            unreachable!()
        };
        return SftpResponse::DeleteReview(
            tree.map(|(parent, branches)| Plan {
                selection,
                parent,
                branches,
            })
            .map_err(|(_, fault)| fault),
        );
    };
    let mut report = Report {
        outcomes: plan.branches.iter().map(|_| Outcome::Skipped).collect(),
        refreshed: None,
    };
    // Never start a batch if *any* reviewed branch changed before confirmation.
    let verified = tree.and_then(|(parent, branches)| {
        if !parent.same_directory(&plan.parent) {
            return Err((0, fault(dir, Issue::Changed)));
        }
        for (index, (old, now)) in plan.branches.iter().zip(branches).enumerate() {
            if old != &now {
                return Err((index, fault(&selection.entries[index].path, Issue::Changed)));
            }
        }
        Ok(())
    });
    if let Err((index, fault)) = verified {
        report.outcomes[index] = Outcome::Failed {
            fault,
            removed: 0,
            remaining: plan.branches[index].len() - 1,
        };
    } else {
        let mut local_batch = local::Batch::new(&plan.branches);
        'batch: for (index, nodes) in plan.branches.iter().enumerate() {
            let parents: std::collections::HashMap<_, _> = nodes
                .iter()
                .filter(|n| n.stamp.kind == Kind::Folder)
                .map(|n| (n.path.as_str(), &n.stamp))
                .collect();
            for (removed, node) in nodes.iter().enumerate() {
                let result = async {
                    scan.check()?;
                    let (dir, _) = node.path.rsplit_once('/').ok_or(Issue::Unsafe)?;
                    let parent = parents.get(dir).copied().unwrap_or(&plan.parent);
                    if let Store::Remote(sftp) = &store {
                        remote::verify(sftp, node, parent).await?;
                    }
                    // The last metadata request may have waited on the wire.
                    // Recheck ownership and the listing immediately before I/O.
                    if !connected().await {
                        return Err(Issue::Unavailable);
                    }
                    scan.check()?;
                    match &store {
                        Store::Local => local_batch.remove(node, parent),
                        Store::Remote(sftp) => remote::remove(sftp, node).await,
                    }
                }
                .await;
                if let Err(issue) = result {
                    report.outcomes[index] = Outcome::Failed {
                        fault: fault(&node.path, issue),
                        removed,
                        remaining: nodes.len() - removed - 1,
                    };
                    if matches!(issue, Issue::Denied | Issue::Failed) {
                        continue 'batch;
                    }
                    break 'batch;
                }
            }
            report.outcomes[index] = Outcome::Deleted;
        }
    }
    if selection.valid()
        && connected().await
        && store
            .stat(dir)
            .await
            .is_ok_and(|s| s.same_directory(&plan.parent))
    {
        report.refreshed = store.refresh(dir).await;
    }
    SftpResponse::Deleted(report)
}
