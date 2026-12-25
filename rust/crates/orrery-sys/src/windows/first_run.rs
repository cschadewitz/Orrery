//! The Windows first-run boundary: directories and files that only this user can change, checked and made
//! through open handles. No credential, no ACL repair. From
//! `packages/app/native/diagnostics/first-run-windows.c`.

use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Wdk::Storage::FileSystem::{FileRenameInformation, NtSetInformationFile};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_DISPOSITION_INFO, FILE_ID_INFO, FILE_NAME_NORMALIZED, FILE_RENAME_INFO, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo, FileIdInfo, FlushFileBuffers, GetDriveTypeW,
    GetFileInformationByHandleEx, GetFinalPathNameByHandleW, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    LockFileEx, READ_CONTROL, ReadFile, SetFileInformationByHandle, VOLUME_NAME_DOS, WriteFile,
};
use windows_sys::Win32::System::IO::{IO_STATUS_BLOCK, OVERLAPPED};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_WOW64_64KEY, REG_DWORD, REG_SZ, RegCloseKey, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

use super::guarded::{
    Chain, DIRECTORY_ACCESS, DIRECTORY_SHARING, Disposition, Identities, Kind, NewSecurity, ObjectKind, Owner, Verdict,
    current_owner, directory, file_safe, info, is_component, relative_open, safe_acl, safe_acl_at, volume_path,
};
use super::{from_wide, wide};
use crate::error::NodeError;
use crate::first_run_windows::WindowsDirectory;

type Answer<T> = Result<T, NodeError>;

/// Why a selection was refused, for a message the person can act on. Paths are never echoed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Refusal {
    Unknown,
    Writer,
    Owner,
}

impl From<Refusal> for NodeError {
    fn from(refusal: Refusal) -> Self {
        let (code, message) = match refusal {
            Refusal::Unknown => (
                "FIRST_RUN_WINDOWS_UNAVAILABLE",
                "Windows first-run identity unavailable",
            ),
            Refusal::Writer => (
                "FIRST_RUN_WINDOWS_UNTRUSTED_WRITER",
                "Windows first-run folder writable by another account",
            ),
            Refusal::Owner => (
                "FIRST_RUN_WINDOWS_NOT_OWNER",
                "Windows first-run folder owned by another account",
            ),
        };
        NodeError::with_message(code, "", message)
    }
}

fn refused() -> NodeError {
    Refusal::Unknown.into()
}

/// The path as the addon took it: at most 2047 bytes, and no NUL.
fn argument(path: &str) -> Answer<&str> {
    if path.len() < 2048 && !path.contains('\0') {
        Ok(path)
    } else {
        Err(refused())
    }
}

/// Whether an open object has exactly this path.
fn canonical(object: HANDLE, path: &str) -> bool {
    let mut actual = [0u16; 1024];
    // SAFETY: the pointer and the length are of the same live buffer.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            object,
            actual.as_mut_ptr(),
            actual.len() as u32,
            FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
        )
    } as usize;
    if length <= 4 || length >= actual.len() {
        return false;
    }
    let expected: Vec<u16> = r"\\?\".encode_utf16().chain(path.encode_utf16()).collect();
    actual[..length] == expected
}

