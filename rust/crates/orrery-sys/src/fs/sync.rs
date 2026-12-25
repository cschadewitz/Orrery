//! The synchronous half of `fs`: `readFileSync`, `openSync` and the others.

use std::borrow::Cow;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use orrery_js::string;

use super::{Access, DirEntry, FileKind, LinkKind, OpenFlags, RmOptions, Stat, StatFs, WriteOptions, platform};
use crate::error::{NodeError, SysResult};

/// A call's error names, as the platform layer answers them.
pub(super) type Code = &'static str;

/// The path as Node shows it.
fn shown(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The path as the system gets it: Node refuses one with a NUL byte before it makes the call, and writes
/// half of a character as U+FFFD. So a name with such a half reaches the file that Node would reach.
fn checked(path: &Path) -> SysResult<Cow<'_, Path>> {
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        let shown = shown(path)
            .replace('\\', "\\\\")
            .replace('\0', "\\x00")
            .replace('\'', "\\'");
        return Err(NodeError::with_message(
            "ERR_INVALID_ARG_VALUE",
            "",
            format!("The argument 'path' must be a string, Uint8Array, or URL without null bytes. Received '{shown}'"),
        ));
    }
    Ok(match path.to_str().map(string::to_utf8) {
        Some(Cow::Owned(text)) => Cow::Owned(text.into()),
        Some(Cow::Borrowed(_)) | None => Cow::Borrowed(path),
    })
}

/// Asks the hooks of a test, in a build that has them.
fn hooks(_syscall: &'static str, _path: &Path, _dest: Option<&Path>) -> SysResult<()> {
    #[cfg(any(test, feature = "faults"))]
    super::faults::check(_syscall, _path, _dest)?;
    Ok(())
}

fn failed(code: Code, syscall: &'static str, path: &Path) -> NodeError {
    NodeError::of(code, syscall).on(shown(path))
}

fn call<T>(syscall: &'static str, path: &Path, run: impl FnOnce(&Path) -> Result<T, Code>) -> SysResult<T> {
    let checked = checked(path)?;
    hooks(syscall, path, None)?;
    run(&checked).map_err(|code| failed(code, syscall, path))
}

fn call_two<T>(
    syscall: &'static str,
    from: &Path,
    to: &Path,
    run: impl FnOnce(&Path, &Path) -> Result<T, Code>,
) -> SysResult<T> {
    let checked = (checked(from)?, checked(to)?);
    hooks(syscall, from, Some(to))?;
    run(&checked.0, &checked.1).map_err(|code| failed(code, syscall, from).to(shown(to)))
}

/// Text from bytes, as `buffer.toString("utf8")` reads them.
pub fn to_text(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    }
}

/// An open file, with Node's errors.
#[derive(Debug)]
pub struct File {
    file: std::fs::File,
    /// Where it was opened, for the hooks of a test.
    #[cfg(any(test, feature = "faults"))]
    path: std::path::PathBuf,
}

impl File {
    fn opened(file: std::fs::File, _path: &Path) -> Self {
        Self {
            file,
            #[cfg(any(test, feature = "faults"))]
            path: _path.to_owned(),
        }
    }

    /// A call on the open file. Node's errors for these name no path.
    fn call<T>(&self, syscall: &'static str, run: impl FnOnce(&std::fs::File) -> Result<T, Code>) -> SysResult<T> {
        #[cfg(any(test, feature = "faults"))]
        hooks(syscall, &self.path, None)?;
        run(&self.file).map_err(|code| NodeError::of(code, syscall))
    }

    /// The standard library's file, for a call this type does not have.
    pub fn as_std(&self) -> &std::fs::File {
        &self.file
    }

    pub fn into_std(self) -> std::fs::File {
        self.file
    }

    pub fn from_std(file: std::fs::File) -> Self {
        Self::opened(file, Path::new(""))
    }

