//! The errors Node's file system and process functions throw: [`orrery_base::node_error`].

pub use orrery_base::node_error::{NodeError, code_of, message_of, system_code};

pub type SysResult<T> = Result<T, NodeError>;

/// `error.code === code` on a result, for the many `catch` blocks that let one code pass.
pub trait SysResultExt<T> {
    /// Turns an error with this code into `Ok(None)` and leaves any other error.
    fn unless(self, code: &str) -> SysResult<Option<T>>;
}

impl<T> SysResultExt<T> for SysResult<T> {
    fn unless(self, code: &str) -> SysResult<Option<T>> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.is(code) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// The table in `orrery_base` has the numbers written out, which differ between systems.
    #[test]
    fn the_numbers_are_the_systems() {
        macro_rules! check {
            ($($name:ident)*) => {
                $(
                    assert_eq!(system_code(libc::$name), stringify!($name));
                    assert_eq!(NodeError::of(stringify!($name), "x").errno_number(), -libc::$name);
                )*
            };
        }
        check! {
            E2BIG EACCES EADDRINUSE EADDRNOTAVAIL EAFNOSUPPORT EAGAIN EALREADY EBADF EBUSY ECANCELED
            ECONNABORTED ECONNREFUSED ECONNRESET EDESTADDRREQ EEXIST EFAULT EFBIG EHOSTDOWN EHOSTUNREACH
            EILSEQ EINTR EINVAL EIO EISCONN EISDIR ELOOP EMFILE EMLINK EMSGSIZE ENAMETOOLONG ENETDOWN
            ENETUNREACH ENFILE ENOBUFS ENODATA ENODEV ENOENT ENOEXEC ENOMEM ENOPROTOOPT ENOSPC ENOSYS
            ENOTCONN ENOTDIR ENOTEMPTY ENOTSOCK ENOTSUP ENOTTY ENXIO EOVERFLOW EPERM EPIPE EPROTO
            EPROTONOSUPPORT EPROTOTYPE ERANGE EROFS ESHUTDOWN ESOCKTNOSUPPORT ESPIPE ESRCH ETIMEDOUT
            ETXTBSY EXDEV
        }
        assert_eq!(system_code(0), "UNKNOWN");
        // Node's words for a full quota, which libuv has no name for.
        let full = NodeError::new(&std::io::Error::from_raw_os_error(libc::EDQUOT), "write");
        let code = format!("Unknown system error -{}", libc::EDQUOT);
        assert_eq!((full.code, full.errno_number()), (&*code, -libc::EDQUOT));
        assert_eq!(full.to_string(), format!("{code}: {code}, write"));
    }
}
