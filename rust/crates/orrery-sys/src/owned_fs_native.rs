//! Directory-bound creation of a new file for Orrery's own file executor on macOS and Windows (#1034):
//! `packages/app/native/diagnostics/owned-fs.c`, which the TypeScript daemon loads as an addon.
//!
//! One blocking call: open the anchor (the nearest existing directory the decision saw) and check it by
//! identity on the open handle; make each missing directory through the open directory above it and
//! continue through a handle to it; create the file exclusively through the last one and write every
//! byte. No path is resolved from the root after the anchor is opened. Nothing is cleaned up.
//!
//! Linux compiles it too, so that its tests run there. Orrery binds a new file through `/proc/self/fd`
//! on Linux and does not use this.

const MAX_NAMES: usize = 256;
const MAX_NAME_BYTES: usize = 255;
const MAX_ANCHOR_BYTES: usize = 32_767;
const MAX_IDENTITY_BYTES: usize = 63;
const MAX_CONTENT_BYTES: usize = 512 * 1024 * 1024;

/// What the creation came to, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnedFsNativeResult {
    /// Created and written.
    Created,
    /// The anchor is not the bound directory, or a name already exists, before anything was made.
    NotDispatched(&'static str),
    /// An error before anything was made.
    NoEffect(&'static str),
    /// A failure after a directory or the file was made.
    EffectUnknown(&'static str),
}

use OwnedFsNativeResult::{Created, EffectUnknown, NoEffect, NotDispatched};

/// The call breaks the argument contract, and nothing was done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidArguments;

impl std::fmt::Display for InvalidArguments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("owned-fs: invalid arguments")
    }
}

impl std::error::Error for InvalidArguments {}

/// Open `anchor` and check it is the directory `identity` (`dev:ino`, as a `bigint` stat reports it) on
/// the open handle; make each of `names` through the open directory above it; create `file` exclusively
/// through the last one and write all of `content`.
pub fn create(
    anchor: &str,
    identity: &str,
    names: &[impl AsRef<str>],
    file: &str,
    content: &[u8],
) -> Result<OwnedFsNativeResult, InvalidArguments> {
    let text = |value: &str, max: usize| !value.is_empty() && value.len() <= max && !value.contains('\0');
    let valid = text(anchor, MAX_ANCHOR_BYTES)
        && text(identity, MAX_IDENTITY_BYTES)
        && names.len() <= MAX_NAMES
        && names
            .iter()
            .map(AsRef::as_ref)
            .chain([file])
            .all(|name| text(name, MAX_NAME_BYTES) && component(name))
        && content.len() <= MAX_CONTENT_BYTES;
    if !valid {
        return Err(InvalidArguments);
    }
    let names: Vec<&str> = names.iter().map(AsRef::as_ref).collect();
    let mut made = false;
    Ok(
        platform::create(anchor, identity, &names, file, content, &mut made).unwrap_or_else(|failed| match failed {
            // A failure after something was made is an unknown effect, whatever it was.
            NotDispatched(message) | NoEffect(message) if made => EffectUnknown(message),
            failed => failed,
        }),
    )
}

/// One path component: never `.`, `..`, or holding a separator.
fn component(name: &str) -> bool {
    name != "." && name != ".." && !name.contains(|c| c == '/' || (cfg!(windows) && (c == '\\' || c == ':')))
}

const DIRECTORY_CHANGED: &str = "the directory changed before the file was created";
const DIRECTORY_NOT_OPENED: &str = "the directory could not be opened";
const DIRECTORY_APPEARED: &str = "a directory appeared before the file was created";
const DIRECTORY_NOT_MADE: &str = "a directory could not be made";
const FILE_APPEARED: &str = "a file appeared before it was created";
const FILE_NOT_CREATED: &str = "the file could not be created";
const WRITE_STOPPED: &str = "the write stopped before all of the content was written";

#[cfg(unix)]
mod platform {
    use std::os::fd::OwnedFd;

    use rustix::fs::{CWD, FileType, Mode, OFlags, fstat, mkdirat, openat};
    use rustix::io::Errno;

    use super::*;

