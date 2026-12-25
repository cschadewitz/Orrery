//! Handle-relative security primitives for NTFS: a path is opened one component at a time, each relative to
//! the checked handle of the one before, and only directories and files that nobody else can change pass. No
//! path fallback, no ACL repair. From `packages/app/native/diagnostics/storage-windows-common.h`.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_IF, FILE_OPEN_REPARSE_POINT,
    FILE_SYNCHRONOUS_IO_NONALERT, FILE_WRITE_THROUGH, NtCreateFile, RtlCreateServiceSid,
};
use windows_sys::Win32::Foundation::{
    HANDLE, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, STATUS_FILE_LOCK_CONFLICT, STATUS_OBJECT_NAME_COLLISION,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND, STATUS_SHARING_VIOLATION, UNICODE_STRING,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, AddAccessAllowedAceEx, CONTAINER_INHERIT_ACE,
    CreateWellKnownSid, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetKernelObjectSecurity, GetLengthSid,
    GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, GetTokenInformation, INHERIT_ONLY_ACE, InitializeAcl,
    InitializeSecurityDescriptor, IsValidAcl, IsValidSecurityDescriptor, IsValidSid, OBJECT_INHERIT_ACE,
    OWNER_SECURITY_INFORMATION, PSID, SE_DACL_PROTECTED, SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE,
    SetSecurityDescriptorControl, SetSecurityDescriptorDacl, SetSecurityDescriptorOwner, TOKEN_QUERY, TOKEN_USER,
    TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_WRITE_DATA, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    GetVolumeInformationByHandleW, READ_CONTROL, SYNCHRONIZE, VOLUME_NAME_GUID,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::SystemServices::{
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::acl_policy::untrusted_rights_refused;

pub const MAX_BYTES: u64 = 1_064_960;
const MAX_COMPONENTS: usize = 64;

/// Why a call was refused: `ENOENT`, `EEXIST`, `EBUSY`, and `EACCES` for everything else. No exception text,
/// path or NT status escapes.
pub type Refusal = &'static str;

/// The checked handles from the drive's root down to a directory. While they are open, none of them can be
/// renamed or deleted. They are closed from the last to the first.
#[derive(Debug)]
pub struct Chain(Vec<OwnedHandle>);

impl Drop for Chain {
    fn drop(&mut self) {
        while self.0.pop().is_some() {}
    }
}

impl Chain {
    pub fn handles(&self) -> impl Iterator<Item = HANDLE> {
        self.0.iter().map(|handle| handle.as_raw_handle())
    }

    /// The directory itself.
    pub fn last(&self) -> HANDLE {
        self.0
            .last()
            .map_or(std::ptr::null_mut(), |handle| handle.as_raw_handle())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    Open,
    Create,
    OpenOrCreate,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Directory,
    File,
    /// Either, and a reparse point on the way is not refused.
    Any,
}

/// Opens `name` relative to an open directory, or an NT path when there is no `parent`.
pub fn relative_open(
    parent: Option<HANDLE>,
    name: &[u16],
    access: u32,
    disposition: Disposition,
    kind: Kind,
    security: Option<&NewSecurity>,
    sharing: u32,
) -> Result<OwnedHandle, Refusal> {
    if name.is_empty() || name.len() > 1023 {
        return Err("EACCES");
    }
    let length = (name.len() * 2) as u16;
    let text = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: name.as_ptr().cast_mut(),
    };
    // The fixed drive-root bootstrap resolves the DOS device; every supplied component below it forbids
    // reparsing. The resolved volume root is checked.
    let no_reparse = if parent.is_some() && kind != Kind::Any {
        OBJ_DONT_REPARSE
    } else {
        0
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.unwrap_or(std::ptr::null_mut()),
        ObjectName: &text,
        Attributes: OBJ_CASE_INSENSITIVE | no_reparse,
        SecurityDescriptor: security.map_or(std::ptr::null(), |security| &security.descriptor),
        SecurityQualityOfService: std::ptr::null(),
    };
    let options = FILE_SYNCHRONOUS_IO_NONALERT
        | FILE_OPEN_REPARSE_POINT
        | match kind {
            Kind::Directory => FILE_DIRECTORY_FILE,
            Kind::File => FILE_NON_DIRECTORY_FILE,
            Kind::Any => 0,
        }
        | if access & FILE_WRITE_DATA != 0 {
            FILE_WRITE_THROUGH
        } else {
            0
        };
    let mut result = IO_STATUS_BLOCK::default();
    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: every pointer is to a live local or null where null is allowed. `name` is only read, and it and
    // the security descriptor outlive the call.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access | SYNCHRONIZE,
            &attributes,
            &mut result,
            std::ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            sharing,
            match disposition {
                Disposition::Open => FILE_OPEN,
                Disposition::Create => FILE_CREATE,
                Disposition::OpenOrCreate => FILE_OPEN_IF,
            },
            options,
            std::ptr::null(),
            0,
        )
    };
    if status < 0 {
        return Err(match status {
            STATUS_OBJECT_NAME_NOT_FOUND | STATUS_OBJECT_PATH_NOT_FOUND => "ENOENT",
            STATUS_OBJECT_NAME_COLLISION => "EEXIST",
            STATUS_SHARING_VIOLATION | STATUS_FILE_LOCK_CONFLICT => "EBUSY",
            _ => "EACCES",
        });
    }
    // SAFETY: the call succeeded, so this is an open handle that nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// Whether `part` is a plain name: one component, and not one that Windows reads as something else.
pub fn is_component(part: &str) -> bool {
    let length = part.encode_utf16().count();
    if length == 0 || length > 255 || part.ends_with(['.', ' ']) {
        return false;
    }
    if part
        .chars()
        .any(|letter| letter < ' ' || "\\/:*?\"<>|".contains(letter))
    {
        return false;
    }
    let stem = part.split('.').next().unwrap_or(part);
    if ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device))
    {
        return false;
    }
    let is_port = stem.len() == 4
        && stem
            .get(..3)
            .is_some_and(|start| start.eq_ignore_ascii_case("COM") || start.eq_ignore_ascii_case("LPT"))
        && matches!(stem.as_bytes().get(3), Some(b'1'..=b'9'));
    !is_port
}

