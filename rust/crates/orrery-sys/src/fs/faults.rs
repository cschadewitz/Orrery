//! Makes file calls fail or wait, for tests. Only with the `faults` feature.
//!
//! What the TypeScript tests do by replacing a function of `node:fs`:
//!
//! ```
//! use orrery_sys::fs::{faults, sync};
//! use orrery_sys::NodeError;
//!
//! let _guard = faults::on(|call| {
//!     (call.syscall == "rename" && call.path.ends_with("faults-doc.json")).then(|| NodeError::of("EPERM", "rename"))
//! });
//! assert!(sync::rename("faults-doc.json", "x").unwrap_err().is("EPERM"));
//! ```
//!
//! A hook runs before the real call, on the thread that makes it, so it may also block until the test lets it
//! go, or note the order of the calls. It sees the calls of every test in the program: look at the path.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use super::Stat;
use crate::error::{NodeError, SysResult};

/// A file call that is about to be made.
#[derive(Clone, Debug)]
pub struct Call<'a> {
    /// Node's name for it: `open`, `mkdir`, `rename`, `unlink`, `utime`, and for an open file `read`,
    /// `write`, `fsync`, `fstat`, `ftruncate`, `close`.
    pub syscall: &'static str,
    /// As it was given. For an open file, the path it was opened with.
    pub path: &'a str,
    /// Where a rename, link, symlink or copy goes.
    pub dest: Option<&'a str>,
}

type Hook = Arc<dyn Fn(&Call<'_>) -> Option<NodeError> + Send + Sync>;

static HOOKS: RwLock<Vec<Hook>> = RwLock::new(Vec::new());

/// Takes the hook away again when it is dropped.
#[must_use = "the hook goes when this does"]
pub struct Guard(Hook);

impl Drop for Guard {
    fn drop(&mut self) {
        HOOKS
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|hook| !Arc::ptr_eq(hook, &self.0));
    }
}

/// Asks `hook` before every file call. An error it answers is what the call gives, and the call is not made.
pub fn on(hook: impl Fn(&Call<'_>) -> Option<NodeError> + Send + Sync + 'static) -> Guard {
    let hook: Hook = Arc::new(hook);
    HOOKS.write().unwrap_or_else(PoisonError::into_inner).push(hook.clone());
    Guard(hook)
}

pub(super) fn check(syscall: &'static str, path: &Path, dest: Option<&Path>) -> SysResult<()> {
    // A copy, so that a hook may block, or make file calls of its own.
    let hooks = HOOKS.read().unwrap_or_else(PoisonError::into_inner).clone();
    if hooks.is_empty() {
        return Ok(());
    }
    let (path, dest) = (path.to_string_lossy(), dest.map(Path::to_string_lossy));
    let call = Call {
        syscall,
        path: &path,
        dest: dest.as_deref(),
    };
    match hooks.iter().find_map(|hook| hook(&call)) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

struct Times {
    path: PathBuf,
    mtime_ns: i128,
    ctime_ns: i128,
}

static FROZEN: RwLock<Vec<Arc<Times>>> = RwLock::new(Vec::new());

/// Lets the file's times go again when it is dropped.
#[must_use = "the times go on when this does"]
pub struct Frozen(Arc<Times>);

impl Drop for Frozen {
    fn drop(&mut self) {
        FROZEN
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|times| !Arc::ptr_eq(times, &self.0));
    }
}

/// From now on the file at `path` shows the times it has now, as on a file system whose clock has not ticked
/// yet. Setting them with `utimes` would not do: that itself changes the ctime.
pub fn freeze_times(path: &str) -> SysResult<Frozen> {
    let now = super::sync::lstat(path)?;
    let times = Arc::new(Times {
        path: path.into(),
        mtime_ns: now.mtime_ns,
        ctime_ns: now.ctime_ns,
    });
    FROZEN
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .push(times.clone());
    Ok(Frozen(times))
}

pub(super) fn with_frozen_times(path: &Path, mut stat: Stat) -> Stat {
    let frozen = FROZEN.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(times) = frozen.iter().find(|times| times.path == path) {
        stat.mtime_ns = times.mtime_ns;
        stat.ctime_ns = times.ctime_ns;
    }
    stat
}
