//! Keep exclusions in the active native profile. Only consult .gitignore files
//! within the selected tree; never ask Git for parent, repository or global rules.
use super::{leaf, local_kind, Kind, Transfer, MAX_ENTRIES};
use crate::sftp::{
    directory_options_from, normalize_excludes, upload_exclude_matcher, UploadIgnoreConfig,
};
use crate::Backend;
use anyhow::{ensure, Context, Result};
use ignore::{
    gitignore::{Gitignore, GitignoreBuilder},
    overrides::Override,
};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};
use tokio::{fs, io::AsyncReadExt};

const SETTING: &str = "sftp_upload_ignore_v1";

fn decode(stored: Option<&str>) -> Result<UploadIgnoreConfig> {
    Ok(stored
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default())
}

impl Backend {
    pub fn upload_rules(&self) -> Result<UploadIgnoreConfig> {
        decode(self.database().get_setting(SETTING)?.as_deref())
    }

    pub fn save_upload_rules(
        &self,
        previous: &UploadIgnoreConfig,
        mut config: UploadIgnoreConfig,
    ) -> Result<UploadIgnoreConfig> {
        config.excluded_paths = normalize_excludes(config.excluded_paths);
        // Reject invalid overrides before replacing a working configuration.
        Filter::new(Path::new("."), config.clone())?;
        let stored = self.database().get_setting(SETTING)?;
        ensure!(
            &decode(stored.as_deref())? == previous,
            "Folder settings changed. Reopen Settings and try again."
        );
        self.database().replace_setting(
            SETTING,
            stored.as_deref(),
            &serde_json::to_string(&config)?,
        )?;
        Ok(config)
    }
}

const RULE_LIMIT: u64 = 4 * 1024 * 1024;

// The exact input to each matcher, including rules excluded from upload.
// A missing map key means the scanned directory had no .gitignore.
#[derive(Default, PartialEq)]
pub(super) struct Sources(HashMap<PathBuf, String>);

impl Sources {
    pub(super) async fn verify(&self, root: &Path, item: &Path) -> Result<()> {
        let parents = item
            .ancestors()
            .skip(1)
            .take_while(|dir| dir.starts_with(root))
            .collect::<Vec<_>>();
        ensure!(parents.last() == Some(&root), "Outside reviewed folder");
        for dir in parents.into_iter().rev() {
            ensure!(
                local_kind(dir).await? == Kind::Folder,
                "Local folder changed"
            );
            let current = read_scope(dir, RULE_LIMIT).await?;
            ensure!(
                self.0.get(dir) == current.as_ref(),
                ".gitignore changed in {}. Compare again.",
                dir.display()
            );
        }
        Ok(())
    }
}

async fn read_scope(dir: &Path, remaining: u64) -> Result<Option<String>> {
    let path = dir.join(".gitignore");
    let kind = match local_kind(&path).await {
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(None)
        }
        result => result?,
    };
    let Kind::File(size) = kind else {
        anyhow::bail!("Expected a regular .gitignore file");
    };
    ensure!(size <= remaining, ".gitignore files exceed 4 MiB in total");
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    options
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32);
    #[cfg(windows)]
    options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    let file = options.open(&path).await?;
    ensure!(
        file.metadata().await?.is_file() && local_kind(&path).await? == Kind::File(size),
        "Ignore file changed"
    );
    let mut content = String::new();
    file.take(size + 1).read_to_string(&mut content).await?;
    ensure!(content.len() as u64 == size, "Ignore file changed");
    Ok(Some(content))
}

pub(super) struct Filter {
    excluded: Override,
    respect_gitignore: bool,
    scopes: HashMap<PathBuf, Gitignore>,
    sources: Sources,
    remaining: u64,
}

impl Filter {
    pub(super) fn new(root: &Path, config: UploadIgnoreConfig) -> Result<Self> {
        let options = directory_options_from(config, None, None, false);
        Ok(Self {
            excluded: upload_exclude_matcher(root, &options).map_err(anyhow::Error::msg)?,
            respect_gitignore: options.respect_gitignore,
            scopes: HashMap::new(),
            sources: Sources::default(),
            remaining: RULE_LIMIT,
        })
    }

    pub(super) fn sources(self) -> Sources {
        self.sources
    }

