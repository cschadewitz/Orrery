//! The errors Node's file system and process functions throw.
//!
//! The daemon decides on `error.code` in hundreds of places, and the message (`ENOENT: no such file or
//! directory, open '/path'`) reaches people through refusals and logs. [`NodeError`] keeps both the way
//! Node writes them, with libuv's names, messages and, on Windows, its reading of Win32 errors.

use std::fmt;
use std::io;

use orrery_base::OrreryError;

/// An error of a system call, as Node reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeError {
    /// `error.code`: `ENOENT`, or a Node code such as `ERR_FS_EISDIR`.
    pub code: &'static str,
    /// `error.syscall`: `open`, `lstat`, `scandir`.
    pub syscall: &'static str,
    /// `error.path`, as the caller gave it.
    pub path: Option<String>,
    /// `error.dest`, for calls that take two paths.
    pub dest: Option<String>,
    /// The whole message, when it is not the usual one.
    message: Option<String>,
}

pub type NodeResult<T> = Result<T, NodeError>;

impl NodeError {
    /// An error with a known code.
    pub fn new(code: &'static str, syscall: &'static str) -> Self {
        Self {
            code,
            syscall,
            path: None,
            dest: None,
            message: None,
        }
    }

    /// The error of a system call that failed.
    pub fn from_io(error: &io::Error, syscall: &'static str) -> Self {
        Self::new(code_of(error), syscall)
    }

    /// Any Node error that is not a plain system error: its code and its whole message.
    pub fn with_message(code: &'static str, syscall: &'static str, message: impl Into<String>) -> Self {
        Self {
            message: Some(message.into()),
            ..Self::new(code, syscall)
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
    pub fn errno(&self) -> i32 {
        CODES
            .iter()
            .find(|known| known.name == self.code)
            .map_or(UNKNOWN_ERRNO, |known| known.errno)
    }

    /// libuv's text for the code, without the call or the path.
    pub fn reason(&self) -> &'static str {
        message_of(self.code)
    }
}

impl fmt::Display for NodeError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(message) = &self.message {
            return out.write_str(message);
        }
        write!(out, "{}: {}, {}", self.code, self.reason(), self.syscall)?;
        if let Some(path) = &self.path {
            write!(out, " '{path}'")?;
        }
        if let Some(dest) = &self.dest {
            write!(out, " -> '{dest}'")?;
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

/// `(error as NodeJS.ErrnoException).code` on whatever was thrown.
pub trait ErrnoCode {
    /// The system error's code: `ENOENT`. `None` for an error of another kind.
    fn errno_code(&self) -> Option<&'static str>;

    /// `error.code === code`, for a system error's code.
    fn is_errno(&self, code: &str) -> bool {
        self.errno_code() == Some(code)
    }
}

impl ErrnoCode for OrreryError {
    fn errno_code(&self) -> Option<&'static str> {
        self.downcast_ref::<NodeError>().map(|error| error.code)
    }
}

/// `null`-safe `error.code === code` on a result, for the many `catch` blocks that let one code pass.
pub trait NodeResultExt<T> {
    /// Turns an error with this code into `Ok(None)` and leaves any other error.
    fn unless(self, code: &str) -> NodeResult<Option<T>>;
}

impl<T> NodeResultExt<T> for NodeResult<T> {
    fn unless(self, code: &str) -> NodeResult<Option<T>> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.is(code) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// libuv's name for an operating system error.
pub fn code_of(error: &io::Error) -> &'static str {
    match error.raw_os_error() {
        Some(raw) => system_code(raw),
        None => match error.kind() {
            io::ErrorKind::NotFound => "ENOENT",
            io::ErrorKind::AlreadyExists => "EEXIST",
            io::ErrorKind::PermissionDenied => "EACCES",
            // std refuses a path with a NUL byte in it this way. Node refuses it before the call.
            io::ErrorKind::InvalidInput => "EINVAL",
            io::ErrorKind::WriteZero => "EIO",
            io::ErrorKind::UnexpectedEof => "EOF",
            _ => "UNKNOWN",
        },
    }
}

/// libuv's message for one of its names.
pub fn message_of(code: &str) -> &'static str {
    CODES
        .iter()
        .find(|known| known.name == code)
        .map_or("unknown error", |known| known.message)
}

