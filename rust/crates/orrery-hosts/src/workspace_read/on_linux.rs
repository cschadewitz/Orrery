//! The lookup. Paths are the kernel's, as bytes, since a name need not be valid UTF-8.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::os::fd::AsRawFd as _;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::Path;
use std::time::Duration;

use orrery_base::node_path::{basename, dirname};
use orrery_base::{NodeError, OrreryError, Result, system_clock};
use orrery_contracts::agents::{WorkspaceCopy, WorkspaceCopyRequest, WorkspacePieces, WorkspaceRefusal};
use orrery_js::buffer;
use orrery_sys::fs::sync::{self, File};
use orrery_sys::fs::{FileHandle, OpenFlags, Stat, blocking};

use super::{WorkspaceReadSeam as Seam, posix_workspace_path};

/// Why a lookup ended without a file.
#[derive(Debug)]
pub(crate) enum Stop {
    /// Not served, and why.
    Refused(WorkspaceRefusal),
    /// This host cannot do it for any path.
    Unsupported(&'static str),
    /// The workspace's folder is not there.
    Gone,
    Failed(NodeError),
}

impl From<NodeError> for Stop {
    fn from(error: NodeError) -> Self {
        Stop::Failed(error)
    }
}

pub(crate) type Looked<T> = std::result::Result<T, Stop>;
/// Device and inode.
type Id = (u64, u64);

/// The most bytes given to the caller at once.
const PIECE_BYTES: u64 = 1_048_576;
/// How long ago a file's last change must be for the next one to show in its times.
const SETTLE_MS: i64 = 50;
/// Linux's `O_PATH`. The same on every architecture Node supports.
const O_PATH: OpenFlags = OpenFlags(0o10_000_000);
/// The most entries of `refuse` folders looked through for a hard link.
pub(crate) const SCAN_LIMIT: usize = 100_000;

fn id_of(stat: &Stat) -> Id {
    (stat.dev, stat.ino)
}

fn at(path: &[u8]) -> &Path {
    Path::new(OsStr::from_bytes(path))
}

fn read_link(path: &str) -> std::result::Result<Vec<u8>, NodeError> {
    let real = std::fs::read_link(path).map_err(|error| NodeError::new(&error, "readlink").on(path))?;
    Ok(real.into_os_string().into_vec())
}

fn real_path(path: &str) -> std::result::Result<Vec<u8>, NodeError> {
    let real = std::fs::canonicalize(path).map_err(|error| NodeError::new(&error, "realpath").on(path))?;
    Ok(real.into_os_string().into_vec())
}

/// What an error looking for the file means; any other is passed on as it is.
fn lookup_refusal(error: NodeError) -> Stop {
    let is_any = |codes: &[&str]| codes.iter().any(|code| error.is(code));
    if is_any(&["ENOENT", "ENOTDIR", "ELOOP", "ENAMETOOLONG"]) {
        Stop::Refused(WorkspaceRefusal::Missing)
    } else if is_any(&["EACCES", "EPERM"]) {
        Stop::Refused(WorkspaceRefusal::Unreadable)
    } else if is_any(&["ENXIO", "ENODEV", "EISDIR"]) {
        // Opening a socket, or a device with nothing behind it.
        Stop::Refused(WorkspaceRefusal::NotAFile)
    } else {
        Stop::Failed(error)
    }
}

/// The workspace's folder, open, and the name the kernel answers for it through.
pub(crate) struct OpenFolder {
    asked: String,
    at: String,
    _folder: File,
}

impl OpenFolder {
    pub(crate) fn open(root: &str, may_be_link: bool) -> Looked<Self> {
        let mut flags = O_PATH | OpenFlags::DIRECTORY;
        if !may_be_link {
            flags = flags | OpenFlags::NOFOLLOW;
        }
        let folder = sync::open(root, flags).map_err(|error| {
            let gone = ["ENOENT", "ENOTDIR", "ELOOP"].iter().any(|code| error.is(code));
            if gone { Stop::Gone } else { Stop::Failed(error) }
        })?;
        let at = format!("/proc/self/fd/{}", folder.as_std().as_raw_fd());
        let here = sync::stat(&at).ok();
        if here.map(|here| id_of(&here)) != Some(id_of(&folder.stat()?)) {
            return Err(Stop::Unsupported(
                "the daemon's host has no usable /proc, which a contained read needs",
            ));
        }
        Ok(OpenFolder {
            asked: root.to_owned(),
            at,
            _folder: folder,
        })
    }

