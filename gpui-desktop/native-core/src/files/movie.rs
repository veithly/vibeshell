//! A movie is a private, seekable, read-only snapshot. Unlink it *before*
//! writing the first byte, including when the app quits during a transfer.
use anyhow::{ensure, Result};
use std::{
    fs::{File, OpenOptions, Permissions},
    io::{Read, Write},
    os::unix::{
        fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        io::{AsFd, BorrowedFd},
    },
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

const SLOTS: usize = 4;
static IN_USE: AtomicUsize = AtomicUsize::new(0);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        IN_USE.fetch_sub(1, Ordering::Release);
    }
}

pub struct MovieFile {
    reader: File,
    size: u64,
    _permit: Permit,
}

impl std::fmt::Debug for MovieFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MovieFile")
            .field("size", &self.size)
            .finish()
    }
}

impl MovieFile {
    pub const LIMIT: u64 = 64 * 1024 * 1024;

    pub fn descriptor(&self) -> BorrowedFd<'_> {
        self.reader.as_fd()
    }
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn local(path: &Path, size: u64) -> Result<Self> {
        ensure!(
            path.is_absolute() && path.canonicalize()? == path,
            "Invalid movie path"
        );
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            )
            .open(path)?;
        let before = file.metadata()?;
        ensure!(before.is_file() && before.len() == size, "Movie changed");
        let mut stage = Stage::new(size)?;
        let mut buffer = [0; 32768];
        let mut remaining = size;
        while remaining > 0 {
            let n = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..n])?;
            stage.write(&buffer[..n])?;
            remaining -= n as u64;
        }
        ensure!(file.read(&mut buffer[..1])? == 0, "Movie grew");
        let named = path.symlink_metadata()?;
        let after = file.metadata()?;
        ensure!(
            path.canonicalize()? == path
                && named.dev() == before.dev()
                && named.ino() == before.ino()
                && after.len() == size
                && before.modified()? == after.modified()?,
            "Movie changed"
        );
        stage.finish()
    }
}

pub(super) struct Stage {
    writer: File,
    movie: MovieFile,
}

impl Stage {
    pub(super) fn new(size: u64) -> Result<Self> {
        ensure!(
            (1..=MovieFile::LIMIT).contains(&size),
            "MP4 exceeds 64 MiB or is empty"
        );
        let count = IN_USE.fetch_add(1, Ordering::AcqRel);
        let permit = Permit;
        ensure!(count < SLOTS, "Close a movie first");
        let file = tempfile::NamedTempFile::new()?;
        file.as_file()
            .set_permissions(Permissions::from_mode(0o400))?;
        let reader = OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            )
            .open(file.path())?;
        let (writer, path) = file.into_parts();
        path.close()?;
        let meta = reader.metadata()?;
        ensure!(
            meta.is_file()
                && meta.nlink() == 0
                && meta.dev() == writer.metadata()?.dev()
                && meta.ino() == writer.metadata()?.ino(),
            "Not a private movie file"
        );
        Ok(Self {
            writer,
            movie: MovieFile {
                reader,
                size,
                _permit: permit,
            },
        })
    }

    pub(super) fn write(&mut self, data: &[u8]) -> Result<()> {
        self.writer.write_all(data)?;
        Ok(())
    }

    pub(super) fn finish(self) -> Result<MovieFile> {
        drop(self.writer);
        ensure!(
            self.movie.reader.metadata()?.len() == self.movie.size,
            "Incomplete MP4"
        );
        // Never submit playlists, aliases, or a different type renamed .mp4.
        // Leave track and codec validation to AVFoundation.
        let mut header = [0; 12];
        self.movie.reader.read_exact_at(&mut header, 0)?;
        let length = u32::from_be_bytes(header[..4].try_into().unwrap()) as u64;
        ensure!(
            (16..=self.movie.size).contains(&length) && &header[4..8] == b"ftyp",
            "Not MP4"
        );
        Ok(self.movie)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn movie_is_an_unlinked_read_only_snapshot() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().canonicalize().unwrap();
        let bytes = b"\0\0\0\x10ftypisom\0\0\0\0";
        std::fs::write(&path, bytes).unwrap();
        let movie = MovieFile::local(&path, 16).unwrap();
        std::fs::write(&path, b"changed").unwrap();
        let mut copied = [0; 16];
        movie.reader.read_exact_at(&mut copied, 0).unwrap();
        assert_eq!(copied, *bytes);
        assert!(movie.reader.write_at(b"x", 0).is_err());
        let meta = movie.reader.metadata().unwrap();
        assert_eq!((meta.nlink(), meta.mode() & 0o777), (0, 0o400));
        assert!(MovieFile::local(&path, 16).is_err());
        assert!(MovieFile::local(&path, 7).is_err());
        assert!(Stage::new(MovieFile::LIMIT + 1).is_err());
        assert!(Stage::new(16).unwrap().finish().is_err());
    }
}
