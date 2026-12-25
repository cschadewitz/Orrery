//! The calls of `fs` on Windows, as libuv's `src/win/fs.c` makes them.
//!
//! The standard library is close but not the same: it renames with POSIX semantics where Node does not,
//! has no file ids, and reads a link's own data differently. Where libuv calls `ntdll`, this calls the
//! documented function over it, which gives the same answer and the same error numbers.

use std::char::REPLACEMENT_CHARACTER;
use std::ffi::{OsString, c_void};
use std::fs::File;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{FromRawHandle, IntoRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::LazyLock;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_BAD_NET_NAME, ERROR_BROKEN_PIPE, ERROR_DIRECTORY, ERROR_FILE_EXISTS,
    ERROR_FILE_NOT_FOUND, ERROR_HANDLE_EOF, ERROR_INVALID_FLAGS, ERROR_INVALID_FUNCTION, ERROR_INVALID_HANDLE,
    ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER, ERROR_NO_DATA, ERROR_NO_MORE_FILES, ERROR_NOT_A_REPARSE_POINT,
    ERROR_NOT_READY, ERROR_NOT_SUPPORTED, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, ERROR_SYMLINK_NOT_SUPPORTED,
    FILETIME, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::{DeviceIoControl, OVERLAPPED};
use windows_sys::Win32::System::Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows_sys::Win32::System::SystemServices::{
    IO_REPARSE_TAG_APPEXECLINK, IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK,
};

use super::sync::Code;
use super::{Access, DirEntry, FileKind, LinkKind, OpenFlags, S_IFDIR, S_IFLNK, S_IFREG, Stat, StatFs};
use crate::error::system_code;
use crate::path::{to_namespaced_path, win32};
use crate::windows::{Win32Error, create_file, last_error, namespaced, raw, wide};

/// `fs.constants`, with libuv's numbers. The flags Windows does not have are nothing.
pub mod flags {
    pub const O_RDONLY: i32 = 0;
    pub const O_WRONLY: i32 = 1;
    pub const O_RDWR: i32 = 2;
    pub const O_APPEND: i32 = 8;
    pub const O_CREAT: i32 = 0x100;
    pub const O_TRUNC: i32 = 0x200;
    pub const O_EXCL: i32 = 0x400;
    pub const O_DIRECTORY: i32 = 0;
    pub const O_NOFOLLOW: i32 = 0;
    pub const O_NONBLOCK: i32 = 0;
    pub const O_NOCTTY: i32 = 0;
    pub const O_DSYNC: i32 = 0x0400_0000;
    pub const O_SYNC: i32 = 0x0800_0000;
}

const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
const MAXIMUM_REPARSE_DATA_BUFFER_SIZE: usize = 16 * 1024;

fn code(error: Win32Error) -> Code {
    system_code(error as i32)
}

/// The answer of a call that says whether it worked.
fn done(worked: i32) -> Result<(), Win32Error> {
    if worked == 0 { Err(last_error()) } else { Ok(()) }
}

pub fn is_separator(letter: char) -> bool {
    letter == '\\' || letter == '/'
}

/// The path a recursive `mkdir` walks.
pub fn full_path(path: &Path) -> String {
    to_namespaced_path(&path.to_string_lossy())
}

/// A walked path as the caller sees it.
pub fn plain_path(path: String) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    path.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(path)
}

pub fn open(path: &Path, flags: OpenFlags, mode: u32) -> Result<File, Code> {
    let mut access = match flags.0 & 3 {
        flags::O_RDONLY => FILE_GENERIC_READ,
        flags::O_WRONLY => FILE_GENERIC_WRITE,
        flags::O_RDWR => FILE_GENERIC_READ | FILE_GENERIC_WRITE,
        _ => return Err("EINVAL"),
    };
    if flags.has(OpenFlags::APPEND) {
        access &= !FILE_WRITE_DATA;
        access |= FILE_APPEND_DATA;
    }
    let create = flags.has(OpenFlags::CREAT);
    let exclusive = flags.has(OpenFlags::EXCL);
    let disposition = match (create, exclusive, flags.has(OpenFlags::TRUNC)) {
        (false, _, false) => OPEN_EXISTING,
        (false, _, true) => TRUNCATE_EXISTING,
        (true, true, _) => CREATE_NEW,
        (true, false, true) => CREATE_ALWAYS,
        (true, false, false) => OPEN_ALWAYS,
    };
    // Backup semantics make it possible to open a directory.
    let mut attributes = FILE_ATTRIBUTE_NORMAL | FILE_FLAG_BACKUP_SEMANTICS;
    // The C runtime's umask is zero in every program that does not set one, as this does not.
    if create && mode & 0o200 == 0 {
        attributes |= FILE_ATTRIBUTE_READONLY;
    }
    if flags.has(OpenFlags::DSYNC) || flags.has(OpenFlags::SYNC) {
        attributes |= FILE_FLAG_WRITE_THROUGH;
    }
    match create_file(&namespaced(path), access, SHARE_ALL, disposition, attributes) {
        Ok(handle) => Ok(File::from(handle)),
        // With a file to be created, this means that the path is a directory.
        Err(ERROR_FILE_EXISTS) if create && !exclusive => Err("EISDIR"),
        Err(error) => Err(code(error)),
    }
}

/// 1601 to 1970, in the 100 nanosecond steps of a FILETIME.
const UNIX_OFFSET: i64 = 116_444_736_000_000_000;

fn nanoseconds(time: i64) -> i128 {
    i128::from(time - UNIX_OFFSET) * 100
}

/// What the calls that describe a file have in common.
struct Facts {
    attributes: u32,
    volume: u32,
    id: u64,
    links: u32,
    size: u64,
    allocated: u64,
    created: i64,
    accessed: i64,
    written: i64,
    changed: i64,
}