    /// `fstatSync(fd)`.
    pub fn stat(&self) -> SysResult<Stat> {
        let stat = self.call("fstat", platform::fstat)?;
        #[cfg(any(test, feature = "faults"))]
        let stat = super::faults::with_frozen_times(&self.path, stat);
        Ok(stat)
    }

    /// `readSync(fd, buffer, 0, buffer.length, position)`: one read.
    pub fn read(&self, buffer: &mut [u8], position: Option<u64>) -> SysResult<usize> {
        self.call("read", |file| platform::read(file, buffer, position))
    }

    /// `writeSync(fd, data, 0, data.length, position)`: one write.
    pub fn write(&self, data: &[u8], position: Option<u64>) -> SysResult<usize> {
        self.call("write", |file| platform::write(file, data, position))
    }

    /// `readFileSync(fd)`. A regular file is read to the size it had when this began, so bytes that
    /// another process appends meanwhile stay out. Anything without a size is read to its end.
    pub fn read_file(&self) -> SysResult<Vec<u8>> {
        const CHUNK: usize = 512 * 1024;
        const MAX: u64 = (1 << 31) - 1;
        let stat = self.stat()?;
        let size = if stat.is_file() { stat.size } else { 0 };
        if size > MAX {
            return Err(NodeError::with_message(
                "ERR_FS_FILE_TOO_LARGE",
                "read",
                format!("File size ({size}) is greater than 2 GiB"),
            ));
        }
        if size == 0 {
            let mut bytes = Vec::new();
            let mut chunk = vec![0; 64 * 1024];
            loop {
                let read = self.read(&mut chunk, None)?;
                if read == 0 {
                    return Ok(bytes);
                }
                bytes.extend_from_slice(&chunk[..read]);
            }
        }
        let size = usize::try_from(size).unwrap_or(usize::MAX);
        let mut bytes = vec![0; size];
        let mut total = 0;
        while total < size {
            let end = size.min(total + CHUNK);
            let read = self.read(&mut bytes[total..end], None)?;
            if read == 0 {
                break;
            }
            total += read;
        }
        bytes.truncate(total);
        Ok(bytes)
    }

    /// `writeFileSync(fd, data)`: all of it, from where the last write stopped.
    pub fn write_all(&self, data: &[u8]) -> SysResult<()> {
        const CHUNK: usize = 512 * 1024;
        let mut left = data;
        while !left.is_empty() {
            let written = self.write(&left[..left.len().min(CHUNK)], None)?;
            left = &left[written..];
        }
        Ok(())
    }

    /// `fsyncSync(fd)`.
    pub fn sync(&self) -> SysResult<()> {
        self.call("fsync", platform::fsync)
    }

    /// `fdatasyncSync(fd)`.
    pub fn datasync(&self) -> SysResult<()> {
        self.call("fdatasync", platform::fdatasync)
    }

    /// `ftruncateSync(fd, length)`.
    pub fn truncate(&self, length: u64) -> SysResult<()> {
        self.call("ftruncate", |file| platform::ftruncate(file, length))
    }

    /// `fchmodSync(fd, mode)`.
    pub fn chmod(&self, mode: u32) -> SysResult<()> {
        self.call("fchmod", |file| platform::fchmod(file, mode))
    }

    /// `futimesSync(fd, atime, mtime)`, in seconds.
    pub fn utimes(&self, atime: f64, mtime: f64) -> SysResult<()> {
        self.call("futime", |file| platform::futimes(file, atime, mtime))
    }

    /// `closeSync(fd)`.
    pub fn close(self) -> SysResult<()> {
        // The file is closed whatever a hook says.
        #[cfg(any(test, feature = "faults"))]
        let hooked = hooks("close", &self.path, None);
        let closed = platform::close(self.file).map_err(|code| NodeError::of(code, "close"));
        #[cfg(any(test, feature = "faults"))]
        hooked?;
        closed
    }
}

/// `openSync(path, flags)`.
pub fn open(path: impl AsRef<Path>, flags: OpenFlags) -> SysResult<File> {
    open_mode(path, flags, 0o666)
}

