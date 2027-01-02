//! Hooks (#1934, experimental flag `hooks`; docs/hooks.md): pinned program copies. When a command
//! hook is trusted its program's bytes are copied to `<store>/hooks/pinned/<sha256 hex>` (on Windows
//! with the program's own extension, `pinned_program_extension`), and that copy is what runs, so a later change to the original (by anyone, an agent included) can
//! make the hook untrusted but can never change what runs.
//!
//! - **Reading the original** goes through one descriptor: the real path is opened (without
//!   following a final link on POSIX: it is already the real path), checked to be a regular
//!   file, read whole, and then the descriptor and the path are compared (device, inode, size,
//!   change and modification times) so that the bytes digested are the bytes of the file whose
//!   location was checked. A file that changed while it was read is refused, not retried.
//! - **Writing a copy** creates a new file exclusively in the private `pinned` directory, mode
//!   0700 on POSIX (the owner must be able to execute it), flushes it, renames it into place and
//!   flushes the directory. On Windows the directory is created through the privacy backend
//!   (the packaged first-run boundary: a protected DACL naming only this user and SYSTEM) and the
//!   file, which inherits it, is checked through it too. Without a backend Windows is refused.
//! - **Checking a copy** before it runs opens it the same way, checks it is a regular file only
//!   this user can open (mode and owner on POSIX, the backend on Windows) and digests it through
//!   the descriptor. Any difference is a damaged copy: the hook does not run.

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, json, node_path};
use orrery_core::hooks::{NODE_PLATFORM, hook_digest, is_hook_digest};
use orrery_js::regexp;
use orrery_sys::durable_file::{replace_file, sync_directory};
use orrery_sys::fs::{self, FileHandle, OpenFlags, Stat};
use orrery_sys::{SysResultExt as _, crypto, process};

use crate::files::Fingerprint;
use crate::private_copy::{EntryKind, PrivateCopyBackend};

/// The pinned copies' directory, under `<store>/hooks`.
pub const HOOK_PINNED_DIR: &str = "pinned";
/// The largest program trust copies. A hook program is a script, not a payload.
pub const HOOK_PROGRAM_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// How private files are made and checked on this platform.
#[derive(Clone)]
pub struct HookPrivacy {
    /// `process.platform`.
    pub platform: &'static str,
    /// Required on Windows; on POSIX the mode and owner checks apply, and a backend's as well.
    pub backend: Option<Rc<dyn PrivateCopyBackend>>,
}

impl Default for HookPrivacy {
    fn default() -> Self {
        HookPrivacy {
            platform: NODE_PLATFORM,
            backend: None,
        }
    }
}

impl HookPrivacy {
    fn windows(&self) -> bool {
        self.platform == "win32"
    }

    /// Whether the backend, when there is one, says that `path` is private to this user.
    async fn backend_says(&self, path: &str, kind: EntryKind) -> bool {
        match &self.backend {
            Some(backend) => backend.private_entry(path, kind).await.unwrap_or(false),
            None => true,
        }
    }
}

/// A program's bytes, read through one descriptor bound to the path that was checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookProgramBytes {
    pub bytes: Vec<u8>,
    pub digest: String,
}

fn refused(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, message).with_details(json!({}))
}

/// Open for reading without following a final link where the platform can say so.
fn read_flags(platform: &str) -> OpenFlags {
    if platform == "win32" {
        OpenFlags::RDONLY
    } else {
        OpenFlags::RDONLY | OpenFlags::NOFOLLOW
    }
}

/// Whether `info` is closed to everyone but this user, by mode and owner (POSIX only).
fn owner_only_mode(info: &Stat, platform: &str) -> bool {
    platform == "win32" || (info.mode & 0o077 == 0 && Some(info.uid) == process::getuid())
}

/// Read the program at `real_path` (a real path: links already resolved) whole, bound to that
/// path. Refuses a missing path, anything but a regular file, a file over
/// [`HOOK_PROGRAM_MAX_BYTES`], and a file that changed or moved while it was read.
pub async fn read_hook_program(real_path: &str, platform: &str) -> Result<HookProgramBytes> {
    let handle = fs::open(real_path, read_flags(platform))
        .await
        .map_err(|error| refused(format!("the hook program cannot be opened ({})", error.code)))?;
    let read = read_bound(&handle, real_path).await;
    handle.close().await?;
    read
}

async fn read_bound(handle: &FileHandle, real_path: &str) -> Result<HookProgramBytes> {
    let before = handle.stat().await?;
    if !before.is_file() {
        return Err(refused("the hook program is not a regular file"));
    }
    if before.size > HOOK_PROGRAM_MAX_BYTES {
        return Err(refused(format!(
            "the hook program is larger than {HOOK_PROGRAM_MAX_BYTES} bytes"
        )));
    }
    let bytes = handle.read_file().await?;
    let after = handle.stat().await?;
    let named = fs::lstat(real_path).await?;
    let whole = bytes.len() as u64 == after.size;
    let first = Fingerprint::from(&before);
    if first != Fingerprint::from(&after) || first != Fingerprint::from(&named) || !whole {
        return Err(refused(
            "the hook program changed while it was read; nothing was trusted",
        ));
    }
    let digest = hook_digest(&bytes);
    Ok(HookProgramBytes { bytes, digest })
}

