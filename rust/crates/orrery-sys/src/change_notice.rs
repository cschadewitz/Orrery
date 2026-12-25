//! `fs.watch` on one file: the kernel's word that the file changed. Linux only.

use std::io;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

/// A watch on one file. Read the file after making it: what changed before the watch gives no notice.
#[derive(Debug)]
pub struct ChangeNotice(AsyncFd<OwnedFd>);

impl ChangeNotice {
    pub fn on(file: impl AsRef<Path>) -> io::Result<Self> {
        let watch = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        let changes = WatchFlags::ATTRIB | WatchFlags::MODIFY | WatchFlags::DELETE_SELF | WatchFlags::MOVE_SELF;
        inotify::add_watch(&watch, file.as_ref(), changes)?;
        // SAFETY: the `AsyncFd` owns the descriptor, which stays open and the same one until it is dropped.
        let watch = unsafe { AsyncFd::register_with_interest(watch, Interest::READABLE) }?;
        Ok(ChangeNotice(watch))
    }

    /// Resolves once the file has changed since the watch was made, or since the last notice.
    pub async fn next(&self) -> io::Result<()> {
        loop {
            let mut ready = self.0.readable().await?;
            let mut buffer = [MaybeUninit::uninit(); 4096];
            // Every notice that is waiting is the same news.
            let read =
                ready.try_io(|watch| Ok(rustix::io::read(watch.get_ref(), &mut buffer).map(|(read, _)| read.len())?));
            match read {
                Ok(Ok(0)) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(result) => return result.map(|_| ()),
                Err(_would_block) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn a_change_after_the_watch_was_made_gives_a_notice() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("events");
        assert!(ChangeNotice::on(&file).is_err());
        std::fs::write(&file, "0").unwrap();
        let notice = ChangeNotice::on(&file).unwrap();
        let quiet = tokio::time::timeout(Duration::from_millis(20), notice.next()).await;
        assert!(quiet.is_err());
        std::fs::write(&file, "1").unwrap();
        std::fs::write(&file, "2").unwrap();
        notice.next().await.unwrap();
        let quiet = tokio::time::timeout(Duration::from_millis(20), notice.next()).await;
        assert!(quiet.is_err());
        std::fs::remove_file(&file).unwrap();
        notice.next().await.unwrap();
    }
}
