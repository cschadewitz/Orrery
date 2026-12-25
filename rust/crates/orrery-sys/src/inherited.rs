//! What a small helper process of Orrery's does with the descriptors it was started with. Linux only:
//! the helpers are the first processes of containments that only Linux has.

use std::os::fd::{FromRawFd, RawFd};
use std::os::unix::net::UnixStream;

/// Take the socket this process was handed on descriptor `fd`, first making sure that no program it
/// starts gets that socket or any other descriptor it was handed. `None` when `fd` is not open, was not
/// handed to this process, is not a socket or would still pass to a program: then start nothing.
pub fn take_channel(fd: RawFd) -> Option<UnixStream> {
    // Whatever this process opened itself is marked close-on-exec, so an unmarked descriptor came with it.
    if fd <= 2 || close_on_exec(fd)? {
        return None;
    }
    // SAFETY: takes three integers. An error is seen just below, where the mark is read back.
    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    if !shown_close_on_exec(fd) {
        return None;
    }
    for name in std::fs::read_dir("/proc/self/fd").ok()?.flatten() {
        let other = name.file_name().to_str().and_then(|name| name.parse::<RawFd>().ok());
        if let Some(other) = other.filter(|other| *other > fd)
            && close_on_exec(other) == Some(false)
        {
            // SAFETY: an unmarked descriptor was inherited, and nothing in this process has taken it: the
            // standard library, Tokio and rustix mark every descriptor they own.
            unsafe { libc::close(other) };
        }
    }
    let mut kind: libc::c_int = 0;
    let mut length = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `kind` and `length` are writable and of the sizes that `getsockopt` is told.
    let socket = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_DOMAIN,
            (&raw mut kind).cast(),
            &mut length,
        )
    } == 0;
    if !socket || kind != libc::AF_UNIX {
        return None;
    }
    // SAFETY: `fd` is an open Unix socket. It was unmarked when this function began, so it was inherited and
    // had no owner here, and now that it is marked a second call returns `None`: this is its only owner.
    Some(unsafe { UnixStream::from_raw_fd(fd) })
}

/// Whether an open descriptor is closed at `exec`; `None` when it is not open.
fn close_on_exec(fd: RawFd) -> Option<bool> {
    // SAFETY: takes two integers.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    (flags >= 0).then_some(flags & libc::FD_CLOEXEC != 0)
}

/// The same in the kernel's own list, for the one descriptor that must never pass on.
fn shown_close_on_exec(fd: RawFd) -> bool {
    let shown = std::fs::read_to_string(format!("/proc/self/fdinfo/{fd}")).unwrap_or_default();
    shown
        .lines()
        .find_map(|line| line.strip_prefix("flags:"))
        .and_then(|flags| i32::from_str_radix(flags.trim(), 8).ok())
        .is_some_and(|flags| flags & libc::O_CLOEXEC != 0)
}
