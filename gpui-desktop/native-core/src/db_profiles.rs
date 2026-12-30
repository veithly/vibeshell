//! Local profile CRUD never opens a network session. Direct, explicit
//! protocol requests use the separate console module.
pub mod console;

use std::{fs, io::ErrorKind, net::IpAddr, path::Path};

use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    dbconn::DbEngine,
    storage::{Crypto, DatabaseConnection},
    Backend,
};

const KEY: &str = "gpui_dbconn";
const STALE: &str = "This database profile changed. Reopen it before saving or removing.";
const LOCKED: &str = "The isolated database password key is missing, inaccessible or does not match. Restore its original key files.";

#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseProfile {
    pub id: String,
    pub name: String,
    pub engine: DbEngine,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub database: Option<String>,
    pub has_password: bool,
    pub revision: i64,
}

impl TryFrom<DatabaseConnection> for DatabaseProfile {
    type Error = String;

    fn try_from(stored: DatabaseConnection) -> Result<Self, String> {
        Ok(Self {
            id: stored.id,
            name: stored.name,
            engine: DbEngine::parse(&stored.engine)
                .map_err(|_| "Unrecognized saved database engine.")?,
            host: stored.host,
            port: stored.port,
            username: stored.username,
            database: stored.default_database,
            has_password: !stored.password_encrypted.is_empty(),
            revision: stored.updated_at,
        })
    }
}

// Deliberately do not derive Debug or Serialize on the credential or edit.
pub enum DatabaseCredential {
    Keep,
    Clear,
    Replace(Zeroizing<String>),
}

impl DatabaseCredential {
    pub fn replace(value: String) -> Self {
        Self::Replace(Zeroizing::new(value))
    }
}

pub struct DatabaseProfileInput {
    pub name: String,
    pub engine: DbEngine,
    pub host: String,
    pub port: String,
    pub username: String,
    pub database: String,
    pub credential: DatabaseCredential,
}

fn checked_text(value: &str, label: &str, max: usize, required: bool) -> Result<String, String> {
    let value = value.trim();
    if (required && value.is_empty())
        || value.len() > max
        || value.chars().any(console::unsafe_text)
    {
        return Err(format!("Enter a valid {label} (up to {max} bytes)."));
    }
    Ok(value.to_owned())
}

fn password_key(root: &Path, prior: Option<&str>) -> Result<Crypto, String> {
    for suffix in ["lock", "key", "salt"] {
        let path = root.join(format!("{KEY}.{suffix}"));
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => (),
            Err(e) if e.kind() == ErrorKind::NotFound && (prior.is_none() || suffix == "lock") => {
                ()
            }
            _ => return Err(LOCKED.into()),
        }
    }
    let key = Crypto::from_profile_key_files(root, KEY, prior.is_none())
        .map_err(|_| LOCKED.to_string())?;
    if let Some(previous) = prior {
        let _proof = Zeroizing::new(
            key.decrypt_base64(previous)
                .map_err(|_| LOCKED.to_string())?,
        );
    }
    Ok(key)
}

struct Coordinates {
    host: String,
    port: u16,
    username: String,
    database: String,
}

impl DatabaseProfileInput {
    fn coordinates(&self) -> Result<Coordinates, String> {
        let host = checked_text(&self.host, "host", 253, true)?;
        let host = if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            // Brackets are for IPv6 literals only. In particular, "[]" must
            // never turn into an empty host that a client may treat as local.
            if inner.parse::<std::net::Ipv6Addr>().is_err() {
                return Err("Enter a valid bracketed IPv6 address.".into());
            }
            inner.to_owned()
        } else {
            if host.parse::<IpAddr>().is_err()
                && !host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            {
                return Err("Enter a hostname or IP address, not a URL.".into());
            }
            host
        };
        let username = checked_text(&self.username, "username", 128, true)?;
        let database = checked_text(&self.database, "default database", 128, false)?;
        let port = if self.port.trim().is_empty() {
            self.engine.default_port()
        } else {
            self.port
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or("Enter a port from 1 to 65535.")?
        };
        Ok(Coordinates {
            host,
            port,
            username,
            database,
        })
    }

    fn validate_secret(
        &self,
        target: &Coordinates,
        old: Option<&DatabaseConnection>,
    ) -> Result<(), String> {
        match &self.credential {
            DatabaseCredential::Keep if old.is_some_and(|row| {
                !row.password_encrypted.is_empty() && (target.host != row.host
                    || target.port != row.port
                    || self.engine.as_str() != row.engine
                    || target.username != row.username)
            }) => Err("Changing the host, port, engine or username requires replacing or clearing the saved password.".into()),
            DatabaseCredential::Replace(password) if password.is_empty() || password.len() > 1024 || password.contains('\0') => Err("Enter a password up to 1024 bytes, or select Clear password.".into()),
            _ => Ok(()),
        }
    }
}