struct Code {
    name: &'static str,
    errno: i32,
    message: &'static str,
}

const UNKNOWN_ERRNO: i32 = -4094;

#[cfg(unix)]
macro_rules! codes {
    ($($name:ident $unix:ident $uv:literal $message:literal,)*) => {
        const CODES: &[Code] = &[
            $(Code { name: stringify!($name), errno: -libc::$unix, message: $message },)*
            Code { name: "ECHARSET", errno: -4080, message: "invalid Unicode character" },
            Code { name: "EFTYPE", errno: -4028, message: "inappropriate file type or format" },
            Code { name: "EOF", errno: -4095, message: "end of file" },
            Code { name: "UNKNOWN", errno: UNKNOWN_ERRNO, message: "unknown error" },
            #[cfg(target_os = "linux")]
            Code { name: "ENONET", errno: -libc::ENONET, message: "machine is not on the network" },
            #[cfg(target_os = "linux")]
            Code { name: "EREMOTEIO", errno: -libc::EREMOTEIO, message: "remote I/O error" },
            #[cfg(target_os = "linux")]
            Code { name: "EUNATCH", errno: -libc::EUNATCH, message: "protocol driver not attached" },
        ];
    };
}

#[cfg(windows)]
macro_rules! codes {
    ($($name:ident $unix:ident $uv:literal $message:literal,)*) => {
        const CODES: &[Code] = &[
            $(Code { name: stringify!($name), errno: $uv, message: $message },)*
            Code { name: "ECHARSET", errno: -4080, message: "invalid Unicode character" },
            Code { name: "EFTYPE", errno: -4028, message: "inappropriate file type or format" },
            Code { name: "EOF", errno: -4095, message: "end of file" },
            Code { name: "UNKNOWN", errno: UNKNOWN_ERRNO, message: "unknown error" },
        ];
    };
}

// libuv's names, the constant each has on Unix, the number it has on Windows, and the message. The list
// is what `util.getSystemErrorMap()` answers, without the name lookup errors.
codes! {
    E2BIG E2BIG -4093 "argument list too long",
    EACCES EACCES -4092 "permission denied",
    EADDRINUSE EADDRINUSE -4091 "address already in use",
    EADDRNOTAVAIL EADDRNOTAVAIL -4090 "address not available",
    EAFNOSUPPORT EAFNOSUPPORT -4089 "address family not supported",
    EAGAIN EAGAIN -4088 "resource temporarily unavailable",
    EALREADY EALREADY -4084 "connection already in progress",
    EBADF EBADF -4083 "bad file descriptor",
    EBUSY EBUSY -4082 "resource busy or locked",
    ECANCELED ECANCELED -4081 "operation canceled",
    ECONNABORTED ECONNABORTED -4079 "software caused connection abort",
    ECONNREFUSED ECONNREFUSED -4078 "connection refused",
    ECONNRESET ECONNRESET -4077 "connection reset by peer",
    EDESTADDRREQ EDESTADDRREQ -4076 "destination address required",
    EEXIST EEXIST -4075 "file already exists",
    EFAULT EFAULT -4074 "bad address in system call argument",
    EFBIG EFBIG -4036 "file too large",
    EHOSTUNREACH EHOSTUNREACH -4073 "host is unreachable",
    EINTR EINTR -4072 "interrupted system call",
    EINVAL EINVAL -4071 "invalid argument",
    EIO EIO -4070 "i/o error",
    EISCONN EISCONN -4069 "socket is already connected",
    EISDIR EISDIR -4068 "illegal operation on a directory",
    ELOOP ELOOP -4067 "too many symbolic links encountered",
    EMFILE EMFILE -4066 "too many open files",
    EMSGSIZE EMSGSIZE -4065 "message too long",
    ENAMETOOLONG ENAMETOOLONG -4064 "name too long",
    ENETDOWN ENETDOWN -4063 "network is down",
    ENETUNREACH ENETUNREACH -4062 "network is unreachable",
    ENFILE ENFILE -4061 "file table overflow",
    ENOBUFS ENOBUFS -4060 "no buffer space available",
    ENODEV ENODEV -4059 "no such device",
    ENOENT ENOENT -4058 "no such file or directory",
    ENOMEM ENOMEM -4057 "not enough memory",
    ENOPROTOOPT ENOPROTOOPT -4035 "protocol not available",
    ENOSPC ENOSPC -4055 "no space left on device",
    ENOSYS ENOSYS -4054 "function not implemented",
    ENOTCONN ENOTCONN -4053 "socket is not connected",
    ENOTDIR ENOTDIR -4052 "not a directory",
    ENOTEMPTY ENOTEMPTY -4051 "directory not empty",
    ENOTSOCK ENOTSOCK -4050 "socket operation on non-socket",
    ENOTSUP ENOTSUP -4049 "operation not supported on socket",
    EOVERFLOW EOVERFLOW -4026 "value too large for defined data type",
    EPERM EPERM -4048 "operation not permitted",
    EPIPE EPIPE -4047 "broken pipe",
    EPROTO EPROTO -4046 "protocol error",
    EPROTONOSUPPORT EPROTONOSUPPORT -4045 "protocol not supported",
    EPROTOTYPE EPROTOTYPE -4044 "protocol wrong type for socket",
    ERANGE ERANGE -4034 "result too large",
    EROFS EROFS -4043 "read-only file system",
    ESHUTDOWN ESHUTDOWN -4042 "cannot send after transport endpoint shutdown",
    ESPIPE ESPIPE -4041 "invalid seek",
    ESRCH ESRCH -4040 "no such process",
    ETIMEDOUT ETIMEDOUT -4039 "connection timed out",
    ETXTBSY ETXTBSY -4038 "text file is busy",
    EXDEV EXDEV -4037 "cross-device link not permitted",
    ENXIO ENXIO -4033 "no such device or address",
    EMLINK EMLINK -4032 "too many links",
    EHOSTDOWN EHOSTDOWN -4031 "host is down",
    ENOTTY ENOTTY -4029 "inappropriate ioctl for device",
    EILSEQ EILSEQ -4027 "illegal byte sequence",
    ESOCKTNOSUPPORT ESOCKTNOSUPPORT -4025 "socket type not supported",
    ENODATA ENODATA -4024 "no data available",
    ENOEXEC ENOEXEC -4022 "exec format error",
}

