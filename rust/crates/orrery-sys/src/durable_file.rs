//! Durable file steps for store format carryover (#897): a crash may stop the sequence at any point, but
//! never leave a later step on disk without the earlier ones it depends on.
//!
//! POSIX: file data is fsynced before close, and a directory is fsynced after an entry in it is created or
//! renamed. Windows cannot open a directory for flushing from Node: [`sync_directory`] is a no-op there and
//! orders nothing, so format carryover, whose marker must not outlive its backup, writes the Windows backup
//! in place into a slot file that survived a Windows restart and flushes that file instead; the archive then
//! records the conversion across a lost marker (`backup_archive`, `store_format_carryover`, #910).

use std::path::Path;
use std::time::Duration;

use crate::error::SysResult;
use crate::fs::{self, OpenFlags};

pub async fn sync_directory(path: impl AsRef<Path>) -> SysResult<()> {
    if cfg!(windows) {
        return Ok(());
    }
    let handle = fs::open(path, OpenFlags::RDONLY | OpenFlags::DIRECTORY).await?;
    let synced = handle.sync().await;
    handle.close().await?;
    synced
}

/// What a file system says that cannot flush a folder, or a folder that this process may not read.
const NO_FOLDER_FLUSH: [&str; 7] = ["EINVAL", "ENOTSUP", "EOPNOTSUPP", "ENOSYS", "EISDIR", "EPERM", "EACCES"];

/// What came of flushing a folder, where a folder that cannot be flushed is no failure.
pub fn if_flushed(flushed: SysResult<()>) -> SysResult<()> {
    match flushed {
        Err(error) if NO_FOLDER_FLUSH.contains(&error.code) => Ok(()),
        flushed => flushed,
    }
}

/// Flush the folder that `file` was just renamed or linked into. Windows has no such thing.
pub async fn sync_folder_of(file: impl AsRef<Path>) -> SysResult<()> {
    let folder = match file.as_ref().parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    if_flushed(sync_directory(folder).await)
}

/// Flush an existing file's data and metadata.
pub async fn sync_file(path: impl AsRef<Path>) -> SysResult<()> {
    let flags = if cfg!(windows) { OpenFlags::R_PLUS } else { OpenFlags::R };
    let handle = fs::open(path, flags).await?;
    let synced = handle.sync().await;
    handle.close().await?;
    synced
}

/// Copy `source` into a NEW file at `target`, created exclusively by this process and flushed. No
/// copy-file primitive: the new file's security comes only from its creation in `target`'s private parent
/// (an owner-only mode here; on Windows, the parent's protected owner-only DACL, inherited by the kernel
/// when the file is created), never from anything copied from the source.
pub async fn create_copy(source: impl AsRef<Path>, target: impl AsRef<Path>) -> SysResult<()> {
    let input = fs::open(source, OpenFlags::R).await?;
    let copied = copy_from(&input, target.as_ref()).await;
    input.close().await?;
    copied
}

async fn copy_from(input: &fs::FileHandle, target: &Path) -> SysResult<()> {
    let output = fs::open_mode(target, OpenFlags::WX, 0o600).await?;
    let copied = async {
        loop {
            let bytes = input.read(1 << 16, None).await?;
            if bytes.is_empty() {
                break;
            }
            output.write_file(bytes).await?;
        }
        output.sync().await
    }
    .await;
    output.close().await?;
    copied
}

/// A new file holding `text`, created exclusively, flushed before it is closed.
pub async fn create_durable(path: impl AsRef<Path>, text: impl Into<Vec<u8>>) -> SysResult<()> {
    let handle = fs::open_mode(path, OpenFlags::WX, 0o600).await?;
    let written = async {
        handle.write_file(text).await?;
        handle.sync().await
    }
    .await;
    handle.close().await?;
    written
}

/// Errors Windows gives a rename while another handle has the source or the target open.
const SHARING_VIOLATIONS: [&str; 3] = ["EPERM", "EACCES", "EBUSY"];

/// The waits between attempts, about 1.3 seconds in all: an antivirus scan or a reader's open handle.
pub const REPLACE_RETRY_DELAYS_MS: [u64; 7] = [10, 20, 40, 80, 160, 320, 640];

/// Rename `from` over `to`, the last step of every write-then-rename publication. On Windows a rename fails
/// with EPERM, EACCES or EBUSY while any other handle has either file open: a reader of the target in
/// another request, or an antivirus scanner looking at the file just closed. That is a moment, not a
/// refusal, so the rename is tried again for a bounded time, as graceful-fs does (#1284). Elsewhere, and
/// for any other error, it fails at once.
pub async fn replace_file(from: impl AsRef<Path>, to: impl AsRef<Path>) -> SysResult<()> {
    let (from, to) = (from.as_ref(), to.as_ref());
    replace_with(cfg!(windows), &REPLACE_RETRY_DELAYS_MS, async || {
        fs::rename(from, to).await
    })
    .await
}

