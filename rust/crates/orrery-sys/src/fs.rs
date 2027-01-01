//! Node's `fs` module: the parts the daemon uses.
//!
//! The functions here are `fs/promises`: each runs on a thread of the blocking pool, like a call on
//! libuv's pool, and goes on to its end when the caller stops waiting. [`sync`] has the `...Sync` ones,
//! which block, for the places where the TypeScript blocked and relied on nothing running in between.
//!
//! What the daemon can observe is the same as in Node: the flags a file is opened with, the calls that
//! are made and their order, the names of the errors and their text, the order of a directory listing,
//! and what a `stat` reports on Windows.

#[cfg(any(test, feature = "faults"))]
pub mod faults;
#[cfg(unix)]
#[path = "fs/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "fs/windows.rs"]
mod platform;
pub mod sync;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use orrery_base::InFlight;

use crate::error::{NodeError, SysResult};

pub use platform::flags;

/// The flags of `open`. Combine with `|`, as in `OpenFlags::R | OpenFlags::NOFOLLOW`.
///
/// A flag the platform does not have is nothing, as `fs.constants.O_NOFOLLOW` is on Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenFlags(pub i32);

impl OpenFlags {
    /// `"r"`: read, and the file must exist.
    pub const R: Self = Self(flags::O_RDONLY);
    /// `"r+"`: read and write, and the file must exist.
    pub const R_PLUS: Self = Self(flags::O_RDWR);
    /// `"w"`: write, from an empty file.
    pub const W: Self = Self(flags::O_WRONLY | flags::O_CREAT | flags::O_TRUNC);
    /// `"wx"`: write, and the file must not exist.
    pub const WX: Self = Self(flags::O_WRONLY | flags::O_CREAT | flags::O_TRUNC | flags::O_EXCL);
    /// `"w+"`: read and write, from an empty file.
    pub const W_PLUS: Self = Self(flags::O_RDWR | flags::O_CREAT | flags::O_TRUNC);
    /// `"wx+"`: read and write, and the file must not exist.
    pub const WX_PLUS: Self = Self(flags::O_RDWR | flags::O_CREAT | flags::O_TRUNC | flags::O_EXCL);
    /// `"a"`: append, creating the file when there is none.
    pub const A: Self = Self(flags::O_WRONLY | flags::O_CREAT | flags::O_APPEND);
    /// `"ax"`: append, and the file must not exist.
    pub const AX: Self = Self(flags::O_WRONLY | flags::O_CREAT | flags::O_APPEND | flags::O_EXCL);
    /// `"a+"`: read and append, creating the file when there is none.
    pub const A_PLUS: Self = Self(flags::O_RDWR | flags::O_CREAT | flags::O_APPEND);

    pub const RDONLY: Self = Self(flags::O_RDONLY);
    pub const WRONLY: Self = Self(flags::O_WRONLY);
    pub const RDWR: Self = Self(flags::O_RDWR);
    pub const CREAT: Self = Self(flags::O_CREAT);
    pub const EXCL: Self = Self(flags::O_EXCL);
    pub const TRUNC: Self = Self(flags::O_TRUNC);
    pub const APPEND: Self = Self(flags::O_APPEND);
    pub const DIRECTORY: Self = Self(flags::O_DIRECTORY);
    pub const NOFOLLOW: Self = Self(flags::O_NOFOLLOW);
    pub const NONBLOCK: Self = Self(flags::O_NONBLOCK);
    pub const NOCTTY: Self = Self(flags::O_NOCTTY);
    pub const SYNC: Self = Self(flags::O_SYNC);
    pub const DSYNC: Self = Self(flags::O_DSYNC);

