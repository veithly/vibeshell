//! Each disposable SSH peer shares its in-memory files between authenticated
//! SFTP channels. Never share storage across logins or touch the host.
use super::{success, MemoryFiles, SftpTraffic};
use russh::{server, ChannelId};
use russh_sftp::{
    protocol::{
        Attrs, Data, FileAttributes, Handle, Name, OpenFlags, Packet, Status, StatusCode, Version,
    },
    server::Handler,
};
use std::{
    collections::HashMap,
    sync::{atomic::Ordering, Arc},
};
use tokio::sync::Mutex;

pub(super) struct SharedFiles {
    inner: Arc<Mutex<MemoryFiles>>,
    modes: HashMap<String, u32>,
    traffic: Arc<SftpTraffic>,
    channel: (server::Handle, ChannelId),
    wait_on_next_observation: bool,
}

impl SharedFiles {
    pub(super) fn new(
        inner: Arc<Mutex<MemoryFiles>>,
        traffic: Arc<SftpTraffic>,
        channel: (server::Handle, ChannelId),
    ) -> Self {
        Self {
            inner,
            modes: HashMap::new(),
            traffic,
            channel,
            wait_on_next_observation: true,
        }
    }

    fn attrs(&self, path: &str, mut result: Attrs) -> Attrs {
        if result.attrs.file_type().is_file() {
            let default = if path.contains("/.vibeshell-") {
                0o600
            } else {
                0o640
            };
            result.attrs.permissions =
                Some(0o100000 | self.modes.get(path).copied().unwrap_or(default));
            result.attrs.uid = Some(501);
            result.attrs.gid = Some(20);
        }
        result
    }
}

macro_rules! pass {
    ($name:ident ($($field:ident : $kind:ty),*) -> $result:ty) => {
        async fn $name(&mut self, id: u32, $($field: $kind),*) -> Result<$result, StatusCode> {
            self.inner.lock().await.$name(id, $($field),*).await
        }
    };
}