impl Facts {
    /// `fs__stat_assign_statbuf`.
    fn into_stat(self, link: bool) -> Stat {
        let (kind, size) = if link && self.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            (S_IFLNK, self.size)
        } else if self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            (S_IFDIR, 0)
        } else {
            (S_IFREG, self.size)
        };
        let permissions = if self.attributes & FILE_ATTRIBUTE_READONLY != 0 {
            0o444
        } else {
            0o666
        };
        Stat {
            dev: u64::from(self.volume),
            ino: self.id,
            mode: kind | permissions,
            nlink: u64::from(self.links),
            uid: 0,
            gid: 0,
            rdev: 0,
            size,
            blksize: 4096,
            blocks: self.allocated >> 9,
            atime_ns: nanoseconds(self.accessed),
            mtime_ns: nanoseconds(self.written),
            ctime_ns: nanoseconds(self.changed),
            birthtime_ns: nanoseconds(self.created),
        }
    }
}

/// `GetFileInformationByHandleEx` for one of its plain structures.
fn information<T: Copy + Default>(handle: HANDLE, class: FILE_INFO_BY_HANDLE_CLASS) -> Result<T, Win32Error> {
    let mut info = T::default();
    // SAFETY: `info` is a live local, the size is its own, and every caller pairs the class with the
    // structure that class fills in.
    done(unsafe {
        GetFileInformationByHandleEx(
            handle,
            class,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<T>() as u32,
        )
    })?;
    Ok(info)
}

/// `SetFileInformationByHandle` for one of its plain structures.
fn set_information<T: Copy>(handle: HANDLE, class: FILE_INFO_BY_HANDLE_CLASS, info: T) -> Result<(), Win32Error> {
    // SAFETY: `info` is a live local, the size is its own, and every caller pairs the class with the
    // structure that class reads.
    done(unsafe { SetFileInformationByHandle(handle, class, std::ptr::from_ref(&info).cast(), size_of::<T>() as u32) })
}

fn by_handle(handle: HANDLE) -> Result<BY_HANDLE_FILE_INFORMATION, Win32Error> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `info` is a live local of the type the call fills in.
    done(unsafe { GetFileInformationByHandle(handle, &mut info) })?;
    Ok(info)
}

/// `fs__stat_assign_statbuf_null`: the NUL device, which has no more to say.
fn null_device() -> Stat {
    Stat {
        dev: 0,
        ino: 0,
        mode: 0o020_666,
        nlink: 1,
        uid: 0,
        gid: 0,
        rdev: u64::from(FILE_DEVICE_NULL) << 16,
        size: 0,
        blksize: 4096,
        blocks: 0,
        atime_ns: 0,
        mtime_ns: 0,
        ctime_ns: 0,
        birthtime_ns: 0,
    }
}

/// `fs__stat_handle`.
fn stat_handle(handle: HANDLE, link: bool) -> Result<Stat, Win32Error> {
    // SAFETY: takes an open handle.
    if unsafe { GetFileType(handle) } == FILE_TYPE_CHAR {
        return Ok(null_device());
    }
    let info = by_handle(handle)?;
    let basic: FILE_BASIC_INFO = information(handle, FileBasicInfo)?;
    let standard: FILE_STANDARD_INFO = information(handle, FileStandardInfo)?;
    let size = if link && basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        // If this fails, the reparse point is no link and is looked at again as what it stands for.
        read_link(handle)?.len() as u64
    } else {
        standard.EndOfFile as u64
    };
    Ok(Facts {
        attributes: basic.FileAttributes,
        volume: info.dwVolumeSerialNumber,
        id: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        links: standard.NumberOfLinks,
        size,
        allocated: standard.AllocationSize as u64,
        created: basic.CreationTime,
        accessed: basic.LastAccessTime,
        written: basic.LastWriteTime,
        changed: basic.ChangeTime,
    }
    .into_stat(link))
}

const FILE_DEVICE_NULL: u32 = 0x15;

/// `FILE_STAT_BASIC_INFORMATION`, which windows-sys does not have.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct StatBasicInformation {
    id: i64,
    created: i64,
    accessed: i64,
    written: i64,
    changed: i64,
    allocated: i64,
    size: i64,
    attributes: u32,
    reparse_tag: u32,
    links: u32,
    device: u32,
    device_characteristics: u32,
    reserved: u32,
    volume: i64,
    long_id: [u8; 16],
}

/// `FileStatBasicByNameInfo` of `FILE_INFO_BY_NAME_CLASS`.
const FILE_STAT_BASIC_BY_NAME_INFO: i32 = 3;

type GetFileInformationByName = unsafe extern "system" fn(*const u16, i32, *mut c_void, u32) -> i32;

/// `GetFileInformationByName`, which only Windows 11 24H2, Windows Server 2025 and later ones have.
fn information_by_name() -> Option<GetFileInformationByName> {
    static FOUND: LazyLock<Option<GetFileInformationByName>> = LazyLock::new(|| {
        let library = wide("api-ms-win-core-file-l2-1-4.dll");
        // SAFETY: both names are live NUL-terminated strings, and a library that is loaded with the program
        // stays for as long as it runs.
        let found = unsafe {
            let library = GetModuleHandleW(library.as_ptr());
            if library.is_null() {
                return None;
            }
            GetProcAddress(library, c"GetFileInformationByName".as_ptr().cast())?
        };
        // SAFETY: this is the signature that Windows documents for the function of this name.
        Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, GetFileInformationByName>(found) })
    });
    *FOUND
}

