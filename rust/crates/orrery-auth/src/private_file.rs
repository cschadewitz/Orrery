//! Files only the daemon's own user may read, and how one is told apart from its earlier contents.

use orrery_sys::durable_file::if_flushed;
use orrery_sys::error::SysResult;
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs::{OpenFlags, sync};
use std::fs::{self, File, Metadata, OpenOptions};
use std::path::{Path, PathBuf};

use orrery_base::{NodeResult, OrreryError, Result};

fn shown(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `mkdirSync(dir, { recursive: true, mode: 0o700 })`.
pub fn create_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).node("mkdir", &shown(dir))
}

/// `create_dir(dirname(file))`.
pub fn create_parent(file: &Path) -> Result<()> {
    match file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => create_dir(parent),
        _ => Ok(()),
    }
}

fn owner_only(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

/// `openSync(file, "a", 0o600)`.
pub fn open_append(file: &Path) -> Result<File> {
    owner_only(OpenOptions::new().append(true).create(true))
        .open(file)
        .node("open", &shown(file))
}

/// Creates the file if it is not there. One that is keeps what it holds, and is its owner's alone
/// from here on.
pub fn touch(file: &Path) -> Result<()> {
    open_append(file)?;
    restrict(file)
}

/// `chmodSync(file, 0o600)`. The mode a file is opened with is narrowed by the umask, never widened,
/// and one that was already there keeps its own.
fn restrict(file: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(file, fs::Permissions::from_mode(0o600)).node("chmod", &shown(file))?;
    }
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

/// `writeFileSync(file, text, { mode: 0o600 })`.
pub fn write(file: &Path, text: &str) -> Result<()> {
    use std::io::Write as _;
    let mut out = owner_only(OpenOptions::new().write(true).create(true).truncate(true))
        .open(file)
        .node("open", &shown(file))?;
    out.write_all(orrery_js::string::to_utf8(text).as_bytes())
        .node_call("write")
}

/// Write text to `file` atomically, readable by its owner alone. The text is on the disk before the file
/// gets its name, so a power cut leaves no empty file. The name itself may not be: see
/// [`write_private_file`].
pub fn replace_private_file(file: &Path, text: &str) -> Result<()> {
    create_parent(file)?;
    let mut name = file.as_os_str().to_owned();
    name.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        orrery_js::buffer::to_hex(&random::<4>()?)
    ));
    let tmp = PathBuf::from(name);
    let written = write(&tmp, text)
        .and_then(|()| flush(&tmp, OpenFlags::R_PLUS))
        .and_then(|()| restrict(&tmp))
        .and_then(|()| fs::rename(&tmp, file).node_to("rename", &shown(&tmp), &shown(file)));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// [`replace_private_file`], and the new file is still there after a power cut once this returns. Without
/// that the old one can come back, and with it a credential that was revoked.
pub fn write_private_file(file: &Path, text: &str) -> Result<()> {
    replace_private_file(file, text)?;
    if cfg!(windows) {
        return Ok(());
    }
    Ok(if_flushed(sync_folder(file))?)
}

/// Flush the folder that names `file`.
fn sync_folder(file: &Path) -> SysResult<()> {
    let folder = match file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let handle = sync::open(folder, OpenFlags::R)?;
    let flushed = handle.sync();
    handle.close()?;
    flushed
}

/// `readFileSync(file, "utf8")`.
pub fn read(file: &Path) -> Result<String> {
    fs::read(file)
        .node("open", &shown(file))
        .map(|bytes| orrery_js::buffer::to_utf8(&bytes))
}

pub fn stat(file: &Path) -> Result<Metadata> {
    fs::metadata(file).node("stat", &shown(file))
}

/// Which file this is and which contents: it changes when the file is replaced or written.
pub fn stamp(stat: &Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        format!(
            "{}:{}:{}:{}.{:09}:{}.{:09}",
            stat.dev(),
            stat.ino(),
            stat.size(),
            stat.mtime(),
            stat.mtime_nsec(),
            stat.ctime(),
            stat.ctime_nsec()
        )
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        format!(
            "{}:{}:{}",
            stat.creation_time(),
            stat.file_size(),
            stat.last_write_time()
        )
    }
}

/// Flush the file, and on Unix the directory entry that names it.
pub fn sync(file: &Path) -> Result<()> {
    if cfg!(windows) {
        // Windows FlushFileBuffers requires a writable handle. `r+` neither creates nor truncates the
        // file; this handle only synchronizes it.
        return flush(file, OpenFlags::R_PLUS);
    }
    flush(file, OpenFlags::R)?;
    match file.parent() {
        Some(parent) if parent.as_os_str().is_empty() => flush(Path::new("."), OpenFlags::R),
        Some(parent) => flush(parent, OpenFlags::R),
        None => Ok(()),
    }
}

fn flush(path: &Path, flags: OpenFlags) -> Result<()> {
    let handle = sync::open(path, flags)?;
    let flushed = handle.sync();
    handle.close()?;
    Ok(flushed?)
}

/// ``withFileLock(`${file}.lock`, work)``: every writer of a file takes this mutex.
pub async fn locked<T>(file: &Path, work: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
    let lock = format!("{}.lock", file.to_string_lossy());
    with_file_lock(lock, &FileLockOptions::default(), async |_| work().await).await
}

/// `randomBytes(N)`.
pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(OrreryError::foreign)?;
    Ok(bytes)
}