/// `openSync(path, flags, mode)`.
pub fn open_mode(path: impl AsRef<Path>, flags: OpenFlags, mode: u32) -> SysResult<File> {
    let path = path.as_ref();
    let file = call("open", path, |path| platform::open(path, flags, mode))?;
    Ok(File::opened(file, path))
}

/// `readFileSync(path)`.
pub fn read_file(path: impl AsRef<Path>) -> SysResult<Vec<u8>> {
    let file = open(path, OpenFlags::R)?;
    let read = file.read_file();
    let closed = file.close();
    let bytes = read?;
    closed?;
    Ok(bytes)
}

/// `readFileSync(fd)`: all that a descriptor this process was handed still holds, which stays open. It is read
/// itself and not opened again under `/dev/fd`, because Linux refuses that for a socket, and a socket is what a
/// Node program gives its child for a `pipe`.
#[cfg(unix)]
pub fn read_descriptor(fd: i32) -> SysResult<Vec<u8>> {
    platform::read_descriptor(fd).map_err(|code| NodeError::of(code, "read"))
}

/// `readFileSync(path, "utf8")`.
pub fn read_text(path: impl AsRef<Path>) -> SysResult<String> {
    read_file(path).map(to_text)
}

/// `readFileSync(descriptor)`, for a descriptor that this process was started with: what it still holds, from
/// where it stands. It stays open. `/dev/fd` is not the same: Linux opens the file behind it again, which a
/// socket refuses, and Node hands a program sockets for pipes.
#[cfg(unix)]
pub fn read_descriptor(descriptor: i64) -> SysResult<Vec<u8>> {
    use std::os::fd::{BorrowedFd, RawFd};

    let not_open = || NodeError::of("EBADF", "read");
    let descriptor = RawFd::try_from(descriptor).ok().filter(|descriptor| *descriptor >= 0);
    let descriptor = descriptor.ok_or_else(not_open)?;
    // SAFETY: the number is not -1, and it is borrowed for one call, which only asks the system for another
    // descriptor of the same open file. A number that is not open is that call's error.
    let copy = unsafe { BorrowedFd::borrow_raw(descriptor) }.try_clone_to_owned();
    File::from_std(copy.map_err(|_| not_open())?.into()).read_file()
}

/// `writeFileSync(path, data)`.
pub fn write_file(path: impl AsRef<Path>, data: impl AsRef<[u8]>) -> SysResult<()> {
    write_file_with(path, data, WriteOptions::default())
}

/// `writeFileSync(path, data, options)`.
pub fn write_file_with(path: impl AsRef<Path>, data: impl AsRef<[u8]>, options: WriteOptions) -> SysResult<()> {
    let file = open_mode(path, options.flags, options.mode)?;
    let mut written = file.write_all(data.as_ref());
    if written.is_ok() && options.flush {
        written = file.sync();
    }
    let closed = file.close();
    written?;
    closed
}

/// `appendFileSync(path, data)`.
pub fn append_file(path: impl AsRef<Path>, data: impl AsRef<[u8]>) -> SysResult<()> {
    write_file_with(
        path,
        data,
        WriteOptions {
            flags: OpenFlags::A,
            ..WriteOptions::default()
        },
    )
}

fn look(syscall: &'static str, path: &Path, follow: bool) -> SysResult<Stat> {
    let stat = call(syscall, path, |path| platform::stat(path, follow))?;
    #[cfg(any(test, feature = "faults"))]
    let stat = super::faults::with_frozen_times(path, stat);
    Ok(stat)
}

/// `statSync(path)`.
pub fn stat(path: impl AsRef<Path>) -> SysResult<Stat> {
    look("stat", path.as_ref(), true)
}

/// `lstatSync(path)`.
pub fn lstat(path: impl AsRef<Path>) -> SysResult<Stat> {
    look("lstat", path.as_ref(), false)
}

/// `accessSync(path, mode)`.
pub fn access(path: impl AsRef<Path>, mode: Access) -> SysResult<()> {
    call("access", path.as_ref(), |path| platform::access(path, mode))
}