    /// The ordinary file `path` leads to from the open folder, found and shown to be in it, not
    /// opened.
    pub(crate) fn locate(&self, path: &str, seam: &Seam) -> Looked<(Located, Held)> {
        let refused = |reason| Err(Stop::Refused(reason));
        let root = buffer::to_utf8(&read_link(&self.at)?);
        let Some(name) = posix_workspace_path(&[&self.asked, &root], path) else {
            return refused(WorkspaceRefusal::Outside);
        };
        if let Some(act) = &seam.before_lookup {
            act();
        }
        let found = sync::open(format!("{}/{name}", self.at), O_PATH).map_err(lookup_refusal)?;
        if let Some(act) = &seam.found {
            act();
        }
        let at_file = format!("/proc/self/fd/{}", found.as_std().as_raw_fd());
        let stat = found.stat()?;
        let real = read_link(&at_file)?;
        let root = read_link(&self.at)?;
        if !below(&root, &real) {
            return refused(WorkspaceRefusal::Outside);
        }
        // The path the kernel gives must be this file's: a deleted file's path, for one, is not.
        let named = sync::lstat(at(&real)).ok();
        if named.map(|named| id_of(&named)) != Some(id_of(&stat)) {
            return refused(WorkspaceRefusal::Swapped);
        }
        if !stat.is_file() {
            return refused(WorkspaceRefusal::NotAFile);
        }
        let held = Held {
            at: at_file,
            _file: found,
        };
        Ok((Located { root, real, stat }, held))
    }
}

/// A file that was found: where it is, and what the system says of it.
pub(crate) struct Located {
    root: Vec<u8>,
    real: Vec<u8>,
    pub(crate) stat: Stat,
}

/// Keeps the file that was found from becoming another, as its number could.
pub(crate) struct Held {
    /// The name by which this very file is opened, while this is kept.
    pub(crate) at: String,
    _file: File,
}

impl Located {
    /// Where it is, relative to the folder it is below.
    pub(crate) fn path(&self) -> &[u8] {
        let below = &self.real[self.root.len()..];
        let from = below.iter().position(|byte| *byte != b'/').unwrap_or(below.len());
        &below[from..]
    }
}

pub(super) async fn copy(
    request: &WorkspaceCopyRequest,
    pieces: &dyn WorkspacePieces,
    seam: &Seam,
) -> Result<WorkspaceCopy> {
    match open_for_copy(request, seam).await {
        Ok(Opened::File(file)) => file.give(pieces).await,
        Ok(Opened::Answer(answer)) => Ok(answer),
        Err(Stop::Refused(reason)) => Ok(WorkspaceCopy::Refused { reason }),
        Err(Stop::Unsupported(detail)) => {
            let detail = detail.to_owned();
            Ok(WorkspaceCopy::Unsupported { detail })
        }
        Err(Stop::Gone) => Ok(WorkspaceCopy::Gone),
        Err(Stop::Failed(error)) => Err(OrreryError::from(error)),
    }
}

/// What came of finding the file.
enum Opened {
    File(OpenFile),
    /// There is nothing to copy.
    Answer(WorkspaceCopy),
}

/// The very file that was judged, open for reading.
struct OpenFile {
    file: FileHandle,
    size: u64,
    version: String,
    path: String,
}

impl OpenFile {
    async fn give(self, pieces: &dyn WorkspacePieces) -> Result<WorkspaceCopy> {
        let OpenFile {
            file,
            size,
            version,
            path,
        } = self;
        let mut copied = 0;
        loop {
            // One byte past the size is asked for, so a file that grew is seen without reading on.
            let length = PIECE_BYTES.min(size + 1 - copied) as usize;
            let piece = file.read(length, Some(copied)).await?;
            if piece.is_empty() {
                break;
            }
            copied += piece.len() as u64;
            if copied > size {
                return Ok(WorkspaceCopy::Changed);
            }
            pieces.write(&piece).await?;
        }
        if copied != size || version_of(&file.stat().await?) != version {
            return Ok(WorkspaceCopy::Changed);
        }
        Ok(WorkspaceCopy::Copied {
            size,
            version,
            path,
            redacted: false,
        })
    }
}

fn version_of(stat: &Stat) -> String {
    let Stat { dev, ino, size, .. } = stat;
    format!("{dev}:{ino}:{size}:{}:{}", stat.mtime_ns, stat.ctime_ns)
}

async fn open_for_copy(request: &WorkspaceCopyRequest, seam: &Seam) -> Looked<Opened> {
    let (asked, acting) = (request.clone(), seam.clone());
    let (mut found, file) = blocking(move || {
        let folder = OpenFolder::open(&asked.root, asked.root_may_be_link)?;
        let (found, held) = folder.locate(&asked.path, &acting)?;
        let flags = OpenFlags::RDONLY | OpenFlags::NONBLOCK | OpenFlags::NOCTTY;
        let file = sync::open(&held.at, flags).map_err(lookup_refusal)?;
        if id_of(&file.stat()?) != id_of(&found.stat) {
            return Err(Stop::Refused(WorkspaceRefusal::Swapped));
        }
        Ok((found, FileHandle::from(file)))
    })
    .await?;
    found.stat = settled(&file).await?;
    let (path, size) = (buffer::to_utf8(found.path()), found.stat.size);
    let version = version_of(&found.stat);
    // A hard link made since would have moved the change time, so a known version needs no second
    // look.
    let known = request.known.as_ref() == Some(&version);
    let limit = if known {
        0
    } else {
        seam.scan_limit.unwrap_or(SCAN_LIMIT)
    };
    let refuse = request.refuse.clone();
    let refused = blocking(move || Ok::<_, NodeError>(refused_locations(&[found], &refuse, limit))).await?;
    if refused[0] {
        return Err(Stop::Refused(WorkspaceRefusal::Protected));
    }
    if known {
        return Ok(Opened::Answer(WorkspaceCopy::Unchanged { path }));
    }
    if size > request.max_bytes {
        return Ok(Opened::Answer(WorkspaceCopy::TooLarge { size }));
    }
    Ok(Opened::File(OpenFile {
        file,
        size,
        version,
        path,
    }))
}

/// Whether `path` is below the folder `root`.
fn below(root: &[u8], path: &[u8]) -> bool {
    match path.strip_prefix(root) {
        Some(rest) if root.ends_with(b"/") => !rest.is_empty(),
        Some(rest) => rest.len() > 1 && rest[0] == b'/',
        None => false,
    }
}

/// The file's state once its last change is old enough that another would show in its times.
async fn settled(file: &FileHandle) -> std::result::Result<Stat, NodeError> {
    let mut attempt = 0;
    loop {
        let stat = file.stat().await?;
        // A file system may hold a time that is past what 64 bits of milliseconds do.
        let age = i128::from(system_clock().now()) - stat.ctime_ns.max(stat.mtime_ns) / 1_000_000;
        // A file that never rests is copied all the same; if it changes under the copy, that shows.
        if age > i128::from(SETTLE_MS) || attempt == 3 {
            return Ok(stat);
        }
        attempt += 1;
        tokio::time::sleep(Duration::from_millis(SETTLE_MS as u64 + 1)).await;
    }
}

/// For each of `files`, whether it is one of `refuse` or inside one. By place: its path, and every
/// folder above it by device and inode, so a folder mounted a second time is known too. By what it
/// is: the same device and inode as a refused file, and for a file with more than one name, as any
/// file in a refused folder. A location this account may not look at cannot be above a file it was
/// able to reach, but a hard link to something there cannot be ruled out: a file with more than one
/// name is then refused. Any other failure to look at one refuses every file.
///
/// Beside a refused file, `<its name>.….tmp` is refused as well: Orrery writes a new version there
/// before it takes the place of the old one.
///
/// Not seen: a folder from inside a refused one that is mounted elsewhere, and a hard link to a
/// version Orrery has since replaced, which is a copy like any other.
///
/// The refused locations are looked at once for all of the files, and their folders are looked
/// through at most once, however many files have more than one name. A `scan_limit` of 0 does not
/// look for hard links.
pub(crate) fn refused_locations(files: &[Located], refuse: &[String], scan_limit: usize) -> Vec<bool> {
    let mut places = Vec::new();
    let mut staged = Vec::new();
    let mut single = HashSet::new();
    let mut folders = HashMap::new();
    let mut unseen = false;
    for path in refuse {
        if let Ok(mut beside) = real_path(dirname(path)) {
            beside.push(b'/');
            beside.extend_from_slice(basename(path).as_bytes());
            beside.push(b'.');
            staged.push(beside);
        }
        match sync::stat(path).and_then(|entry| Ok((entry, real_path(path)?))) {
            Ok((entry, at)) => {
                if entry.is_directory() {
                    folders.insert(id_of(&entry), at.clone());
                } else {
                    single.insert(id_of(&entry));
                }
                places.push(at);
            }
            Err(error) if error.is("EACCES") || error.is("EPERM") => unseen = true,
            Err(error) if error.is("ENOENT") || error.is("ENOTDIR") => {}
            Err(_) => return vec![true; files.len()],
        }
    }
    // Identities of folders already looked at; `None` for one that could not be.
    let mut looked: HashMap<&[u8], Option<Id>> = HashMap::new();
    let mut refused = Vec::with_capacity(files.len());
    for file in files {
        let real = file.real.as_slice();
        let mut placed_in = single.contains(&id_of(&file.stat))
            || places.iter().any(|at| at == real || below(at, real))
            || (real.ends_with(b".tmp") && staged.iter().any(|name| real.starts_with(name)));
        let mut folder = parent_of(real);
        while let Some(path) = folder.filter(|_| !placed_in) {
            let id = looked
                .entry(path)
                .or_insert_with(|| sync::lstat(at(path)).ok().map(|entry| id_of(&entry)));
            placed_in = id.is_none_or(|id| folders.contains_key(&id));
            folder = parent_of(path);
        }
        refused.push(placed_in);
    }
    if scan_limit == 0 {
        return refused;
    }
    let linked: Vec<Option<Id>> = std::iter::zip(files, &refused)
        .map(|(file, refused)| (!refused && file.stat.nlink > 1).then(|| id_of(&file.stat)))
        .collect();
    let wanted: HashSet<Id> = linked.iter().copied().flatten().collect();
    if wanted.is_empty() {
        return refused;
    }
    let found = if unseen {
        None
    } else {
        linked_from(folders.into_values().collect(), &wanted, scan_limit)
    };
    std::iter::zip(refused, linked)
        .map(|(refused, linked)| {
            refused || linked.is_some_and(|id| found.as_ref().is_none_or(|found| found.contains(&id)))
        })
        .collect()
}

/// The folder a path is in, or `None` for the root of the file system.
fn parent_of(path: &[u8]) -> Option<&[u8]> {
    match path.iter().rposition(|byte| *byte == b'/')? {
        0 => (path.len() > 1).then_some(b"/"),
        at => Some(&path[..at]),
    }
}

/// Which of the files `wanted` are in one of `folders`, at any depth; `None` when that cannot be
/// told.
fn linked_from(folders: Vec<Vec<u8>>, wanted: &HashSet<Id>, limit: usize) -> Option<HashSet<Id>> {
    let mut waiting = folders;
    let mut found = HashSet::new();
    let mut seen = 0;
    while let Some(folder) = waiting.pop() {
        let entries = match std::fs::read_dir(at(&folder)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        for entry in entries {
            let path = entry.ok()?.path().into_os_string().into_vec();
            seen += 1;
            if seen > limit {
                return None;
            }
            match sync::lstat(at(&path)) {
                Ok(entry) if entry.is_directory() => waiting.push(path),
                Ok(entry) if wanted.contains(&id_of(&entry)) => {
                    found.insert(id_of(&entry));
                }
                Ok(_) => {}
                Err(error) if error.is("ENOENT") => {}
                Err(_) => return None,
            }
        }
        if found.len() == wanted.len() {
            return Some(found);
        }
    }
    Some(found)
}