    /// Whether all of `other` is in these flags.
    pub fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for OpenFlags {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// The access a caller asks about: `fs.constants.F_OK` and the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access(pub u32);

impl Access {
    pub const F_OK: Self = Self(0);
    pub const X_OK: Self = Self(1);
    pub const W_OK: Self = Self(2);
    pub const R_OK: Self = Self(4);
}

impl std::ops::BitOr for Access {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileKind {
    File,
    Directory,
    SymbolicLink,
    BlockDevice,
    CharacterDevice,
    Fifo,
    Socket,
    Unknown,
}

const S_IFMT: u32 = 0o170_000;
const S_IFDIR: u32 = 0o040_000;
const S_IFREG: u32 = 0o100_000;
const S_IFLNK: u32 = 0o120_000;

impl FileKind {
    fn of_mode(mode: u32) -> Self {
        match mode & S_IFMT {
            S_IFREG => Self::File,
            S_IFDIR => Self::Directory,
            S_IFLNK => Self::SymbolicLink,
            0o060_000 => Self::BlockDevice,
            0o020_000 => Self::CharacterDevice,
            0o010_000 => Self::Fifo,
            0o140_000 => Self::Socket,
            _ => Self::Unknown,
        }
    }
}

/// What `statfs(path)` answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatFs {
    /// `type`: which file system it is, in Linux's numbers. Windows does not say, and this is 0.
    pub kind: u64,
    /// `bsize`.
    pub block_size: u64,
    pub blocks: u64,
    /// `bfree`.
    pub free_blocks: u64,
    /// `bavail`: what a user without privileges may still take.
    pub available_blocks: u64,
    /// `files`.
    pub files: u64,
    /// `ffree`.
    pub free_files: u64,
}

/// What `stat(path, { bigint: true })` answers. Times are nanoseconds since 1970.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub nlink: u64,
    pub uid: u32,
    pub gid: u32,
    pub rdev: u64,
    pub size: u64,
    pub blksize: u64,
    pub blocks: u64,
    pub atime_ns: i128,
    pub mtime_ns: i128,
    pub ctime_ns: i128,
    pub birthtime_ns: i128,
}

impl Stat {
    pub fn kind(&self) -> FileKind {
        FileKind::of_mode(self.mode)
    }

    pub fn is_file(&self) -> bool {
        self.kind() == FileKind::File
    }

    pub fn is_directory(&self) -> bool {
        self.kind() == FileKind::Directory
    }

    pub fn is_symbolic_link(&self) -> bool {
        self.kind() == FileKind::SymbolicLink
    }

    /// `stats.mtimeMs`: milliseconds with the fraction, computed as Node computes them.
    pub fn mtime_ms(&self) -> f64 {
        to_ms(self.mtime_ns)
    }

    pub fn atime_ms(&self) -> f64 {
        to_ms(self.atime_ns)
    }

    pub fn ctime_ms(&self) -> f64 {
        to_ms(self.ctime_ns)
    }

    pub fn birthtime_ms(&self) -> f64 {
        to_ms(self.birthtime_ns)
    }
}

fn to_ms(ns: i128) -> f64 {
    let sec = ns.div_euclid(1_000_000_000) as f64;
    let nsec = ns.rem_euclid(1_000_000_000) as f64;
    sec * 1000.0 + nsec / 1_000_000.0
}

/// One entry of `readdir(path, { withFileTypes: true })`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub kind: FileKind,
}

impl DirEntry {
    pub fn is_file(&self) -> bool {
        self.kind == FileKind::File
    }

    pub fn is_directory(&self) -> bool {
        self.kind == FileKind::Directory
    }

    pub fn is_symbolic_link(&self) -> bool {
        self.kind == FileKind::SymbolicLink
    }
}

/// The options of `writeFile`.
#[derive(Clone, Copy, Debug)]
pub struct WriteOptions {
    pub flags: OpenFlags,
    pub mode: u32,
    pub flush: bool,
}

impl Default for WriteOptions {
    fn default() -> Self {
        Self {
            flags: OpenFlags::W,
            mode: 0o666,
            flush: false,
        }
    }
}