/// Opens and checks a directory on a fixed drive and every directory above it.
fn selected(path: &str, private_root: bool, owned: bool) -> Result<Chain, Refusal> {
    let bytes = path.as_bytes();
    if bytes.len() < 4 || bytes[1] != b':' || bytes[2] != b'\\' {
        return Err(Refusal::Unknown);
    }
    let drive = [u16::from(bytes[0]), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: `drive` is a live NUL-terminated string.
    if unsafe { GetDriveTypeW(drive.as_ptr()) } != DRIVE_FIXED {
        return Err(Refusal::Unknown);
    }
    let held = directory(path, false, private_root).map_err(|refused| {
        if refused.writer {
            Refusal::Writer
        } else {
            Refusal::Unknown
        }
    })?;
    let last = held.last();
    for (index, handle) in held.handles().enumerate() {
        if info(handle).is_none_or(|info| info.kind != ObjectKind::Directory || info.ino == 0) {
            return Err(Refusal::Unknown);
        }
        match safe_acl_at(handle, private_root && handle == last, index == 0) {
            Verdict::Safe => {}
            Verdict::Writer => return Err(Refusal::Writer),
            Verdict::Unknown => return Err(Refusal::Unknown),
        }
    }
    if !canonical(last, path) {
        return Err(Refusal::Unknown);
    }
    if owned {
        match current_owner(last) {
            Owner::This => {}
            Owner::Other => return Err(Refusal::Owner),
            Owner::Unknown => return Err(Refusal::Unknown),
        }
    }
    Ok(held)
}

/// What an open object is, in words that no other object ever has.
fn observation(object: HANDLE, path: &str) -> Answer<WindowsDirectory> {
    let volume = volume_path(object).ok_or_else(refused)?;
    if volume.get(47) != Some(&u16::from(b'}')) {
        return Err(refused());
    }
    let volume = String::from_utf16(&volume[11..47]).map_err(|_| refused())?;
    let mut id = FILE_ID_INFO::default();
    // SAFETY: `id` is a live local of the type and size that this class fills in.
    let read = unsafe {
        GetFileInformationByHandleEx(
            object,
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    let ids = Identities::of_this_user().filter(|_| read != 0).ok_or_else(refused)?;
    let mut sid = std::ptr::null_mut();
    // SAFETY: the SID is valid, and the answer goes into a live local.
    if unsafe { ConvertSidToStringSidW(ids.user(), &mut sid) } == 0 {
        return Err(refused());
    }
    // SAFETY: the call gave a NUL-terminated string, which is copied and then freed the way it asks for.
    let text = unsafe {
        let mut length = 0;
        while *sid.add(length) != 0 {
            length += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(sid, length));
        LocalFree(sid.cast());
        text
    };
    Ok(WindowsDirectory {
        path: path.to_owned(),
        dev: format!("win32:ntfs:{:016x}:{volume}", id.VolumeSerialNumber),
        ino: format!("win32:file:{}", hex::encode(id.FileId.Identifier)),
        uid: format!("win32:sid:{text}"),
    })
}

/// `name` with six digits where `pattern` has `#`: `config-rebind-######.json`.
fn numbered(name: &str, pattern: &str) -> bool {
    name.len() == pattern.len()
        && name.bytes().zip(pattern.bytes()).all(|(byte, expected)| {
            if expected == b'#' {
                byte.is_ascii_digit()
            } else {
                byte == expected
            }
        })
}

/// The files of the first run, which are the only ones that are ever written.
fn is_filename(name: &str, writing: bool) -> bool {
    const NAMES: &[&str] = &[
        "orrery.config.yaml",
        "workflow.yaml",
        "task.json",
        "instruction.md",
        "result.json",
        "selection.json",
        ".orrery-first-run-ownership.json",
        "claim.json",
        "writer.json",
        "child.json",
        "identity.json",
        "terminal.json",
        "recovery-request.json",
        "recovery.json",
        "ended-after-reboot.json",
        // The plain-rule judge's daily budget and its anchor (#701), replaced like selection.json.
        "budget.json",
        "budget-anchor.json",
        // The dashboard's local network key and certificate (#2330), replaced like budget.json.
        "dashboard-lan.key.pem",
        "dashboard-lan.cert.pem",
        // A workspace set up before the rename keeps its own names (#2192).
        "orca.config.yaml",               // rename-keep: app workspaces set up before the rename
        ".orca-first-run-ownership.json", // rename-keep: app workspaces set up before the rename
    ];
    if !is_component(name) {
        return false;
    }
    NAMES.contains(&name)
        || numbered(name, "config-rebind-######.json")
        // A reviewed config bound after a settled attempt (#1839).
        || numbered(name, "config-rebind-settled-######.json")
        // A compaction checkpoint is written aside, then renamed to checkpoint-NNNNNN.json.
        || numbered(name, "checkpoint-######.pending")
        // Runtime verification permits bounded regular files, never writes them.
        || !writing
}

/// The files that may be written over.
const REPLACED: &[&str] = &[
    "selection.json",
    "budget.json",
    "budget-anchor.json",
    "dashboard-lan.key.pem",
    "dashboard-lan.cert.pem",
];

/// The checked parent directory of a path, and the name in it.
fn parent_leaf(path: &str, private_root: bool) -> Answer<(Chain, &str, &str)> {
    let path = argument(path)?;
    if path.encode_utf16().count() > 1023 {
        return Err(refused());
    }
    let (parent, name) = path
        .rsplit_once('\\')
        .filter(|(parent, name)| parent.len() >= 3 && is_component(name))
        .ok_or_else(refused)?;
    let held = selected(parent, private_root, false).map_err(|_| refused())?;
    Ok((held, parent, name))
}

fn same_as_expected(expected: Option<&WindowsDirectory>, object: HANDLE, path: &str) -> Answer<()> {
    match expected {
        Some(expected) if observation(object, path)? != *expected => Err(refused()),
        _ => Ok(()),
    }
}

/// `directory`, `project` and `parent`.
pub fn select(path: &str, private_root: bool, owned: bool) -> Answer<WindowsDirectory> {
    let path = argument(path)?;
    let held = selected(path, private_root, owned)?;
    observation(held.last(), path)
}

/// `mkdir`. Creation only: no existing ACL can ever be changed or adopted here.
pub fn make_directory(path: &str, parent: Option<&WindowsDirectory>) -> Answer<WindowsDirectory> {
    let (held, parent_path, name) = parent_leaf(path, false)?;
    same_as_expected(parent, held.last(), parent_path)?;
    let security = NewSecurity::private().ok_or_else(refused)?;
    let name: Vec<u16> = name.encode_utf16().collect();
    let made = relative_open(
        Some(held.last()),
        &name,
        DIRECTORY_ACCESS,
        Disposition::Create,
        Kind::Directory,
        Some(&security),
        DIRECTORY_SHARING,
    )
    .map_err(|_| refused())?;
    let made = made.as_raw_handle();
    if !safe_acl(made, true) || !canonical(made, path) {
        return Err(refused());
    }
    observation(made, path)
}

/// The first-run writer's lock: held with its whole ancestry open, so none of it can be moved away.
#[derive(Debug)]
pub struct Lock {
    /// `None` once it was released.
    held: Option<(OwnedHandle, Chain)>,
    lifetime: bool,
}

static LIFETIMES: AtomicU32 = AtomicU32::new(0);

/// `lock`.
pub fn lock(workspace: &WindowsDirectory) -> Answer<Lock> {
    let path = argument(&workspace.path)?;
    let held = selected(path, true, true).map_err(|_| refused())?;
    same_as_expected(Some(workspace), held.last(), path)?;
    let security = NewSecurity::private().ok_or_else(refused)?;
    let name: Vec<u16> = ".orrery-first-run-writer.lock".encode_utf16().collect();
    let file = relative_open(
        Some(held.last()),
        &name,
        GENERIC_READ | GENERIC_WRITE | READ_CONTROL,
        Disposition::OpenOrCreate,
        Kind::File,
        Some(&security),
        FILE_SHARE_READ | FILE_SHARE_WRITE,
    )
    .map_err(|_| refused())?;
    let handle = file.as_raw_handle();
    if file_safe(handle).is_none_or(|info| info.size != 0) {
        return Err(refused());
    }
    let mut position = OVERLAPPED::default();
    // SAFETY: the handle is open and was made for synchronous calls, and `position` is a live local.
    let locked = unsafe {
        LockFileEx(
            handle,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            u32::MAX,
            u32::MAX,
            &mut position,
        ) != 0
            && FlushFileBuffers(handle) != 0
    };
    if !locked {
        return Err(refused());
    }
    Ok(Lock {
        held: Some((file, held)),
        lifetime: false,
    })
}

impl Lock {
    /// `retain`: the lock stays until the kernel takes the process down, whoever drops this.
    pub fn retain(&mut self) -> Answer<()> {
        if self.held.is_none() {
            return Err(refused());
        }
        if !self.lifetime {
            if LIFETIMES
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
                    (count < 8).then_some(count + 1)
                })
                .is_err()
            {
                return Err(refused());
            }
            self.lifetime = true;
        }
        Ok(())
    }

    /// `release`, which does nothing to a retained lock.
    pub fn release(&mut self) -> Answer<()> {
        if self.held.is_none() {
            return Err(refused());
        }
        if !self.lifetime {
            self.held = None;
        }
        Ok(())
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        if self.lifetime {
            std::mem::forget(self.held.take());
        }
    }
}

/// The checked open file that `read` and `file` look at.
fn open_private(path: &str) -> Answer<(OwnedHandle, Chain, u64)> {
    let (held, _, name) = parent_leaf(path, true)?;
    if !is_filename(name, false) {
        return Err(refused());
    }
    let name: Vec<u16> = name.encode_utf16().collect();
    let file = relative_open(
        Some(held.last()),
        &name,
        GENERIC_READ | READ_CONTROL,
        Disposition::Open,
        Kind::File,
        None,
        FILE_SHARE_READ,
    )
    .map_err(|_| refused())?;
    let info = info(file.as_raw_handle())
        .filter(|info| info.kind == ObjectKind::File && info.links == 1)
        .ok_or_else(refused)?;
    if !safe_acl(file.as_raw_handle(), true) {
        return Err(refused());
    }
    Ok((file, held, info.size))
}

/// `file`.
pub fn file(path: &str) -> Answer<WindowsDirectory> {
    let (file, _held, _) = open_private(path)?;
    observation(file.as_raw_handle(), path)
}

/// `read`.
pub fn read(path: &str, limit: u32) -> Answer<String> {
    let (file, _held, size) = open_private(path)?;
    if limit == 0 || limit > 1_048_576 || size > u64::from(limit) {
        return Err(refused());
    }
    let mut data = vec![0u8; size as usize];
    let mut got = 0;
    // SAFETY: the buffer is live and has the length given, and the handle was made for synchronous calls.
    let done = unsafe {
        ReadFile(
            file.as_raw_handle(),
            data.as_mut_ptr(),
            data.len() as u32,
            &mut got,
            std::ptr::null_mut(),
        )
    };
    if done == 0 || u64::from(got) != size {
        return Err(refused());
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

/// `write`, and with `replace` the write of a file that may be there already: beside it first, then renamed
/// over it by handle.
pub fn write(path: &str, text: &str, replace: bool) -> Answer<()> {
    let (held, _, name) = parent_leaf(path, true)?;
    if !is_filename(name, true) || text.len() > 1_048_576 || text.contains('\0') {
        return Err(refused());
    }
    let security = NewSecurity::private().ok_or_else(refused)?;
    let source = if replace {
        if !REPLACED.contains(&name) {
            return Err(refused());
        }
        assert_replaceable(&held, name)?;
        let temporary = format!("{name}.tmp");
        remove_stale(&held, &temporary)?;
        temporary
    } else {
        name.to_owned()
    };
    let source: Vec<u16> = source.encode_utf16().collect();
    let file = relative_open(
        Some(held.last()),
        &source,
        GENERIC_WRITE | DELETE | READ_CONTROL,
        Disposition::Create,
        Kind::File,
        Some(&security),
        FILE_SHARE_READ,
    )
    .map_err(|_| refused())?;
    let handle = file.as_raw_handle();
    let mut got = 0;
    // SAFETY: the data is live and has the length given, and the handle was made for synchronous calls.
    let written = unsafe {
        WriteFile(handle, text.as_ptr(), text.len() as u32, &mut got, std::ptr::null_mut()) != 0
            && got as usize == text.len()
            && FlushFileBuffers(handle) != 0
    };
    if !written || (replace && !rename_in(handle, held.last(), name)) {
        return Err(refused());
    }
    Ok(())
}

/// What is replaced is a safe file of ours, or not there; anything else is refused and stays.
fn assert_replaceable(held: &Chain, name: &str) -> Answer<()> {
    let name: Vec<u16> = name.encode_utf16().collect();
    let target = match relative_open(
        Some(held.last()),
        &name,
        GENERIC_READ | READ_CONTROL,
        Disposition::Open,
        Kind::File,
        None,
        FILE_SHARE_READ,
    ) {
        Err("ENOENT") => return Ok(()),
        opened => opened.map_err(|_| refused())?,
    };
    match file_safe(target.as_raw_handle()) {
        Some(_) => Ok(()),
        None => Err(refused()),
    }
}

/// A temporary file that a killed writer left: removed only when it is a safe file of ours, else refused.
fn remove_stale(held: &Chain, temporary: &str) -> Answer<()> {
    let name: Vec<u16> = temporary.encode_utf16().collect();
    let stale = match relative_open(
        Some(held.last()),
        &name,
        GENERIC_READ | DELETE | READ_CONTROL,
        Disposition::Open,
        Kind::File,
        None,
        FILE_SHARE_READ | FILE_SHARE_DELETE,
    ) {
        Err("ENOENT") => return Ok(()),
        opened => opened.map_err(|_| refused())?,
    };
    let gone = FILE_DISPOSITION_INFO { DeleteFile: 1 as _ };
    let safe = file_safe(stale.as_raw_handle()).is_some();
    // SAFETY: `gone` is a live local of the type and size that this class reads.
    let removed = safe
        && unsafe {
            SetFileInformationByHandle(
                stale.as_raw_handle(),
                FileDispositionInfo,
                (&raw const gone).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } != 0;
    if removed { Ok(()) } else { Err(refused()) }
}

/// Renames an open file to a name in an open directory, over what is there, and flushes it.
fn rename_in(file: HANDLE, directory: HANDLE, name: &str) -> bool {
    let name: Vec<u16> = name.encode_utf16().collect();
    let size = size_of::<FILE_RENAME_INFO>() + name.len() * 2;
    let mut buffer = vec![0u64; size.div_ceil(8)];
    let rename: *mut FILE_RENAME_INFO = buffer.as_mut_ptr().cast();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: the buffer is live, aligned for the structure, and has room for it with the name after it.
    unsafe {
        (*rename).Anonymous.ReplaceIfExists = true as _;
        (*rename).RootDirectory = directory;
        (*rename).FileNameLength = (name.len() * 2) as u32;
        let start = (&raw mut (*rename).FileName).cast::<u16>();
        std::ptr::copy_nonoverlapping(name.as_ptr(), start, name.len());
        NtSetInformationFile(file, &mut status, rename.cast(), size as u32, FileRenameInformation) >= 0
            && FlushFileBuffers(file) != 0
    }
}

/// A value of the registry of this machine, as the 64-bit half has it: its kind and its bytes.
fn registry_value(path: &str, name: &str) -> Option<(u32, Vec<u8>)> {
    let (path, name) = (wide(path), wide(name));
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: the path is a live NUL-terminated string, and `key` is a live local.
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    if opened != ERROR_SUCCESS {
        return None;
    }
    let mut data = vec![0u8; 128];
    let (mut kind, mut length) = (0, data.len() as u32);
    // SAFETY: the name is a live NUL-terminated string, and the buffer is live and has the length given.
    // The key is open, and closed once.
    let status = unsafe {
        let status = RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            data.as_mut_ptr(),
            &mut length,
        );
        RegCloseKey(key);
        status
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    data.truncate(length as usize);
    Some((kind, data))
}

/// `host`: this installation's `MachineGuid`.
pub fn machine_guid() -> Answer<String> {
    let (kind, bytes) = registry_value(r"SOFTWARE\Microsoft\Cryptography", "MachineGuid").ok_or_else(refused)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    if kind != REG_SZ || bytes.len() != 74 || units.last() != Some(&0) {
        return Err(refused());
    }
    Ok(from_wide(&units))
}

/// `bootcount`: Windows' boot counter, increased on every start.
pub fn boot_count() -> Answer<u32> {
    let path = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";
    let (kind, bytes) = registry_value(path, "BootId").ok_or_else(refused)?;
    match <[u8; 4]>::try_from(bytes.as_slice()) {
        Ok(bytes) if kind == REG_DWORD => Ok(u32::from_le_bytes(bytes)),
        _ => Err(refused()),
    }
}
