//! The calls of `fs` on Linux and macOS, as libuv's `src/unix/fs.c` makes them.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::fd::IntoRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use rustix::fs::{AtFlags, CWD, Mode, Timespec, Timestamps};
use rustix::io::Errno;

use super::sync::Code;
use super::{Access, DirEntry, FileKind, LinkKind, OpenFlags, Stat, StatFs};
use crate::error::code_of;

/// `fs.constants`.
pub mod flags {
    pub use libc::{
        O_APPEND, O_CREAT, O_DIRECTORY, O_DSYNC, O_EXCL, O_NOCTTY, O_NOFOLLOW, O_NONBLOCK, O_RDONLY, O_RDWR, O_SYNC,
        O_TRUNC, O_WRONLY,
    };
}

fn errno(error: Errno) -> Code {
    crate::error::system_code(error.raw_os_error())
}

fn io(error: std::io::Error) -> Code {
    code_of(&error)
}

/// Makes a call again when a signal interrupted it, as libuv does.
fn retry<T>(mut run: impl FnMut() -> rustix::io::Result<T>) -> Result<T, Code> {
    loop {
        match run() {
            Err(Errno::INTR) => {}
            result => return result.map_err(errno),
        }
    }
}

pub fn is_separator(letter: char) -> bool {
    letter == '/'
}

/// The path a recursive `mkdir` walks.
pub fn full_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A walked path as the caller sees it.
pub fn plain_path(path: String) -> String {
    path
}

pub fn open(path: &Path, flags: OpenFlags, mode: u32) -> Result<File, Code> {
    // `std` has no way to pass raw access flags, but opens with whatever is in `custom_flags` once the
    // access mode it computes is taken out. So the access is set through it and the rest goes along.
    let access = flags.0 & libc::O_ACCMODE;
    let mut options = std::fs::OpenOptions::new();
    options.read(access == libc::O_RDONLY || access == libc::O_RDWR);
    options.write(access == libc::O_WRONLY || access == libc::O_RDWR);
    options.custom_flags(flags.0 & !libc::O_ACCMODE);
    options.mode(mode);
    options.open(path).map_err(io)
}

fn nanoseconds(sec: i64, nsec: i64) -> i128 {
    i128::from(sec) * 1_000_000_000 + i128::from(nsec)
}

fn to_stat(meta: &std::fs::Metadata) -> Stat {
    let ctime_ns = nanoseconds(meta.ctime(), meta.ctime_nsec());
    let birthtime_ns = meta
        .created()
        .ok()
        .map(|time| match time.duration_since(std::time::UNIX_EPOCH) {
            Ok(after) => after.as_nanos() as i128,
            Err(before) => -(before.duration().as_nanos() as i128),
        })
        // A file system without a birth time. The kernel answers zero for it and libuv passes that on.
        .unwrap_or(0);
    Stat {
        dev: meta.dev(),
        ino: meta.ino(),
        mode: meta.mode(),
        nlink: meta.nlink(),
        uid: meta.uid(),
        gid: meta.gid(),
        rdev: meta.rdev(),
        size: meta.size(),
        blksize: meta.blksize(),
        blocks: meta.blocks(),
        atime_ns: nanoseconds(meta.atime(), meta.atime_nsec()),
        mtime_ns: nanoseconds(meta.mtime(), meta.mtime_nsec()),
        ctime_ns,
        birthtime_ns,
    }
}

pub fn stat(path: &Path, follow: bool) -> Result<Stat, Code> {
    let meta = if follow {
        std::fs::metadata(path)
    } else {
        std::fs::symlink_metadata(path)
    };
    meta.map(|meta| to_stat(&meta)).map_err(io)
}

pub fn statfs(path: &Path) -> Result<StatFs, Code> {
    let found = rustix::fs::statfs(path).map_err(errno)?;
    // The types of these fields differ between systems.
    #[allow(clippy::useless_conversion, clippy::unnecessary_cast, reason = "not on every system")]
    Ok(StatFs {
        kind: found.f_type as u32 as u64,
        block_size: found.f_bsize as u64,
        blocks: found.f_blocks as u64,
        free_blocks: found.f_bfree as u64,
        available_blocks: found.f_bavail as u64,
        files: found.f_files as u64,
        free_files: found.f_ffree as u64,
    })
}

pub fn fstat(file: &File) -> Result<Stat, Code> {
    file.metadata().map(|meta| to_stat(&meta)).map_err(io)
}

pub fn read(file: &File, buffer: &mut [u8], position: Option<u64>) -> Result<usize, Code> {
    retry_io(|| match position {
        Some(position) => file.read_at(buffer, position),
        None => std::io::Read::read(&mut &*file, buffer),
    })
}

pub fn read_descriptor(fd: i32) -> Result<Vec<u8>, Code> {
    let mut held = Vec::new();
    let mut buffer = [0; 8 * 1024];
    loop {
        // SAFETY: `buffer` is writable for the length given. A number that is no open descriptor is an error.
        let count = retry_io(
            || match unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) } {
                count if count < 0 => Err(std::io::Error::last_os_error()),
                count => Ok(count.unsigned_abs()),
            },
        )?;
        match buffer.get(..count) {
            None | Some([]) => return Ok(held),
            Some(read) => held.extend_from_slice(read),
        }
    }
}

