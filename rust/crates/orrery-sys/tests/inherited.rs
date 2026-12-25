//! In a process of its own, because it closes every descriptor that is not marked close-on-exec.
#![cfg(target_os = "linux")]

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, IntoRawFd, RawFd};
use std::os::unix::net::UnixStream;

use orrery_sys::inherited::take_channel;
use rustix::io::{FdFlags, fcntl_setfd};

/// Its number, as a program started without the mark would get it.
fn handed(descriptor: impl AsFd + IntoRawFd) -> RawFd {
    fcntl_setfd(&descriptor, FdFlags::empty()).unwrap();
    descriptor.into_raw_fd()
}

fn is_open(fd: RawFd) -> bool {
    std::fs::read_link(format!("/proc/self/fd/{fd}")).is_ok()
}

#[test]
fn takes_an_inherited_socket_once_and_closes_the_other_inherited_descriptors() {
    let (_ours, own) = UnixStream::pair().unwrap();
    assert!(take_channel(own.as_raw_fd()).is_none(), "one this process opened");
    assert!(take_channel(0).is_none() && take_channel(-1).is_none() && take_channel(100_000).is_none());
    let file = handed(File::open("/dev/null").unwrap());
    assert!(take_channel(file).is_none(), "not a socket");

    let (mut ours, theirs) = UnixStream::pair().unwrap();
    let theirs = handed(theirs);
    let other = handed(File::open("/dev/null").unwrap());
    let mine = File::open("/dev/null").unwrap();
    let mut channel = take_channel(theirs).unwrap();
    assert!(!is_open(other));
    assert!(is_open(mine.as_raw_fd()));
    assert!(take_channel(theirs).is_none());
    channel.write_all(b"x").unwrap();
    let mut said = [0];
    ours.read_exact(&mut said).unwrap();
    assert_eq!(&said, b"x");
}