    async fn load_scope(&mut self, dir: &Path) -> Result<()> {
        let Some(content) = read_scope(dir, self.remaining).await? else {
            return Ok(());
        };
        self.remaining -= content.len() as u64;
        let root = dir.to_owned();
        let (scope, content) = tokio::task::spawn_blocking(move || {
            let mut builder = GitignoreBuilder::new(root);
            for line in content.trim_start_matches('\u{feff}').lines() {
                builder.add_line(None, line)?;
            }
            builder.build().map(|scope| (scope, content))
        })
        .await??;
        self.sources.0.insert(dir.to_owned(), content);
        self.scopes.insert(dir.to_owned(), scope);
        Ok(())
    }

    fn ignored(&self, path: &Path, directory: bool) -> bool {
        if self.excluded.matched(path, directory).is_ignore() {
            return true;
        }
        // The closest matching file wins, including an explicit !exception.
        for scope in path.ancestors().skip(1).filter_map(|p| self.scopes.get(p)) {
            let matched = scope.matched(path, directory);
            if !matched.is_none() {
                return matched.is_ignore();
            }
        }
        false
    }

    pub(super) async fn entries(
        &mut self,
        transfer: &Transfer,
        dir: &Path,
        seen: usize,
    ) -> Result<BTreeSet<String>> {
        ensure!(
            local_kind(dir).await? == Kind::Folder,
            "Local folder changed"
        );
        if self.respect_gitignore {
            self.load_scope(dir)
                .await
                .with_context(|| format!("Cannot apply {}/.gitignore", dir.display()))?;
        }
        let mut names = BTreeSet::new();
        let mut read = fs::read_dir(dir).await?;
        while let Some(child) = read.next_entry().await? {
            transfer.check()?;
            if self.ignored(&child.path(), child.file_type().await?.is_dir()) {
                continue;
            }
            let name = child
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("Non-UTF-8 entry name"))?;
            leaf(&name)?;
            ensure!(
                seen + names.len() < MAX_ENTRIES,
                "Folder exceeds the entry limit"
            );
            ensure!(names.insert(name), "Duplicate directory entry");
        }
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_rules_replace_defaults_and_reject_stale_or_invalid_updates() {
        let profile = tempfile::tempdir().unwrap();
        let backend = Backend::open_at(profile.path()).unwrap();
        let original = backend.upload_rules().unwrap();
        assert_eq!(original, UploadIgnoreConfig::default());
        let custom = UploadIgnoreConfig {
            excluded_paths: vec!["build\\; *.tmp,build/\n# comment".into()],
            respect_gitignore: false,
        };
        let saved = backend.save_upload_rules(&original, custom).unwrap();
        assert_eq!(saved.excluded_paths, ["build/", "*.tmp"]);
        assert!(backend
            .save_upload_rules(&original, original.clone())
            .is_err());
        let invalid = UploadIgnoreConfig {
            excluded_paths: vec!["[z-a]".into()],
            respect_gitignore: true,
        };
        assert!(backend.save_upload_rules(&saved, invalid).is_err());
        drop(backend);
        let reopened = Backend::open_at(profile.path()).unwrap();
        assert_eq!(reopened.upload_rules().unwrap(), saved);
    }

    #[tokio::test]
    async fn root_limits_scope_and_nested_exceptions_do_not_override_explicit_excludes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("tree");
        let sub = root.join("src");
        fs::create_dir_all(&sub).await.unwrap();
        fs::write(tmp.path().join(".gitignore"), "src/\n")
            .await
            .unwrap();
        fs::write(root.join(".gitignore"), "\u{feff}*.log\n")
            .await
            .unwrap();
        fs::write(sub.join(".gitignore"), "!keep.log\n!target/\n")
            .await
            .unwrap();
        fs::create_dir(sub.join("target")).await.unwrap();
        for file in ["keep.log", "omit.log"] {
            fs::write(sub.join(file), "data").await.unwrap();
        }
        let transfer = Transfer::default();
        let mut filter = Filter::new(&root, UploadIgnoreConfig::default()).unwrap();
        assert!(filter
            .entries(&transfer, &root, 1)
            .await
            .unwrap()
            .contains("src"));
        let names = filter.entries(&transfer, &sub, 3).await.unwrap();
        assert_eq!(
            names,
            BTreeSet::from(["keep.log".into(), ".gitignore".into()])
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ignore_file_cannot_redirect_the_reader() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("tree");
        fs::create_dir(&root).await.unwrap();
        let other = tmp.path().join("other");
        fs::write(&other, "*").await.unwrap();
        fs::symlink(&other, root.join(".gitignore")).await.unwrap();
        let mut filter = Filter::new(&root, UploadIgnoreConfig::default()).unwrap();
        let result = filter
            .entries(&Transfer::default(), &root, 1)
            .await
            .unwrap_err();
        assert!(format!("{result:#}").contains("Links"));
    }
}