pub fn write(file: &File, data: &[u8], position: Option<u64>) -> Result<usize, Code> {
    retry_io(|| match position {
        Some(position) => file.write_at(data, position),
        None => std::io::Write::write(&mut &*file, data),
    })
}

fn retry_io<T>(mut run: impl FnMut() -> std::io::Result<T>) -> Result<T, Code> {
    loop {
        match run() {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            result => return result.map_err(io),
        }
    }
}

/// `uv__fs_fsync`. macOS's `fsync` only reaches the drive's cache, so libuv asks for a full flush, and
/// for less when the file system has no such thing.
#[cfg(target_vendor = "apple")]
pub fn fsync(file: &File) -> Result<(), Code> {
    if retry(|| rustix::fs::fcntl_fullfsync(file)).is_ok() {
        return Ok(());
    }
    // SAFETY: the descriptor is open for as long as `file` is borrowed, and this command takes no
    // argument.
    let barrier = unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(file), libc::F_BARRIERFSYNC) };
    if barrier != -1 {
        return Ok(());
    }
    retry(|| rustix::fs::fsync(file))
}

#[cfg(not(target_vendor = "apple"))]
pub fn fsync(file: &File) -> Result<(), Code> {
    retry(|| rustix::fs::fsync(file))
}

pub fn fdatasync(file: &File) -> Result<(), Code> {
    #[cfg(target_vendor = "apple")]
    return fsync(file);
    #[cfg(not(target_vendor = "apple"))]
    retry(|| rustix::fs::fdatasync(file))
}

pub fn ftruncate(file: &File, length: u64) -> Result<(), Code> {
    retry(|| rustix::fs::ftruncate(file, length))
}

pub fn fchmod(file: &File, mode: u32) -> Result<(), Code> {
    retry_io(|| file.set_permissions(std::fs::Permissions::from_mode(mode)))
}

pub fn chmod(path: &Path, mode: u32) -> Result<(), Code> {
    retry_io(|| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)))
}

pub fn close(file: File) -> Result<(), Code> {
    let descriptor = file.into_raw_fd();
    // SAFETY: `into_raw_fd` gave up ownership, so this descriptor is open and nothing else closes it.
    if unsafe { libc::close(descriptor) } == 0 {
        return Ok(());
    }
    match io(std::io::Error::last_os_error()) {
        // The descriptor is gone either way, and libuv reports nothing for an interrupted close.
        "EINTR" => Ok(()),
        code => Err(code),
    }
}

/// `uv__fs_to_timespec`: a double of seconds, cut to microseconds.
fn to_timespec(time: f64) -> Timespec {
    if time.is_infinite() {
        return Timespec {
            tv_sec: 0,
            tv_nsec: rustix::fs::UTIME_NOW,
        };
    }
    if time.is_nan() {
        return Timespec {
            tv_sec: 0,
            tv_nsec: rustix::fs::UTIME_OMIT,
        };
    }
    let mut sec = time as i64;
    let mut nsec = ((time - sec as f64) * 1e9) as i64;
    nsec -= nsec % 1000;
    if nsec < 0 {
        nsec += 1_000_000_000;
        sec -= 1;
    }
    Timespec {
        tv_sec: sec,
        tv_nsec: nsec as _,
    }
}

fn to_times(atime: f64, mtime: f64) -> Timestamps {
    Timestamps {
        last_access: to_timespec(atime),
        last_modification: to_timespec(mtime),
    }
}

pub fn utimes(path: &Path, atime: f64, mtime: f64) -> Result<(), Code> {
    retry(|| rustix::fs::utimensat(CWD, path, &to_times(atime, mtime), AtFlags::empty()))
}

pub fn futimes(file: &File, atime: f64, mtime: f64) -> Result<(), Code> {
    retry(|| rustix::fs::futimens(file, &to_times(atime, mtime)))
}

pub fn mkdir(path: &Path, mode: u32) -> Result<(), Code> {
    retry(|| rustix::fs::mkdir(path, Mode::from_raw_mode(mode as _)))
}

pub fn rmdir(path: &Path) -> Result<(), Code> {
    retry(|| rustix::fs::rmdir(path))
}

pub fn unlink(path: &Path) -> Result<(), Code> {
    retry(|| rustix::fs::unlink(path))
}

pub fn rename(from: &Path, to: &Path) -> Result<(), Code> {
    retry(|| rustix::fs::rename(from, to))
}

pub fn link(existing: &Path, path: &Path) -> Result<(), Code> {
    // `rustix::fs::link` follows a link given as the source on macOS and not on Linux, as `link(2)` does.
    retry(|| rustix::fs::link(existing, path))
}

pub fn symlink(target: &Path, path: &Path, _kind: LinkKind) -> Result<(), Code> {
    retry(|| rustix::fs::symlink(target, path))
}

