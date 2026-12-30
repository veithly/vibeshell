//! Selection affects the *next* launch, never an existing window, its files
//! or a running socket. Each profile has independent keys and its own DB.
use crate::{
    backend::{check_preview_entry, checked_data_dir},
    Backend,
};
use anyhow::{ensure, Result};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const POINTER: &str = "active-profile";
const PENDING: &str = "pending-profile";
const ORIGINAL: &str = "original";

fn identifier(s: &str) -> bool {
    Uuid::parse_str(s).is_ok_and(|v| v.to_string() == s)
}

fn selection(home: &Path, pointer: &str) -> Result<String> {
    check_preview_entry(home, pointer, false)?;
    let file = home.join(pointer);
    match file.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(ORIGINAL.into()),
        Err(e) => return Err(e.into()),
        Ok(m) => ensure!(m.len() <= 36),
    }
    let name = fs::read_to_string(file)?;
    ensure!(name == ORIGINAL || identifier(&name));
    Ok(name)
}

fn resolve(home: &Path, name: &str) -> Result<PathBuf> {
    if name == ORIGINAL {
        return Ok(home.to_owned());
    }
    ensure!(identifier(name));
    check_preview_entry(home, "profiles", true)?;
    let parent = home.join("profiles");
    check_preview_entry(&parent, name, true)?;
    let path = parent.join(name);
    let resolved = checked_data_dir(&path).map_err(anyhow::Error::msg)?;
    ensure!(resolved == path && path.join("vibeshell.db").symlink_metadata()?.is_file());
    Ok(path)
}

pub(crate) fn selected_dir(home: &Path) -> Result<PathBuf, String> {
    selection(home,POINTER).and_then(|id|resolve(home,&id))
        .map_err(|_| "The selected GPUI profile is missing or invalid. Check active-profile and the profiles folder; no other database was opened.".into())
}

// An imported profile has already been initialized. Never let startup silently
// replace its missing database or issue a fresh key for existing ciphertext.
fn verify_imported(path: &Path) -> Result<()> {
    use crate::storage::Crypto;
    use rusqlite::{Connection, OpenFlags, OptionalExtension};
    use zeroize::Zeroizing;
    let db = path.join("vibeshell.db");
    ensure!(db.metadata()?.len() > 0);
    let conn = Connection::open_with_flags(
        &db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    conn.pragma_update(None, "trusted_schema", "OFF")?;
    let tables:usize=conn.query_row("SELECT count(*) FROM sqlite_schema WHERE type='table' AND name IN ('servers','groups','server_credentials','database_connections','agent_activity','settings','command_snippets','plugin_installations','tunnel_configs','command_history','recordings')",[],|r|r.get(0))?;
    ensure!(tables == 11);
    let read = |sql: &str| -> Result<Option<String>> {
        Ok(conn.query_row(sql, [], |row| row.get(0)).optional()?)
    };
    let ssh=read("SELECT credential FROM server_credentials WHERE credential!='' UNION ALL SELECT passphrase FROM server_credentials WHERE passphrase!='' UNION ALL SELECT payload FROM agent_activity LIMIT 1")?;
    let proxy = read("SELECT value FROM settings WHERE key='outbound_proxy_v1'")?
        .map(|s| serde_json::from_str::<serde_json::Value>(&s))
        .transpose()?;
    let encrypted_proxy = proxy
        .as_ref()
        .and_then(|v| v["encryptedPassword"].as_str())
        .filter(|s| !s.is_empty());
    let login = read(
        "SELECT password_encrypted FROM database_connections WHERE password_encrypted!='' LIMIT 1",
    )?;
    let verify = |name: &str, text: &str| -> Result<()> {
        let key = Zeroizing::new(fs::read_to_string(path.join(format!("{name}.key")))?);
        let salt = fs::read(path.join(format!("{name}.salt")))?;
        let crypto = Crypto::from_backup_material(&key, &salt)?;
        let _proof = Zeroizing::new(crypto.decrypt_base64(text)?);
        Ok(())
    };
    if let Some(ssh) = ssh {
        verify(
            "ssh_credentials",
            ssh.strip_prefix("enc:v1:")
                .ok_or_else(|| anyhow::anyhow!("unencrypted data"))?,
        )?;
    } else if let Some(proxy) = encrypted_proxy {
        verify("ssh_credentials", proxy)?;
    }
    if let Some(secret) = login {
        verify("gpui_dbconn", &secret)?;
    }
    Ok(())
}

fn open_existing(home: &Path, path: &Path) -> Result<Backend, String> {
    if path != home {
        verify_imported(path).map_err(|_|"This imported profile is damaged or its keys are unavailable. Restore its database and keys or select another profile.")?;
    }
    Backend::open_at(path)
}

fn lock_selection(home: &Path) -> Result<fs::File> {
    check_preview_entry(home, "profile-selection.lock", false)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join("profile-selection.lock"))?;
    file.try_lock()?;
    Ok(file)
}

pub struct StartupProfile {
    id: String,
    pub current: bool,
    pub selected: bool,
}

impl StartupProfile {
    pub fn same_profile(&self, other: &Self) -> bool {
        self.id == other.id
    }
    pub fn imported_id(&self) -> Option<&str> {
        (self.id != ORIGINAL).then(|| &self.id[..8])
    }
}

