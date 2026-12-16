//! A fresh per-link key seals both directions. The server nonce binds the
//! request to one connection; the client nonce also authenticates replies
//! after a stale ticket's port is reused. No HTTP, proxies or discovery.
use super::Owner;
use crate::storage::Crypto;
use anyhow::{anyhow, ensure, Result};
use rand::{rngs::OsRng, Rng};
use serde::{Deserialize, Serialize};
use std::{
    fs::OpenOptions,
    io::{Read, Write},
    net::Ipv4Addr,
    path::Path,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

const IO_LIMIT: Duration = Duration::from_secs(3);

pub(super) struct Ticket {
    pub(super) link: String,
    directory: std::path::PathBuf,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.directory.join("link.json"));
        let _ = std::fs::remove_dir(&self.directory);
    }
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    port: u16,
    key: Vec<u8>,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

// Verify the actual file handle, not just the permissions we asked the OS
// for. A copied, linked or newly shared ticket must not be consumed.
fn check_ticket(dir: &Path, file: &std::fs::File) -> Result<()> {
    let directory = dir.symlink_metadata()?;
    let path = dir.join("link.json").symlink_metadata()?;
    let opened = file.metadata()?;
    ensure!(
        directory.is_dir() && path.is_file() && opened.is_file(),
        "Invalid ticket"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            opened.dev() == path.dev()
                && opened.ino() == path.ino()
                && opened.nlink() == 1
                && opened.uid() == directory.uid()
                && directory.mode() & 0o077 == 0
                && opened.mode() & 0o077 == 0,
            "Insecure ticket"
        );
    }
    Ok(())
}

// On Windows even a profile under a shared custom directory must keep its
// ephemeral key restricted to the current account. Never fall back to plaintext.
#[cfg(windows)]
fn protect(data: &[u8], seal: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    let mut bytes = Zeroizing::new(data.to_vec());
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: bytes is live and not reallocated during either call. DPAPI
    // supplies one owned LocalAlloc buffer on success. No UI or machine flag.
    unsafe {
        let ok = if seal {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        ensure!(
            ok != 0 && !output.pbData.is_null(),
            "Ticket protection failed"
        );
        let slice = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = slice.to_vec();
        slice.zeroize();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

impl Ticket {
    pub(super) fn create(root: &Path, port: u16) -> Result<(Self, Crypto)> {
        let link = Uuid::new_v4().to_string();
        let dir = root.join(format!("session-{link}"));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir)?;
        let ticket = Self {
            link,
            directory: dir.clone(),
        };
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let key = Zeroizing::new(OsRng.gen::<[u8; 32]>());
        let crypto = Crypto::from_key_bytes(&key)?;
        #[cfg(windows)]
        let payload = protect(&key[..], true)?;
        #[cfg(not(windows))]
        let payload = key.to_vec();
        let endpoint = Endpoint { port, key: payload };
        let mut file = options.open(dir.join("link.json"))?;
        check_ticket(&dir, &file)?;
        serde_json::to_writer(&mut file, &endpoint)?;
        file.flush()?;
        Ok((ticket, crypto))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    challenge: [u8; 32],
    nonce: [u8; 32],
    mcp: bool,
    max_bytes: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    nonce: [u8; 32],
    text: Option<String>,
}

async fn read_frame(stream: &mut TcpStream, crypto: &Crypto, max: usize) -> Result<Vec<u8>> {
    let len = stream.read_u32().await? as usize;
    ensure!((28..=max).contains(&len), "Invalid sealed frame");
    let mut data = vec![0; len];
    stream.read_exact(&mut data).await?;
    crypto.decrypt(&data)
}

async fn write_frame(stream: &mut TcpStream, crypto: &Crypto, item: &impl Serialize) -> Result<()> {
    let bytes = Zeroizing::new(serde_json::to_vec(item)?);
    let data = crypto.encrypt(&bytes)?;
    stream.write_u32(data.len().try_into()?).await?;
    stream.write_all(&data).await?;
    Ok(())
}

pub(super) async fn serve(mut stream: TcpStream, crypto: &Crypto, owner: &Owner) -> Result<()> {
    let challenge = OsRng.gen::<[u8; 32]>();
    let request: Request = timeout(IO_LIMIT, async {
        stream.write_all(&challenge).await?;
        let bytes = read_frame(&mut stream, crypto, 1024).await?;
        Ok::<_, anyhow::Error>(serde_json::from_slice(&bytes)?)
    })
    .await??;
    ensure!(request.challenge == challenge, "Invalid request");
    let mut unexpected = [0u8; 1];
    let source = if request.mcp {
        "mcp.session_read"
    } else {
        "cli.session_read"
    };
    let text = tokio::select! {
        biased;
        _=stream.read(&mut unexpected)=>return Err(anyhow!("Client gone or sent additional data")),
        result=owner.review(source,request.max_bytes)=>result,
    };
    let reply = Reply {
        nonce: request.nonce,
        text,
    };
    timeout(IO_LIMIT, write_frame(&mut stream, crypto, &reply)).await??;
    Ok(())
}

pub(super) async fn read(root: &Path, link: &str, mcp: bool, max_bytes: usize) -> Result<String> {
    ensure!(
        (1..=super::MAX_READ).contains(&max_bytes),
        "Invalid excerpt size"
    );
    let id = Uuid::parse_str(link)?;
    ensure!(id.to_string() == link, "Invalid ticket");
    let dir = root.join(format!("session-{id}"));
    ensure!(dir.symlink_metadata()?.is_dir(), "Invalid ticket directory");
    let file = dir.join("link.json");
    ensure!(file.symlink_metadata()?.is_file(), "Invalid ticket file");
    let mut bytes = Zeroizing::new(Vec::new());
    let opened = std::fs::File::open(file)?;
    check_ticket(&dir, &opened)?;
    opened.take(4097).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 4096, "Invalid ticket length");
    let e: Endpoint = serde_json::from_slice(&bytes)?;
    #[cfg(windows)]
    let key = Zeroizing::new(protect(&e.key, false)?);
    #[cfg(not(windows))]
    let key = &e.key;
    let crypto = Crypto::from_key_bytes(key.as_slice().try_into()?)?;
    let nonce = OsRng.gen::<[u8; 32]>();
    let mut stream = timeout(IO_LIMIT, async {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, e.port)).await?;
        let mut challenge = [0u8; 32];
        stream.read_exact(&mut challenge).await?;
        write_frame(
            &mut stream,
            &crypto,
            &Request {
                challenge,
                nonce,
                mcp,
                max_bytes,
            },
        )
        .await?;
        Ok::<_, anyhow::Error>(stream)
    })
    .await??;
    let frame = Zeroizing::new(
        timeout(
            super::REVIEW_TIMEOUT + IO_LIMIT,
            read_frame(&mut stream, &crypto, 128 * 1024),
        )
        .await??,
    );
    let reply: Reply = serde_json::from_slice(&frame)?;
    ensure!(reply.nonce == nonce, "Response from wrong session");
    reply.text.ok_or_else(|| anyhow!("Output not shared"))
}