/// `fs__stat_path`: all of it in one call that opens no handle, which is several times faster. `None` means that
/// a handle has to be asked.
fn stat_by_name(path: &[u16], link: bool) -> Option<Result<Stat, Win32Error>> {
    let ask = information_by_name()?;
    debug_assert_eq!(path.last(), Some(&0));
    let mut info = StatBasicInformation::default();
    // SAFETY: `path` is a live NUL-terminated string, and `info` is a live local of the structure that this class
    // fills in, with its own size.
    let answer = done(unsafe {
        ask(
            path.as_ptr(),
            FILE_STAT_BASIC_BY_NAME_INFO,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<StatBasicInformation>() as u32,
        )
    });
    match answer {
        Ok(()) => {}
        // A handle would say the same.
        Err(error @ (ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_NOT_READY | ERROR_BAD_NET_NAME)) => {
            return Some(Err(error));
        }
        Err(_) => return None,
    }
    // The size of a link is that of its target's name, and only a handle has that.
    if info.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return None;
    }
    if info.device == FILE_DEVICE_NULL {
        return Some(Ok(null_device()));
    }
    Some(Ok(Facts {
        attributes: info.attributes,
        volume: info.volume as u32,
        id: info.id as u64,
        links: info.links,
        size: info.size as u64,
        allocated: info.allocated as u64,
        created: info.created,
        accessed: info.accessed,
        written: info.written,
        changed: info.changed,
    }
    .into_stat(link)))
}

/// `fs__stat_impl_from_path`.
fn stat_path(path: &[u16], link: bool) -> Result<Stat, Win32Error> {
    if let Some(answer) = stat_by_name(path, link) {
        return answer;
    }
    let mut attributes = FILE_FLAG_BACKUP_SEMANTICS;
    if link {
        attributes |= FILE_FLAG_OPEN_REPARSE_POINT;
    }
    match create_file(path, FILE_READ_ATTRIBUTES, SHARE_ALL, OPEN_EXISTING, attributes) {
        Ok(handle) => stat_handle(raw(&handle), link),
        // A file that cannot be opened can still be found in its directory.
        Err(error @ (ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)) => stat_in_directory(path, link, error),
        Err(error) => Err(error),
    }
}

/// `fs__stat_directory`: what the parent directory says about a file that would not open.
fn stat_in_directory(path: &[u16], link: bool, refused: Win32Error) -> Result<Stat, Win32Error> {
    let units = &path[..path.len() - 1];
    let is_slash = |unit: &u16| *unit == u16::from(b'\\') || *unit == u16::from(b'/');
    let Some(slash) = units.iter().rposition(is_slash) else {
        return Err(refused);
    };
    let (parent, name) = (&units[..=slash], &units[slash + 1..]);
    if name.iter().all(|unit| *unit == u16::from(b'.')) {
        return Err(refused);
    }
    if name
        .iter()
        .any(|unit| b"*?><\"".iter().any(|mark| u16::from(*mark) == *unit))
    {
        return Err(ERROR_INVALID_NAME);
    }
    let parent: Vec<u16> = parent.iter().copied().chain(std::iter::once(0)).collect();
    let directory = create_file(
        &parent,
        FILE_LIST_DIRECTORY,
        SHARE_ALL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
    )?;
    let wanted = String::from_utf16_lossy(name).to_lowercase();
    let mut found = None;
    list(raw(&directory), |entry| {
        if found.is_none() && String::from_utf16_lossy(entry.name).to_lowercase() == wanted {
            found = Some(Facts {
                attributes: entry.info.FileAttributes,
                volume: 0,
                id: entry.info.FileId as u64,
                // There is no way to know.
                links: 1,
                size: entry.info.EndOfFile as u64,
                allocated: entry.info.AllocationSize as u64,
                created: entry.info.CreationTime,
                accessed: entry.info.LastAccessTime,
                written: entry.info.LastWriteTime,
                changed: entry.info.ChangeTime,
            });
        }
    })?;
    let mut facts = found.ok_or(ERROR_PATH_NOT_FOUND)?;
    if facts.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        if !link {
            return Err(refused);
        }
        facts.size = 0;
        facts.allocated = 0;
    }
    facts.volume = by_handle(raw(&directory))?.dwVolumeSerialNumber;
    Ok(facts.into_stat(link))
}

pub fn stat(path: &Path, follow: bool) -> Result<Stat, Code> {
    let path = namespaced(path);
    match stat_path(&path, !follow) {
        // A reparse point that is no link. Look at what it stands for.
        Err(ERROR_SYMLINK_NOT_SUPPORTED | ERROR_NOT_A_REPARSE_POINT) if !follow => stat_path(&path, false),
        result => result,
    }
    .map_err(code)
}

pub fn fstat(file: &File) -> Result<Stat, Code> {
    stat_handle(raw(file), false).map_err(code)
}

/// `fs__statfs`.
pub fn statfs(path: &Path) -> Result<StatFs, Code> {
    let (mut sectors, mut bytes, mut free, mut total) = (0, 0, 0, 0);
    let mut path = namespaced(path);
    let mut read = |path: &[u16]| {
        // SAFETY: `path` is a live NUL-terminated string, and the answers go into live locals.
        done(unsafe { GetDiskFreeSpaceW(path.as_ptr(), &mut sectors, &mut bytes, &mut free, &mut total) })
    };
    let mut answer = read(&path);
    if answer == Err(ERROR_DIRECTORY) {
        // A file. Ask about the directory it is in.
        let slash = path
            .iter()
            .rposition(|unit| *unit == u16::from(b'\\'))
            .ok_or("ENOENT")?;
        path.truncate(slash + 1);
        path.push(0);
        answer = read(&path);
    }
    answer.map_err(code)?;
    Ok(StatFs {
        kind: 0,
        block_size: u64::from(bytes) * u64::from(sectors),
        blocks: u64::from(total),
        free_blocks: u64::from(free),
        available_blocks: u64::from(free),
        files: 0,
        free_files: 0,
    })
}

/// The file's position, and how to put it back: a call with a position moves it, and Node's does not.
struct KeepPosition(HANDLE, Option<i64>);

impl KeepPosition {
    fn of(handle: HANDLE) -> Self {
        let mut position = 0;
        // SAFETY: `handle` is open and `position` is a live local.
        let known = unsafe { SetFilePointerEx(handle, 0, &mut position, FILE_CURRENT) } != 0;
        Self(handle, known.then_some(position))
    }
}