impl Backend {
    pub fn profile_path(&self) -> &Path {
        &self.profile_root
    }

    pub(crate) fn open_selected(home: &Path) -> Result<Self, String> {
        let home = checked_data_dir(home)?;
        if !home.try_exists().map_err(|e| e.to_string())? {
            return Self::open_at(&home);
        }
        let _lock = lock_selection(&home).map_err(|_| {
            "Cannot lock the profile selection. Close the other startup window and try again."
        })?;
        let mut backend = if home.join(PENDING).try_exists().map_err(|e| e.to_string())? {
            let next = selection(&home, PENDING)
                .and_then(|id| resolve(&home, &id))
                .map_err(|_| {
                    "The requested profile is missing or invalid. Choose a recovery profile."
                })?;
            // Keep existing CLI clients with the current desktop until the new
            // database has actually opened. An older window may still own it.
            let active = selected_dir(&home).ok();
            let _owner = if let Some(path) = active.filter(|path| *path != next) {
                let owner = path.join("agent-services/owner.lock");
                if owner.try_exists().map_err(|e| e.to_string())? {
                    let handle = fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(owner)
                        .map_err(|e| e.to_string())?;
                    handle
                        .try_lock()
                        .map_err(|_| "Stop CLI & MCP in the previous profile before switching.")?;
                    Some(handle)
                } else {
                    None
                }
            } else {
                None
            };
            let opened = open_existing(&home, &next)?;
            fs::rename(home.join(PENDING), home.join(POINTER))
                .map_err(|_| "Could not activate the selected profile.")?;
            opened
        } else {
            open_existing(&home, &selected_dir(&home)?)?
        };
        backend.home_root = home;
        Ok(backend)
    }

    pub(crate) fn lock_current_profile(&self) -> Result<fs::File> {
        let lock = lock_selection(&self.home_root)?;
        ensure!(
            selected_dir(&self.home_root).map_err(anyhow::Error::msg)? == self.profile_root,
            "This profile is no longer active. Reopen VibeShell before starting CLI & MCP."
        );
        Ok(lock)
    }

    pub fn startup_profiles(&self) -> Result<Vec<StartupProfile>, String> {
        Self::profile_choices(&self.home_root, Some(&self.profile_root))
    }

    pub fn recovery_profiles() -> Result<Vec<StartupProfile>, String> {
        Self::profile_choices(&Self::home_dir()?, None)
    }

    fn profile_choices(home: &Path, current: Option<&Path>) -> Result<Vec<StartupProfile>, String> {
        let list = || -> Result<Vec<StartupProfile>> {
            let selected = if home.join(PENDING).try_exists()? {
                selection(home, PENDING)
            } else {
                selection(home, POINTER)
            }
            .ok();
            check_preview_entry(home, "profiles", true)?;
            let mut names = vec![ORIGINAL.to_owned()];
            match fs::read_dir(home.join("profiles")) {
                Ok(items) => {
                    for item in items {
                        let item = item?;
                        let Some(name) = item.file_name().to_str().map(str::to_owned) else {
                            continue;
                        };
                        if identifier(&name) && resolve(home, &name).is_ok() {
                            names.push(name);
                        }
                    }
                }
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
            names[1..].sort();
            names
                .into_iter()
                .map(|id| {
                    Ok(StartupProfile {
                        current: Some(resolve(home, &id)?.as_path()) == current,
                        selected: selected.as_ref() == Some(&id),
                        id,
                    })
                })
                .collect()
        };
        list().map_err(|_| "Cannot read the GPUI profile list.".into())
    }

    pub fn select_on_restart(&self, profile: &StartupProfile) -> Result<(), String> {
        Self::schedule_selection(&self.home_root, profile)
    }

    pub fn recover_on_restart(profile: &StartupProfile) -> Result<(), String> {
        Self::schedule_selection(&Self::home_dir()?, profile)
    }

    fn schedule_selection(home: &Path, profile: &StartupProfile) -> Result<(), String> {
        let save = || -> Result<()> {
            let _lock = lock_selection(home)?;
            resolve(home, &profile.id)?;
            check_preview_entry(home, PENDING, false)?;
            let mut file = tempfile::NamedTempFile::new_in(home)?;
            file.write_all(profile.id.as_bytes())?;
            file.as_file().sync_all()?;
            file.persist(home.join(PENDING))?;
            Ok(())
        };
        save().map_err(|_| {
            "Cannot change the startup profile. Check the profile folder and permissions.".into()
        })
    }
}

pub(super) fn publish(stage: &Path, dest: &Path) -> Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::{renameat_with, RenameFlags, CWD};
        renameat_with(CWD, stage, CWD, dest, RenameFlags::NOREPLACE)?;
    }
    #[cfg(windows)]
    {
        use widestring::U16CString;
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let src = U16CString::from_os_str(stage.as_os_str())?;
        let dst = U16CString::from_os_str(dest.as_os_str())?;
        // SAFETY: both paths are NUL-terminated and live for the call.
        // No REPLACE_EXISTING or cross-volume copy fallback.
        ensure!(unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) } != 0);
    }
    Ok(())
}

pub(super) fn imported(id: String) -> StartupProfile {
    StartupProfile {
        id,
        current: false,
        selected: false,
    }
}