/// [`replace_file`] with the platform, the waits and the rename itself given, for the tests of other
/// crates that stand in for Windows.
pub async fn replace_with(
    windows: bool,
    delays_ms: &[u64],
    mut rename: impl AsyncFnMut() -> SysResult<()>,
) -> SysResult<()> {
    let mut delays = delays_ms.iter();
    loop {
        let Err(error) = rename().await else { return Ok(()) };
        if !windows || !SHARING_VIOLATIONS.contains(&error.code) {
            return Err(error);
        }
        let Some(delay) = delays.next() else { return Err(error) };
        tokio::time::sleep(Duration::from_millis(*delay)).await;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::error::NodeError;
    use crate::fs::faults;
    use crate::path::join;

    const QUICK: [u64; 3] = [0, 0, 0];

    /// Runs a replacement whose rename fails with `codes` in turn and then succeeds. Gives back the outcome
    /// and how often it was tried.
    async fn flaky(windows: bool, codes: &[&'static str]) -> (SysResult<()>, usize) {
        let attempts = Cell::new(0);
        let outcome = replace_with(windows, &QUICK, async || {
            let attempt = attempts.replace(attempts.get() + 1);
            codes
                .get(attempt)
                .map_or(Ok(()), |code| Err(NodeError::of(code, "rename")))
        })
        .await;
        (outcome, attempts.get())
    }

    #[tokio::test]
    async fn on_windows_a_rename_is_tried_again_through_a_sharing_violation() {
        let (outcome, attempts) = flaky(true, &["EPERM", "EACCES", "EBUSY"]).await;
        outcome.unwrap();
        assert_eq!(attempts, 4);
    }

    #[tokio::test]
    async fn gives_up_after_its_bounded_attempts_with_the_last_error() {
        let (outcome, attempts) = flaky(true, &["EACCES", "EPERM", "EPERM", "EBUSY", "EPERM"]).await;
        assert!(outcome.unwrap_err().is("EBUSY"));
        assert_eq!(attempts, QUICK.len() + 1);
    }

    #[tokio::test]
    async fn fails_at_once_off_windows_and_on_any_other_error() {
        for (windows, code) in [(false, "EPERM"), (true, "ENOENT")] {
            let (outcome, attempts) = flaky(windows, &[code]).await;
            assert!(outcome.unwrap_err().is(code));
            assert_eq!(attempts, 1);
        }
    }

    #[test]
    fn waits_about_a_second_and_a_half_at_most() {
        let total: u64 = REPLACE_RETRY_DELAYS_MS.iter().sum();
        assert!((1_000..2_000).contains(&total));
    }

    fn dir() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().into_owned();
        (dir, path)
    }

    #[tokio::test]
    async fn replaces_the_target_with_the_real_file_system() {
        let (_dir, at) = dir();
        let (target, next) = (join(&[&at, "a.json"]), join(&[&at, "a.tmp"]));
        fs::write_file(&target, "old").await.unwrap();
        fs::write_file(&next, "new").await.unwrap();
        replace_file(&next, &target).await.unwrap();
        assert_eq!(fs::read_text(&target).await.unwrap(), "new");
        assert!(!fs::exists(&next).await);
    }

    #[tokio::test]
    async fn a_new_file_is_flushed_before_it_is_closed_and_never_replaces_one() {
        let (_dir, at) = dir();
        let order = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let _noted = {
            let (order, at) = (order.clone(), at.clone());
            faults::on(move |call| {
                if call.path.starts_with(&at) && call.syscall != "fstat" {
                    order.lock().unwrap().push(call.syscall);
                }
                None
            })
        };
        let (first, second) = (join(&[&at, "first"]), join(&[&at, "second"]));
        create_durable(&first, "text").await.unwrap();
        assert_eq!(*order.lock().unwrap(), ["open", "write", "fsync", "close"]);
        order.lock().unwrap().clear();
        let long = "x".repeat((1 << 16) + 5);
        fs::write_file(&first, long.as_str()).await.unwrap();
        order.lock().unwrap().clear();
        create_copy(&first, &second).await.unwrap();
        assert_eq!(
            *order.lock().unwrap(),
            [
                "open", "open", "read", "write", "read", "write", "read", "fsync", "close", "close"
            ]
        );
        assert_eq!(fs::read_text(&second).await.unwrap(), long);
        #[cfg(unix)]
        assert_eq!(fs::stat(&second).await.unwrap().mode & 0o777, 0o600);
        assert!(create_copy(&first, &second).await.unwrap_err().is("EEXIST"));
        assert!(create_durable(&first, "").await.unwrap_err().is("EEXIST"));
        sync_file(&first).await.unwrap();
        sync_directory(&at).await.unwrap();
        #[cfg(unix)]
        assert!(sync_directory(&first).await.unwrap_err().is("ENOTDIR"));
    }

    #[tokio::test]
    async fn a_failed_flush_is_the_error_and_the_file_is_closed() {
        let (_dir, at) = dir();
        let path = join(&[&at, "a"]);
        let _full = {
            let path = path.clone();
            faults::on(move |call| {
                (call.syscall == "fsync" && call.path == path).then(|| NodeError::of("ENOSPC", "fsync"))
            })
        };
        let error = create_durable(&path, "text").await.unwrap_err();
        assert_eq!(error.to_string(), "ENOSPC: no space left on device, fsync");
    }
}
