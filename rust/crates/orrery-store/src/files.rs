//! The `node:fs/promises` calls the stores make. Each runs off the daemon's thread and fails as
//! Node does.

use std::fs::{File, Metadata, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::sync::Arc;

use orrery_base::{NodeResult as _, OrreryError, Result, node_path};

/// Run blocking work to its end off the daemon's thread.
pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        // Only a runtime that is shutting down cancels blocking work.
        Err(_) => std::future::pending().await,
    }
}

/// `undefined` where the TypeScript catches `ENOENT`.
pub(crate) fn missing_as_none<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.errno() == Some("ENOENT") => Ok(None),
        Err(error) => Err(error),
    }
}

/// `.catch(ignoreMissing)`
pub(crate) fn ignore_missing(result: Result<()>) -> Result<()> {
    missing_as_none(result).map(|_| ())
}

pub(crate) fn read_file_sync(path: &str) -> Result<Vec<u8>> {
    let mut file = File::open(path).node("open", path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).node_call("read")?;
    Ok(bytes)
}

/// `readFile(path)`
pub(crate) async fn read_file(path: &str) -> Result<Vec<u8>> {
    let path = path.to_owned();
    blocking(move || read_file_sync(&path)).await
}

/// `readFile(path, "utf8")`
pub(crate) async fn read_text(path: &str) -> Result<String> {
    Ok(orrery_js::buffer::to_utf8(&read_file(path).await?))
}

/// `writeFile(path, bytes)`: create or cut short, no sync.
pub(crate) async fn write_file(path: &str, bytes: Vec<u8>) -> Result<()> {
    let path = path.to_owned();
    blocking(move || {
        let mut file = File::create(&path).node("open", &path)?;
        file.write_all(&bytes).node_call("write")
    })
    .await
}

/// `mkdir(path, { recursive: true })`
pub(crate) async fn make_dirs(path: &str) -> Result<()> {
    let path = path.to_owned();
    blocking(move || std::fs::create_dir_all(&path).node("mkdir", &path)).await
}

/// `readdir(path)`: names, in no order. A name that is not Unicode reads as Node decodes it.
pub(crate) async fn read_dir(path: &str) -> Result<Vec<String>> {
    let path = path.to_owned();
    blocking(move || {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&path).node("scandir", &path)? {
            names.push(entry.node("scandir", &path)?.file_name().to_string_lossy().into_owned());
        }
        Ok(names)
    })
    .await
}

pub(crate) async fn unlink(path: &str) -> Result<()> {
    let path = path.to_owned();
    blocking(move || std::fs::remove_file(&path).node("unlink", &path)).await
}

pub(crate) async fn hard_link(from: &str, to: &str) -> Result<()> {
    let (from, to) = (from.to_owned(), to.to_owned());
    blocking(move || std::fs::hard_link(&from, &to).node_to("link", &from, &to)).await
}

/// What a `stat` says about which file this is and whether it changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileStat {
    pub is_file: bool,
    pub size: u64,
    /// `dev` and `ino`.
    pub identity: (u64, u64),
    /// `mtimeMs`, in nanoseconds.
    pub modified: i128,
    /// `ctimeMs`, in nanoseconds.
    pub changed: i128,
}

impl FileStat {
    #[cfg(unix)]
    fn of(metadata: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt as _;
        let nanoseconds = |seconds: i64, rest: i64| i128::from(seconds) * 1_000_000_000 + i128::from(rest);
        FileStat {
            is_file: metadata.is_file(),
            size: metadata.len(),
            identity: (metadata.dev(), metadata.ino()),
            modified: nanoseconds(metadata.mtime(), metadata.mtime_nsec()),
            changed: nanoseconds(metadata.ctime(), metadata.ctime_nsec()),
        }
    }

    #[cfg(windows)]
    fn of(metadata: &Metadata) -> Self {
        use std::os::windows::fs::MetadataExt as _;
        FileStat {
            is_file: metadata.is_file(),
            size: metadata.len(),
            identity: (0, metadata.creation_time()),
            modified: i128::from(metadata.last_write_time()) * 100,
            changed: i128::from(metadata.last_write_time()) * 100,
        }
    }
}

/// `stat(path)`, or `None` when there is no such file.
pub(crate) async fn stat(path: &str) -> Result<Option<FileStat>> {
    let path = path.to_owned();
    blocking(move || missing_as_none(stat_sync(&path))).await
}

