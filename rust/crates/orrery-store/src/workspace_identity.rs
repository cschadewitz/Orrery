//! Owner-controlled identity metadata. Backups include this directory as a unit.

use orrery_base::{OrreryError, Result, finish, node_path};
use orrery_js::{regexp, string};
use orrery_sys::durable_file::{create_durable, replace_file, sync_directory};
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs::{self, RmOptions};
use orrery_sys::{crypto, process};

fn repair() -> OrreryError {
    OrreryError::plain(
        "Workspace identity metadata is damaged; restore a complete backup or explicitly repair it while the daemon is stopped (docs/daemon-connection.md, \"Backup, independent clone and repair\")",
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

/// What an interrupted initialization can leave: a directory or marker not yet renamed into place.
fn is_staged(name: &str) -> bool {
    regexp!(r"^\.workspace-identi(?:ty|fied)\.[0-9a-f-]{36}\.tmp$").test(name)
}

/// The identity directory is published whole, by one rename, and the marker after it (#2491). So an ended
/// first start leaves either nothing, which the next one starts over, or a complete identity without its
/// marker, which the next one keeps and marks. A marker without an identity therefore still means the ID was
/// lost (or an older release was ended while creating it), and is refused. Never remove the marker.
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
    let mut kept = None;
    if identified || exists {
        if !exists {
            return Err(repair());
        }
        let id = recorded(&file).await.ok().flatten().ok_or_else(repair)?;
        if identified {
            return Ok(id);
        }
        kept = Some(id);
    }
    // Under the lock, so whatever is still staged was left by an ended process.
    for name in fs::readdir(store_dir).await? {
        if is_staged(&name) {
            fs::rm(node_path::join(&[store_dir, &name]), RmOptions::all()).await?;
        }
    }
    let id = match kept {
        Some(id) => id,
        None => {
            let id = crypto::random_uuid();
            let staged = node_path::join(&[store_dir, &format!(".workspace-identity.{id}.tmp")]);
            fs::mkdir_mode(&staged, 0o700).await?;
            create_durable(node_path::join(&[&staged, "id"]), format!("{id}\n")).await?;
            sync_directory(&staged).await?;
            replace_file(&staged, &dir).await?;
            id
        }
    };
    sync_directory(store_dir).await?;
    let name = format!(".workspace-identified.{}.tmp", crypto::random_uuid());
    let staged = node_path::join(&[store_dir, &name]);
    create_durable(&staged, "1\n").await?;
    replace_file(&staged, &marker).await?;
    sync_directory(store_dir).await?;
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