/// The current user, the system, administrators and the installer service. Fixed buffers and an explicit
/// current token; the SIDs are inside them.
pub struct Identities {
    token: Box<[u64; 32]>,
    system: Sid,
    admin: Sid,
    installer: Sid,
}

type Sid = Box<[u32; SECURITY_MAX_SID_SIZE as usize / 4]>;

fn sid_of(sid: &Sid) -> PSID {
    sid.as_ptr().cast_mut().cast()
}

impl Identities {
    pub fn of_this_user() -> Option<Self> {
        let mut ids = Self {
            token: Box::new([0; 32]),
            system: Box::default(),
            admin: Box::default(),
            installer: Box::default(),
        };
        let mut token = std::ptr::null_mut();
        // SAFETY: `token` is a live local, and the process handle is a constant.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        // SAFETY: the call succeeded, so this is an open handle that nothing else owns.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut length = 0;
        // SAFETY: the buffer is live, aligned for TOKEN_USER, and has the length given.
        let read = unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                ids.token.as_mut_ptr().cast(),
                size_of_val(&*ids.token) as u32,
                &mut length,
            )
        };
        if read == 0 || !is_valid_sid(ids.user()) {
            return None;
        }
        // One fixed local Windows service principal; no account-name lookup or network.
        let service: Vec<u16> = "TrustedInstaller\0".encode_utf16().collect();
        let name = UNICODE_STRING {
            Length: (service.len() * 2 - 2) as u16,
            MaximumLength: (service.len() * 2) as u16,
            Buffer: service.as_ptr().cast_mut(),
        };
        let mut length = SECURITY_MAX_SID_SIZE;
        // SAFETY: the name is only read, and the SID's buffer is live and has the length given.
        let status = unsafe { RtlCreateServiceSid(&name, ids.installer.as_mut_ptr().cast(), &mut length) };
        if status < 0 || length > SECURITY_MAX_SID_SIZE || !is_valid_sid(sid_of(&ids.installer)) {
            return None;
        }
        for (kind, sid) in [
            (WinLocalSystemSid, &mut ids.system),
            (WinBuiltinAdministratorsSid, &mut ids.admin),
        ] {
            let mut length = SECURITY_MAX_SID_SIZE;
            // SAFETY: the SID's buffer is live and has the length given.
            let made = unsafe { CreateWellKnownSid(kind, std::ptr::null_mut(), sid.as_mut_ptr().cast(), &mut length) };
            if made == 0 {
                return None;
            }
        }
        Some(ids)
    }

    pub fn user(&self) -> PSID {
        // SAFETY: `GetTokenInformation` wrote a TOKEN_USER at the start of the buffer, which is large enough
        // and aligned for it. Zeros, before that, are a null SID.
        unsafe { (*self.token.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn trusts(&self, sid: PSID, private_object: bool) -> bool {
        is_valid_sid(sid)
            && (equal_sid(sid, self.user())
                || equal_sid(sid, sid_of(&self.system))
                || (!private_object
                    && (equal_sid(sid, sid_of(&self.admin)) || equal_sid(sid, sid_of(&self.installer)))))
    }
}

fn is_valid_sid(sid: PSID) -> bool {
    // SAFETY: callers give a pointer into a live buffer that holds at least the start of a SID, or null,
    // which the check refuses.
    !sid.is_null() && unsafe { IsValidSid(sid) } != 0
}

/// Both must be valid.
fn equal_sid(a: PSID, b: PSID) -> bool {
    // SAFETY: both are valid SIDs in live buffers.
    unsafe { EqualSid(a, b) != 0 }
}

/// What an ACL read showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// An ACL that could not be read, validated or understood, an untrusted owner, or a non-private private
    /// folder.
    Unknown,
    Safe,
    /// The only positively identified cause a person can act on: another account can change it.
    Writer,
}

/// The security descriptor of an open object, or nothing when it is too large or cannot be read.
fn security_of(object: HANDLE, what: u32) -> Option<Box<[u64; 1024]>> {
    let mut bytes = Box::new([0u64; 1024]);
    let size = size_of_val(&*bytes) as u32;
    let mut required = 0;
    // SAFETY: the buffer is live, aligned for a security descriptor, and has the length given.
    let read = unsafe { GetKernelObjectSecurity(object, what, bytes.as_mut_ptr().cast(), size, &mut required) };
    // SAFETY: as above. The check itself only reads inside the descriptor.
    let valid = read != 0 && required <= size && unsafe { IsValidSecurityDescriptor(bytes.as_mut_ptr().cast()) } != 0;
    valid.then_some(bytes)
}

fn owner_of(security: &mut [u64; 1024]) -> Option<PSID> {
    let (mut owner, mut defaulted) = (std::ptr::null_mut(), 0);
    // SAFETY: the descriptor was validated, and the answers go into live locals.
    let read = unsafe { GetSecurityDescriptorOwner(security.as_mut_ptr().cast(), &mut owner, &mut defaulted) };
    (read != 0 && is_valid_sid(owner)).then_some(owner)
}

/// Whether nobody but the user and the system can change an open object. Simple ACEs only: an unknown ACL
/// refuses.
pub fn safe_acl_at(object: HANDLE, private_object: bool, volume_root: bool) -> Verdict {
    acl_verdict(object, private_object, volume_root).unwrap_or(Verdict::Unknown)
}

fn acl_verdict(object: HANDLE, private_object: bool, volume_root: bool) -> Option<Verdict> {
    let ids = Identities::of_this_user()?;
    let mut security = security_of(object, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION)?;
    let owner = owner_of(&mut security)?;
    let (mut present, mut acl, mut defaulted) = (0, std::ptr::null_mut::<ACL>(), 0);
    // SAFETY: the descriptor was validated, and the answers go into live locals.
    let read =
        unsafe { GetSecurityDescriptorDacl(security.as_mut_ptr().cast(), &mut present, &mut acl, &mut defaulted) };
    // SAFETY: the ACL is inside the validated descriptor.
    if read == 0 || present == 0 || acl.is_null() || unsafe { IsValidAcl(acl) } == 0 {
        return None;
    }
    // SAFETY: a valid ACL starts with its header, and the descriptor's buffer is live.
    let count = unsafe { (*acl).AceCount };
    let owned = if private_object {
        equal_sid(owner, ids.user())
    } else {
        ids.trusts(owner, false)
    };
    if count > 128 || !owned {
        return None;
    }
    // Ancestor ownership can be TrustedInstaller; its effective DACL must still forbid untrusted mutation of
    // existing children and ancestry. New-child creation alone is OK. Every ACE is read before a writer is
    // reported, so an unreadable ACL is never labelled.
    let mut writer = false;
    for index in 0..u32::from(count) {
        let mut entry = std::ptr::null_mut();
        // SAFETY: the ACL is valid and `index` is below its count.
        if unsafe { GetAce(acl, index, &mut entry) } == 0 {
            return None;
        }
        // SAFETY: a valid ACL has a whole ACE header at each of its entries.
        let header = unsafe { entry.cast::<ACE_HEADER>().read_unaligned() };
        if usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>() {
            return None;
        }
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 || u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE {
            continue;
        }
        if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE {
            return None;
        }
        let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: the entry is as large as this structure, checked above. The SID starts at its last field.
        let (mask, sid) = unsafe {
            (
                (&raw const (*entry).Mask).read_unaligned(),
                (&raw mut (*entry).SidStart).cast(),
            )
        };
        // SAFETY: the SID was validated just before.
        let fits = |sid| {
            let start = size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>();
            start + unsafe { GetLengthSid(sid) } as usize <= usize::from(header.AceSize)
        };
        if !is_valid_sid(sid) || !fits(sid) {
            return None;
        }
        if ids.trusts(sid, private_object) {
            continue;
        }
        if private_object {
            return None;
        }
        writer |= untrusted_rights_refused(mask, volume_root);
    }
    Some(if writer { Verdict::Writer } else { Verdict::Safe })
}

pub fn safe_acl(object: HANDLE, private_object: bool) -> bool {
    safe_acl_at(object, private_object, false) == Verdict::Safe
}

/// Whose an open object is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// Any failed read.
    Unknown,
    This,
    /// Only when the owner was read and is a valid SID that is not the user.
    Other,
}

