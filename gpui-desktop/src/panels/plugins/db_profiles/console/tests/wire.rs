//! Disposable, single-client protocol fixtures. No database, command parser,
//! file inputs or general-purpose responder. Reject everything off the list.
use super::DbEngine;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

pub(super) const DUMMY: &str = " test 茶 ";
const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Peer {
    pub port: u16,
    pub requests: Arc<AtomicUsize>,
    signal: mpsc::Sender<()>,
    held: mpsc::Receiver<()>,
    join: Option<thread::JoinHandle<()>>,
}

impl Peer {
    pub fn start(engine: DbEngine) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let seen = requests.clone();
        let (signal, release) = mpsc::channel();
        let (holding, held) = mpsc::channel();
        let join = thread::spawn(move || {
            loop {
                let (mut stream, addr) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        match release.recv_timeout(Duration::from_millis(5)) {
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            _ => return,
                        }
                    }
                    Err(e) => panic!("loopback: {e}"),
                };
                assert!(addr.ip().is_loopback());
                stream.set_nonblocking(false).unwrap();
                stream.set_nodelay(true).unwrap();
                stream.set_read_timeout(Some(TIMEOUT)).unwrap();
                stream.set_write_timeout(Some(TIMEOUT)).unwrap();
                let sql = match engine {
                    DbEngine::Postgres => pg_request(&mut stream),
                    DbEngine::Mysql => mysql_request(&mut stream),
                };
                let n = seen.fetch_add(1, Ordering::SeqCst) + 1;
                let answer = vector(engine, &sql);
                eprintln!(
                    "inert {engine:?}: {n} {} · {} rows",
                    answer.label,
                    answer.rows.len()
                );
                if answer.label == "hold" {
                    holding.send(()).unwrap();
                    let _ = release.recv_timeout(TIMEOUT);
                }
                let output = match engine {
                    DbEngine::Postgres => pg_response(answer),
                    DbEngine::Mysql => mysql_response(answer),
                };
                // A cancelled request or a truncated result may close early.
                let _ = stream.write_all(&output);
            }
        });
        Self {
            port,
            requests,
            signal,
            held,
            join: Some(join),
        }
    }
    pub fn count(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
    pub fn await_hold(&self) {
        self.held.recv_timeout(TIMEOUT).unwrap();
    }
    pub fn release(&self) {
        self.signal.send(()).unwrap();
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.signal.send(());
        let _ = self.signal.send(());
        if let Some(handle) = self.join.take() {
            let result = handle.join();
            if !thread::panicking() {
                result.unwrap();
            }
        }
    }
}

struct Reply {
    label: &'static str,
    names: &'static [&'static str],
    rows: Vec<Vec<Option<String>>>,
}