impl Drop for KeepPosition {
    fn drop(&mut self) {
        if let Some(position) = self.1 {
            // SAFETY: the handle outlives this guard, which its maker keeps beside the borrowed file.
            unsafe { SetFilePointerEx(self.0, position, std::ptr::null_mut(), FILE_BEGIN) };
        }
    }
}

fn overlapped(position: u64) -> OVERLAPPED {
    // SAFETY: all-zero bytes are a valid value of this plain structure.
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    overlapped.Anonymous.Anonymous.Offset = position as u32;
    overlapped.Anonymous.Anonymous.OffsetHigh = (position >> 32) as u32;
    overlapped
}

/// libuv calls a handle without the right a bad descriptor, as POSIX does.
fn descriptor_error(error: Win32Error) -> Win32Error {
    if error == ERROR_ACCESS_DENIED {
        ERROR_INVALID_FLAGS
    } else {
        error
    }
}

pub fn read(file: &File, buffer: &mut [u8], position: Option<u64>) -> Result<usize, Code> {
    let handle = raw(file);
    let _keep = position.map(|_| KeepPosition::of(handle));
    let mut place = position.map(overlapped);
    let place = place.as_mut().map_or(std::ptr::null_mut(), std::ptr::from_mut);
    let length = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
    let mut count = 0;
    // SAFETY: the buffer is live and at least `length` long, `count` and `place` are live locals, and the
    // handle was not opened for overlapped calls, so this is finished when it returns.
    match done(unsafe { ReadFile(handle, buffer.as_mut_ptr(), length, &mut count, place) }) {
        Ok(()) => Ok(count as usize),
        Err(ERROR_HANDLE_EOF | ERROR_BROKEN_PIPE) => Ok(count as usize),
        Err(error) => Err(code(descriptor_error(error))),
    }
}

pub fn write(file: &File, data: &[u8], position: Option<u64>) -> Result<usize, Code> {
    let handle = raw(file);
    let _keep = position.map(|_| KeepPosition::of(handle));
    let mut place = position.map(overlapped);
    let place = place.as_mut().map_or(std::ptr::null_mut(), std::ptr::from_mut);
    let length = u32::try_from(data.len()).unwrap_or(u32::MAX);
    let mut count = 0;
    // SAFETY: the data is live and at least `length` long, `count` and `place` are live locals, and the
    // handle was not opened for overlapped calls, so this is finished when it returns.
    match done(unsafe { WriteFile(handle, data.as_ptr(), length, &mut count, place) }) {
        Ok(()) => Ok(count as usize),
        // To a pipe whose reader is gone.
        Err(ERROR_BROKEN_PIPE | ERROR_NO_DATA) => Err("EPIPE"),
        Err(error) => Err(code(descriptor_error(error))),
    }
}

pub fn fsync(file: &File) -> Result<(), Code> {
    // SAFETY: takes an open handle.
    done(unsafe { FlushFileBuffers(raw(file)) }).map_err(code)
}

pub fn fdatasync(file: &File) -> Result<(), Code> {
    fsync(file)
}

pub fn ftruncate(file: &File, length: u64) -> Result<(), Code> {
    let info = FILE_END_OF_FILE_INFO {
        EndOfFile: i64::try_from(length).map_err(|_| "EINVAL")?,
    };
    set_information(raw(file), FileEndOfFileInfo, info).map_err(code)
}

/// `ftruncate` for a file opened for appending. Such a handle may only add, so another one of the same file is needed.
pub fn cut(file: &File, length: u64) -> Result<(), Code> {
    // SAFETY: takes an open handle and three numbers.
    let handle = unsafe { ReOpenFile(raw(file), FILE_WRITE_DATA, SHARE_ALL, 0) };
    if handle == INVALID_HANDLE_VALUE {
        return Err(code(last_error()));
    }
    // SAFETY: the call succeeded, so this is an open handle that nothing else owns.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    ftruncate(&File::from(handle), length)
}

/// The attributes that make a mode: Windows only knows whether the owner may write.
fn with_mode(attributes: u32, mode: u32) -> u32 {
    let attributes = if mode & 0o200 != 0 {
        attributes & !FILE_ATTRIBUTE_READONLY
    } else {
        attributes | FILE_ATTRIBUTE_READONLY
    };
    // No attributes at all would mean "leave them as they are".
    if attributes == 0 {
        FILE_ATTRIBUTE_NORMAL
    } else {
        attributes
    }
}

pub fn fchmod(file: &File, mode: u32) -> Result<(), Code> {
    // SAFETY: takes an open handle and three numbers.
    let handle = unsafe { ReOpenFile(raw(file), FILE_WRITE_ATTRIBUTES | FILE_READ_ATTRIBUTES, SHARE_ALL, 0) };
    if handle == INVALID_HANDLE_VALUE {
        return Err(code(last_error()));
    }
    // SAFETY: the call succeeded, so this is an open handle that nothing else owns.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut basic: FILE_BASIC_INFO = information(raw(&handle), FileBasicInfo).map_err(code)?;
    basic.FileAttributes = with_mode(basic.FileAttributes, mode);
    set_information(raw(&handle), FileBasicInfo, basic).map_err(code)
}

pub fn chmod(path: &Path, mode: u32) -> Result<(), Code> {
    let path = namespaced(path);
    // SAFETY: `path` is a live NUL-terminated string.
    let attributes = unsafe { GetFileAttributesW(path.as_ptr()) };
    if attributes == INVALID_FILE_ATTRIBUTES {
        return Err(code(last_error()));
    }
    // SAFETY: as above.
    done(unsafe { SetFileAttributesW(path.as_ptr(), with_mode(attributes, mode)) }).map_err(code)
}

pub fn close(file: File) -> Result<(), Code> {
    // SAFETY: `into_raw_handle` gave up ownership, so this handle is open and nothing else closes it.
    done(unsafe { CloseHandle(file.into_raw_handle()) }).map_err(code)
}