    const DIRECTORY: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    pub(super) fn create(
        anchor: &str,
        identity: &str,
        names: &[&str],
        file: &str,
        content: &[u8],
        made: &mut bool,
    ) -> Result<OwnedFsNativeResult, OwnedFsNativeResult> {
        let mut dir = openat(CWD, anchor, DIRECTORY, Mode::empty()).map_err(|error| match error {
            Errno::NOENT | Errno::NOTDIR | Errno::LOOP => NotDispatched(DIRECTORY_CHANGED),
            _ => NoEffect(DIRECTORY_NOT_OPENED),
        })?;
        let found = fstat(&dir).map_err(|_| NoEffect("the directory could not be examined"))?;
        let is_directory = |mode| FileType::from_raw_mode(mode) == FileType::Directory;
        if !is_directory(found.st_mode) || found.st_ino == 0 || identity_of(&found) != identity {
            return Err(NotDispatched(DIRECTORY_CHANGED));
        }
        for name in names {
            mkdirat(&dir, *name, Mode::from_raw_mode(0o777)).map_err(|error| match error {
                Errno::EXIST => NotDispatched(DIRECTORY_APPEARED),
                _ => NoEffect(DIRECTORY_NOT_MADE),
            })?;
            *made = true;
            let next = openat(&dir, *name, DIRECTORY, Mode::empty()).map_err(|_| {
                EffectUnknown("a directory made for the file could not be opened through the directory above it")
            })?;
            // A directory on the anchor's device: not a link (NOFOLLOW), not a mount point.
            if !fstat(&next).is_ok_and(|next| is_directory(next.st_mode) && next.st_dev == found.st_dev) {
                return Err(EffectUnknown(
                    "what was opened in place of a directory made for the file is not that directory",
                ));
            }
            dir = next;
        }
        let flags = OFlags::WRONLY
            | OFlags::CREATE
            | OFlags::EXCL
            | OFlags::NOFOLLOW
            | OFlags::NONBLOCK
            | OFlags::NOCTTY
            | OFlags::CLOEXEC;
        let created = openat(&dir, file, flags, Mode::from_raw_mode(0o666)).map_err(|error| match error {
            Errno::EXIST | Errno::LOOP => NotDispatched(FILE_APPEARED),
            _ => NoEffect(FILE_NOT_CREATED),
        })?;
        if write_all(&created, content) && close(created) {
            Ok(Created)
        } else {
            Err(EffectUnknown(WRITE_STOPPED))
        }
    }

    /// `dev:ino`, each as the unsigned number a `bigint` stat reports.
    fn identity_of(stat: &rustix::fs::Stat) -> String {
        #[allow(clippy::unnecessary_cast, reason = "the widths and signs differ between systems")]
        let (dev, ino) = (stat.st_dev as u64, stat.st_ino as u64);
        format!("{dev}:{ino}")
    }

    fn write_all(file: &OwnedFd, mut bytes: &[u8]) -> bool {
        while !bytes.is_empty() {
            match rustix::io::write(file, bytes) {
                Err(Errno::INTR) => {}
                Ok(written @ 1..) => bytes = bytes.get(written..).unwrap_or_default(),
                Ok(0) | Err(_) => return false,
            }
        }
        true
    }

    /// Whether the close reported nothing: some file systems only then say that a write failed.
    fn close(file: OwnedFd) -> bool {
        use std::os::fd::IntoRawFd;
        // SAFETY: the descriptor is ours alone and is not used again.
        unsafe { libc::close(file.into_raw_fd()) == 0 }
    }
}

#[cfg(windows)]
mod platform {
    use std::fs::File;
    use std::io::Write;
    use std::os::windows::io::{FromRawHandle, IntoRawHandle, OwnedHandle};

    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT,
        FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_DIRECTORY, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HANDLE, INVALID_HANDLE_VALUE,
        NTSTATUS, OBJ_CASE_INSENSITIVE, STATUS_FILE_IS_A_DIRECTORY, STATUS_NOT_A_DIRECTORY,
        STATUS_OBJECT_NAME_COLLISION, UNICODE_STRING,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FILE_TRAVERSE, GetFileInformationByHandle, OPEN_EXISTING, SYNCHRONIZE,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    use super::*;
    use crate::windows::{create_file, raw, wide};

    const DIRECTORY_ACCESS: u32 = FILE_LIST_DIRECTORY
        | FILE_ADD_FILE
        | FILE_ADD_SUBDIRECTORY
        | FILE_TRAVERSE
        | FILE_READ_ATTRIBUTES
        | SYNCHRONIZE;
    /// Shared for reading and writing, never for delete: what is held cannot be renamed away.
    const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;

