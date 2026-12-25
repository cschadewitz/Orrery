//! What Node's `fs`, `child_process` and `net` throw: `ENOENT: no such file or directory, open '/x'`.
//!
//! The text reaches people through events and refusals, and callers branch on `error.code`.
//! `std::io::Error` says "No such file or directory (os error 2)" and names no path.
//!
//! `orrery_sys` has Node's file calls, which answer with these errors already.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::sync::{Mutex, PoisonError};

use crate::error::{OrreryError, Result};

/// A failed system call, as Node reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeError {
    /// `error.code`, such as `ENOENT`.
    pub code: &'static str,
    /// `error.syscall`, such as `open`.
    pub syscall: String,
    /// `error.path`.
    pub path: Option<String>,
    /// `error.dest`, of a rename, link or copy.
    pub dest: Option<String>,
    /// The whole message, for the errors that Node words itself, such as `ERR_FS_EISDIR`.
    pub message: Option<String>,
}

impl NodeError {
    pub fn new(error: &io::Error, syscall: &str) -> Self {
        Self::of(code_of(error), syscall)
    }

    /// The error of a call whose code is known.
    pub fn of(code: &'static str, syscall: &str) -> Self {
        NodeError {
            code,
            syscall: syscall.to_owned(),
            path: None,
            dest: None,
            message: None,
        }
    }

    /// An error that Node words itself: its code and its whole message.
    pub fn with_message(code: &'static str, syscall: &str, message: impl Into<String>) -> Self {
        NodeError {
            message: Some(message.into()),
            ..Self::of(code, syscall)
        }
    }

    #[must_use]
    pub fn on(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    #[must_use]
    pub fn to(mut self, dest: impl Into<String>) -> Self {
        self.dest = Some(dest.into());
        self
    }

    /// `error.code === code`.
    pub fn is(&self, code: &str) -> bool {
        self.code == code
    }

    /// `error.errno`: libuv's number for the code on this platform.
    pub fn errno_number(&self) -> i32 {
        number_of(self.code)
    }
}

impl fmt::Display for NodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(message) = &self.message {
            return f.write_str(message);
        }
        write!(f, "{}: {}, {}", self.code, message_of(self.code), self.syscall)?;
        if let Some(path) = &self.path {
            write!(f, " '{path}'")?;
        }
        if let Some(dest) = &self.dest {
            write!(f, " -> '{dest}'")?;
        }
        Ok(())
    }
}

impl std::error::Error for NodeError {}

impl From<NodeError> for OrreryError {
    fn from(error: NodeError) -> Self {
        OrreryError::foreign(error)
    }
}

/// The `code` that Node gives the errors of one of its own libraries, attached to such an error:
/// `ERR_SQLITE_ERROR` for all of SQLite's.
#[derive(Clone, Copy, Debug)]
pub struct ThrownCode(pub &'static str);

impl OrreryError {
    /// `(error as NodeJS.ErrnoException).code`, when a system call or a library of Node's failed.
    pub fn errno(&self) -> Option<&'static str> {
        let library = || self.attached::<ThrownCode>().map(|ThrownCode(code)| *code);
        self.downcast_ref::<NodeError>()
            .map(|error| error.code)
            .or_else(library)
    }

    /// `(error as NodeJS.ErrnoException).code === code`.
    pub fn is_errno(&self, code: &str) -> bool {
        self.errno() == Some(code)
    }
}

/// Turns `std`'s errors into Node's. The system call is the one Node names, which is its libuv
/// name: `open` for `readFile` and `writeFile`, `mkdir`, `lstat`, `scandir` for `readdir`, `unlink`.
pub trait NodeResult<T> {
    fn node(self, syscall: &str, path: &str) -> Result<T>;
    /// For a call with two paths: `rename 'a' -> 'b'`.
    fn node_to(self, syscall: &str, path: &str, dest: &str) -> Result<T>;
    /// For a call on an open file: `EIO: i/o error, fsync`.
    fn node_call(self, syscall: &str) -> Result<T>;
}

impl<T> NodeResult<T> for io::Result<T> {
    fn node(self, syscall: &str, path: &str) -> Result<T> {
        self.map_err(|error| {
            OrreryError::foreign(NodeError {
                path: Some(path.to_owned()),
                ..NodeError::new(&error, syscall)
            })
        })
    }

    fn node_to(self, syscall: &str, path: &str, dest: &str) -> Result<T> {
        self.map_err(|error| {
            OrreryError::foreign(NodeError {
                path: Some(path.to_owned()),
                dest: Some(dest.to_owned()),
                ..NodeError::new(&error, syscall)
            })
        })
    }

