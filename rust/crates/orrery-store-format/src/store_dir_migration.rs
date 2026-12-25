//! Moving a workspace's store from its name before the rename to Orrery (0.9) to its name since,
//! [`STORE_DIR_NAME`].
//!
//! A workspace whose store is still under the old name is moved once, atomically, under the store's
//! format lock and with no writer registered (the same terms as a metadata switch, `store_writers` in
//! orrery-store). A pointer stays at the old name for one release: a symlink on POSIX, so an older
//! binary still finds the store, and a small marker file on Windows, where a symlink needs a
//! privilege, so an older binary fails to open it rather than starting an empty store.
//!
//! Any failure leaves the old directory exactly as it was, and the store is opened there.

use std::io::Write as _;
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, finish, json, node_path};
use orrery_js::json as js;
use orrery_store::{STORE_SWITCH_FILE, active_store_switch, begin_store_switch, live_store_writers};
use orrery_sys::file_lock::{FileLockOptions, HeldLock, with_file_lock};
use orrery_sys::fs::{LinkKind, RmOptions, WriteOptions, sync};
use orrery_sys::{SysResult, process};

use crate::store_format_lock::STORE_FORMAT_LOCK;

/// The store directory's default name, beside the config file.
pub const STORE_DIR_NAME: &str = ".orrery";
/// Its name before the rename. Moved from, and pointed back to for one release; never created.
pub const LEGACY_STORE_DIR_NAME: &str = ".orca"; // rename-keep: the pre-rename store directory, moved once

/// What stays at the old name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreDirPointer {
    Symlink,
    Marker,
}

#[derive(Clone, Default)]
pub struct AdoptLegacyStoreDirOptions {
    /// The old directory. Default: [`LEGACY_STORE_DIR_NAME`] beside a store named [`STORE_DIR_NAME`].
    pub legacy_dir: Option<String>,
    /// Recorded in the switch announcement while the move runs.
    pub app_version: Option<String>,
    /// Default: a symlink, or a marker file on Windows.
    pub pointer: Option<StoreDirPointer>,
    /// Default: a line on standard error.
    pub warn: Option<Rc<dyn Fn(&str)>>,
}

fn exists(path: &str) -> SysResult<bool> {
    match sync::lstat(path) {
        Ok(_) => Ok(true),
        Err(error) if error.is("ENOENT") => Ok(false),
        Err(error) => Err(error),
    }
}

/// The directory to open for `store_dir`: `store_dir` itself, after moving the old directory there
/// when only the old one exists, or the old directory when that move could not be made. Only a store
/// under the default name is moved; a `store_dir` the config names otherwise is the user's.
pub async fn adopt_legacy_store_dir(store_dir: &str, options: AdoptLegacyStoreDirOptions) -> Result<String> {
    let store_dir = store_dir.to_owned();
    finish(async move { adopt(store_dir, options).await }).await
}