    pub(super) fn create(
        anchor: &str,
        identity: &str,
        names: &[&str],
        file: &str,
        content: &[u8],
        made: &mut bool,
    ) -> Result<OwnedFsNativeResult, OwnedFsNativeResult> {
        // A drive path is opened in its \\?\ form, so a long one is not cut at MAX_PATH.
        let drive = matches!(anchor.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic());
        let named = if drive {
            format!(r"\\?\{anchor}")
        } else {
            anchor.to_owned()
        };
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        let anchor =
            create_file(&wide(&named), DIRECTORY_ACCESS, SHARE, OPEN_EXISTING, flags).map_err(|error| match error {
                ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_DIRECTORY => NotDispatched(DIRECTORY_CHANGED),
                _ => NoEffect(DIRECTORY_NOT_OPENED),
            })?;
        if !is_directory(&anchor, identity) {
            return Err(NotDispatched(DIRECTORY_CHANGED));
        }
        // Every directory stays open until the end, so none of them can be renamed away meanwhile.
        let mut held = Vec::new();
        let mut dir = anchor;
        for name in names {
            let next = create_under(&dir, name, true).map_err(|status| match name_taken(status) {
                true => NotDispatched(DIRECTORY_APPEARED),
                false => NoEffect(DIRECTORY_NOT_MADE),
            })?;
            // The handle is the very directory just made: the next level is bound to it outright.
            *made = true;
            held.push(std::mem::replace(&mut dir, next));
        }
        let created = create_under(&dir, file, false).map_err(|status| match name_taken(status) {
            true => NotDispatched(FILE_APPEARED),
            false => NoEffect(FILE_NOT_CREATED),
        })?;
        let mut created = File::from(created);
        if created.write_all(content).is_ok() && close(created) {
            Ok(Created)
        } else {
            Err(EffectUnknown(WRITE_STOPPED))
        }
    }

    /// Whether the handle is a directory, not a link or a junction, with this `dev:ino` as libuv reports
    /// it: the volume serial number and the file index.
    fn is_directory(handle: &OwnedHandle, identity: &str) -> bool {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is open, and `info` is a live value of the type the call fills in.
        if unsafe { GetFileInformationByHandle(raw(handle), &mut info) } == 0 {
            return false;
        }
        let index = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
        index != 0
            && info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0
            && info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && format!("{}:{index}", info.dwVolumeSerialNumber) == identity
    }

    /// Something is already at the name: a file, a directory, or a link or junction (never followed).
    fn name_taken(status: NTSTATUS) -> bool {
        matches!(
            status,
            STATUS_OBJECT_NAME_COLLISION | STATUS_FILE_IS_A_DIRECTORY | STATUS_NOT_A_DIRECTORY
        )
    }

    /// Make `name` (one component) under the held `root`: a directory, or the file.
    fn create_under(root: &OwnedHandle, name: &str, directory: bool) -> Result<OwnedHandle, NTSTATUS> {
        let mut units: Vec<u16> = name.encode_utf16().collect();
        // A name has at most 255 bytes of UTF-8 (`MAX_NAME_BYTES`), so this fits.
        let bytes = (units.len() * 2) as u16;
        let object_name = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: units.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: raw(root),
            ObjectName: &object_name,
            Attributes: OBJ_CASE_INSENSITIVE,
            ..Default::default()
        };
        let (access, kind) = if directory {
            (DIRECTORY_ACCESS, FILE_DIRECTORY_FILE)
        } else {
            (
                FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_NON_DIRECTORY_FILE,
            )
        };
        let mut handle: HANDLE = INVALID_HANDLE_VALUE;
        let mut io = IO_STATUS_BLOCK::default();
        // SAFETY: `attributes` points at `object_name`, which points at `units`; all of them, the open
        // `root` and the two values the call fills in outlive it. The pointers that may be null are.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                access,
                &attributes,
                &mut io,
                std::ptr::null(),
                FILE_ATTRIBUTE_NORMAL,
                SHARE,
                FILE_CREATE,
                FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT | kind,
                std::ptr::null(),
                0,
            )
        };
        if status < 0 {
            return Err(status);
        }
        // SAFETY: the call succeeded, so this is an open handle that nothing else owns.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    /// Whether the close reported nothing.
    fn close(file: File) -> bool {
        // SAFETY: the handle is ours alone and is not used again.
        unsafe { CloseHandle(file.into_raw_handle()) != 0 }
    }
}

#[cfg(test)]
mod tests {
    //! From `packages/agents/test/owned-fs-native-1034.test.ts`, "the native addon itself".

    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::fs::{LinkKind, sync};

    struct Dir(tempfile::TempDir);

    impl Dir {
        fn new() -> Self {
            Dir(tempfile::Builder::new()
                .prefix("orrery-owned-native-")
                .tempdir()
                .unwrap())
        }

