//! One explicit native protocol request per interaction. No pool, retry,
//! terminal session or command permission. All driver diagnostics stay private.
use super::{password_key, Backend, DatabaseCredential, DatabaseProfile, DatabaseProfileInput};
use crate::{
    backend::runtime,
    dbconn::{self, DbEndpoint, DbEngine},
    network,
};
use futures_util::TryStreamExt;
use mysql_async::prelude::Queryable;
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

pub const PAGE_SIZE: usize = 100;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_COLUMNS: usize = 256;

#[derive(Clone, PartialEq, Eq)]
pub struct Table {
    pub schema: Option<String>,
    pub name: String,
}

impl Table {
    pub fn quoted(&self) -> String {
        match &self.schema {
            Some(schema) => format!(
                "\"{}\".\"{}\"",
                schema.replace('"', "\"\""),
                self.name.replace('"', "\"\"")
            ),
            None => format!("`{}`", self.name.replace('`', "``")),
        }
    }
}

pub struct Statement(String);

impl Statement {
    // This is a conservative input limit, not a read-only SQL classifier.
    pub fn review(sql: String) -> Result<Self, Failure> {
        let text = sql.trim();
        let body = text.strip_suffix(';').unwrap_or(text);
        if body.trim().is_empty()
            || body.contains(';')
            || sql.len() > 16_384
            || sql
                .chars()
                .any(|c| unsafe_text(c) && !matches!(c, '\n' | '\t'))
        {
            return Err(Failure::Statement);
        }
        Ok(Self(sql))
    }

    pub fn text(&self) -> &str {
        &self.0
    }
}