    fn node_call(self, syscall: &str) -> Result<T> {
        self.map_err(|error| OrreryError::foreign(NodeError::new(&error, syscall)))
    }
}

/// What a Node stream reports for a failed `read` or `write`: `write EPIPE`.
pub fn stream_error(call: &str, error: &io::Error) -> OrreryError {
    // An error with a text of its own is not a system call's.
    if error.get_ref().is_some() {
        return OrreryError::plain(error.to_string());
    }
    let code = code_of(error);
    OrreryError::foreign(NodeError::with_message(code, call, format!("{call} {code}")))
}

/// `error.code`, such as `ENOENT`.
pub fn code_of(error: &io::Error) -> &'static str {
    if let Some(number) = error.raw_os_error() {
        return system_code(number);
    }
    // Errors the standard library makes itself, without a system call.
    match error.kind() {
        io::ErrorKind::NotFound => "ENOENT",
        io::ErrorKind::PermissionDenied => "EACCES",
        io::ErrorKind::AlreadyExists => "EEXIST",
        io::ErrorKind::InvalidInput => "EINVAL",
        io::ErrorKind::UnexpectedEof => "EOF",
        io::ErrorKind::BrokenPipe => "EPIPE",
        io::ErrorKind::ConnectionReset => "ECONNRESET",
        io::ErrorKind::TimedOut => "ETIMEDOUT",
        _ => "UNKNOWN",
    }
}

/// libuv's name for the system's own error number: `errno`, or on Windows what `GetLastError` said. For an
/// `errno` that libuv has no name for, such as that of a full quota, `Unknown system error -122`.
pub fn system_code(number: i32) -> &'static str {
    match CODES.iter().find(|(own, _)| *own == number) {
        Some((_, code)) => code,
        None if cfg!(windows) || number <= 0 => "UNKNOWN",
        None => unknown_code(number),
    }
}

const UNKNOWN_CODE: &str = "Unknown system error -";

/// Each text is made once and kept: there are no more of them than a system has error numbers.
fn unknown_code(number: i32) -> &'static str {
    static MADE: Mutex<BTreeMap<i32, &'static str>> = Mutex::new(BTreeMap::new());
    let mut made = MADE.lock().unwrap_or_else(PoisonError::into_inner);
    made.entry(number)
        .or_insert_with(|| Box::leak(format!("{UNKNOWN_CODE}{number}").into_boxed_str()))
}

fn unknown_number(code: &str) -> Option<i32> {
    code.strip_prefix(UNKNOWN_CODE)?.parse().ok()
}

/// libuv's number for one of its names, which is `errno` negated and, on Windows, a number of its own.
fn number_of(code: &str) -> i32 {
    let numbers = if cfg!(windows) { UV_NUMBERS } else { CODES };
    match numbers.iter().find(|(_, name)| *name == code) {
        Some((number, _)) => -number,
        None => match code {
            "ECHARSET" => -4080,
            "EFTYPE" => -4028,
            "EOF" => -4095,
            _ => unknown_number(code).map_or(-4094, |number| -number),
        },
    }
}