/// `existsSync(path)`.
pub fn exists(path: impl AsRef<Path>) -> bool {
    access(path, Access::F_OK).is_ok()
}

/// `statfsSync(path)`.
pub fn statfs(path: impl AsRef<Path>) -> SysResult<StatFs> {
    call("statfs", path.as_ref(), platform::statfs)
}

/// `readdirSync(path)`.
pub fn readdir(path: impl AsRef<Path>) -> SysResult<Vec<String>> {
    readdir_where(path, |_| true)
}

/// `readdirSync(path).filter(keep)`, without a copy of the names that are not kept. `keep` sees them in the order
/// of the disk.
pub fn readdir_where(path: impl AsRef<Path>, keep: impl FnMut(&str) -> bool) -> SysResult<Vec<String>> {
    let entries = call("scandir", path.as_ref(), |path| platform::scandir(path, keep))?;
    Ok(entries.into_iter().map(|entry| entry.name).collect())
}

/// `readdirSync(path, { withFileTypes: true })`.
pub fn readdir_with_types(path: impl AsRef<Path>) -> SysResult<Vec<DirEntry>> {
    let path = path.as_ref();
    let mut entries = call("scandir", path, |path| platform::scandir(path, |_| true))?;
    for entry in &mut entries {
        // Some file systems do not say what an entry is. Node looks then.
        if entry.kind == FileKind::Unknown {
            entry.kind = lstat(path.join(&entry.name))?.kind();
        }
    }
    Ok(entries)
}

/// `mkdirSync(path)`.
pub fn mkdir(path: impl AsRef<Path>) -> SysResult<()> {
    mkdir_mode(path, 0o777)
}

/// `mkdirSync(path, { mode })`.
pub fn mkdir_mode(path: impl AsRef<Path>, mode: u32) -> SysResult<()> {
    call("mkdir", path.as_ref(), |path| platform::mkdir(path, mode))
}

/// `mkdirSync(path, { recursive: true })`.
pub fn mkdir_all(path: impl AsRef<Path>) -> SysResult<Option<String>> {
    mkdir_all_mode(path, 0o777)
}

/// `mkdirSync(path, { recursive: true, mode })`: the first directory it made. A port of `MKDirpSync` of
/// Node's `src/node_file.cc`.
pub fn mkdir_all_mode(path: impl AsRef<Path>, mode: u32) -> SysResult<Option<String>> {
    let path = path.as_ref();
    let mut first: Option<String> = None;
    let mut paths = vec![platform::full_path(&checked(path)?)];
    hooks("mkdir", path, None)?;
    while let Some(next) = paths.pop() {
        let mut made = platform::mkdir(Path::new(&next), mode);
        if made == Err("ENOENT") {
            // Everything before the last separator, or all of it when there is none.
            let parent = next
                .rfind(platform::is_separator)
                .map_or(next.as_str(), |at| &next[..at])
                .to_owned();
            if parent != next {
                paths.push(next);
                paths.push(parent);
                continue;
            }
            if !paths.is_empty() {
                continue;
            }
            made = Err("EEXIST");
        }
        match made {
            Ok(()) => {
                first.get_or_insert(next);
            }
            Err(code @ ("EACCES" | "ENOSPC" | "ENOTDIR" | "EPERM")) => return Err(failed(code, "mkdir", path)),
            Err(code) => match platform::stat(Path::new(&next), true) {
                Ok(stat) if !stat.is_directory() => {
                    let code = if code == "EEXIST" && !paths.is_empty() {
                        "ENOTDIR"
                    } else {
                        "EEXIST"
                    };
                    return Err(failed(code, "mkdir", path));
                }
                Ok(_) => {}
                Err(code) => return Err(failed(code, "mkdir", path)),
            },
        }
    }
    Ok(first.map(platform::plain_path))
}

