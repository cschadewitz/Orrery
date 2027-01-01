//! Which file on disk holds a stored body now (#2534), without reading it: for a reader that keeps a
//! body it has checked and must know whether the store still has that same file. `None` when there is
//! none. A file that was replaced, written to or touched has another identity, so the reader reads and
//! checks it again. It says nothing about whether the bytes are right: reading them does.

use orrery_base::Result;
use orrery_sys::SysResultExt as _;
use orrery_sys::fs;

pub async fn body_identity(file: &str) -> Result<Option<String>> {
    let found = fs::stat(file).await.unless("ENOENT")?;
    Ok(found.filter(fs::Stat::is_file).map(|found| {
        let fs::Stat {
            dev,
            ino,
            size,
            mtime_ns,
            ctime_ns,
            ..
        } = found;
        format!("{dev}:{ino}:{size}:{mtime_ns}:{ctime_ns}")
    }))
}