pub fn current_owner(object: HANDLE) -> Owner {
    let read = || {
        let ids = Identities::of_this_user()?;
        let mut security = security_of(object, OWNER_SECURITY_INFORMATION)?;
        let owner = owner_of(&mut security)?;
        Some(equal_sid(owner, ids.user()))
    };
    match read() {
        None => Owner::Unknown,
        Some(true) => Owner::This,
        Some(false) => Owner::Other,
    }
}

/// The security of a new object that only the user and the system may use, and its children after it.
pub struct NewSecurity {
    descriptor: SECURITY_DESCRIPTOR,
    // The descriptor points into these.
    _acl: Box<[u32; 64]>,
    _ids: Identities,
}

impl NewSecurity {
    pub fn private() -> Option<Self> {
        let ids = Identities::of_this_user()?;
        let mut acl = Box::new([0u32; 64]);
        let list: *mut ACL = acl.as_mut_ptr().cast();
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let target: *mut core::ffi::c_void = (&raw mut descriptor).cast();
        let inherited = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
        // SAFETY: the descriptor is a live local, the list has the length given and room for both entries,
        // and the SIDs are valid. The list and the SIDs are on the heap and are kept beside the descriptor,
        // so what it points to stays where it is for as long as it lives.
        let made = unsafe {
            InitializeSecurityDescriptor(target, SECURITY_DESCRIPTOR_REVISION) != 0
                && InitializeAcl(list, size_of_val(&*acl) as u32, ACL_REVISION) != 0
                && AddAccessAllowedAceEx(list, ACL_REVISION, inherited, FILE_ALL_ACCESS, ids.user()) != 0
                && AddAccessAllowedAceEx(list, ACL_REVISION, inherited, FILE_ALL_ACCESS, sid_of(&ids.system)) != 0
                && SetSecurityDescriptorOwner(target, ids.user(), 0) != 0
                && SetSecurityDescriptorDacl(target, 1, list, 0) != 0
                && SetSecurityDescriptorControl(target, SE_DACL_PROTECTED, SE_DACL_PROTECTED) != 0
        };
        made.then_some(Self {
            descriptor,
            _acl: acl,
            _ids: ids,
        })
    }
}