/// `mkdtempSync(prefix)`.
pub fn mkdtemp(prefix: impl AsRef<Path>) -> SysResult<String> {
    const LETTERS: &[u8; 62] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let prefix = checked(prefix.as_ref())?;
    hooks("mkdtemp", &prefix, None)?;
    let prefix = shown(&prefix);
    let template = format!("{prefix}XXXXXX");
    let mut tries = 0;
    loop {
        let mut path = prefix.clone();
        for byte in crate::crypto::random_bytes::<6>() {
            path.push(char::from(LETTERS[usize::from(byte) % LETTERS.len()]));
        }
        match platform::mkdir(Path::new(&path), 0o700) {
            Ok(()) => return Ok(path),
            Err("EEXIST") if tries < 1000 => tries += 1,
            Err(code) => return Err(NodeError::of(code, "mkdtemp").on(template)),
        }
    }
}

/// `renameSync(from, to)`.
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> SysResult<()> {
    call_two("rename", from.as_ref(), to.as_ref(), platform::rename)
}

/// `linkSync(existing, path)`.
pub fn link(existing: impl AsRef<Path>, path: impl AsRef<Path>) -> SysResult<()> {
    call_two("link", existing.as_ref(), path.as_ref(), platform::link)
}

/// `symlinkSync(target, path, type)`.
pub fn symlink(target: impl AsRef<Path>, path: impl AsRef<Path>, kind: LinkKind) -> SysResult<()> {
    call_two("symlink", target.as_ref(), path.as_ref(), |target, path| {
        platform::symlink(target, path, kind)
    })
}

/// `readlinkSync(path)`.
pub fn readlink(path: impl AsRef<Path>) -> SysResult<String> {
    call("readlink", path.as_ref(), platform::readlink)
}

/// `realpathSync.native(path)`.
pub fn realpath_native(path: impl AsRef<Path>) -> SysResult<String> {
    call("realpath", path.as_ref(), platform::realpath)
}

/// `realpathSync(path)`, which Node resolves itself, one component at a time. It differs from the native
/// one on Windows (a mapped drive stays a drive), and everywhere in its errors, which are those of `lstat`
/// and `stat`. A port of `realpathSync` of Node's `lib/fs.js`.
pub fn realpath(path: impl AsRef<Path>) -> SysResult<String> {
    let given = path.as_ref();
    checked(given)?;
    let mut current_path = crate::path::resolve(&[&shown(given)]);
    // Paths known to be real, with the links followed to get there.
    let mut seen: std::collections::HashMap<(u64, u64), String> = std::collections::HashMap::new();
    let mut known: std::collections::HashSet<String> = std::collections::HashSet::new();

    let mut current = crate::path::walk_root(&current_path).to_owned();
    let mut position = current.len();
    if cfg!(windows) {
        lstat(&current)?;
        known.insert(current.clone());
    }
    while position < current_path.len() {
        let result = current_path[position..]
            .find(platform::is_separator)
            .map(|at| at + position);
        let previous = current.clone();
        let base;
        match result {
            None => {
                let last = &current_path[position..];
                current.push_str(last);
                base = format!("{previous}{last}");
                position = current_path.len();
            }
            Some(at) => {
                current.push_str(&current_path[position..=at]);
                base = format!("{previous}{}", &current_path[position..at]);
                position = at + 1;
            }
        }
        if known.contains(&base) {
            continue;
        }
        let stat = lstat(&base)?;
        if !stat.is_symbolic_link() {
            known.insert(base);
            continue;
        }
        let id = (stat.dev, stat.ino);
        let remembered = if cfg!(windows) { None } else { seen.get(&id).cloned() };
        let target = match remembered {
            Some(target) => target,
            None => {
                self::stat(&base)?;
                let target = readlink(&base)?;
                if !cfg!(windows) {
                    seen.insert(id, target.clone());
                }
                target
            }
        };
        let resolved = crate::path::resolve(&[&previous, &target]);
        current_path = crate::path::resolve(&[&resolved, &current_path[position..]]);
        current = crate::path::walk_root(&current_path).to_owned();
        position = current.len();
        if cfg!(windows) && !known.contains(&current) {
            lstat(&current)?;
            known.insert(current.clone());
        }
    }
    Ok(current_path)
}