impl WriteOptions {
    /// `{ flag: "wx", mode }`: the file must not exist.
    pub fn new_file(mode: u32) -> Self {
        Self {
            flags: OpenFlags::WX,
            mode,
            flush: false,
        }
    }

    /// `{ mode }`.
    pub fn mode(mode: u32) -> Self {
        Self {
            mode,
            ..Self::default()
        }
    }
}

/// The options of `rm`.
#[derive(Clone, Copy, Debug)]
pub struct RmOptions {
    pub recursive: bool,
    /// A path that is not there is not an error.
    pub force: bool,
    pub max_retries: u32,
    pub retry_delay_ms: u64,
}

impl Default for RmOptions {
    fn default() -> Self {
        Self {
            recursive: false,
            force: false,
            max_retries: 0,
            retry_delay_ms: 100,
        }
    }
}

impl RmOptions {
    /// `{ recursive: true, force: true }`.
    pub fn all() -> Self {
        Self {
            recursive: true,
            force: true,
            ..Self::default()
        }
    }

    /// `{ force: true }`.
    pub fn force() -> Self {
        Self {
            force: true,
            ..Self::default()
        }
    }
}

/// What a Windows link points at. Elsewhere it does not matter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LinkKind {
    /// Looks at the target, as Node does when no type is given.
    #[default]
    Auto,
    File,
    Dir,
    Junction,
}

/// The calls that were handed to the pool and have not ended, numbered in the order they were asked for.
struct Calls {
    next: u64,
    open: BTreeSet<u64>,
    /// What is to be done once every call before the number has ended.
    waiting: Vec<(u64, Box<dyn FnOnce() + Send>)>,
}

static CALLS: Mutex<Calls> = Mutex::new(Calls {
    next: 0,
    open: BTreeSet::new(),
    waiting: Vec::new(),
});

/// One of them. It ends when this is dropped, which also happens to a call that never got to run.
struct Call(u64);

impl Call {
    fn start() -> Self {
        let mut calls = CALLS.lock().unwrap_or_else(PoisonError::into_inner);
        let number = calls.next;
        calls.next += 1;
        calls.open.insert(number);
        Self(number)
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let mut calls = CALLS.lock().unwrap_or_else(PoisonError::into_inner);
        calls.open.remove(&self.0);
        let oldest = calls.open.first().copied().unwrap_or(calls.next);
        let ready: Vec<_> = calls.waiting.extract_if(.., |(limit, _)| *limit <= oldest).collect();
        drop(calls);
        for (_, run) in ready {
            run();
        }
    }
}

/// Runs `run` once every call asked for so far has ended: on the thread that ends the last of them, or here
/// and now. It starts no thread, because the machine may refuse one.
///
/// This is for giving up a claim on a file when the work under it was dropped: a write that was already
/// on its way to the disk still lands, and must not land after somebody else has the claim.
pub(crate) fn after_open_calls(run: impl FnOnce() + Send + 'static) {
    let mut calls = CALLS.lock().unwrap_or_else(PoisonError::into_inner);
    if calls.open.is_empty() {
        drop(calls);
        run();
    } else {
        let limit = calls.next;
        calls.waiting.push((limit, Box::new(run)));
    }
}

/// Runs a blocking call on the pool. The call goes on to its end if the caller stops waiting.
///
/// Use this and not Tokio's `spawn_blocking` for anything that writes under a file lock: the lock waits
/// for these calls when its holder is dropped.
pub async fn blocking<T, E, F>(run: F) -> Result<T, E>
where
    T: Send + 'static,
    E: From<NodeError> + Send + 'static,
    F: FnOnce() -> Result<T, E> + Send + 'static,
{
    let call = Call::start();
    let run = move || {
        let result = run();
        drop(call);
        result
    };
    let _in_flight = InFlight::new();
    match tokio::task::spawn_blocking(run).await {
        Ok(result) => result,
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        // The runtime is shutting down and never ran the call.
        Err(_) => Err(NodeError::of("ECANCELED", "spawn").into()),
    }
}