/// libuv's text for a code.
pub fn message_of(code: &str) -> &'static str {
    match code {
        "E2BIG" => "argument list too long",
        "EACCES" => "permission denied",
        "EADDRINUSE" => "address already in use",
        "EADDRNOTAVAIL" => "address not available",
        "EAFNOSUPPORT" => "address family not supported",
        "EAGAIN" => "resource temporarily unavailable",
        "EALREADY" => "connection already in progress",
        "EBADF" => "bad file descriptor",
        "EBUSY" => "resource busy or locked",
        "ECANCELED" => "operation canceled",
        "ECHARSET" => "invalid Unicode character",
        "ECONNABORTED" => "software caused connection abort",
        "ECONNREFUSED" => "connection refused",
        "ECONNRESET" => "connection reset by peer",
        "EDESTADDRREQ" => "destination address required",
        "EEXIST" => "file already exists",
        "EFAULT" => "bad address in system call argument",
        "EFBIG" => "file too large",
        "EFTYPE" => "inappropriate file type or format",
        "EHOSTDOWN" => "host is down",
        "EHOSTUNREACH" => "host is unreachable",
        "EILSEQ" => "illegal byte sequence",
        "EINTR" => "interrupted system call",
        "EINVAL" => "invalid argument",
        "EIO" => "i/o error",
        "EISCONN" => "socket is already connected",
        "EISDIR" => "illegal operation on a directory",
        "ELOOP" => "too many symbolic links encountered",
        "EMFILE" => "too many open files",
        "EMLINK" => "too many links",
        "EMSGSIZE" => "message too long",
        "ENAMETOOLONG" => "name too long",
        "ENETDOWN" => "network is down",
        "ENETUNREACH" => "network is unreachable",
        "ENFILE" => "file table overflow",
        "ENOBUFS" => "no buffer space available",
        "ENODATA" => "no data available",
        "ENODEV" => "no such device",
        "ENOENT" => "no such file or directory",
        "ENOEXEC" => "exec format error",
        "ENOMEM" => "not enough memory",
        "ENONET" => "machine is not on the network",
        "ENOPROTOOPT" => "protocol not available",
        "ENOSPC" => "no space left on device",
        "ENOSYS" => "function not implemented",
        "ENOTCONN" => "socket is not connected",
        "ENOTDIR" => "not a directory",
        "ENOTEMPTY" => "directory not empty",
        "ENOTSOCK" => "socket operation on non-socket",
        "ENOTSUP" => "operation not supported on socket",
        "ENOTTY" => "inappropriate ioctl for device",
        "ENXIO" => "no such device or address",
        "EOF" => "end of file",
        "EOVERFLOW" => "value too large for defined data type",
        "EPERM" => "operation not permitted",
        "EPIPE" => "broken pipe",
        "EPROTO" => "protocol error",
        "EPROTONOSUPPORT" => "protocol not supported",
        "EPROTOTYPE" => "protocol wrong type for socket",
        "ERANGE" => "result too large",
        "EREMOTEIO" => "remote I/O error",
        "EROFS" => "read-only file system",
        "ESHUTDOWN" => "cannot send after transport endpoint shutdown",
        "ESOCKTNOSUPPORT" => "socket type not supported",
        "ESPIPE" => "invalid seek",
        "ESRCH" => "no such process",
        "ETIMEDOUT" => "connection timed out",
        "ETXTBSY" => "text file is busy",
        "EUNATCH" => "protocol driver not attached",
        "EXDEV" => "cross-device link not permitted",
        _ => unknown_number(code).map_or("unknown error", unknown_code),
    }
}

#[cfg(target_os = "linux")]
#[rustfmt::skip]
const CODES: &[(i32, &str)] = &[
    (1, "EPERM"), (2, "ENOENT"), (3, "ESRCH"), (4, "EINTR"), (5, "EIO"), (6, "ENXIO"), (7, "E2BIG"),
    (8, "ENOEXEC"), (9, "EBADF"), (11, "EAGAIN"), (12, "ENOMEM"), (13, "EACCES"), (14, "EFAULT"),
    (16, "EBUSY"), (17, "EEXIST"), (18, "EXDEV"), (19, "ENODEV"), (20, "ENOTDIR"), (21, "EISDIR"),
    (22, "EINVAL"), (23, "ENFILE"), (24, "EMFILE"), (25, "ENOTTY"), (26, "ETXTBSY"), (27, "EFBIG"),
    (28, "ENOSPC"), (29, "ESPIPE"), (30, "EROFS"), (31, "EMLINK"), (32, "EPIPE"), (34, "ERANGE"),
    (36, "ENAMETOOLONG"), (38, "ENOSYS"), (39, "ENOTEMPTY"), (40, "ELOOP"), (49, "EUNATCH"),
    (61, "ENODATA"), (64, "ENONET"), (71, "EPROTO"), (75, "EOVERFLOW"), (84, "EILSEQ"),
    (88, "ENOTSOCK"), (89, "EDESTADDRREQ"), (90, "EMSGSIZE"), (91, "EPROTOTYPE"), (92, "ENOPROTOOPT"),
    (93, "EPROTONOSUPPORT"), (94, "ESOCKTNOSUPPORT"), (95, "ENOTSUP"), (97, "EAFNOSUPPORT"),
    (98, "EADDRINUSE"), (99, "EADDRNOTAVAIL"), (100, "ENETDOWN"), (101, "ENETUNREACH"),
    (103, "ECONNABORTED"), (104, "ECONNRESET"), (105, "ENOBUFS"), (106, "EISCONN"), (107, "ENOTCONN"),
    (108, "ESHUTDOWN"), (110, "ETIMEDOUT"), (111, "ECONNREFUSED"), (112, "EHOSTDOWN"),
    (113, "EHOSTUNREACH"), (114, "EALREADY"), (121, "EREMOTEIO"), (125, "ECANCELED"),
];