/// `unlinkSync(path)`.
pub fn unlink(path: impl AsRef<Path>) -> SysResult<()> {
    call("unlink", path.as_ref(), platform::unlink)
}

/// `rmdirSync(path)`.
pub fn rmdir(path: impl AsRef<Path>) -> SysResult<()> {
    call("rmdir", path.as_ref(), platform::rmdir)
}

/// `chmodSync(path, mode)`.
pub fn chmod(path: impl AsRef<Path>, mode: u32) -> SysResult<()> {
    call("chmod", path.as_ref(), |path| platform::chmod(path, mode))
}

/// `utimesSync(path, atime, mtime)`, in seconds.
pub fn utimes(path: impl AsRef<Path>, atime: f64, mtime: f64) -> SysResult<()> {
    call("utime", path.as_ref(), |path| platform::utimes(path, atime, mtime))
}

/// `truncateSync(path, length)`.
pub fn truncate(path: impl AsRef<Path>, length: u64) -> SysResult<()> {
    let file = open(path, OpenFlags::R_PLUS)?;
    let truncated = file.truncate(length);
    let closed = file.close();
    truncated?;
    closed
}

/// `copyFileSync(from, to, mode)`.
pub fn copy_file(from: impl AsRef<Path>, to: impl AsRef<Path>, exclusive: bool) -> SysResult<()> {
    call_two("copyfile", from.as_ref(), to.as_ref(), |from, to| {
        platform::copy_file(from, to, exclusive)
    })
}

/// `rmSync(path, options)`. A port of `lib/internal/fs/rimraf.js`.
pub fn rm(path: impl AsRef<Path>, options: RmOptions) -> SysResult<()> {
    let path = path.as_ref();
    match lstat(path) {
        Err(error) if options.force && error.is("ENOENT") => return Ok(()),
        Err(error) => return Err(error),
        Ok(stat) if stat.is_directory() && !options.recursive => {
            return Err(NodeError::with_message(
                "ERR_FS_EISDIR",
                "rm",
                format!(
                    "Path is a directory: rm returned EISDIR (is a directory) {}",
                    shown(path)
                ),
            )
            .on(shown(path)));
        }
        Ok(_) => {}
    }
    rimraf(path, options)
}

fn may_retry(error: &NodeError) -> bool {
    matches!(error.code, "EBUSY" | "EMFILE" | "ENFILE" | "ENOTEMPTY" | "EPERM")
}

/// One path that `rimraf` is at: how often it was tried, and while its children go, those left and the first
/// error among them.
struct Removal {
    path: PathBuf,
    retries: u32,
    children: Option<std::vec::IntoIter<OsString>>,
    first: Option<NodeError>,
}

impl Removal {
    fn of(path: PathBuf) -> Self {
        Removal {
            path,
            retries: 0,
            children: None,
            first: None,
        }
    }
}

/// How one try of one path went.
enum Tried {
    Ended(SysResult<()>),
    /// A directory with these in it, which go first.
    Holds(Vec<OsString>),
}

/// Node's calls itself for each child. A hook or an agent can nest directories as deep as a path is long, and
/// a stack that overflows ends the daemon, so the directories on the way are a list here.
fn rimraf(path: &Path, options: RmOptions) -> SysResult<()> {
    let mut way = vec![Removal::of(path.to_owned())];
    let mut result = Ok(());
    while let Some(at) = way.last_mut() {
        let ended = match &mut at.children {
            None => match rimraf_once(&at.path) {
                Tried::Holds(children) => {
                    at.children = Some(children.into_iter());
                    continue;
                }
                Tried::Ended(ended) => ended,
            },
            Some(children) => {
                if let Some(child) = children.next() {
                    let child = at.path.join(child);
                    way.push(Removal::of(child));
                    continue;
                }
                at.children = None;
                at.first.take().map_or_else(|| rmdir(&at.path), Err)
            }
        };
        result = match ended {
            Err(error) if may_retry(&error) && at.retries < options.max_retries => {
                at.retries += 1;
                std::thread::sleep(std::time::Duration::from_millis(
                    u64::from(at.retries) * options.retry_delay_ms,
                ));
                continue;
            }
            // The file is already gone.
            Err(error) if error.is("ENOENT") => Ok(()),
            ended => ended,
        };
        way.pop();
        if let (Some(parent), Err(error)) = (way.last_mut(), &result) {
            parent.first.get_or_insert_with(|| error.clone());
        }
    }
    result
}