/// An owned path for the pool.
fn owned(path: impl AsRef<Path>) -> std::path::PathBuf {
    path.as_ref().to_owned()
}

/// `readFile(path)`.
pub async fn read_file(path: impl AsRef<Path>) -> SysResult<Vec<u8>> {
    let path = owned(path);
    blocking(move || sync::read_file(path)).await
}

/// `readFile(path, "utf8")`. Bytes that are not UTF-8 become replacement characters, and a byte order
/// mark stays.
pub async fn read_text(path: impl AsRef<Path>) -> SysResult<String> {
    let path = owned(path);
    blocking(move || sync::read_text(path)).await
}

/// `writeFile(path, data)`.
pub async fn write_file(path: impl AsRef<Path>, data: impl Into<Vec<u8>>) -> SysResult<()> {
    write_file_with(path, data, WriteOptions::default()).await
}

/// `writeFile(path, data, options)`.
pub async fn write_file_with(path: impl AsRef<Path>, data: impl Into<Vec<u8>>, options: WriteOptions) -> SysResult<()> {
    let path = owned(path);
    let data = data.into();
    blocking(move || sync::write_file_with(path, data, options)).await
}

/// `appendFile(path, data)`.
pub async fn append_file(path: impl AsRef<Path>, data: impl Into<Vec<u8>>) -> SysResult<()> {
    write_file_with(
        path,
        data,
        WriteOptions {
            flags: OpenFlags::A,
            ..WriteOptions::default()
        },
    )
    .await
}

/// `appendFile(path, data, { mode })`.
pub async fn append_file_mode(path: impl AsRef<Path>, data: impl Into<Vec<u8>>, mode: u32) -> SysResult<()> {
    write_file_with(
        path,
        data,
        WriteOptions {
            flags: OpenFlags::A,
            mode,
            flush: false,
        },
    )
    .await
}

/// `open(path, flags)`.
pub async fn open(path: impl AsRef<Path>, flags: OpenFlags) -> SysResult<FileHandle> {
    open_mode(path, flags, 0o666).await
}

/// `open(path, flags, mode)`.
pub async fn open_mode(path: impl AsRef<Path>, flags: OpenFlags, mode: u32) -> SysResult<FileHandle> {
    let path = owned(path);
    blocking(move || sync::open_mode(path, flags, mode))
        .await
        .map(FileHandle::from)
}

/// `stat(path)`.
pub async fn stat(path: impl AsRef<Path>) -> SysResult<Stat> {
    let path = owned(path);
    blocking(move || sync::stat(path)).await
}

/// `lstat(path)`.
pub async fn lstat(path: impl AsRef<Path>) -> SysResult<Stat> {
    let path = owned(path);
    blocking(move || sync::lstat(path)).await
}

/// `statfs(path)`.
pub async fn statfs(path: impl AsRef<Path>) -> SysResult<StatFs> {
    let path = owned(path);
    blocking(move || sync::statfs(path)).await
}

/// `access(path, mode)`.
pub async fn access(path: impl AsRef<Path>, mode: Access) -> SysResult<()> {
    let path = owned(path);
    blocking(move || sync::access(path, mode)).await
}

/// `readdir(path)`: the names, sorted by their bytes on Linux and macOS, as Node sorts them there.
pub async fn readdir(path: impl AsRef<Path>) -> SysResult<Vec<String>> {
    let path = owned(path);
    blocking(move || sync::readdir(path)).await
}

/// `readdir(path, { withFileTypes: true })`.
pub async fn readdir_with_types(path: impl AsRef<Path>) -> SysResult<Vec<DirEntry>> {
    let path = owned(path);
    blocking(move || sync::readdir_with_types(path)).await
}

/// `mkdir(path)`.
pub async fn mkdir(path: impl AsRef<Path>) -> SysResult<()> {
    mkdir_mode(path, 0o777).await
}