#[cfg(all(unix, not(target_os = "linux")))]
#[rustfmt::skip]
const CODES: &[(i32, &str)] = &[
    (1, "EPERM"), (2, "ENOENT"), (3, "ESRCH"), (4, "EINTR"), (5, "EIO"), (6, "ENXIO"), (7, "E2BIG"),
    (8, "ENOEXEC"), (9, "EBADF"), (12, "ENOMEM"), (13, "EACCES"), (14, "EFAULT"), (16, "EBUSY"),
    (17, "EEXIST"), (18, "EXDEV"), (19, "ENODEV"), (20, "ENOTDIR"), (21, "EISDIR"), (22, "EINVAL"),
    (23, "ENFILE"), (24, "EMFILE"), (25, "ENOTTY"), (26, "ETXTBSY"), (27, "EFBIG"), (28, "ENOSPC"),
    (29, "ESPIPE"), (30, "EROFS"), (31, "EMLINK"), (32, "EPIPE"), (34, "ERANGE"), (35, "EAGAIN"),
    (37, "EALREADY"), (38, "ENOTSOCK"), (39, "EDESTADDRREQ"), (40, "EMSGSIZE"), (41, "EPROTOTYPE"),
    (42, "ENOPROTOOPT"), (43, "EPROTONOSUPPORT"), (44, "ESOCKTNOSUPPORT"), (45, "ENOTSUP"),
    (47, "EAFNOSUPPORT"), (48, "EADDRINUSE"), (49, "EADDRNOTAVAIL"), (50, "ENETDOWN"),
    (51, "ENETUNREACH"), (53, "ECONNABORTED"), (54, "ECONNRESET"), (55, "ENOBUFS"), (56, "EISCONN"),
    (57, "ENOTCONN"), (58, "ESHUTDOWN"), (60, "ETIMEDOUT"), (61, "ECONNREFUSED"), (62, "ELOOP"),
    (63, "ENAMETOOLONG"), (64, "EHOSTDOWN"), (65, "EHOSTUNREACH"), (66, "ENOTEMPTY"), (78, "ENOSYS"),
    (79, "EFTYPE"), (84, "EOVERFLOW"), (89, "ECANCELED"), (92, "EILSEQ"), (96, "ENODATA"),
    (100, "EPROTO"),
];

/// libuv's `uv_translate_sys_error`.
#[cfg(windows)]
#[rustfmt::skip]
const CODES: &[(i32, &str)] = &[
    (1, "EISDIR"), (2, "ENOENT"), (3, "ENOENT"), (4, "EMFILE"), (5, "EPERM"), (6, "EBADF"),
    (8, "ENOMEM"), (13, "EINVAL"), (14, "ENOMEM"), (15, "ENOENT"), (17, "EXDEV"), (19, "EROFS"),
    (23, "EIO"), (31, "EIO"), (32, "EBUSY"), (33, "EBUSY"), (39, "ENOSPC"), (50, "ENOTSUP"),
    (64, "ECONNRESET"), (80, "EEXIST"), (82, "ENOSPC"), (87, "EINVAL"), (109, "EOF"), (110, "EIO"),
    (111, "ENAMETOOLONG"), (112, "ENOSPC"), (121, "ETIMEDOUT"), (122, "EINVAL"), (123, "ENOENT"),
    (126, "ENOENT"), (145, "ENOTEMPTY"), (156, "EIO"), (161, "ENOENT"), (183, "EEXIST"),
    (193, "EFTYPE"), (203, "ENOENT"), (205, "EIO"), (206, "ENAMETOOLONG"), (208, "E2BIG"),
    (230, "EPIPE"), (231, "EBUSY"), (232, "EAGAIN"), (233, "EPIPE"), (267, "ENOENT"), (277, "ENOSPC"),
    (740, "EACCES"), (995, "ECANCELED"), (998, "EFAULT"), (1004, "EBADF"), (1100, "ENOSPC"),
    (1101, "EIO"), (1102, "EIO"), (1103, "EIO"), (1104, "EIO"), (1106, "EIO"), (1111, "EIO"),
    (1113, "ECHARSET"), (1117, "EIO"), (1129, "EIO"), (1165, "EIO"), (1166, "EIO"),
    (1225, "ECONNREFUSED"), (1227, "EADDRINUSE"), (1231, "ENETUNREACH"), (1232, "EHOSTUNREACH"),
    (1236, "ECONNABORTED"), (1314, "EPERM"), (1393, "EIO"), (1464, "EINVAL"), (1920, "EACCES"),
    (1921, "ELOOP"), (2250, "ENOTCONN"), (4392, "ENOENT"), (10004, "ECANCELED"), (10013, "EACCES"),
    (10014, "EFAULT"), (10022, "EINVAL"), (10024, "EMFILE"), (10035, "EAGAIN"), (10037, "EALREADY"),
    (10038, "ENOTSOCK"), (10040, "EMSGSIZE"), (10043, "EPROTONOSUPPORT"), (10044, "ESOCKTNOSUPPORT"),
    (10046, "EINVAL"), (10047, "EAFNOSUPPORT"), (10048, "EADDRINUSE"), (10049, "EADDRNOTAVAIL"),
    (10051, "ENETUNREACH"), (10053, "ECONNABORTED"), (10054, "ECONNRESET"), (10055, "ENOBUFS"),
    (10056, "EISCONN"), (10057, "ENOTCONN"), (10058, "EPIPE"), (10060, "ETIMEDOUT"),
    (10061, "ECONNREFUSED"), (10065, "EHOSTUNREACH"), (11001, "ENOENT"), (11004, "ENOENT"),
];