fn rimraf_once(path: &Path) -> Tried {
    match lstat(path) {
        Err(error) if error.is("ENOENT") => return Tried::Ended(Ok(())),
        // Windows can answer EPERM to a stat.
        Err(error) if cfg!(windows) && error.is("EPERM") => return fix_windows_eperm(path, error),
        Ok(stat) if stat.is_directory() => return remove_dir(path, None),
        _ => {}
    }
    match unlink(path) {
        Err(error) if error.is("ENOENT") => Tried::Ended(Ok(())),
        Err(error) if error.is("EISDIR") => remove_dir(path, Some(error)),
        Err(error) if error.is("EPERM") => {
            if cfg!(windows) {
                fix_windows_eperm(path, error)
            } else {
                remove_dir(path, Some(error))
            }
        }
        unlinked => Tried::Ended(unlinked),
    }
}

fn fix_windows_eperm(path: &Path, original: NodeError) -> Tried {
    let failed = |error: &NodeError| {
        Tried::Ended(if error.is("ENOENT") {
            Ok(())
        } else {
            Err(original.clone())
        })
    };
    if let Err(error) = chmod(path, 0o666) {
        return failed(&error);
    }
    match stat(path) {
        Err(error) => failed(&error),
        Ok(stat) if stat.is_directory() => remove_dir(path, Some(original)),
        Ok(_) => Tried::Ended(unlink(path)),
    }
}

