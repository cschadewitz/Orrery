//! Hooks (#1935, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract"): the
//! fresh scratch directory a command hook runs in, never the workspace. One per run, made just
//! before the process starts and removed after it ends.
//!
//! `mkdtemp` makes it owner-only (0700) on POSIX, and this checks that it is. On Windows the mode
//! bits do not apply; the directory takes the ACL of its parent, the daemon's own temporary
//! directory, which is per user.

use orrery_base::{OrreryError, Result, node_path};
use orrery_sys::fs::{self, RmOptions};

const PREFIX: &str = "orrery-hook-";

/// A new, empty, owner-only directory under `root`.
pub async fn make_hook_scratch(root: &str) -> Result<String> {
    let dir = fs::mkdtemp(node_path::join(&[root, PREFIX])).await?;
    if !cfg!(windows) {
        let mode = fs::stat(&dir).await?.mode & 0o777;
        if mode != 0o700 {
            fs::rm(&dir, RmOptions::all()).await?;
            return Err(OrreryError::plain(format!(
                "a hook scratch directory was made with mode {mode:o}, not 700"
            )));
        }
    }
    Ok(dir)
}

/// Remove `dir` and everything in it; whether that succeeded.
pub async fn remove_hook_scratch(dir: &str) -> bool {
    // Windows may hold an ended process's working directory a moment longer.
    let max_retries = if cfg!(windows) { 10 } else { 0 };
    let options = RmOptions {
        max_retries,
        ..RmOptions::all()
    };
    fs::rm(dir, options).await.is_ok()
}
