//! Reading and replacing the files that authoring owns: workflows, templates, drafts and layouts.

use orrery_base::{Result, node_path};
use orrery_js::string::to_utf8;
use orrery_sys::crypto::random_uuid;
use orrery_sys::durable_file::sync_folder_of;
use orrery_sys::fs::{self, OpenFlags};

use crate::refusals::invalid;

/// The most text one source may have: in UTF-16 units when it is written, in bytes when it is read.
pub(crate) const MAX_TEXT: usize = 262_144;

/// Writes a file whole, so that a reader sees the old text or the new. With `create` the file must
/// not be there: one that is there is never replaced, and the error is `EEXIST`. The text and then its
/// name are flushed, so what was saved is still there after a power cut.
pub async fn atomic_source(path: &str, text: &str, create: bool) -> Result<()> {
    let mode = if create {
        0o600
    } else {
        let stat = fs::lstat(path).await?;
        if !stat.is_file() || stat.is_symbolic_link() {
            return Err(invalid("Asset is no longer a regular file."));
        }
        stat.mode & 0o777
    };
    let temp = format!("{path}.{}.tmp", random_uuid());
    let written = async {
        let handle = fs::open_mode(&temp, OpenFlags::WX, mode).await?;
        let filled = async {
            handle.write_file(to_utf8(text).into_owned()).await?;
            handle.sync().await
        }
        .await;
        handle.close().await?;
        filled?;
        if create {
            fs::link(&temp, path).await?;
        } else {
            fs::rename(&temp, path).await?;
        }
        sync_folder_of(path).await
    }
    .await;
    let _ = fs::unlink(&temp).await;
    Ok(written?)
}

/// The text of a regular file of at most `max` bytes.
pub(crate) async fn read_bounded(path: &str, max: usize) -> Result<String> {
    let stat = fs::lstat(path).await?;
    if !stat.is_file() || stat.is_symbolic_link() || stat.size > max as u64 {
        return Err(invalid("Expected a bounded regular file."));
    }
    Ok(fs::read_text(path).await?)
}

/// Nothing, when there was nothing at the path. `ENOTDIR` is a file where a folder on the path should
/// be, so nothing is at the path either.
pub(crate) fn if_present<T>(found: Result<T>) -> Result<Option<T>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.is_errno("ENOENT") || error.is_errno("ENOTDIR") => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether anything is at `path`; a missing parent is nothing there. Only reads.
pub(crate) async fn present(path: &str) -> Result<bool> {
    let stat = fs::lstat(path).await.map_err(Into::into);
    Ok(if_present(stat)?.is_some())
}

/// A native path with `/` between its parts.
pub(crate) fn slashed(path: &str) -> String {
    path.replace(node_path::SEP, "/")
}

/// Whether a relative path stays below what it is relative to.
pub(crate) fn stays_inside(relative: &str) -> bool {
    relative != ".." && !relative.starts_with(&format!("..{}", node_path::SEP)) && !node_path::is_absolute(relative)
}

/// What [`writable`] refuses a path with.
pub(crate) struct Unwritable {
    pub outside: &'static str,
    pub linked: &'static str,
}

/// Refuses a path whose folder is not in the configuration directory, or is reached through a link.
pub(crate) async fn writable(base_dir: &str, path: &str, refusals: Unwritable) -> Result<()> {
    let base = fs::realpath(base_dir).await?;
    let folder = node_path::dirname(path);
    let parent = fs::realpath(folder).await?;
    if !stays_inside(&node_path::relative(&base, &parent)) {
        return Err(invalid(refusals.outside));
    }
    if parent != node_path::resolve(&[folder]) {
        return Err(invalid(refusals.linked));
    }
    Ok(())
}

/// The names in a folder, or none when there is no folder.
pub(crate) async fn names_in(folder: &str) -> Result<Vec<String>> {
    match fs::readdir(folder).await {
        Err(error) if error.is("ENOENT") => Ok(Vec::new()),
        names => Ok(names?),
    }
}