fn remove_dir(path: &Path, original: Option<NodeError>) -> Tried {
    match rmdir(path) {
        // Windows says EPERM of a directory that may not be removed, and what is in it stays.
        Err(error) if matches!(error.code, "ENOTEMPTY" | "EEXIST") || (cfg!(not(windows)) && error.is("EPERM")) => {
            // Names are kept as the system gave them, so one that is not text can be removed too.
            match call("scandir", path, platform::raw_names) {
                Ok(children) => Tried::Holds(children),
                Err(error) => Tried::Ended(Err(error)),
            }
        }
        Err(error) if error.is("ENOTDIR") => Tried::Ended(original.map_or(Ok(()), Err)),
        removed => Tried::Ended(removed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn reads_what_a_descriptor_still_holds_and_leaves_it_open() {
        use std::io::{Read as _, Write as _};
        use std::os::fd::AsRawFd as _;

        let (held, mut other) = std::os::unix::net::UnixStream::pair().expect("two sockets");
        other.write_all(b"by a socket").expect("written");
        drop(other);
        assert_eq!(read_descriptor(held.as_raw_fd().into()).expect("read"), b"by a socket");
        assert_eq!(read_descriptor(held.as_raw_fd().into()).expect("still open"), b"");

        let path = std::env::temp_dir().join(format!("orrery-descriptor-{}", crate::crypto::random_uuid()));
        write_file(&path, "read, not read").expect("written");
        let mut file = std::fs::File::open(&path).expect("opened");
        file.read_exact(&mut [0; 6]).expect("read");
        assert_eq!(read_descriptor(file.as_raw_fd().into()).expect("read"), b"not read");
        unlink(&path).expect("removed");

        for none in [-1, i64::from(i32::MAX), i64::MAX] {
            let error = read_descriptor(none).expect_err("not open");
            assert_eq!(error.to_string(), "EBADF: bad file descriptor, read");
        }
    }

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("orrery-{name}-{}", crate::crypto::random_uuid()))
    }

    /// On a stack smaller than any thread's that removes files here.
    #[test]
    fn removes_directories_nested_as_deep_as_a_path_can_name() {
        let dir = scratch("deep");
        // Windows' own limit for a path is far lower.
        let depth = if cfg!(windows) { 60 } else { 1_900 };
        let deep = std::iter::repeat_n("a", depth).fold(dir.clone(), |path, name| path.join(name));
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("file"), "x").unwrap();
        let removal = std::thread::Builder::new().stack_size(128 * 1024);
        let from = dir.clone();
        let removed = removal.spawn(move || rm(&from, RmOptions::all())).unwrap().join();
        removed.unwrap().unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn a_file_that_cannot_go_keeps_the_directories_above_it_and_nothing_else() {
        let dir = scratch("kept");
        for name in ["a/b/kept", "a/c/gone", "d/gone"] {
            std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let tries = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let kept = dir.join("a/b/kept");
        let _fault = super::super::faults::on({
            let (tries, kept) = (tries.clone(), kept.clone());
            move |call| {
                (call.syscall == "unlink" && call.path == kept.to_string_lossy()).then(|| {
                    tries.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    NodeError::of("EBUSY", call.syscall).on(call.path)
                })
            }
        });
        let retried = RmOptions {
            max_retries: 1,
            retry_delay_ms: 1,
            ..RmOptions::all()
        };
        assert!(rm(&dir, retried).unwrap_err().is("EBUSY"));
        assert!(kept.exists());
        assert!(!dir.join("a/c").exists() && !dir.join("d").exists());
        // The file twice, for each try of its three directories.
        assert_eq!(tries.load(std::sync::atomic::Ordering::Relaxed), 16);
        drop(_fault);
        rm(&dir, RmOptions::all()).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn a_name_with_half_of_a_character_reaches_the_file_node_would_reach() {
        let dir = std::env::temp_dir().join(format!("orrery-half-{}", crate::crypto::random_uuid()));
        let half = orrery_js::json::parse(r#""\ud800x""#).expect("a text");
        let half = dir.join(half.as_str().expect("a text"));
        mkdir_all(&half).expect("made");
        write_file(half.join("a"), "a").expect("written");
        assert_eq!(std::fs::read_to_string(dir.join("\u{fffd}x/a")).expect("read"), "a");
        rename(&half, dir.join("moved")).expect("moved");
        let error = lstat(&half).expect_err("gone");
        assert!(error.is("ENOENT"));
        // An error names the path as it was given.
        assert_eq!(error.path.as_deref(), half.to_str());
        std::fs::remove_dir_all(&dir).expect("removed");
    }

    #[cfg(unix)]
    #[test]
    fn a_descriptor_is_read_where_it_stands_whatever_it_is_and_stays_open() {
        use std::io::{Seek as _, SeekFrom, Write as _};
        use std::os::fd::AsRawFd as _;

        // What Node gives a child for a `pipe`.
        let (ours, mut theirs) = std::os::unix::net::UnixStream::pair().expect("a pair");
        let long = "x".repeat(20_000);
        theirs.write_all(long.as_bytes()).expect("written");
        drop(theirs);
        assert!(read_descriptor(ours.as_raw_fd()).expect("read") == long.as_bytes());

        let path = std::env::temp_dir().join(format!("orrery-descriptor-{}", crate::crypto::random_uuid()));
        std::fs::write(&path, "before after").expect("written");
        let mut file = std::fs::File::open(&path).expect("opened");
        file.seek(SeekFrom::Start(7)).expect("moved");
        assert_eq!(read_descriptor(file.as_raw_fd()).expect("read"), b"after");
        assert_eq!(read_descriptor(file.as_raw_fd()).expect("still open"), b"");
        std::fs::remove_file(&path).expect("removed");

        let error = read_descriptor(1_000_000).expect_err("not open");
        assert_eq!(error.to_string(), "EBADF: bad file descriptor, read");
    }
}