/// What a handle says about its object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub links: u32,
    pub kind: ObjectKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectKind {
    File,
    Directory,
    Reparse,
}

pub fn info(object: HANDLE) -> Option<Info> {
    let mut value = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `value` is a live local of the type the call fills in.
    if unsafe { GetFileInformationByHandle(object, &mut value) } == 0 {
        return None;
    }
    let size = (u64::from(value.nFileSizeHigh) << 32) | u64::from(value.nFileSizeLow);
    (size <= 9_007_199_254_740_991).then_some(Info {
        dev: u64::from(value.dwVolumeSerialNumber),
        ino: (u64::from(value.nFileIndexHigh) << 32) | u64::from(value.nFileIndexLow),
        size,
        links: value.nNumberOfLinks,
        kind: if value.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            ObjectKind::Reparse
        } else if value.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            ObjectKind::Directory
        } else {
            ObjectKind::File
        },
    })
}

/// An open regular file with one name that only the user and the system may use.
pub fn file_safe(file: HANDLE) -> Option<Info> {
    info(file).filter(|info| {
        info.kind == ObjectKind::File && info.links == 1 && info.size <= MAX_BYTES && safe_acl(file, true)
    })
}

/// Why [`directory`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    pub code: Refusal,
    /// Set when a component was refused because another account can change it, and not for another failure.
    pub writer: bool,
}