/// `TIME_T_TO_FILETIME`, in the doubles libuv computes it in. `None` leaves the time alone.
fn to_filetime(time: f64) -> Option<FILETIME> {
    if time.is_nan() {
        return None;
    }
    if time.is_infinite() {
        let mut now = FILETIME::default();
        // SAFETY: `now` is a live local of the type the call fills in.
        unsafe { GetSystemTimeAsFileTime(&mut now) };
        return Some(now);
    }
    let ticks = (time * 10_000_000.0 + UNIX_OFFSET as f64) as i64;
    Some(FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    })
}

fn set_times(handle: HANDLE, atime: f64, mtime: f64) -> Result<(), Win32Error> {
    let (atime, mtime) = (to_filetime(atime), to_filetime(mtime));
    let pointer = |time: &Option<FILETIME>| time.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
    // SAFETY: each pointer is null or to a live local.
    done(unsafe { SetFileTime(handle, std::ptr::null(), pointer(&atime), pointer(&mtime)) })
}

pub fn utimes(path: &Path, atime: f64, mtime: f64) -> Result<(), Code> {
    create_file(
        &namespaced(path),
        FILE_WRITE_ATTRIBUTES,
        SHARE_ALL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
    )
    .and_then(|handle| set_times(raw(&handle), atime, mtime))
    .map_err(code)
}

pub fn futimes(file: &File, atime: f64, mtime: f64) -> Result<(), Code> {
    set_times(raw(file), atime, mtime).map_err(code)
}

pub fn mkdir(path: &Path, _mode: u32) -> Result<(), Code> {
    let path = namespaced(path);
    // SAFETY: `path` is a live NUL-terminated string, and null means the default security.
    done(unsafe { CreateDirectoryW(path.as_ptr(), std::ptr::null()) }).map_err(|error| match error {
        ERROR_INVALID_NAME | ERROR_DIRECTORY => "EINVAL",
        error => code(error),
    })
}

/// `fs__unlink_rmdir`.
fn remove(path: &Path, directory: bool) -> Result<(), Code> {
    let handle = create_file(
        &namespaced(path),
        FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | DELETE,
        SHARE_ALL,
        OPEN_EXISTING,
        FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
    )
    .map_err(code)?;
    let handle = raw(&handle);
    let attributes = by_handle(handle).map_err(code)?.dwFileAttributes;
    let is_directory = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    if directory && !is_directory {
        return Err("ENOENT");
    }
    if !directory && is_directory {
        // A directory is not deleted this way, unless it is a link to one.
        if attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
            return Err(code(ERROR_ACCESS_DENIED));
        }
        read_link(handle).map_err(|error| {
            code(if error == ERROR_SYMLINK_NOT_SUPPORTED {
                ERROR_ACCESS_DENIED
            } else {
                error
            })
        })?;
    }
    // POSIX semantics first: the name is gone at once, whoever still has the file open.
    let flags = FILE_DISPOSITION_FLAG_DELETE
        | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
        | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE;
    match set_information(handle, FileDispositionInfoEx, FILE_DISPOSITION_INFO_EX { Flags: flags }) {
        // Not on this file system, or not on this version of Windows.
        Err(ERROR_NOT_SUPPORTED | ERROR_INVALID_PARAMETER | ERROR_INVALID_FUNCTION) => {}
        result => return result.map_err(code),
    }
    if attributes & FILE_ATTRIBUTE_READONLY != 0 {
        let basic = FILE_BASIC_INFO {
            FileAttributes: (attributes & !FILE_ATTRIBUTE_READONLY) | FILE_ATTRIBUTE_ARCHIVE,
            ..FILE_BASIC_INFO::default()
        };
        set_information(handle, FileBasicInfo, basic).map_err(code)?;
    }
    set_information(
        handle,
        FileDispositionInfo,
        FILE_DISPOSITION_INFO { DeleteFile: 1 as _ },
    )
    .map_err(code)
}

pub fn rmdir(path: &Path) -> Result<(), Code> {
    remove(path, true)
}

pub fn unlink(path: &Path) -> Result<(), Code> {
    remove(path, false)
}

pub fn rename(from: &Path, to: &Path) -> Result<(), Code> {
    let (from, to) = (namespaced(from), namespaced(to));
    // SAFETY: both are live NUL-terminated strings.
    done(unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING) }).map_err(code)
}

pub fn link(existing: &Path, path: &Path) -> Result<(), Code> {
    let (existing, path) = (namespaced(existing), namespaced(path));
    // SAFETY: both are live NUL-terminated strings, and null means the default security.
    done(unsafe { CreateHardLinkW(path.as_ptr(), existing.as_ptr(), std::ptr::null()) }).map_err(code)
}

pub fn symlink(target: &Path, path: &Path, kind: LinkKind) -> Result<(), Code> {
    let target = target.to_string_lossy();
    let place = path.to_string_lossy();
    let kind = match kind {
        LinkKind::Auto => {
            let full = win32::resolve(&[&place, "..", &target]);
            match stat(Path::new(&full), true) {
                Ok(stat) if stat.is_directory() => LinkKind::Dir,
                _ => LinkKind::File,
            }
        }
        kind => kind,
    };
    if kind == LinkKind::Junction {
        let full = to_namespaced_path(&win32::resolve(&[&place, "..", &target]));
        return create_junction(&full, &namespaced(path)).map_err(code);
    }
    let target = if win32::is_absolute(&target) {
        to_namespaced_path(&target)
    } else {
        target.replace('/', "\\")
    };
    let (target, path) = (wide(&target), namespaced(path));
    let directory = if kind == LinkKind::Dir {
        SYMBOLIC_LINK_FLAG_DIRECTORY
    } else {
        0
    };
    let create = |flags: u32| {
        // SAFETY: both are live NUL-terminated strings.
        done(i32::from(unsafe {
            CreateSymbolicLinkW(path.as_ptr(), target.as_ptr(), flags)
        }))
    };
    match create(directory | SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE) {
        // An older Windows does not know that flag.
        Err(ERROR_INVALID_PARAMETER) => create(directory),
        result => result,
    }
    .map_err(code)
}