impl Backend {
    fn current_database_profile(
        &self,
        expected: Option<(&str, i64)>,
    ) -> Result<Option<DatabaseConnection>, String> {
        expected
            .map(|(id, revision)| {
                self.database()
                    .database_connection_get(id)
                    .map_err(|_| "Could not read this database profile.")?
                    .filter(|row| row.updated_at == revision)
                    .ok_or(STALE)
            })
            .transpose()
            .map_err(str::to_owned)
    }

    pub fn database_profiles(&self) -> Result<Vec<DatabaseProfile>, String> {
        self.database()
            .database_connection_list()
            .map_err(|_| "Could not read database profiles.")?
            .into_iter()
            .map(DatabaseProfile::try_from)
            .collect()
    }

    pub fn save_database_profile(
        &self,
        expected: Option<(&str, i64)>,
        input: DatabaseProfileInput,
    ) -> Result<DatabaseProfile, String> {
        let db = self.database();
        let name = checked_text(&input.name, "profile name", 100, true)?;
        let target = input.coordinates()?;
        let old = self.current_database_profile(expected)?;
        input.validate_secret(&target, old.as_ref())?;
        let Coordinates {
            host,
            port,
            username,
            database,
        } = target;
        let engine = input.engine.as_str();
        let previous = old
            .as_ref()
            .map(|r| r.password_encrypted.as_str())
            .unwrap_or_default();
        let password_encrypted = match input.credential {
            DatabaseCredential::Clear => String::new(),
            DatabaseCredential::Keep if previous.is_empty() => String::new(),
            DatabaseCredential::Keep => {
                password_key(&self.profile_root, Some(previous))?;
                previous.to_owned()
            }
            DatabaseCredential::Replace(password) => {
                let example = db
                    .database_connection_encrypted_example()
                    .map_err(|_| "Could not check the isolated database key.")?;
                let key = password_key(
                    &self.profile_root,
                    if previous.is_empty() {
                        example.as_deref()
                    } else {
                        Some(previous)
                    },
                )?;
                key.encrypt_base64(password.as_bytes())
                    .map_err(|_| "Could not protect the database password.")?
            }
        };
        let now = chrono::Utc::now().timestamp();
        let revision = match expected {
            Some((_, revision)) => now.max(revision.checked_add(1).ok_or(STALE)?),
            None => now,
        };
        let row = DatabaseConnection {
            id: expected
                .map(|(id, _)| id.to_owned())
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
            name,
            engine: engine.into(),
            host,
            port,
            username,
            password_encrypted,
            default_database: (!database.is_empty()).then_some(database),
            created_at: old.as_ref().map_or(now, |r| r.created_at),
            updated_at: revision,
            last_connected_at: old.and_then(|r| r.last_connected_at),
        };
        if !db
            .database_connection_replace(&row, expected.map(|(_, revision)| revision))
            .map_err(|_| "Could not save database profile.")?
        {
            return Err(STALE.into());
        }
        DatabaseProfile::try_from(row)
    }