pub(super) fn unsafe_text(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

pub enum Request {
    TestDraft {
        original: Option<(String, i64)>,
        input: DatabaseProfileInput,
    },
    Saved {
        profile: DatabaseProfile,
        database: Option<String>,
        operation: Operation,
    },
}

pub enum Operation {
    Test,
    Databases,
    Tables,
    Columns(Table),
    Page(Table, u32),
    Sql(Statement),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Profile,
    Invalid,
    Key,
    Connection,
    Timeout,
    Statement,
    Query,
    Limit,
    Metadata,
    Stopped,
}

#[derive(Default)]
pub struct Grid {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub affected: Option<u64>,
    pub more: bool,
    pub elapsed_ms: u64,
    bytes: usize,
}

impl Grid {
    fn charge(&mut self, n: usize) -> Result<(), Failure> {
        self.bytes += n;
        if self.bytes > MAX_BYTES {
            return Err(Failure::Limit);
        }
        Ok(())
    }

    fn header(&mut self, names: impl Iterator<Item = String>) -> Result<(), Failure> {
        for name in names {
            if self.columns.len() >= MAX_COLUMNS {
                return Err(Failure::Limit);
            }
            self.charge(name.len())?;
            self.columns.push(name);
        }
        Ok(())
    }

    fn row(&mut self, row: Vec<Option<String>>) -> Result<(), Failure> {
        if self.columns.len() != row.len() {
            return Err(Failure::Query);
        }
        self.charge(row.iter().flatten().map(String::len).sum())?;
        self.rows.push(row);
        Ok(())
    }

    pub fn cell(&self, row: usize, column: usize) -> Option<&str> {
        self.rows.get(row)?.get(column)?.as_deref()
    }
}

fn identifier(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256 && !s.chars().any(unsafe_text)
}

// Only hexadecimal digits enter metadata predicates, independent of the
// server's string escaping mode. Dots in a schema or table are not separators.
fn literal(s: &str, engine: DbEngine) -> String {
    use std::fmt::Write;
    let mut hex = String::new();
    for b in s.bytes() {
        write!(hex, "{b:02x}").unwrap();
    }
    match engine {
        DbEngine::Postgres => format!("convert_from(decode('{hex}', 'hex'), 'UTF8')"),
        DbEngine::Mysql => format!("CONVERT(X'{hex}' USING utf8mb4)"),
    }
}

impl Operation {
    fn query(&self, ep: &DbEndpoint) -> Result<(String, usize), Failure> {
        let pg = ep.engine == DbEngine::Postgres;
        if matches!(self, Self::Tables) && ep.database.is_none() {
            return Err(Failure::Metadata);
        }
        if let Self::Columns(table) | Self::Page(table, _) = self {
            if ep.database.is_none()
                || pg != table.schema.is_some()
                || !identifier(&table.name)
                || table.schema.as_deref().is_some_and(|s| !identifier(s))
            {
                return Err(Failure::Metadata);
            }
        }
        let request = match self {
            Self::Test => {
                let query = if pg {
                    "SELECT version();"
                } else {
                    "SELECT VERSION();"
                };
                (query.to_owned(), 1)
            }
            Self::Databases => {
                let query = if pg {
                    "SELECT datname FROM pg_database WHERE NOT datistemplate ORDER BY datname"
                } else {
                    "SHOW DATABASES"
                };
                (query.to_owned(), 1000)
            }
            Self::Tables => {
                let query = if pg {
                    "SELECT schemaname, tablename FROM pg_tables \
                     WHERE schemaname NOT IN ('pg_catalog', 'information_schema') \
                     ORDER BY schemaname, tablename"
                } else {
                    "SHOW FULL TABLES WHERE Table_type = 'BASE TABLE'"
                };
                (query.to_owned(), 5000)
            }
            Self::Columns(table) => {
                let schema = table
                    .schema
                    .as_deref()
                    .or(ep.database.as_deref())
                    .ok_or(Failure::Metadata)?;
                let schema = literal(schema, ep.engine);
                let name = literal(&table.name, ep.engine);
                let query = format!(
                    "SELECT column_name, data_type, is_nullable, column_default \
                     FROM information_schema.columns WHERE table_schema = {schema} \
                     AND table_name = {name} ORDER BY ordinal_position"
                );
                (query, 2000)
            }
            Self::Page(table, page) => {
                let offset = u64::from(*page) * PAGE_SIZE as u64;
                let query = format!(
                    "SELECT * FROM {} LIMIT {} OFFSET {offset}",
                    table.quoted(),
                    PAGE_SIZE + 1
                );
                (query, PAGE_SIZE)
            }
            Self::Sql(statement) => (statement.text().into(), dbconn::clamp_max_rows(None)),
        };
        Ok(request)
    }

    fn validate(&self, ep: &DbEndpoint, grid: &mut Grid) -> Result<(), Failure> {
        match self {
            Self::Test => {
                // Never reflect a raw banner, including an echoed credential.
                let banner = grid.cell(0, 0).ok_or(Failure::Connection)?;
                let version = banner
                    .trim_start_matches("PostgreSQL ")
                    .split(|c: char| !c.is_ascii_digit() && c != '.')
                    .next()
                    .unwrap_or_default();
                let safe = if version.is_empty()
                    || version.len() > 32
                    || (!ep.password.is_empty() && version.contains(&ep.password))
                {
                    None
                } else {
                    Some(version.to_owned())
                };
                grid.columns.clear();
                grid.rows = vec![vec![safe]];
            }
            Self::Databases | Self::Tables => {
                let n = if matches!(self, Self::Tables) && ep.engine == DbEngine::Postgres {
                    2
                } else {
                    1
                };
                for row in &grid.rows {
                    for i in 0..n {
                        if !row
                            .get(i)
                            .and_then(Option::as_deref)
                            .is_some_and(identifier)
                        {
                            return Err(Failure::Metadata);
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl Backend {
    fn password_for(&self, encrypted: &str) -> Result<String, Failure> {
        if encrypted.is_empty() {
            return Ok(String::new());
        }
        let key = password_key(&self.profile_root, Some(encrypted)).map_err(|_| Failure::Key)?;
        let bytes = Zeroizing::new(key.decrypt_base64(encrypted).map_err(|_| Failure::Key)?);
        std::str::from_utf8(&bytes)
            .map(str::to_owned)
            .map_err(|_| Failure::Key)
    }

    /// The future owns its request. Dropping it closes the worker's reply
    /// channel; a dispatched statement may still finish on the server.
    pub async fn database_request(&self, request: Request) -> Result<Grid, Failure> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let host = self.clone();
        runtime()
            .map_err(|_| Failure::Connection)?
            .spawn(async move {
                let mut tx = tx;
                let work = network::with_database(host.db.clone(), host.perform(request));
                tokio::select! {
                    biased;
                    _ = tx.closed() => (),
                    result = tokio::time::timeout(Duration::from_secs(15), work) => {
                        let _ = tx.send(result.unwrap_or(Err(Failure::Timeout)));
                    }
                }
            });
        rx.await.unwrap_or(Err(Failure::Stopped))
    }

    async fn perform(&self, request: Request) -> Result<Grid, Failure> {
        let (endpoint, operation, original) = match request {
            Request::TestDraft { original, input } => {
                let target = input.coordinates().map_err(|_| Failure::Invalid)?;
                let old = self
                    .current_database_profile(original.as_ref().map(|(id, r)| (id.as_str(), *r)))
                    .map_err(|_| Failure::Profile)?;
                input
                    .validate_secret(&target, old.as_ref())
                    .map_err(|_| Failure::Invalid)?;
                let password = match input.credential {
                    DatabaseCredential::Replace(mut password) => std::mem::take(&mut *password),
                    DatabaseCredential::Keep => {
                        self.password_for(old.as_ref().map_or("", |r| &r.password_encrypted))?
                    }
                    DatabaseCredential::Clear => String::new(),
                };
                (
                    DbEndpoint {
                        engine: input.engine,
                        host: target.host,
                        port: target.port,
                        username: target.username,
                        password,
                        database: (!target.database.is_empty()).then_some(target.database),
                    },
                    Operation::Test,
                    original,
                )
            }
            Request::Saved {
                profile,
                database,
                operation,
            } => {
                let old = self
                    .current_database_profile(Some((&profile.id, profile.revision)))
                    .map_err(|_| Failure::Profile)?
                    .ok_or(Failure::Profile)?;
                if DatabaseProfile::try_from(old.clone()).map_err(|_| Failure::Profile)? != profile
                {
                    return Err(Failure::Profile);
                }
                if database.as_deref().is_some_and(|s| !identifier(s)) {
                    return Err(Failure::Metadata);
                }
                let password = self.password_for(&old.password_encrypted)?;
                (
                    DbEndpoint {
                        engine: profile.engine,
                        host: old.host,
                        port: old.port,
                        username: old.username,
                        password,
                        database: database.or(old.default_database),
                    },
                    operation,
                    Some((profile.id, profile.revision)),
                )
            }
        };
        let endpoint = SecretEndpoint(endpoint);
        if !identifier(&endpoint.0.username)
            || endpoint
                .0
                .database
                .as_deref()
                .is_some_and(|s| !identifier(s))
        {
            return Err(Failure::Metadata);
        }
        let current = || {
            self.current_database_profile(original.as_ref().map(|(id, r)| (id.as_str(), *r)))
                .map(|_| ())
                .map_err(|_| Failure::Profile)
        };
        let (sql, limit) = operation.query(&endpoint.0)?;
        current()?;
        let start = Instant::now();
        let response = stream(&endpoint.0, &sql, limit, current).await;
        current()?;
        let mut grid = response?;
        grid.elapsed_ms = start.elapsed().as_millis() as u64;
        operation.validate(&endpoint.0, &mut grid)?;
        Ok(grid)
    }
}

struct SecretEndpoint(DbEndpoint);

impl Drop for SecretEndpoint {
    fn drop(&mut self) {
        self.0.password.zeroize();
    }
}

// Do not collect the full server reply before enforcing limits. As with the
// shared clients, the driver's current packet is separate from retained data.
async fn stream(
    ep: &DbEndpoint,
    sql: &str,
    limit: usize,
    current: impl Fn() -> Result<(), Failure>,
) -> Result<Grid, Failure> {
    let mut grid = Grid::default();
    match ep.engine {
        DbEngine::Postgres => {
            use tokio_postgres::SimpleQueryMessage as Message;
            let client = dbconn::pg_connect(ep)
                .await
                .map_err(|_| Failure::Connection)?;
            current()?;
            let messages = client
                .simple_query_raw(sql)
                .await
                .map_err(|_| Failure::Query)?;
            futures_util::pin_mut!(messages);
            while let Some(message) = messages.try_next().await.map_err(|_| Failure::Query)? {
                match message {
                    Message::RowDescription(cols) => {
                        grid.header(cols.iter().map(|c| c.name().to_owned()))?
                    }
                    Message::Row(row) => {
                        if grid.rows.len() == limit {
                            grid.more = true;
                            break;
                        }
                        grid.row(
                            (0..row.len())
                                .map(|i| {
                                    row.try_get(i)
                                        .map(|v| v.map(str::to_owned))
                                        .map_err(|_| Failure::Query)
                                })
                                .collect::<Result<_, _>>()?,
                        )?;
                    }
                    Message::CommandComplete(n) if grid.columns.is_empty() => {
                        grid.affected = Some(n)
                    }
                    _ => {}
                }
            }
        }
        DbEngine::Mysql => {
            let (mut conn, _bridge) = dbconn::mysql_connect(ep)
                .await
                .map_err(|_| Failure::Connection)?;
            current()?;
            let mut result = conn.query_iter(sql).await.map_err(|_| Failure::Query)?;
            if let Some(cols) = result.columns() {
                grid.header(cols.iter().map(|c| c.name_str().into_owned()))?;
            }
            if grid.columns.is_empty() {
                grid.affected = Some(result.affected_rows());
            }
            while let Some(row) = result.next().await.map_err(|_| Failure::Query)? {
                if grid.rows.len() == limit {
                    grid.more = true;
                    break;
                }
                grid.row(
                    row.unwrap()
                        .into_iter()
                        .map(|v| match v {
                            mysql_async::Value::NULL => Ok(None),
                            mysql_async::Value::Bytes(b) => {
                                Ok(Some(String::from_utf8_lossy(&b).into_owned()))
                            }
                            _ => Err(Failure::Query),
                        })
                        .collect::<Result<_, _>>()?,
                )?;
            }
        }
    }
    Ok(grid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_and_display_limits_are_independent() {
        for bad in [
            " ",
            ";",
            "SELECT 1; SELECT 2",
            "SELECT \u{202e}1",
            "SELECT \0",
        ] {
            assert!(matches!(
                Statement::review(bad.into()),
                Err(Failure::Statement)
            ));
        }
        assert!(Statement::review("x".repeat(16_385)).is_err());
        let input = "  SELECT\n 1; ";
        assert_eq!(Statement::review(input.into()).unwrap().text(), input);
        let mut grid = Grid::default();
        assert_eq!(
            grid.header((0..257).map(|i| i.to_string())),
            Err(Failure::Limit)
        );
        let mut grid = Grid::default();
        grid.header(std::iter::once("a".into())).unwrap();
        grid.row(vec![Some("z".repeat(MAX_BYTES - 1))]).unwrap();
        assert_eq!(grid.row(vec![Some("x".into())]), Err(Failure::Limit));
        assert_eq!(grid.rows.len(), 1);
    }

    #[test]
    fn schema_and_table_are_separate_even_with_delimiters() {
        let mut ep = DbEndpoint {
            engine: DbEngine::Postgres,
            database: Some("shop".into()),
            host: String::new(),
            port: 5432,
            username: "fixture".into(),
            password: String::new(),
        };
        let table = Table {
            schema: Some("a.b".into()),
            name: "we\"ird'".into(),
        };
        let (page, limit) = Operation::Page(table.clone(), 1).query(&ep).unwrap();
        assert_eq!(
            page,
            r#"SELECT * FROM "a.b"."we""ird'" LIMIT 101 OFFSET 100"#
        );
        assert_eq!(limit, 100);
        let (meta, _) = Operation::Columns(table.clone()).query(&ep).unwrap();
        assert!(meta.contains("decode('612e62'") && !meta.contains("ird'"));
        ep.engine = DbEngine::Mysql;
        assert_eq!(
            Operation::Page(table, 0).query(&ep).unwrap_err(),
            Failure::Metadata
        );
        let t = Table {
            schema: None,
            name: "an.odd`name".into(),
        };
        assert_eq!(
            Operation::Page(t, 0).query(&ep).unwrap().0,
            "SELECT * FROM `an.odd``name` LIMIT 101 OFFSET 0"
        );
    }

    #[tokio::test]
    async fn edited_target_cannot_reuse_password_or_stale_revision() {
        let root = tempfile::tempdir().unwrap();
        let b = Backend::open_at(root.path()).unwrap();
        let draft = |credential| DatabaseProfileInput {
            name: "Reporting".into(),
            engine: DbEngine::Postgres,
            host: "127.0.0.1".into(),
            port: "5432".into(),
            username: "fixture".into(),
            database: "sample".into(),
            credential,
        };
        let saved = b
            .save_database_profile(None, draft(DatabaseCredential::replace(" test ".into())))
            .unwrap();
        let original = Some((saved.id.clone(), saved.revision));
        let mut input = draft(DatabaseCredential::Keep);
        input.username = "other".into();
        assert!(matches!(
            b.database_request(Request::TestDraft { original, input })
                .await,
            Err(Failure::Invalid)
        ));
        b.save_database_profile(
            Some((&saved.id, saved.revision)),
            draft(DatabaseCredential::Clear),
        )
        .unwrap();
        assert!(matches!(
            b.database_request(Request::Saved {
                profile: saved,
                database: None,
                operation: Operation::Test
            })
            .await,
            Err(Failure::Profile)
        ));
    }
}
