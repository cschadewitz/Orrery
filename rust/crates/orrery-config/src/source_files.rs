//! Reading and replacing the files that authoring owns: workflows, templates, drafts and layouts.

use orrery_base::Result;
use orrery_js::string::to_utf8;
use orrery_sys::crypto::random_uuid;
use orrery_sys::fs::{self, WriteOptions};

use crate::refusals::invalid;

/// The most text one source may have: in UTF-16 units when it is written, in bytes when it is read.
pub(crate) const MAX_TEXT: usize = 262_144;

/// Writes a file whole, so that a reader sees the old text or the new. With `create` the file must
/// not be there: one that is there is never replaced, and the error is `EEXIST`.
pub(crate) async fn atomic_source(path: &str, text: &str, create: bool) -> Result<()> {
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
        fs::write_file_with(&temp, to_utf8(text).into_owned(), WriteOptions::new_file(mode)).await?;
        if create {
            fs::link(&temp, path).await
        } else {
            fs::rename(&temp, path).await
        }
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

/// The names in a folder, or none when there is no folder.
pub(crate) async fn names_in(folder: &str) -> Result<Vec<String>> {
    match fs::readdir(folder).await {
        Err(error) if error.is("ENOENT") => Ok(Vec::new()),
        names => Ok(names?),
    }
}