/// The extension the pinned copy of the program at `real_path` keeps: on Windows its own, since Windows
/// starts a file (and `cmd`, PowerShell and Node read one) by it; elsewhere none.
pub fn pinned_program_extension(real_path: &str, platform: &str) -> String {
    if platform != "win32" {
        return String::new();
    }
    let extension = node_path::win32::extname(real_path).to_lowercase();
    if regexp!(r"^\.[a-z0-9]{1,16}$").test(&extension) {
        extension
    } else {
        String::new()
    }
}

/// The pinned copy's path for `digest` under `hooks_dir`, with `extension` (`pinned_program_extension`).
pub fn pinned_program_path(hooks_dir: &str, digest: &str, extension: &str) -> Result<String> {
    let hex = digest.strip_prefix("sha256:").filter(|_| is_hook_digest(digest));
    let hex = hex.ok_or_else(|| OrreryError::plain("a program digest is sha256:<64 lowercase hex digits>"))?;
    Ok(node_path::join(&[
        hooks_dir,
        HOOK_PINNED_DIR,
        &format!("{hex}{extension}"),
    ]))
}

/// Make `path` a directory only this user can open, or check the one there. An existing
/// directory is checked, never adopted by changing its mode or ACL.
pub async fn private_hook_directory(path: &str, privacy: &HookPrivacy) -> Result<()> {
    if privacy.windows() && privacy.backend.is_none() {
        return Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!("hook trust cannot keep {path} private on Windows without the native boundary, so it is refused"),
        ));
    }
    let info = match fs::lstat(path).await.unless("ENOENT")? {
        Some(info) => info,
        None => {
            let made = match &privacy.backend {
                Some(backend) => backend.mkdir(path).await,
                None => fs::mkdir_mode(path, 0o700).await.map_err(Into::into),
            };
            // Another writer may have made it first. It is checked as any other.
            made.or_else(|error| if error.is_errno("EEXIST") { Ok(()) } else { Err(error) })?;
            sync_directory(node_path::dirname(path)).await?;
            fs::lstat(path).await?
        }
    };
    let backend_says = privacy.backend_says(path, EntryKind::Dir).await;
    if info.is_directory() && owner_only_mode(&info, privacy.platform) && backend_says {
        return Ok(());
    }
    Err(OrreryError::new(
        ErrorCode::StoreWrite,
        format!("{path} must be a directory this user owns that no one else can open; hook trust refuses to use it"),
    ))
}

/// Whether the file at `path` is a regular file only this user can open whose bytes digest to
/// `digest`. Read through one descriptor; a missing file is `false`.
pub async fn pinned_program_intact(path: &str, digest: &str, privacy: &HookPrivacy) -> Result<bool> {
    if privacy.windows() && privacy.backend.is_none() {
        return Ok(false);
    }
    let Ok(handle) = fs::open(path, read_flags(privacy.platform)).await else {
        return Ok(false);
    };
    let intact = async {
        let info = handle.stat().await?;
        if !info.is_file() || !owner_only_mode(&info, privacy.platform) {
            return Ok(false);
        }
        if !privacy.backend_says(path, EntryKind::File).await {
            return Ok(false);
        }
        Ok(hook_digest(handle.read_file().await?) == digest)
    }
    .await;
    handle.close().await?;
    intact
}

/// Pin `program`, read from `real_path`, under `hooks_dir` and return the copy's path. An intact copy already there is
/// kept; a damaged one is replaced. `hooks_dir` must already be private.
pub async fn pin_hook_program(
    hooks_dir: &str,
    program: &HookProgramBytes,
    real_path: &str,
    privacy: &HookPrivacy,
) -> Result<String> {
    let pinned_dir = node_path::join(&[hooks_dir, HOOK_PINNED_DIR]);
    private_hook_directory(&pinned_dir, privacy).await?;
    let extension = pinned_program_extension(real_path, privacy.platform);
    let target = pinned_program_path(hooks_dir, &program.digest, &extension)?;
    if pinned_program_intact(&target, &program.digest, privacy).await? {
        return Ok(target);
    }
    let tmp = node_path::join(&[&pinned_dir, &format!(".{}.tmp", crypto::random_uuid())]);
    if let Err(error) = put_copy(&tmp, &target, &program.bytes).await {
        let _ = fs::unlink(&tmp).await;
        return Err(error);
    }
    sync_directory(&pinned_dir).await?;
    if !pinned_program_intact(&target, &program.digest, privacy).await? {
        return Err(OrreryError::new(
            ErrorCode::StoreWrite,
            "the pinned copy of the hook program could not be verified after writing it",
        ));
    }
    Ok(target)
}

async fn put_copy(tmp: &str, target: &str, bytes: &[u8]) -> Result<()> {
    let handle = fs::open_mode(tmp, OpenFlags::WX, 0o700).await?;
    let written = async {
        handle.write_file(bytes).await?;
        handle.sync().await
    }
    .await;
    handle.close().await?;
    written?;
    Ok(replace_file(tmp, target).await?)
}