    pub fn delete_database_profile(&self, id: &str, revision: i64) -> Result<(), String> {
        if self
            .database()
            .database_connection_delete_if_current(id, revision)
            .map_err(|_| "Could not remove database profile.")?
        {
            Ok(())
        } else {
            Err(STALE.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = " fixture-only 茶 ";
    fn input(credential: DatabaseCredential) -> DatabaseProfileInput {
        DatabaseProfileInput {
            name: "Local fixture".into(),
            engine: DbEngine::Postgres,
            host: "[::1]".into(),
            port: "".into(),
            username: "tester".into(),
            database: " db ".into(),
            credential,
        }
    }

    #[test]
    fn invalid_brackets_cannot_become_an_empty_or_implicit_database_target() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Backend::open_at(dir.path()).unwrap();
        for host in ["[]", "[ ]", "[example.invalid]", "[::1", "::1]"] {
            let mut invalid = input(DatabaseCredential::Keep);
            invalid.host = host.into();
            assert!(backend.save_database_profile(None, invalid).is_err());
        }
        assert!(backend.database_profiles().unwrap().is_empty());
    }

    #[test]
    fn database_profiles_encrypt_in_isolated_scope_and_compare_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let a = Backend::open_at(&dir.path().join("a")).unwrap();
        let b = Backend::open_at(&dir.path().join("b")).unwrap();
        let created = a
            .save_database_profile(None, input(DatabaseCredential::replace(SECRET.into())))
            .unwrap();
        assert!(created.has_password);
        assert_eq!(created.port, 5432);
        assert_eq!(created.host, "::1");
        assert_eq!(created.database.as_deref(), Some("db"));
        let read = a
            .database()
            .database_connection_get(&created.id)
            .unwrap()
            .unwrap();
        assert!(!read.password_encrypted.contains(SECRET));
        let a_key = Crypto::from_profile_key_files(&a.profile_root, KEY, false).unwrap();
        let decoded = Zeroizing::new(a_key.decrypt_base64(&read.password_encrypted).unwrap());
        assert!(decoded.as_slice() == SECRET.as_bytes());
        assert!(a.profile_root.join("gpui_dbconn.key").is_file());
        assert!(!a.profile_root.join("ssh_credentials.key").exists());
        assert!(b.database_profiles().unwrap().is_empty());
        let _fixture_b = b
            .save_database_profile(
                None,
                input(DatabaseCredential::replace("synthetic second key".into())),
            )
            .unwrap();
        let b_key = Crypto::from_profile_key_files(&b.profile_root, KEY, false).unwrap();
        assert!(b_key.decrypt_base64(&read.password_encrypted).is_err());
        let reopened = Backend::open_at(&a.profile_root).unwrap();
        let token = Some((created.id.as_str(), created.revision));
        let mut different = input(DatabaseCredential::Keep);
        different.host = "127.0.0.1".into();
        assert!(reopened
            .save_database_profile(token, different)
            .err()
            .unwrap()
            .contains("replacing or clearing"));
        let mut edit = input(DatabaseCredential::Keep);
        edit.name = "Renamed fixture".into();
        let updated = reopened.save_database_profile(token, edit).unwrap();
        let retained = reopened
            .database()
            .database_connection_get(&created.id)
            .unwrap()
            .unwrap();
        assert!(retained.password_encrypted == read.password_encrypted);
        assert!(updated.revision > created.revision);
        assert!(a
            .save_database_profile(token, input(DatabaseCredential::Clear))
            .is_err());
        assert!(a
            .delete_database_profile(&created.id, created.revision)
            .is_err());
        let cleared = a
            .save_database_profile(
                Some((&updated.id, updated.revision)),
                input(DatabaseCredential::Clear),
            )
            .unwrap();
        assert!(!cleared.has_password);
        a.delete_database_profile(&cleared.id, cleared.revision)
            .unwrap();
        assert!(reopened.database_profiles().unwrap().is_empty());
        assert!(b.database_profiles().unwrap().len() == 1);
    }

    #[test]
    fn missing_or_wrong_key_never_falls_back_or_overwrites_passwords() {
        let dir = tempfile::tempdir().unwrap();
        let a = Backend::open_at(&dir.path().join("a")).unwrap();
        let b = Backend::open_at(&dir.path().join("b")).unwrap();
        let row = a
            .save_database_profile(None, input(DatabaseCredential::replace(SECRET.into())))
            .unwrap();
        let before = a
            .database()
            .database_connection_get(&row.id)
            .unwrap()
            .unwrap();
        let _other = b
            .save_database_profile(None, input(DatabaseCredential::replace("synthetic".into())))
            .unwrap();
        for suffix in ["key", "salt"] {
            let file = format!("{KEY}.{suffix}");
            fs::rename(
                a.profile_root.join(&file),
                a.profile_root.join(format!("old-{file}")),
            )
            .unwrap();
        }
        let revision = Some((row.id.as_str(), row.revision));
        assert_eq!(
            a.save_database_profile(revision, input(DatabaseCredential::Keep))
                .err()
                .as_deref(),
            Some(LOCKED)
        );
        assert_eq!(
            a.save_database_profile(
                None,
                input(DatabaseCredential::replace("synthetic new".into()))
            )
            .err()
            .as_deref(),
            Some(LOCKED)
        );
        assert!(!a.profile_root.join(format!("{KEY}.key")).exists());
        for suffix in ["key", "salt"] {
            let file = format!("{KEY}.{suffix}");
            fs::copy(b.profile_root.join(&file), a.profile_root.join(&file)).unwrap();
        }
        assert_eq!(
            a.save_database_profile(
                revision,
                input(DatabaseCredential::replace("synthetic new".into()))
            )
            .err()
            .as_deref(),
            Some(LOCKED)
        );
        let after = a
            .database()
            .database_connection_get(&row.id)
            .unwrap()
            .unwrap();
        // Assert without formatting a credential or its ciphertext on failure.
        assert!(before == after);
    }
}