impl From<Refusal> for Refused {
    fn from(code: Refusal) -> Self {
        Self { code, writer: false }
    }
}

/// The path of an open object under its volume's GUID, `\\?\Volume{...}\dir`.
pub fn volume_path(object: HANDLE) -> Option<Vec<u16>> {
    let mut name = vec![0u16; 1024];
    // SAFETY: the pointer and the length are of the same live buffer.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            object,
            name.as_mut_ptr(),
            name.len() as u32,
            FILE_NAME_NORMALIZED | VOLUME_NAME_GUID,
        )
    } as usize;
    if length == 0 || length >= name.len() {
        return None;
    }
    name.truncate(length);
    let start: Vec<u16> = r"\\?\Volume{".encode_utf16().collect();
    name.starts_with(&start).then_some(name)
}

pub const DIRECTORY_ACCESS: u32 = FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL;
pub const DIRECTORY_SHARING: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;

/// Opens and checks every directory of an absolute path on an NTFS drive. With `create`, the last one is made
/// when it is missing; with `private_root`, the last one must be the user's alone.
pub fn directory(path: &str, create: bool, private_root: bool) -> Result<Chain, Refused> {
    let bytes = path.as_bytes();
    let rooted = matches!(bytes, [letter, b':', b'\\', _, ..] if letter.is_ascii_alphabetic());
    if !rooted || path.encode_utf16().count() > 1023 || path.contains('\0') {
        return Err("EACCES".into());
    }
    let drive: Vec<u16> = format!(r"\??\{}:\", char::from(bytes[0])).encode_utf16().collect();
    let first = relative_open(
        None,
        &drive,
        DIRECTORY_ACCESS,
        Disposition::Open,
        Kind::Directory,
        None,
        DIRECTORY_SHARING,
    )?;
    let volume = volume_path(first.as_raw_handle()).ok_or("EACCES")?;
    let end: Vec<u16> = "}\\".encode_utf16().collect();
    if volume.len() != 49 || volume[47..] != end || !is_ntfs(first.as_raw_handle()) {
        return Err("EACCES".into());
    }
    let mut chain = Chain(vec![first]);
    let parts: Vec<&str> = path[3..].split('\\').collect();
    for (index, part) in parts.iter().enumerate() {
        let last = index + 1 == parts.len();
        if !is_component(part) || chain.0.len() >= MAX_COMPONENTS {
            return Err("EACCES".into());
        }
        let security = if create && last {
            Some(NewSecurity::private().ok_or("EACCES")?)
        } else {
            None
        };
        let name: Vec<u16> = part.encode_utf16().collect();
        let open = |disposition, security| {
            relative_open(
                Some(chain.last()),
                &name,
                DIRECTORY_ACCESS,
                disposition,
                Kind::Directory,
                security,
                DIRECTORY_SHARING,
            )
        };
        let next = match open(Disposition::Open, None) {
            Err("ENOENT") if security.is_some() => open(Disposition::Create, security.as_ref())?,
            opened => opened?,
        };
        let handle = next.as_raw_handle();
        chain.0.push(next);
        if info(handle).is_none_or(|info| info.kind != ObjectKind::Directory) {
            return Err("EACCES".into());
        }
        let verdict = safe_acl_at(handle, private_root && last, false);
        if verdict != Verdict::Safe {
            return Err(Refused {
                code: "EACCES",
                writer: verdict == Verdict::Writer,
            });
        }
    }
    Ok(chain)
}

fn is_ntfs(root: HANDLE) -> bool {
    let mut name = [0u16; 32];
    // SAFETY: the file system's name goes into a live buffer of the length given, and the parts not wanted
    // may be null.
    let read = unsafe {
        GetVolumeInformationByHandleW(
            root,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    read != 0 && super::from_wide(&name) == "NTFS"
}