/// `fs__create_junction`. `target` is absolute and in the `\\?\` form.
fn create_junction(target: &str, path: &[u16]) -> Result<(), Win32Error> {
    let plain = target.strip_prefix(r"\\?\").unwrap_or(target);
    let substitute: Vec<u16> = format!(r"\??\{plain}").encode_utf16().collect();
    let print: Vec<u16> = plain.encode_utf16().collect();
    // The names, each with its NUL, after a header of four lengths and offsets in bytes.
    let mut data: Vec<u16> = vec![
        0,
        (substitute.len() * 2) as u16,
        ((substitute.len() + 1) * 2) as u16,
        (print.len() * 2) as u16,
    ];
    data.extend(substitute.iter().copied().chain(std::iter::once(0)));
    data.extend(print.iter().copied().chain(std::iter::once(0)));
    let mut buffer = Vec::with_capacity(8 + data.len() * 2);
    buffer.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer.extend_from_slice(&((data.len() * 2) as u16).to_le_bytes());
    buffer.extend_from_slice(&0u16.to_le_bytes());
    buffer.extend(data.iter().flat_map(|unit| unit.to_le_bytes()));

    // SAFETY: `path` is a live NUL-terminated string, and null means the default security.
    done(unsafe { CreateDirectoryW(path.as_ptr(), std::ptr::null()) })?;
    let made = create_file(
        path,
        GENERIC_WRITE,
        0,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
    )
    .and_then(|handle| {
        let mut count = 0;
        // SAFETY: the input buffer is live and has the length given, there is no output buffer, and the
        // handle was not opened for overlapped calls.
        done(unsafe {
            DeviceIoControl(
                raw(&handle),
                FSCTL_SET_REPARSE_POINT,
                buffer.as_ptr().cast(),
                buffer.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut count,
                std::ptr::null_mut(),
            )
        })
    });
    if made.is_err() {
        // SAFETY: `path` is a live NUL-terminated string.
        unsafe { RemoveDirectoryW(path.as_ptr()) };
    }
    made
}

/// `fs__readlink_handle`: where a link points. Anything else that Windows calls a reparse point is
/// `ERROR_SYMLINK_NOT_SUPPORTED`.
fn read_link(handle: HANDLE) -> Result<String, Win32Error> {
    let mut buffer = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE];
    let mut count = 0;
    // SAFETY: the output buffer is live and has the length given, there is no input buffer, and the handle
    // was not opened for overlapped calls.
    done(unsafe {
        DeviceIoControl(
            handle,
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut count,
            std::ptr::null_mut(),
        )
    })?;
    buffer.truncate(count as usize);
    link_target(&buffer).ok_or(ERROR_SYMLINK_NOT_SUPPORTED)
}

/// Reads a `REPARSE_DATA_BUFFER`. The bytes come from a disk, so nothing in them is taken on trust.
fn link_target(buffer: &[u8]) -> Option<String> {
    let number = |at: usize| Some(u16::from_le_bytes(buffer.get(at..at + 2)?.try_into().ok()?));
    let tag = u32::from_le_bytes(buffer.get(..4)?.try_into().ok()?);
    // The substitute name is at an offset, in bytes, from where the names begin.
    let substitute = |names: usize| -> Option<Vec<u16>> {
        let start = names + usize::from(number(8)?);
        let bytes = buffer.get(start..start + usize::from(number(10)?))?;
        Some(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect(),
        )
    };
    let is = |unit: Option<&u16>, letter: u8| unit == Some(&u16::from(letter));
    let is_letter = |unit: Option<&u16>| {
        unit.is_some_and(|unit| u8::try_from(*unit).is_ok_and(|letter| letter.is_ascii_alphabetic()))
    };
    let is_nt = |name: &[u16]| {
        is(name.first(), b'\\') && is(name.get(1), b'?') && is(name.get(2), b'?') && is(name.get(3), b'\\')
    };
    let has_drive =
        |name: &[u16]| is_letter(name.get(4)) && is(name.get(5), b':') && (name.len() == 6 || is(name.get(6), b'\\'));
    match tag {
        IO_REPARSE_TAG_SYMLINK => {
            let name = substitute(20)?;
            // An absolute target was turned into an NT path when the link was made. Turn it back.
            if is_nt(&name) {
                if has_drive(&name) {
                    return Some(String::from_utf16_lossy(&name[4..]));
                }
                let unc = |at: usize, letter: u8| is(name.get(at), letter) || is(name.get(at), letter + 32);
                if unc(4, b'U') && unc(5, b'N') && unc(6, b'C') && is(name.get(7), b'\\') {
                    return Some(format!("\\{}", String::from_utf16_lossy(&name[7..])));
                }
            }
            Some(String::from_utf16_lossy(&name))
        }
        IO_REPARSE_TAG_MOUNT_POINT => {
            // Only a junction to a path on a drive is a link. Others are mounted volumes.
            let name = substitute(16)?;
            (is_nt(&name) && has_drive(&name)).then(|| String::from_utf16_lossy(&name[4..]))
        }
        IO_REPARSE_TAG_APPEXECLINK => {
            // A count, then strings, each with its NUL. The third is the program.
            let count = u32::from_le_bytes(buffer.get(8..12)?.try_into().ok()?);
            if count < 3 {
                return None;
            }
            let units: Vec<u16> = buffer
                .get(12..)?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect();
            let mut strings = units.split(|unit| *unit == 0);
            let (first, second, third) = (strings.next()?, strings.next()?, strings.next()?);
            let absolute = is_letter(third.first()) && is(third.get(1), b':') && is(third.get(2), b'\\');
            (!first.is_empty() && !second.is_empty() && absolute).then(|| String::from_utf16_lossy(third))
        }
        _ => None,
    }
}

pub fn readlink(path: &Path) -> Result<String, Code> {
    let attributes = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;
    create_file(&namespaced(path), 0, 0, OPEN_EXISTING, attributes)
        .and_then(|handle| read_link(raw(&handle)))
        .map_err(|error| {
            if error == ERROR_NOT_A_REPARSE_POINT {
                "EINVAL"
            } else {
                code(error)
            }
        })
}