async fn adopt(store_dir: String, options: AdoptLegacyStoreDirOptions) -> Result<String> {
    let warn = |message: String| match &options.warn {
        Some(warn) => warn(&message),
        // A closed standard error must not stop the start.
        None => _ = writeln!(std::io::stderr(), "{message}"),
    };
    if options.legacy_dir.is_none() && node_path::basename(&store_dir) != STORE_DIR_NAME {
        return Ok(store_dir);
    }
    let legacy = options
        .legacy_dir
        .clone()
        .unwrap_or_else(|| node_path::join(&[node_path::dirname(&store_dir), LEGACY_STORE_DIR_NAME]));
    if legacy == store_dir || exists(&store_dir)? {
        return Ok(store_dir);
    }
    if !sync::lstat(&legacy).is_ok_and(|info| info.is_directory()) {
        return Ok(store_dir);
    }
    let lock = node_path::join(&[&legacy, STORE_FORMAT_LOCK]);
    let app_version = options.app_version.as_deref().unwrap_or("unknown");
    let moved = with_file_lock(&lock, &FileLockOptions::default(), async |held| {
        if exists(&store_dir)? {
            return Ok(()); // another process moved it while this one waited
        }
        let token = move_store(&legacy, &store_dir, &lock, app_version, held).await?;
        // Moved. End the announcement and release the lock at the new path; the lock's own release
        // then finds nothing at the old one.
        let moved_lock = node_path::join(&[&store_dir, STORE_FORMAT_LOCK]);
        let released = sync::rm(node_path::join(&[&store_dir, STORE_SWITCH_FILE]), RmOptions::force())
            .and_then(|()| sync::unlink(node_path::join(&[&moved_lock, &token])))
            .and_then(|()| sync::rmdir(&moved_lock));
        if let Err(error) = released {
            warn(format!(
                "warning: moved {legacy} to {store_dir}, but could not release its lock: {error}"
            ));
        }
        Ok(())
    })
    .await;
    if let Err(error) = moved {
        if exists(&store_dir)? {
            return Ok(store_dir);
        }
        warn(format!(
            "warning: could not move {legacy} to {store_dir} ({}); opening it where it is",
            error.message()
        ));
        return Ok(legacy);
    }
    if !exists(&store_dir)? {
        return Ok(legacy);
    }
    if exists(&legacy)? {
        return Ok(store_dir); // a pointer another process left, or a store an older binary began meanwhile
    }
    if let Err(error) = leave_pointer(&legacy, &store_dir, options.pointer) {
        warn(format!(
            "warning: moved {legacy} to {store_dir}, but could not leave a pointer: {error}"
        ));
    }
    warn(format!("moved the store {legacy} to {store_dir}"));
    Ok(store_dir)
}

/// Renames the store, with no writer in it, and answers with the name of this holder's token: the
/// lock directory moves with the store, and the old path stops resolving on Windows.
async fn move_store(legacy: &str, store_dir: &str, lock: &str, app_version: &str, held: &HeldLock) -> Result<String> {
    let mut tokens = sync::readdir(lock)?;
    let own = format!("owner.{}.", process::pid());
    let Some(token) = tokens
        .pop()
        .filter(|token| tokens.is_empty() && token.starts_with(&own))
    else {
        return Err(OrreryError::new(
            ErrorCode::StoreLockLost,
            format!("lock {lock} is not held by this process"),
        )
        .with_details(json!({ "path": lock })));
    };
    let refused = |message: String, reason: &str| {
        OrreryError::new(ErrorCode::StoreFormat, message).with_details(json!({ "reason": reason, "storeDir": legacy }))
    };
    if let Some(active) = active_store_switch(legacy) {
        let pid = js::stringify(&active.pid);
        return Err(refused(
            format!("{legacy} is being switched by process {pid} on {}", active.host),
            "SWITCHING",
        ));
    }
    let announcement = begin_store_switch(legacy, app_version)?;
    let renamed = async {
        let writers = live_store_writers(legacy)?;
        if !writers.is_empty() {
            let message = format!("{legacy} is open in {} other process(es)", writers.len());
            return Err(refused(message, "BUSY"));
        }
        held.still_held().await?;
        Ok(sync::rename(legacy, store_dir)?)
    }
    .await;
    if let Err(error) = renamed {
        announcement.end()?;
        return Err(error);
    }
    Ok(token)
}

fn leave_pointer(legacy: &str, store_dir: &str, pointer: Option<StoreDirPointer>) -> SysResult<()> {
    let default = if cfg!(windows) {
        StoreDirPointer::Marker
    } else {
        StoreDirPointer::Symlink
    };
    match pointer.unwrap_or(default) {
        StoreDirPointer::Symlink => {
            let target = node_path::relative(node_path::dirname(legacy), store_dir);
            sync::symlink(target, legacy, LinkKind::Dir)
        }
        StoreDirPointer::Marker => {
            // rename-keep: names the product as it was
            let text = format!(
                "This store moved to {store_dir} when ORCA was renamed Orrery (0.9). Delete this file once nothing older runs here.\n"
            );
            sync::write_file_with(legacy, text, WriteOptions::new_file(0o666))
        }
    }
}