        fn path(&self) -> String {
            sync::realpath_native(self.0.path()).unwrap()
        }

        fn at(&self, name: &str) -> String {
            crate::path::join(&[&self.path(), name])
        }
    }

    fn id_of(path: &str) -> String {
        let stat = sync::stat(path).unwrap();
        format!("{}:{}", stat.dev, stat.ino)
    }

    fn names(path: impl AsRef<Path>) -> Vec<String> {
        sync::readdir(path).unwrap()
    }

    fn create(anchor: &str, identity: &str, names: &[&str], file: &str) -> OwnedFsNativeResult {
        super::create(anchor, identity, names, file, b"x").unwrap()
    }

    fn not_dispatched(result: OwnedFsNativeResult) -> bool {
        matches!(result, NotDispatched(_))
    }

    #[test]
    fn checks_the_anchor_by_the_identity_stat_reports_and_makes_the_directories_and_the_file() {
        let d = Dir::new();
        let anchor = d.path();
        assert_eq!(
            super::create(&anchor, &id_of(&anchor), &["x", "y"], "new.ts", b"new"),
            Ok(Created)
        );
        assert_eq!(fs::read_to_string(d.at("x/y/new.ts")).unwrap(), "new");
    }

    #[test]
    fn refuses_making_nothing_an_anchor_that_is_not_the_bound_directory() {
        let d = Dir::new();
        let under = d.at("under");
        fs::create_dir(&under).unwrap();
        let identity = id_of(&under);
        fs::rename(&under, d.at("moved")).unwrap();
        fs::create_dir(&under).unwrap();
        assert!(not_dispatched(create(&under, &identity, &["x"], "new")));
        assert!(names(&under).is_empty());
        assert!(names(d.at("moved")).is_empty());
    }

    #[test]
    fn refuses_making_nothing_there_or_where_it_leads_an_anchor_that_became_a_link_or_junction() {
        let d = Dir::new();
        let (under, elsewhere) = (d.at("under"), d.at("elsewhere"));
        fs::create_dir(&under).unwrap();
        fs::create_dir(&elsewhere).unwrap();
        let identity = id_of(&under);
        fs::remove_dir(&under).unwrap();
        sync::symlink(&elsewhere, &under, LinkKind::Junction).unwrap();
        assert!(not_dispatched(create(&under, &identity, &["x"], "new")));
        assert!(names(&elsewhere).is_empty());
    }

    #[test]
    fn refuses_as_not_dispatched_a_name_that_already_exists_and_leaves_it_alone() {
        let d = Dir::new();
        let anchor = d.path();
        fs::create_dir(d.at("x")).unwrap();
        fs::write(d.at("f"), "theirs").unwrap();
        assert!(not_dispatched(create(&anchor, &id_of(&anchor), &["x"], "new")));
        assert!(names(d.at("x")).is_empty());
        assert!(not_dispatched(create(&anchor, &id_of(&anchor), &[], "f")));
        assert_eq!(fs::read_to_string(d.at("f")).unwrap(), "theirs");
    }

    #[test]
    fn follows_no_link_already_at_the_files_name() {
        let d = Dir::new();
        let (anchor, elsewhere) = (d.path(), d.at("elsewhere"));
        fs::create_dir(&elsewhere).unwrap();
        if cfg!(windows) {
            sync::symlink(&elsewhere, d.at("f"), LinkKind::Junction).unwrap();
        } else {
            sync::symlink(d.at("elsewhere/target"), d.at("f"), LinkKind::File).unwrap();
        }
        assert!(not_dispatched(create(&anchor, &id_of(&anchor), &[], "f")));
        assert!(names(&elsewhere).is_empty());
    }

    #[test]
    fn refuses_arguments_outside_its_contract_before_doing_anything() {
        let d = Dir::new();
        let anchor = d.path();
        let id = id_of(&anchor);
        let long = "n".repeat(MAX_NAME_BYTES + 1);
        for (names, file) in [
            (&["a/b"][..], "new"),
            (&[], "a/b"),
            (&[""], "new"),
            (&["."], "new"),
            (&[".."], "new"),
            (&["a\0b"], "new"),
            (&[&long], "new"),
            (&[], &long),
        ] {
            assert_eq!(super::create(&anchor, &id, names, file, b"x"), Err(InvalidArguments));
        }
        assert_eq!(super::create(&anchor, "", &["x"], "new", b"x"), Err(InvalidArguments));
        assert!(names(&anchor).is_empty());
    }
}