pub fn realpath(path: &Path) -> Result<String, Code> {
    let handle = create_file(
        &namespaced(path),
        0,
        0,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_BACKUP_SEMANTICS,
    )
    .map_err(code)?;
    final_path(raw(&handle)).map_err(code)
}

/// `fs__realpath_handle`: the path the system has for an open file, on its drive.
pub fn final_path(handle: HANDLE) -> Result<String, Win32Error> {
    let mut name = vec![0u16; 512];
    let length = loop {
        // SAFETY: the pointer and the length are of the same live buffer.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                handle,
                name.as_mut_ptr(),
                name.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        if length == 0 {
            return Err(last_error());
        }
        if length <= name.len() {
            break length;
        }
        name.resize(length, 0);
    };
    let name = String::from_utf16_lossy(&name[..length]);
    if let Some(rest) = name.strip_prefix(r"\\?\UNC\") {
        return Ok(format!(r"\\{rest}"));
    }
    name.strip_prefix(r"\\?\")
        .map(str::to_owned)
        .ok_or(ERROR_INVALID_HANDLE)
}

pub fn access(path: &Path, mode: Access) -> Result<(), Code> {
    let path = namespaced(path);
    // SAFETY: `path` is a live NUL-terminated string.
    let attributes = unsafe { GetFileAttributesW(path.as_ptr()) };
    if attributes == INVALID_FILE_ATTRIBUTES {
        return Err(code(last_error()));
    }
    // A directory cannot be read-only on Windows.
    let writable = attributes & FILE_ATTRIBUTE_READONLY == 0 || attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    if mode.0 & Access::W_OK.0 != 0 && !writable {
        Err("EPERM")
    } else {
        Ok(())
    }
}

/// An entry of a directory as the system gives it.
struct Listed<'a> {
    info: FILE_ID_BOTH_DIR_INFO,
    name: &'a [u16],
}

/// Calls `each` for every entry but `.` and `..`, in the file system's order.
fn list(directory: HANDLE, mut each: impl FnMut(Listed<'_>)) -> Result<(), Win32Error> {
    // The structures want eight byte alignment. 8 KiB, as libuv has, are 40 of the store's names, and it lists
    // folders of hundreds at every step of a run. 64 KiB are the most that a file server takes.
    let mut buffer = vec![0u64; 8192];
    let size = size_of_val(buffer.as_slice());
    let mut class = FileIdBothDirectoryRestartInfo;
    loop {
        // SAFETY: the buffer is live, aligned for the structure, and has the length given.
        match done(unsafe { GetFileInformationByHandleEx(directory, class, buffer.as_mut_ptr().cast(), size as u32) }) {
            Ok(()) => {}
            Err(ERROR_NO_MORE_FILES) => return Ok(()),
            Err(error) => return Err(error),
        }
        class = FileIdBothDirectoryInfo;
        let start: *const u8 = buffer.as_ptr().cast();
        let names = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
        let mut offset = 0usize;
        loop {
            if offset + size_of::<FILE_ID_BOTH_DIR_INFO>() > size {
                return Err(ERROR_INVALID_PARAMETER);
            }
            // SAFETY: the whole structure is inside the buffer, checked above, and any bytes are a valid
            // value of it. It is copied out, so its alignment does not matter.
            let info: FILE_ID_BOTH_DIR_INFO =
                unsafe { start.add(offset).cast::<FILE_ID_BOTH_DIR_INFO>().read_unaligned() };
            let length = info.FileNameLength as usize / 2;
            if offset + names + length * 2 > size || !(offset + names).is_multiple_of(2) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            // SAFETY: the name is inside the buffer and aligned, checked above, and nothing writes to the
            // buffer while the slice lives.
            let mut name = unsafe { std::slice::from_raw_parts(start.add(offset + names).cast::<u16>(), length) };
            // Some drivers count the NUL.
            while let [rest @ .., 0] = name {
                name = rest;
            }
            const DOT: u16 = b'.' as u16;
            if !matches!(name, [] | [DOT] | [DOT, DOT]) {
                each(Listed { info, name });
            }
            if info.NextEntryOffset == 0 {
                break;
            }
            offset += info.NextEntryOffset as usize;
        }
    }
}

/// The entries whose names `keep` answers with what to have of them, in the order in which Windows lists them.
fn entries<T>(path: &Path, mut keep: impl FnMut(&[u16]) -> Option<T>) -> Result<Vec<(T, FileKind)>, Code> {
    let directory = create_file(
        &namespaced(path),
        FILE_LIST_DIRECTORY | SYNCHRONIZE,
        SHARE_ALL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
    )
    .map_err(code)?;
    let mut entries = Vec::new();
    list(raw(&directory), |entry| {
        let Some(name) = keep(entry.name) else {
            return;
        };
        let attributes = entry.info.FileAttributes;
        let kind = if attributes & FILE_ATTRIBUTE_DEVICE != 0 {
            FileKind::CharacterDevice
        } else if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            FileKind::SymbolicLink
        } else if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            FileKind::Directory
        } else {
            FileKind::File
        };
        entries.push((name, kind));
    })
    // A handle that is no directory.
    .map_err(|error| {
        if error == ERROR_INVALID_PARAMETER {
            "ENOTDIR"
        } else {
            code(error)
        }
    })?;
    Ok(entries)
}

pub fn scandir(path: &Path, mut keep: impl FnMut(&str) -> bool) -> Result<Vec<DirEntry>, Code> {
    let mut text = String::new();
    let entries = entries(path, |name| {
        text.clear();
        text.extend(char::decode_utf16(name.iter().copied()).map(|letter| letter.unwrap_or(REPLACEMENT_CHARACTER)));
        keep(&text).then(|| text.clone())
    })?;
    Ok(entries
        .into_iter()
        .map(|(name, kind)| DirEntry { name, kind })
        .collect())
}