impl Handler for SharedFiles {
    type Error = StatusCode;
    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }
    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusCode> {
        let mut version = Version::new();
        // The fixture can model a server without POSIX rename.
        if !self
            .inner
            .lock()
            .await
            .files
            .contains_key("/fixture/legacy.txt")
        {
            version
                .extensions
                .insert("posix-rename@openssh.com".into(), "1".into());
        }
        Ok(version)
    }
    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        if path == "/fixture/legacy.txt" && flags.contains(OpenFlags::WRITE) {
            assert_eq!(flags.bits(), (OpenFlags::READ | OpenFlags::WRITE).bits());
        }
        self.inner.lock().await.open(id, path, flags, attrs).await
    }
    pass!(stat(path: String) -> Attrs);
    async fn read(
        &mut self,
        id: u32,
        path: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        // Failure controls for the read-only movie route. Preserve all
        // metadata so only an exact read plus an explicit EOF can pass.
        if offset > 0 && path == "/fixture/paused.mp4" && self.wait_on_next_observation {
            self.wait_on_next_observation = false;
            self.traffic.movie_paused.notify_one();
            self.traffic.resume_observation.notified().await;
        }
        if offset > 0 && path == "/fixture/short.mp4" {
            return Err(StatusCode::Eof);
        }
        if len == 1 && path == "/fixture/extra.mp4" {
            return Ok(Data { id, data: vec![1] });
        }
        self.inner.lock().await.read(id, path, offset, len).await
    }
    pass!(close(path: String) -> Status);
    async fn remove(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
        self.traffic.removals.lock().unwrap().push(path.clone());
        if self.traffic.delete_samples && path == "/fixture/locked.txt" {
            return Err(StatusCode::PermissionDenied);
        }
        let result = self.inner.lock().await.remove(id, path.clone()).await;
        if self.traffic.delete_samples && path == "/fixture/drop.txt" {
            self.channel.0.close(self.channel.1).await.unwrap();
            return std::future::pending().await;
        }
        result
    }
    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
        self.traffic.removals.lock().unwrap().push(path.clone());
        self.inner.lock().await.rmdir(id, path).await
    }
    async fn rename(&mut self, id: u32, from: String, to: String) -> Result<Status, StatusCode> {
        let reply = self
            .inner
            .lock()
            .await
            .rename(id, from.clone(), to.clone())
            .await?;
        if from.contains("/.vibeshell-") {
            self.modes.insert(to, 0o600);
        }
        Ok(reply)
    }
    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
        if path == "/fixture/observe-paused.txt" && self.wait_on_next_observation {
            self.wait_on_next_observation = false;
            self.traffic.resume_observation.notified().await;
        }
        let path = if path == "/fixture/swapped.mp4" {
            "/fixture/other.mp4".into()
        } else {
            path
        };
        self.inner.lock().await.realpath(id, path).await
    }
    pass!(opendir(path: String) -> Handle);
    pass!(readdir(path: String) -> Name);
    pass!(mkdir(path: String, attrs: FileAttributes) -> Status);
    async fn write(
        &mut self,
        id: u32,
        path: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        let mut inner = self.inner.lock().await;
        if offset > 0
            && path.contains("/.vibeshell-")
            && inner.files.contains_key("/fixture/interrupt.txt")
        {
            return Err(StatusCode::Failure);
        }
        inner.write(id, path, offset, data).await
    }
    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let stat = self.inner.lock().await.lstat(id, path.clone()).await?;
        Ok(self.attrs(&path, stat))
    }
    async fn fstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let mut inner = self.inner.lock().await;
        let stat = inner.fstat(id, path.clone()).await?;
        let mut result = self.attrs(&path, stat);
        if path == "/fixture/replaced.mp4" {
            result.attrs.uid = Some(503);
        }
        if path.contains("/.vibeshell-") {
            if inner.files.contains_key("/fixture/owner.txt") {
                result.attrs.uid = Some(503);
            }
            if inner.files.contains_key("/fixture/group.txt") {
                result.attrs.gid = Some(24);
            }
            if inner.files.contains_key("/fixture/mode.txt") {
                result.attrs.permissions = Some(0o100664);
            }
        }
        Ok(result)
    }
    async fn fsetstat(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        if path == "/fixture/legacy.txt" {
            assert_eq!(attrs.size, Some(0));
            self.inner
                .lock()
                .await
                .files
                .get_mut(&path)
                .unwrap()
                .clear();
            return Ok(success(id));
        }
        assert!(path.contains("/.vibeshell-"));
        assert_eq!(attrs.permissions, Some(0o640));
        assert!(attrs.uid.is_none() && attrs.gid.is_none());
        if let Some(other) = self
            .inner
            .lock()
            .await
            .files
            .get_mut("/fixture/competing.txt")
        {
            // Simulate another editor saving the same number of bytes between
            // creation and publication. Only the exact re-read will catch it.
            *other = vec![b'z'; other.len()];
        }
        self.modes.insert(path, 0o640);
        Ok(success(id))
    }
    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, StatusCode> {
        fn string(bytes: &mut &[u8]) -> String {
            let n = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
            let value = String::from_utf8(bytes[4..4 + n].to_owned()).unwrap();
            *bytes = &bytes[4 + n..];
            value
        }
        assert_eq!(request, "posix-rename@openssh.com");
        self.traffic.renames.fetch_add(1, Ordering::SeqCst);
        let mut packet = data.as_slice();
        let from = string(&mut packet);
        let to = string(&mut packet);
        assert!(packet.is_empty());
        assert!(from.contains("/.vibeshell-"));
        assert_eq!(
            from.rsplit_once('/').unwrap().0,
            to.rsplit_once('/').unwrap().0
        );
        assert_eq!(self.modes.remove(&from), Some(0o640));
        let mut inner = self.inner.lock().await;
        assert!(inner.files.contains_key(&to));
        let data = inner.files.remove(&from).ok_or(StatusCode::NoSuchFile)?;
        if to == "/fixture/observe-base.txt" {
            // Unsuccessful reply but no replacement of the destination.
            inner.files.insert(from, data);
            return Err(StatusCode::Failure);
        }
        let data = if to == "/fixture/observe-conflict.txt" {
            // An independent editor's current contents, not ours.
            b"independent contents".to_vec()
        } else {
            data
        };
        let failure = matches!(
            to.as_str(),
            "/fixture/unknown.txt"
                | "/fixture/observe-paused.txt"
                | "/fixture/observe-conflict.txt"
        );
        let disconnect = to == "/fixture/disconnect.txt";
        inner.files.insert(to, data);
        drop(inner);
        if disconnect {
            // Close precisely the publishing SSH channel after commit. Do not
            // return any response to russh-sftp. This task is owned by the
            // disposable fixture runtime and holds no file lock while parked.
            self.channel.0.close(self.channel.1).await.unwrap();
            self.traffic
                .closes_after_publish
                .fetch_add(1, Ordering::SeqCst);
            return std::future::pending().await;
        }
        if failure {
            return Err(StatusCode::Failure);
        }
        Ok(Packet::Status(success(id)))
    }
}