/// `mkdir(path, { mode })`.
pub async fn mkdir_mode(path: impl AsRef<Path>, mode: u32) -> SysResult<()> {
    let path = owned(path);
    blocking(move || sync::mkdir_mode(path, mode)).await
}

/// `mkdir(path, { recursive: true })`: the first directory it made, or `None` if all were there.
pub async fn mkdir_all(path: impl AsRef<Path>) -> SysResult<Option<String>> {
    mkdir_all_mode(path, 0o777).await
}

/// `mkdir(path, { recursive: true, mode })`.
pub async fn mkdir_all_mode(path: impl AsRef<Path>, mode: u32) -> SysResult<Option<String>> {
    let path = owned(path);
    blocking(move || sync::mkdir_all_mode(path, mode)).await
}

/// `mkdtemp(prefix)`: makes `<prefix>XXXXXX`, for its owner alone.
pub async fn mkdtemp(prefix: impl AsRef<Path>) -> SysResult<String> {
    let prefix = owned(prefix);
    blocking(move || sync::mkdtemp(prefix)).await
}

/// `rename(from, to)`.
pub async fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> SysResult<()> {
    let (from, to) = (owned(from), owned(to));
    blocking(move || sync::rename(from, to)).await
}

/// `link(existing, path)`.
pub async fn link(existing: impl AsRef<Path>, path: impl AsRef<Path>) -> SysResult<()> {
    let (existing, path) = (owned(existing), owned(path));
    blocking(move || sync::link(existing, path)).await
}

/// `symlink(target, path, type)`.
pub async fn symlink(target: impl AsRef<Path>, path: impl AsRef<Path>, kind: LinkKind) -> SysResult<()> {
    let (target, path) = (owned(target), owned(path));
    blocking(move || sync::symlink(target, path, kind)).await
}

/// `readlink(path)`.
pub async fn readlink(path: impl AsRef<Path>) -> SysResult<String> {
    let path = owned(path);
    blocking(move || sync::readlink(path)).await
}

/// `realpath(path)`, which is the system's, as `fs.realpath.native` is.
pub async fn realpath(path: impl AsRef<Path>) -> SysResult<String> {
    let path = owned(path);
    blocking(move || sync::realpath_native(path)).await
}

/// `unlink(path)`.
pub async fn unlink(path: impl AsRef<Path>) -> SysResult<()> {
    let path = owned(path);
    blocking(move || sync::unlink(path)).await
}

/// `rmdir(path)`.
pub async fn rmdir(path: impl AsRef<Path>) -> SysResult<()> {
    let path = owned(path);
    blocking(move || sync::rmdir(path)).await
}

/// `rm(path, options)`.
pub async fn rm(path: impl AsRef<Path>, options: RmOptions) -> SysResult<()> {
    let path = owned(path);
    blocking(move || sync::rm(path, options)).await
}

/// `chmod(path, mode)`.
pub async fn chmod(path: impl AsRef<Path>, mode: u32) -> SysResult<()> {
    let path = owned(path);
    blocking(move || sync::chmod(path, mode)).await
}

/// `utimes(path, atime, mtime)`, in seconds since 1970 as Node takes a number.
pub async fn utimes(path: impl AsRef<Path>, atime: f64, mtime: f64) -> SysResult<()> {
    let path = owned(path);
    blocking(move || sync::utimes(path, atime, mtime)).await
}

/// `truncate(path, length)`.
pub async fn truncate(path: impl AsRef<Path>, length: u64) -> SysResult<()> {
    let path = owned(path);
    blocking(move || sync::truncate(path, length)).await
}

/// `copyFile(from, to)`, or with `COPYFILE_EXCL` when `exclusive`.
pub async fn copy_file(from: impl AsRef<Path>, to: impl AsRef<Path>, exclusive: bool) -> SysResult<()> {
    let (from, to) = (owned(from), owned(to));
    blocking(move || sync::copy_file(from, to, exclusive)).await
}