pub fn raw_names(path: &Path) -> Result<Vec<OsString>, Code> {
    let entries = entries(path, |name| Some(OsString::from_wide(name)))?;
    Ok(entries.into_iter().map(|(name, _)| name).collect())
}

pub fn copy_file(from: &Path, to: &Path, exclusive: bool) -> Result<(), Code> {
    let (from, to) = (namespaced(from), namespaced(to));
    // SAFETY: both are live NUL-terminated strings.
    let error = match done(unsafe { CopyFileW(from.as_ptr(), to.as_ptr(), i32::from(exclusive)) }) {
        Ok(()) => return Ok(()),
        Err(error) => code(error),
    };
    // Copying a file onto itself says "busy". It is done already.
    if error == "EBUSY"
        && let (Ok(source), Ok(target)) = (stat_path(&from, false), stat_path(&to, false))
        && (source.dev, source.ino) == (target.dev, target.ino)
    {
        return Ok(());
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a handle says, whether or not this Windows can be asked by name.
    fn by_a_handle(path: &Path, link: bool) -> Result<Stat, Win32Error> {
        let link_itself = if link { FILE_FLAG_OPEN_REPARSE_POINT } else { 0 };
        let attributes = FILE_FLAG_BACKUP_SEMANTICS | link_itself;
        create_file(
            &namespaced(path),
            FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            OPEN_EXISTING,
            attributes,
        )
        .and_then(|handle| stat_handle(raw(&handle), link))
    }

    #[test]
    fn a_windows_of_today_can_be_asked_by_name() {
        let release = crate::os::release();
        let build: u32 = release.rsplit('.').next().unwrap().parse().unwrap();
        // Windows 11 24H2 and Windows Server 2025.
        if build >= 26_100 {
            assert!(information_by_name().is_some(), "{release}");
        }
    }

    #[test]
    fn a_path_says_the_same_by_name_as_through_a_handle() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        std::fs::write(at("file"), "seventeen letters").unwrap();
        std::fs::write(at("empty"), "").unwrap();
        std::fs::write(at("large"), vec![7; 300_000]).unwrap();
        std::fs::write(at("two names"), "one").unwrap();
        link(&at("two names"), &at("the other")).unwrap();
        std::fs::write(at("read-only"), "kept").unwrap();
        chmod(&at("read-only"), 0o444).unwrap();
        utimes(&at("empty"), 1_000_000_000.5, 1_234_567_890.25).unwrap();
        std::fs::create_dir(at("directory")).unwrap();
        // One that is open and has grown since.
        let grown = open(&at("grown"), OpenFlags(flags::O_RDWR | flags::O_CREAT), 0o666).unwrap();
        write(&grown, &[1; 5000], None).unwrap();

        for name in [
            "file",
            "empty",
            "large",
            "two names",
            "the other",
            "read-only",
            "directory",
            "grown",
            "",
        ] {
            for link in [false, true] {
                let known = by_a_handle(&at(name), link).unwrap();
                assert_eq!(stat(&at(name), !link), Ok(known), "{name}, link {link}");
                match stat_by_name(&namespaced(&at(name)), link) {
                    Some(answer) => assert_eq!(answer, Ok(known), "{name}, link {link}, by name"),
                    None => assert!(information_by_name().is_none(), "{name}, link {link}: not by name"),
                }
            }
        }
        for name in ["missing", r"missing\file", r"file\below"] {
            for link in [false, true] {
                let known = by_a_handle(&at(name), link).unwrap_err();
                assert_eq!(stat(&at(name), !link), Err(code(known)), "{name}, link {link}");
            }
        }
        chmod(&at("read-only"), 0o666).unwrap();
    }

    #[test]
    fn a_folder_of_many_files_is_listed_whole() {
        let folder = tempfile::tempdir().unwrap();
        // More than fit in one answer, with names of every length and some beyond the basic plane.
        let mut wanted: Vec<String> = (0..700)
            .map(|n| format!("{n:03}-{}{}", "\u{e9}\u{1F600}".repeat(n % 5), "x".repeat(n % 180)))
            .collect();
        for name in &wanted {
            std::fs::write(folder.path().join(name), "").unwrap();
        }
        let mut seen = Vec::new();
        let listed = scandir(folder.path(), |name| {
            seen.push(name.to_owned());
            name.starts_with('6')
        })
        .unwrap();
        let mut raw: Vec<String> = raw_names(folder.path())
            .unwrap()
            .into_iter()
            .map(|name| name.into_string().unwrap())
            .collect();
        for names in [&mut wanted, &mut seen, &mut raw] {
            names.sort();
        }
        assert_eq!(seen, wanted);
        assert_eq!(raw, wanted);
        assert_eq!(listed.len(), 100);
        assert!(listed.iter().all(|entry| entry.kind == FileKind::File));
    }

    #[test]
    fn a_link_is_never_answered_by_its_name() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        std::fs::create_dir(at("directory")).unwrap();
        std::fs::write(at("directory").join("file"), "here").unwrap();
        symlink(&at("directory"), &at("junction"), LinkKind::Junction).unwrap();
        for link in [false, true] {
            // Asked for what the link leads to, Windows may say so by name; asked for the link, a handle has to.
            if let Some(answer) = stat_by_name(&namespaced(&at("junction")), link) {
                assert!(!link, "{answer:?}");
            }
            assert_eq!(
                stat(&at("junction"), !link).map_err(|_| 0),
                by_a_handle(&at("junction"), link).map_err(|_| 0),
                "link {link}"
            );
        }
        assert_eq!(stat(&at("junction"), false).unwrap().mode & 0o170_000, S_IFLNK);
        assert!(stat(&at("junction"), true).unwrap().is_directory());
        // Through the link the file is itself.
        let through = at("junction").join("file");
        assert_eq!(
            stat(&through, true),
            by_a_handle(&at("directory").join("file"), false).map_err(code)
        );
    }
}
