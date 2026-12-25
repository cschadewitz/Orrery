//! Owner-controlled identity metadata. Backups include this directory as a unit.

use orrery_base::{OrreryError, Result, finish, node_path};
use orrery_js::string;
use orrery_sys::durable_file::replace_file;
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs::{self, WriteOptions};
use orrery_sys::{crypto, process};

fn repair() -> OrreryError {
    OrreryError::plain(
        "Workspace identity metadata is damaged; restore a complete backup or explicitly repair it while the daemon is stopped",
    )
}

/// Whether `path` is there, and the owner's own. Anything else there is damage.
async fn owner_path(path: &str, directory: bool) -> Result<bool> {
    let info = match fs::lstat(path).await {
        Ok(info) => info,
        Err(error) if error.is("ENOENT") => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let kind = if directory { info.is_directory() } else { info.is_file() };
    let private = cfg!(windows) || (info.mode & 0o077 == 0 && Some(info.uid) == process::getuid());
    if kind && private { Ok(true) } else { Err(repair()) }
}

/// The marker is published first: interrupted initialization fails closed. Losing the ID after
/// initialization is distinguishable from a first upgrade. Never remove the marker.
pub async fn workspace_identity(store_dir: &str) -> Result<String> {
    let store_dir = store_dir.to_owned();
    finish(async move {
        fs::mkdir_all(&store_dir).await?;
        let lock = node_path::join(&[&store_dir, ".workspace-identity.lock"]);
        with_file_lock(&lock, &FileLockOptions::default(), async |_| identity(&store_dir).await).await
    })
    .await
}

async fn identity(store_dir: &str) -> Result<String> {
    let dir = node_path::join(&[store_dir, "workspace-identity"]);
    let marker = node_path::join(&[store_dir, ".workspace-identified"]);
    let file = node_path::join(&[&dir, "id"]);
    let identified = owner_path(&marker, false).await?;
    let exists = owner_path(&dir, true).await?;
    if identified || exists {
        if !identified || !exists {
            return Err(repair());
        }
        return recorded(&file).await.ok().flatten().ok_or_else(repair);
    }
    fs::write_file_with(&marker, "1\n", WriteOptions::new_file(0o600)).await?;
    fs::mkdir_mode(&dir, 0o700).await?;
    let id = crypto::random_uuid();
    let tmp = node_path::join(&[&dir, &format!("{id}.tmp")]);
    fs::write_file_with(&tmp, format!("{id}\n"), WriteOptions::new_file(0o600)).await?;
    replace_file(&tmp, &file).await?;
    Ok(id)
}

async fn recorded(file: &str) -> Result<Option<String>> {
    if !owner_path(file, false).await? {
        return Ok(None);
    }
    let text = fs::read_text(file).await?;
    let id = string::trim(&text);
    Ok(crypto::is_uuid_v4(id).then(|| id.to_owned()))
}