/// `existsSync(path)`, off the thread.
pub async fn exists(path: impl AsRef<Path>) -> bool {
    access(path, Access::F_OK).await.is_ok()
}

/// A `FileHandle` of `fs/promises`.
///
/// Dropping it closes the file, but without an answer: call [`close`](Self::close) where the TypeScript
/// did, because an error there is an error.
#[derive(Clone, Debug)]
pub struct FileHandle {
    file: Arc<sync::File>,
}

impl From<sync::File> for FileHandle {
    fn from(file: sync::File) -> Self {
        Self { file: Arc::new(file) }
    }
}

impl FileHandle {
    /// The open file, for a synchronous call on it.
    pub fn file(&self) -> &sync::File {
        &self.file
    }

    async fn with<T: Send + 'static>(
        &self,
        run: impl FnOnce(&sync::File) -> SysResult<T> + Send + 'static,
    ) -> SysResult<T> {
        let file = Arc::clone(&self.file);
        blocking(move || run(&file)).await
    }

    /// `handle.stat()`.
    pub async fn stat(&self) -> SysResult<Stat> {
        self.with(sync::File::stat).await
    }

    /// `handle.read(buffer, 0, length, position)`: one read, so it may answer less than `length`. With no
    /// position it reads from where the last one stopped.
    pub async fn read(&self, length: usize, position: Option<u64>) -> SysResult<Vec<u8>> {
        self.with(move |file| {
            let mut buffer = vec![0; length];
            let read = file.read(&mut buffer, position)?;
            buffer.truncate(read);
            Ok(buffer)
        })
        .await
    }

    /// `handle.readFile()`: from where the last read stopped to the end.
    pub async fn read_file(&self) -> SysResult<Vec<u8>> {
        self.with(sync::File::read_file).await
    }

    /// `handle.readFile("utf8")`.
    pub async fn read_text(&self) -> SysResult<String> {
        self.with(|file| file.read_file().map(sync::to_text)).await
    }

    /// `handle.write(buffer, 0, length, position)`: one write, and how many bytes it took.
    pub async fn write(&self, data: impl Into<Vec<u8>>, position: Option<u64>) -> SysResult<usize> {
        let data = data.into();
        self.with(move |file| file.write(&data, position)).await
    }

    /// `handle.writeFile(data)` and `handle.appendFile(data)`: all of it, from where the last write
    /// stopped.
    pub async fn write_file(&self, data: impl Into<Vec<u8>>) -> SysResult<()> {
        let data = data.into();
        self.with(move |file| file.write_all(&data)).await
    }

    /// `handle.sync()`.
    pub async fn sync(&self) -> SysResult<()> {
        self.with(sync::File::sync).await
    }

    /// `handle.datasync()`.
    pub async fn datasync(&self) -> SysResult<()> {
        self.with(sync::File::datasync).await
    }

    /// `handle.truncate(length)`.
    pub async fn truncate(&self, length: u64) -> SysResult<()> {
        self.with(move |file| file.truncate(length)).await
    }

    /// `truncate` that also works on a file opened for appending, see `sync::File::cut`.
    pub async fn cut(&self, length: u64) -> SysResult<()> {
        self.with(move |file| file.cut(length)).await
    }

    /// `handle.chmod(mode)`.
    pub async fn chmod(&self, mode: u32) -> SysResult<()> {
        self.with(move |file| file.chmod(mode)).await
    }

    /// `handle.utimes(atime, mtime)`, in seconds.
    pub async fn utimes(&self, atime: f64, mtime: f64) -> SysResult<()> {
        self.with(move |file| file.utimes(atime, mtime)).await
    }

    /// `handle.close()`. The file is closed once every call still running on it is done.
    pub async fn close(self) -> SysResult<()> {
        match Arc::try_unwrap(self.file) {
            Ok(file) => blocking(move || file.close()).await,
            // A call on a clone is still running. It closes the file when it ends.
            Err(_) => Ok(()),
        }
    }
}