#[cfg(unix)]
pub(crate) fn system_code(raw: i32) -> &'static str {
    CODES
        .iter()
        .find(|known| known.errno == -raw)
        .map_or("UNKNOWN", |known| known.name)
}

/// `uv_translate_sys_error` of libuv's `src/win/error.c`.
#[cfg(windows)]
pub(crate) fn system_code(raw: i32) -> &'static str {
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Networking::WinSock::*;
    let Ok(raw) = u32::try_from(raw) else { return "UNKNOWN" };
    // The socket errors come as signed numbers in the bindings and the others as unsigned ones.
    if let Ok(socket) = i32::try_from(raw) {
        match socket {
            WSAEACCES => return "EACCES",
            WSAEADDRINUSE => return "EADDRINUSE",
            WSAEADDRNOTAVAIL => return "EADDRNOTAVAIL",
            WSAEAFNOSUPPORT => return "EAFNOSUPPORT",
            WSAEWOULDBLOCK => return "EAGAIN",
            WSAEALREADY => return "EALREADY",
            WSAEINTR => return "ECANCELED",
            WSAECONNABORTED => return "ECONNABORTED",
            WSAECONNREFUSED => return "ECONNREFUSED",
            WSAECONNRESET => return "ECONNRESET",
            WSAEFAULT => return "EFAULT",
            WSAEHOSTUNREACH => return "EHOSTUNREACH",
            WSAEINVAL | WSAEPFNOSUPPORT => return "EINVAL",
            WSAEISCONN => return "EISCONN",
            WSAEMFILE => return "EMFILE",
            WSAEMSGSIZE => return "EMSGSIZE",
            WSAENETUNREACH => return "ENETUNREACH",
            WSAENOBUFS => return "ENOBUFS",
            WSAHOST_NOT_FOUND | WSANO_DATA => return "ENOENT",
            WSAENOTCONN => return "ENOTCONN",
            WSAENOTSOCK => return "ENOTSOCK",
            WSAESHUTDOWN => return "EPIPE",
            WSAEPROTONOSUPPORT => return "EPROTONOSUPPORT",
            WSAETIMEDOUT => return "ETIMEDOUT",
            WSAESOCKTNOSUPPORT => return "ESOCKTNOSUPPORT",
            _ => {}
        }
    }
    match raw {
        ERROR_ELEVATION_REQUIRED | ERROR_CANT_ACCESS_FILE => "EACCES",
        ERROR_ADDRESS_ALREADY_ASSOCIATED => "EADDRINUSE",
        ERROR_NO_DATA => "EAGAIN",
        ERROR_INVALID_FLAGS | ERROR_INVALID_HANDLE => "EBADF",
        ERROR_LOCK_VIOLATION | ERROR_PIPE_BUSY | ERROR_SHARING_VIOLATION => "EBUSY",
        ERROR_OPERATION_ABORTED => "ECANCELED",
        ERROR_NO_UNICODE_TRANSLATION => "ECHARSET",
        ERROR_CONNECTION_ABORTED => "ECONNABORTED",
        ERROR_CONNECTION_REFUSED => "ECONNREFUSED",
        ERROR_NETNAME_DELETED => "ECONNRESET",
        ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS => "EEXIST",
        ERROR_NOACCESS => "EFAULT",
        ERROR_HOST_UNREACHABLE => "EHOSTUNREACH",
        ERROR_INSUFFICIENT_BUFFER | ERROR_INVALID_DATA | ERROR_INVALID_PARAMETER | ERROR_SYMLINK_NOT_SUPPORTED => {
            "EINVAL"
        }
        ERROR_BEGINNING_OF_MEDIA
        | ERROR_BUS_RESET
        | ERROR_CRC
        | ERROR_DEVICE_DOOR_OPEN
        | ERROR_DEVICE_REQUIRES_CLEANING
        | ERROR_DISK_CORRUPT
        | ERROR_EOM_OVERFLOW
        | ERROR_FILEMARK_DETECTED
        | ERROR_GEN_FAILURE
        | ERROR_INVALID_BLOCK_LENGTH
        | ERROR_IO_DEVICE
        | ERROR_NO_DATA_DETECTED
        | ERROR_NO_SIGNAL_SENT
        | ERROR_OPEN_FAILED
        | ERROR_SETMARK_DETECTED
        | ERROR_SIGNAL_REFUSED => "EIO",
        ERROR_CANT_RESOLVE_FILENAME => "ELOOP",
        ERROR_TOO_MANY_OPEN_FILES => "EMFILE",
        ERROR_BUFFER_OVERFLOW | ERROR_FILENAME_EXCED_RANGE => "ENAMETOOLONG",
        ERROR_NETWORK_UNREACHABLE => "ENETUNREACH",
        ERROR_BAD_PATHNAME
        | ERROR_DIRECTORY
        | ERROR_ENVVAR_NOT_FOUND
        | ERROR_FILE_NOT_FOUND
        | ERROR_INVALID_NAME
        | ERROR_INVALID_DRIVE
        | ERROR_INVALID_REPARSE_DATA
        | ERROR_MOD_NOT_FOUND
        | ERROR_PATH_NOT_FOUND => "ENOENT",
        ERROR_NOT_ENOUGH_MEMORY | ERROR_OUTOFMEMORY => "ENOMEM",
        ERROR_CANNOT_MAKE | ERROR_DISK_FULL | ERROR_EA_TABLE_FULL | ERROR_END_OF_MEDIA | ERROR_HANDLE_DISK_FULL => {
            "ENOSPC"
        }
        ERROR_NOT_CONNECTED => "ENOTCONN",
        ERROR_DIR_NOT_EMPTY => "ENOTEMPTY",
        ERROR_NOT_SUPPORTED => "ENOTSUP",
        ERROR_BROKEN_PIPE => "EOF",
        ERROR_ACCESS_DENIED | ERROR_PRIVILEGE_NOT_HELD => "EPERM",
        ERROR_BAD_PIPE | ERROR_PIPE_NOT_CONNECTED => "EPIPE",
        ERROR_WRITE_PROTECT => "EROFS",
        ERROR_SEM_TIMEOUT => "ETIMEDOUT",
        ERROR_NOT_SAME_DEVICE => "EXDEV",
        ERROR_INVALID_FUNCTION => "EISDIR",
        ERROR_META_EXPANSION_TOO_LONG => "E2BIG",
        ERROR_BAD_EXE_FORMAT => "EFTYPE",
        _ => "UNKNOWN",
    }
}