fn fixed(label: &'static str, names: &'static [&'static str], rows: &[&[&str]]) -> Reply {
    Reply {
        label,
        names,
        rows: rows
            .iter()
            .map(|r| {
                r.iter()
                    .map(|s| (!s.is_empty()).then(|| s.to_string()))
                    .collect()
            })
            .collect(),
    }
}

fn data(label: &'static str, first: u32, len: u32) -> Reply {
    Reply {
        label,
        names: &["id", "region", "status"],
        rows: (0..len)
            .map(|i| {
                vec![
                    Some((i + first).to_string()),
                    Some(if i % 2 == 0 { "East" } else { "West" }.into()),
                    (i % 3 != 0).then(|| "ready".into()),
                ]
            })
            .collect(),
    }
}

fn vector(engine: DbEngine, sql: &str) -> Reply {
    use DbEngine::*;
    match (engine, sql) {
        (Postgres, "SELECT version();") => {
            fixed("version", &["version"], &[&["PostgreSQL 16.2 (fixture)"]])
        }
        (Mysql, "SELECT VERSION();") => fixed("version", &["version"], &[&["8.0.36-fixture"]]),
        (Postgres, "SELECT datname FROM pg_database WHERE NOT datistemplate ORDER BY datname")
        | (Mysql, "SHOW DATABASES") => {
            fixed("databases", &["database"], &[&["sample"], &["warehouse"]])
        }
        (
            Postgres,
            "SELECT schemaname, tablename FROM pg_tables WHERE schemaname NOT IN ('pg_catalog', 'information_schema') ORDER BY schemaname, tablename",
        ) => fixed(
            "tables",
            &["schemaname", "tablename"],
            &[&["public", "orders"], &["public", "products"]],
        ),
        (Mysql, "SHOW FULL TABLES WHERE Table_type = 'BASE TABLE'") => fixed(
            "tables",
            &["Table", "Table_type"],
            &[&["orders", "BASE TABLE"], &["products", "BASE TABLE"]],
        ),
        (
            Postgres,
            "SELECT column_name, data_type, is_nullable, column_default FROM information_schema.columns WHERE table_schema = convert_from(decode('7075626c6963', 'hex'), 'UTF8') AND table_name = convert_from(decode('6f7264657273', 'hex'), 'UTF8') ORDER BY ordinal_position",
        )
        | (
            Mysql,
            "SELECT column_name, data_type, is_nullable, column_default FROM information_schema.columns WHERE table_schema = CONVERT(X'73616d706c65' USING utf8mb4) AND table_name = CONVERT(X'6f7264657273' USING utf8mb4) ORDER BY ordinal_position",
        ) => fixed(
            "structure",
            &["column_name", "data_type", "is_nullable", "column_default"],
            &[
                &["id", "integer", "NO", ""],
                &["region", "text", "NO", ""],
                &["status", "text", "YES", ""],
            ],
        ),
        (Postgres, r#"SELECT * FROM "public"."orders" LIMIT 101 OFFSET 0"#)
        | (Mysql, "SELECT * FROM `orders` LIMIT 101 OFFSET 0") => data("page 1", 1, 101),
        (Postgres, r#"SELECT * FROM "public"."orders" LIMIT 101 OFFSET 100"#)
        | (Mysql, "SELECT * FROM `orders` LIMIT 101 OFFSET 100") => data("page 2", 101, 2),
        (_, "SELECT 42") => data("reviewed", 1, 501),
        (_, "SELECT 43") => fixed("affected", &[], &[]),
        (_, "SELECT 44") => fixed("hold", &["id"], &[&["44"]]),
        (_, "SELECT 45") => fixed("error", &[], &[]),
        _ => panic!("query outside fixture allowlist"),
    }
}

fn bytes(s: &mut TcpStream, n: usize) -> Vec<u8> {
    assert!(n <= 32768);
    let mut buf = vec![0; n];
    s.read_exact(&mut buf).unwrap();
    buf
}
fn pg_packet(s: &mut TcpStream) -> Vec<u8> {
    let n = u32::from_be_bytes(bytes(s, 4).try_into().unwrap());
    bytes(s, n.checked_sub(4).unwrap() as usize)
}
fn pg_send(out: &mut Vec<u8>, kind: u8, body: &[u8]) {
    out.push(kind);
    out.extend(((body.len() + 4) as u32).to_be_bytes());
    out.extend(body);
}
fn pg_request(s: &mut TcpStream) -> String {
    let startup = pg_packet(s);
    assert!(startup.windows(16).any(|x| x == b"database\0sample\0"));
    let mut out = vec![];
    pg_send(&mut out, b'R', &3u32.to_be_bytes());
    s.write_all(&out).unwrap();
    assert!(bytes(s, 1) == [b'p']);
    assert!(
        pg_packet(s) == format!("{DUMMY}\0").as_bytes(),
        "synthetic password mismatch"
    );
    out.clear();
    pg_send(&mut out, b'R', &0u32.to_be_bytes());
    pg_send(&mut out, b'Z', b"I");
    s.write_all(&out).unwrap();
    assert!(bytes(s, 1) == [b'Q']);
    let mut text = pg_packet(s);
    assert_eq!(text.pop(), Some(0));
    String::from_utf8(text).ok().unwrap()
}
fn pg_response(reply: Reply) -> Vec<u8> {
    let mut out = vec![];
    if reply.label == "error" {
        pg_send(
            &mut out,
            b'E',
            b"SERROR\0C42601\0Mprivate fixture diagnostic\0\0",
        );
    } else if reply.label == "affected" {
        pg_send(&mut out, b'C', b"UPDATE 3\0");
    } else {
        let mut cols = (reply.names.len() as u16).to_be_bytes().to_vec();
        for name in reply.names {
            cols.extend(name.as_bytes());
            cols.extend([0; 7]);
            cols.extend(25u32.to_be_bytes());
            cols.extend([255; 6]);
            cols.extend([0; 2]);
        }
        pg_send(&mut out, b'T', &cols);
        for row in &reply.rows {
            let mut body = (row.len() as u16).to_be_bytes().to_vec();
            for value in row {
                if let Some(v) = value {
                    body.extend((v.len() as i32).to_be_bytes());
                    body.extend(v.as_bytes());
                } else {
                    body.extend((-1i32).to_be_bytes());
                }
            }
            pg_send(&mut out, b'D', &body);
        }
        pg_send(
            &mut out,
            b'C',
            format!("SELECT {}\0", reply.rows.len()).as_bytes(),
        );
    }
    pg_send(&mut out, b'Z', b"I");
    out
}

fn mysql_packet(s: &mut TcpStream) -> Vec<u8> {
    let header = bytes(s, 4);
    let n = u32::from_le_bytes([header[0], header[1], header[2], 0]);
    bytes(s, n as usize)
}
fn mysql_send(out: &mut Vec<u8>, sequence: u8, body: &[u8]) {
    out.extend(&((body.len() as u32).to_le_bytes())[..3]);
    out.push(sequence);
    out.extend(body);
}
fn mysql_query(s: &mut TcpStream) -> String {
    let q = mysql_packet(s);
    assert!(q.first() == Some(&3));
    String::from_utf8(q[1..].to_vec()).ok().unwrap()
}
fn mysql_request(s: &mut TcpStream) -> String {
    let mut hello = b"\x0a8.0.36\0\x01\0\0\0abcdefgh\0".to_vec();
    hello.extend([0x0d, 0x82, 45, 2, 0, 8, 0, 21]);
    hello.extend([0; 10]);
    hello.extend(b"ijklmnopqrst\0mysql_native_password\0");
    let mut out = vec![];
    mysql_send(&mut out, 0, &hello);
    s.write_all(&out).unwrap();
    let login = mysql_packet(s);
    assert!(login.windows(7).any(|x| x == b"sample\0"));
    out.clear();
    mysql_send(&mut out, 2, &[0, 0, 0, 2, 0, 0, 0]);
    s.write_all(&out).unwrap();
    assert!(mysql_query(s) == "SELECT @@max_allowed_packet,@@wait_timeout");
    let settings = fixed("settings", &["packet", "timeout"], &[&["4194304", "30"]]);
    s.write_all(&mysql_response(settings)).unwrap();
    mysql_query(s)
}
fn mysql_response(reply: Reply) -> Vec<u8> {
    let mut out = vec![];
    let mut sequence = 1u8;
    let mut packet = |data: &[u8]| {
        mysql_send(&mut out, sequence, data);
        sequence = sequence.wrapping_add(1)
    };
    if reply.label == "affected" {
        packet(&[0, 3, 0, 2, 0, 0, 0]);
        return out;
    }
    if reply.label == "error" {
        packet(b"\xff\x28\x04#42000private fixture diagnostic");
        return out;
    }
    packet(&[reply.names.len() as u8]);
    for name in reply.names {
        let mut col = b"\x03def\0\0\0".to_vec();
        col.push(name.len() as u8);
        col.extend(name.as_bytes());
        col.extend([0, 12, 45, 0, 255, 0, 0, 0, 253, 0, 0, 0, 0, 0]);
        packet(&col);
    }
    let end = [254, 0, 0, 2, 0];
    packet(&end);
    for row in reply.rows {
        let mut bytes = vec![];
        for value in row {
            if let Some(v) = value {
                bytes.push(v.len() as u8);
                bytes.extend(v.as_bytes());
            } else {
                bytes.push(251);
            }
        }
        packet(&bytes);
    }
    packet(&end);
    out
}