pub(crate) fn stat_sync(path: &str) -> Result<FileStat> {
    std::fs::metadata(path)
        .node("stat", path)
        .map(|metadata| FileStat::of(&metadata))
}

/// How a file is opened: Node's flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flags {
    /// `r`
    Read,
    /// To confirm and sync a file that must exist. `FlushFileBuffers` needs a writable handle, so
    /// this is `r+` on Windows, which creates and cuts nothing, and `r` elsewhere.
    ReadToSync,
    /// `a+`
    AppendAndRead,
    /// `w`
    Write,
    /// `wx`
    CreateNew,
}

/// An open file. Clones share it; it closes with the last one.
#[derive(Clone)]
pub(crate) struct Handle(Arc<File>);

impl Handle {
    pub async fn open(path: &str, flags: Flags) -> Result<Handle> {
        let path = path.to_owned();
        blocking(move || Handle::open_sync(&path, flags)).await
    }

    pub fn open_sync(path: &str, flags: Flags) -> Result<Handle> {
        let mut options = OpenOptions::new();
        match flags {
            Flags::Read => options.read(true),
            Flags::ReadToSync => options.read(true).write(cfg!(windows)),
            Flags::AppendAndRead => options.read(true).append(true).create(true),
            Flags::Write => options.write(true).create(true).truncate(true),
            Flags::CreateNew => options.write(true).create_new(true),
        };
        options.open(path).node("open", path).map(|file| Handle(Arc::new(file)))
    }

    async fn call<T: Send + 'static>(
        &self,
        syscall: &'static str,
        work: impl FnOnce(&File) -> std::io::Result<T> + Send + 'static,
    ) -> Result<T> {
        let file = self.0.clone();
        blocking(move || work(&file).node_call(syscall)).await
    }

    /// `handle.readFile()` on a file just opened.
    pub async fn read_all(&self) -> Result<Vec<u8>> {
        self.call("read", |mut file| {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            Ok(bytes)
        })
        .await
    }

    /// Up to `length` bytes from `position`; fewer only at the end of the file.
    pub async fn read_at(&self, position: u64, length: usize) -> Result<Vec<u8>> {
        self.call("read", move |mut file| {
            file.seek(SeekFrom::Start(position))?;
            let mut bytes = Vec::with_capacity(length);
            file.take(length as u64).read_to_end(&mut bytes)?;
            Ok(bytes)
        })
        .await
    }

    /// `handle.writeFile(bytes)`: at the position, or at the end of a file opened for appending.
    pub async fn write(&self, bytes: Vec<u8>) -> Result<()> {
        self.call("write", move |mut file| file.write_all(&bytes)).await
    }

    pub async fn truncate(&self, size: u64) -> Result<()> {
        self.call("ftruncate", move |file| file.set_len(size)).await
    }

    /// `handle.sync()`
    pub async fn sync(&self) -> Result<()> {
        self.call("fsync", File::sync_all).await
    }

    pub async fn stat(&self) -> Result<FileStat> {
        self.call("fstat", |file| Ok(FileStat::of(&file.metadata()?))).await
    }
}

/// Sync `dir` and every directory above it. POSIX directory-entry durability includes newly created
/// ancestors. Windows guarantees file synchronization only.
pub(crate) async fn sync_directories(dir: &str) -> Result<()> {
    if cfg!(windows) {
        return Ok(());
    }
    let mut dir = dir.to_owned();
    blocking(move || {
        loop {
            File::open(&dir).node("open", &dir)?.sync_all().node_call("fsync")?;
            let parent = node_path::dirname(&dir).to_owned();
            if parent == dir {
                return Ok(());
            }
            dir = parent;
        }
    })
    .await
}

/// `Buffer.lastIndexOf("\n") + 1`: where the newline-terminated lines end.
pub(crate) fn committed_end(bytes: &[u8]) -> usize {
    bytes.iter().rposition(|byte| *byte == b'\n').map_or(0, |at| at + 1)
}

/// `${file}.${process.pid}.${Math.random()…}.tmp`: a scratch name no other writer uses. A pid alone
/// is not enough: two writers in one process, or a pid reused after a crash, would share one path
/// and rename each other's bytes into place.
pub(crate) fn scratch_name(file: &str) -> Result<String> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|error| OrreryError::plain(error.to_string()))?;
    Ok(format!("{file}.{}.{}.tmp", std::process::id(), hex::encode(random)))
}