pub fn readlink(path: &Path) -> Result<String, Code> {
    std::fs::read_link(path)
        .map(|target| target.to_string_lossy().into_owned())
        .map_err(io)
}

pub fn realpath(path: &Path) -> Result<String, Code> {
    // `std` calls `realpath(3)`, as libuv does.
    std::fs::canonicalize(path)
        .map(|real| real.to_string_lossy().into_owned())
        .map_err(io)
}

pub fn access(path: &Path, mode: Access) -> Result<(), Code> {
    use rustix::fs::Access as Bits;
    let mut bits = Bits::empty();
    for (asked, bit) in [
        (Access::R_OK, Bits::READ_OK),
        (Access::W_OK, Bits::WRITE_OK),
        (Access::X_OK, Bits::EXEC_OK),
    ] {
        if mode.0 & asked.0 != 0 {
            bits |= bit;
        }
    }
    retry(|| rustix::fs::access(path, if bits.is_empty() { Bits::EXISTS } else { bits }))
}

/// The entries whose names `keep` takes. A private folder holds thousands of files and is listed for every read
/// of a run, so a name that is not wanted is neither kept nor sorted.
fn entries(path: &Path, mut keep: impl FnMut(&OsStr) -> bool) -> Result<Vec<(OsString, FileKind)>, Code> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(path).map_err(io)? {
        let entry = entry.map_err(io)?;
        let name = entry.file_name();
        if !keep(&name) {
            continue;
        }
        let kind = entry.file_type().map_or(FileKind::Unknown, |kind| {
            use std::os::unix::fs::FileTypeExt;
            if kind.is_file() {
                FileKind::File
            } else if kind.is_dir() {
                FileKind::Directory
            } else if kind.is_symlink() {
                FileKind::SymbolicLink
            } else if kind.is_fifo() {
                FileKind::Fifo
            } else if kind.is_socket() {
                FileKind::Socket
            } else if kind.is_char_device() {
                FileKind::CharacterDevice
            } else if kind.is_block_device() {
                FileKind::BlockDevice
            } else {
                FileKind::Unknown
            }
        });
        entries.push((name, kind));
    }
    // libuv lists a directory with `scandir(3)` and sorts it with `strcmp`. No two names are the same.
    entries.sort_unstable_by(|(a, _), (b, _)| a.as_bytes().cmp(b.as_bytes()));
    Ok(entries)
}

pub fn scandir(path: &Path, mut keep: impl FnMut(&str) -> bool) -> Result<Vec<DirEntry>, Code> {
    let entries = entries(path, |name| keep(&name.to_string_lossy()))?;
    Ok(entries
        .into_iter()
        .map(|(name, kind)| DirEntry {
            name: name.to_string_lossy().into_owned(),
            kind,
        })
        .collect())
}

pub fn raw_names(path: &Path) -> Result<Vec<OsString>, Code> {
    Ok(entries(path, |_| true)?.into_iter().map(|(name, _)| name).collect())
}

/// `uv__fs_copyfile`.
pub fn copy_file(from: &Path, to: &Path, exclusive: bool) -> Result<(), Code> {
    let source = open(from, OpenFlags::R, 0)?;
    let info = source.metadata().map_err(io)?;
    let mut flags = OpenFlags::WRONLY | OpenFlags::CREAT;
    if exclusive {
        flags = flags | OpenFlags::EXCL;
    }
    let target = open(to, flags, info.mode())?;
    let copied = copy_open_file(&source, &info, &target, exclusive);
    let source_closed = close(source);
    let target_closed = close(target);
    let result = match copied {
        // The same file twice: nothing to do, and nothing to take away.
        Ok(false) => return source_closed.and(target_closed),
        Ok(true) => source_closed.and(target_closed),
        Err(code) => Err(code),
    };
    if result.is_err() {
        // Half a copy is not left behind.
        let _ = std::fs::remove_file(to);
    }
    result
}

fn copy_open_file(source: &File, info: &std::fs::Metadata, target: &File, exclusive: bool) -> Result<bool, Code> {
    if !exclusive {
        let there = target.metadata().map_err(io)?;
        if there.dev() == info.dev() && there.ino() == info.ino() {
            return Ok(false);
        }
        match ftruncate(target, 0) {
            // Some network file systems answer this for a new file with a read-only mode.
            Err("EACCES") if there.size() == 0 => {}
            result => result?,
        }
    }
    let times = Timestamps {
        last_access: Timespec {
            tv_sec: info.atime(),
            tv_nsec: info.atime_nsec() as _,
        },
        last_modification: Timespec {
            tv_sec: info.mtime(),
            tv_nsec: info.mtime_nsec() as _,
        },
    };
    retry(|| rustix::fs::futimens(target, &times))?;
    // As with `cp -p`, an owner that cannot be set is not an error.
    let _ = std::os::unix::fs::fchown(target, Some(info.uid()), Some(info.gid()));
    fchmod(target, info.mode() & 0o7777)?;
    std::io::copy(&mut &*source, &mut &*target).map_err(io)?;
    Ok(true)
}