/// The numbers of `uv/errno.h` for a system that has none of its own, negated.
#[cfg(windows)]
#[rustfmt::skip]
const UV_NUMBERS: &[(i32, &str)] = &[
    (4022, "ENOEXEC"), (4023, "EUNATCH"), (4024, "ENODATA"), (4025, "ESOCKTNOSUPPORT"),
    (4026, "EOVERFLOW"), (4027, "EILSEQ"), (4028, "EFTYPE"), (4029, "ENOTTY"), (4030, "EREMOTEIO"),
    (4031, "EHOSTDOWN"), (4032, "EMLINK"), (4033, "ENXIO"), (4034, "ERANGE"), (4035, "ENOPROTOOPT"),
    (4036, "EFBIG"), (4037, "EXDEV"), (4038, "ETXTBSY"), (4039, "ETIMEDOUT"), (4040, "ESRCH"),
    (4041, "ESPIPE"), (4042, "ESHUTDOWN"), (4043, "EROFS"), (4044, "EPROTOTYPE"),
    (4045, "EPROTONOSUPPORT"), (4046, "EPROTO"), (4047, "EPIPE"), (4048, "EPERM"), (4049, "ENOTSUP"),
    (4050, "ENOTSOCK"), (4051, "ENOTEMPTY"), (4052, "ENOTDIR"), (4053, "ENOTCONN"), (4054, "ENOSYS"),
    (4055, "ENOSPC"), (4056, "ENONET"), (4057, "ENOMEM"), (4058, "ENOENT"), (4059, "ENODEV"),
    (4060, "ENOBUFS"), (4061, "ENFILE"), (4062, "ENETUNREACH"), (4063, "ENETDOWN"),
    (4064, "ENAMETOOLONG"), (4065, "EMSGSIZE"), (4066, "EMFILE"), (4067, "ELOOP"), (4068, "EISDIR"),
    (4069, "EISCONN"), (4070, "EIO"), (4071, "EINVAL"), (4072, "EINTR"), (4073, "EHOSTUNREACH"),
    (4074, "EFAULT"), (4075, "EEXIST"), (4076, "EDESTADDRREQ"), (4077, "ECONNRESET"),
    (4078, "ECONNREFUSED"), (4079, "ECONNABORTED"), (4080, "ECHARSET"), (4081, "ECANCELED"),
    (4082, "EBUSY"), (4083, "EBADF"), (4084, "EALREADY"), (4088, "EAGAIN"), (4089, "EAFNOSUPPORT"),
    (4090, "EADDRNOTAVAIL"), (4091, "EADDRINUSE"), (4092, "EACCES"), (4093, "E2BIG"),
];
#[cfg(not(windows))]
const UV_NUMBERS: &[(i32, &str)] = &[];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_as_node_writes_it() {
        let missing = std::fs::read("/no/such/file")
            .node("open", "/no/such/file")
            .unwrap_err();
        assert_eq!(
            missing.message(),
            "ENOENT: no such file or directory, open '/no/such/file'"
        );
        assert_eq!(missing.errno(), Some("ENOENT"));
        let moved = std::fs::rename("/no/a", "/no/b")
            .node_to("rename", "/no/a", "/no/b")
            .unwrap_err();
        assert_eq!(
            moved.message(),
            "ENOENT: no such file or directory, rename '/no/a' -> '/no/b'"
        );
        let full = Err::<(), _>(io::Error::from_raw_os_error(28)).node_call("fsync");
        if cfg!(unix) {
            assert_eq!(full.unwrap_err().message(), "ENOSPC: no space left on device, fsync");
        }
        assert_eq!(OrreryError::plain("x").errno(), None);
    }

    #[test]
    fn every_code_has_its_text() {
        for (number, code) in CODES {
            assert_ne!(message_of(code), "unknown error", "{number} {code}");
        }
    }
}
