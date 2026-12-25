//! Reading a skill from the daemon's disk, within bounds, for its digest or for delivery.

use orrery_js::{buffer, string, uri};
use orrery_sys::fs::sync::{self, File};
use orrery_sys::fs::{OpenFlags, Stat};
use orrery_sys::{NodeError, path, process};
use sha2::{Digest, Sha256};

/// A skill larger than this is refused rather than hashed: skills are instructions, not data.
const SKILL_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Files and directories a skill may hold: each file becomes a block, even an empty one.
const SKILL_MAX_ENTRIES: usize = 1024;

/// One file of a skill as read: its path inside the skill (POSIX separators) and its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillFile {
    pub rel: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillFiles {
    pub files: Vec<SkillFile>,
    pub bytes: usize,
    pub entries: usize,
}

/// Why a skill was not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillRefusal {
    pub error: String,
    /// It does not fit what it may use, though it may be fine otherwise.
    pub too_large: bool,
}

impl SkillRefusal {
    fn new(error: impl Into<String>) -> Self {
        SkillRefusal {
            error: error.into(),
            too_large: false,
        }
    }
}

pub struct ReadSkillOptions<'a> {
    /// The most content bytes, all files together; the read stops past it.
    pub max_bytes: usize,
    /// The most files and directories together. A directory is never listed past it.
    pub max_entries: usize,
    /// Bytes each file costs beyond its content, charged against `max_bytes` before it is read:
    /// what naming it in a delivered block takes, so even empty files are paid for.
    pub metadata_bytes: &'a dyn Fn(&str) -> usize,
    /// For delivery: walk only in ways that cannot be led outside the skill, and refuse where
    /// that is not possible. The configured path is resolved once to its real path, every
    /// directory above it must be one only root or the daemon's account can change, and a
    /// directory skill is walked through its open directory descriptors (Linux). Elsewhere only
    /// a single-file skill can be delivered, and on Windows none.
    pub anchored: bool,
}

impl Default for ReadSkillOptions<'_> {
    fn default() -> Self {
        ReadSkillOptions {
            max_bytes: SKILL_MAX_BYTES,
            max_entries: SKILL_MAX_ENTRIES,
            metadata_bytes: &|_| 0,
            anchored: false,
        }
    }
}

enum Failure {
    Refused(SkillRefusal),
    Io(NodeError),
}

impl From<SkillRefusal> for Failure {
    fn from(refusal: SkillRefusal) -> Self {
        Failure::Refused(refusal)
    }
}

impl From<NodeError> for Failure {
    fn from(error: NodeError) -> Self {
        Failure::Io(error)
    }
}

type Walked<T> = Result<T, Failure>;

/// Read a skill's files, within `max_bytes` and `max_entries`. Each file and directory is opened
/// without following a symbolic link, checked by its descriptor to be the regular file or
/// directory the walk found (same device and inode), and read through that descriptor with the
/// remaining budget as the bound. On Linux the walk goes through each directory's open
/// descriptor, so nothing outside the skill is ever opened, whatever is renamed meanwhile. See
/// `ReadSkillOptions::anchored` for what delivery requires. A single-file skill is one file named
/// by its own name. Sorted by path.
pub fn read_skill_files(
    skill_path: &str,
    base_dir: Option<&str>,
    options: &ReadSkillOptions<'_>,
) -> Result<SkillFiles, SkillRefusal> {
    let configured = match base_dir {
        _ if path::is_absolute(skill_path) => skill_path.to_owned(),
        Some(base) => path::resolve(&[base, skill_path]),
        None => {
            return Err(SkillRefusal::new(format!(
                "skill path '{skill_path}' is relative, and no config directory is known to resolve it against"
            )));
        }
    };
    let mut walk = Walk {
        skill_path,
        options,
        files: Vec::new(),
        bytes: 0,
        entries: 0,
    };
    match walk.top(&configured) {
        Ok(()) => {
            walk.files.sort_by(|a, b| string::compare(&a.rel, &b.rel));
            Ok(SkillFiles {
                files: walk.files,
                bytes: walk.bytes,
                entries: walk.entries,
            })
        }
        Err(Failure::Refused(refusal)) => Err(refusal),
        Err(Failure::Io(error)) => Err(SkillRefusal::new(match error.code {
            "ENOENT" => format!("skill path '{skill_path}' does not exist"),
            "ELOOP" => linked(skill_path),
            code => format!("skill path '{skill_path}' cannot be read ({code})"),
        })),
    }
}

fn linked(name: &str) -> String {
    format!("skill '{name}' contains a symbolic link, which Orrery does not follow")
}

struct Walk<'a> {
    skill_path: &'a str,
    options: &'a ReadSkillOptions<'a>,
    files: Vec<SkillFile>,
    bytes: usize,
    entries: usize,
}

impl Walk<'_> {
    fn top(&mut self, configured: &str) -> Walked<()> {
        let skill_path = self.skill_path;
        let refuse = |error: String| Err(Failure::Refused(SkillRefusal::new(error)));
        let named = sync::lstat(configured)?;
        if named.is_symbolic_link() {
            return refuse(linked(skill_path));
        }
        let mut root = configured.to_owned();
        if self.options.anchored {
            if cfg!(windows) {
                return refuse(format!(
                    "skill '{skill_path}' cannot be delivered from a Windows daemon: Orrery cannot read it safely there"
                ));
            }
            root = sync::realpath(configured)?;
            if !trusted_ancestors(path::dirname(&root))? {
                return refuse(format!(
                    "skill '{skill_path}' is under a directory that someone other than root or the daemon's account can change, so it cannot be delivered"
                ));
            }
            if named.is_directory() && !walks_descriptors() {
                return refuse(format!(
                    "skill '{skill_path}' is a directory, which Orrery can deliver safely only from a Linux daemon; use a single-file skill here"
                ));
            }
        }
        let top = sync::lstat(&root)?;
        if !same_object(&top, &named) {
            return Err(self.changed(""));
        }
        if top.is_file() {
            let name = path::relative(&path::resolve(&[configured, ".."]), configured);
            self.read_file(&root, &name.replace(path::SEP, "/"), &top)
        } else if top.is_directory() {
            self.visit(&root, "", &top)
        } else {
            Err(self.irregular())
        }
    }

    fn changed(&self, rel: &str) -> Failure {
        let name = if rel.is_empty() { self.skill_path } else { rel };
        SkillRefusal::new(format!("skill '{name}' changed while it was read")).into()
    }

    fn irregular(&self) -> Failure {
        SkillRefusal::new(format!(
            "skill path '{}' contains something that is neither a file nor a directory",
            self.skill_path
        ))
        .into()
    }

    fn too_large(&self) -> Failure {
        Failure::Refused(SkillRefusal {
            error: format!(
                "skill '{}' is larger than {} bytes",
                self.skill_path, self.options.max_bytes
            ),
            too_large: true,
        })
    }

    fn too_many(&self) -> Failure {
        Failure::Refused(SkillRefusal {
            error: format!(
                "skill '{}' has more than {} files and directories",
                self.skill_path, self.options.max_entries
            ),
            too_large: true,
        })
    }

    fn count(&mut self) -> Walked<()> {
        self.entries += 1;
        if self.entries > self.options.max_entries {
            return Err(self.too_many());
        }
        Ok(())
    }

    fn read_file(&mut self, at: &str, rel: &str, found: &Stat) -> Walked<()> {
        self.count()?;
        // Without waiting: a FIFO put in the file's place would block the open.
        let file = sync::open(at, OpenFlags::RDONLY | OpenFlags::NOFOLLOW | OpenFlags::NONBLOCK)?;
        let opened = file.stat()?;
        if !opened.is_file() || !same_object(&opened, found) {
            return Err(self.changed(rel));
        }
        self.bytes += (self.options.metadata_bytes)(rel);
        let Some(budget) = self.options.max_bytes.checked_sub(self.bytes) else {
            return Err(self.too_large());
        };
        // Bounded by the budget, never by what the file says its size is.
        let bytes = read_bounded(&file, budget)?.ok_or_else(|| self.too_large())?;
        self.bytes += bytes.len();
        self.files.push(SkillFile {
            rel: rel.to_owned(),
            bytes,
        });
        Ok(())
    }

    fn visit(&mut self, at: &str, rel: &str, found: &Stat) -> Walked<()> {
        self.count()?;
        // Held open for the walk: on Linux the listing and what is below it go through it.
        // Windows has no such flags, and TypeScript opens no directory there.
        let open = match OpenFlags::DIRECTORY {
            OpenFlags(0) => None,
            flag => Some(sync::open(at, OpenFlags::RDONLY | flag | OpenFlags::NOFOLLOW)?),
        };
        if let Some(open) = &open
            && !same_object(&open.stat()?, found)
        {
            return Err(self.changed(rel));
        }
        let dir = open.as_ref().map_or_else(|| at.to_owned(), |open| through(open, at));
        // Listed one entry at a time, and never past what the entry budget has left.
        let mut names = Vec::new();
        let listing = |error: std::io::Error| NodeError::new(&error, "opendir");
        for entry in std::fs::read_dir(&dir).map_err(listing)? {
            names.push(entry.map_err(listing)?.file_name().to_string_lossy().into_owned());
            if self.entries + names.len() > self.options.max_entries {
                return Err(self.too_many());
            }
        }
        names.sort_by(|a, b| string::compare(a, b));
        for name in names {
            let child_rel = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let child = path::join(&[&dir, &name]);
            let stat = sync::lstat(&child)?;
            if stat.is_symbolic_link() {
                return Err(SkillRefusal::new(linked(&child_rel)).into());
            }
            if stat.is_directory() {
                self.visit(&child, &child_rel, &stat)?;
            } else if stat.is_file() {
                self.read_file(&child, &child_rel, &stat)?;
            } else {
                return Err(self.irregular());
            }
        }
        Ok(())
    }
}

/// At most `budget` bytes of `file`, or `None` once there would be more.
fn read_bounded(file: &File, budget: usize) -> Result<Option<Vec<u8>>, NodeError> {
    let mut bytes = Vec::new();
    let mut chunk = vec![0; budget.saturating_add(1).min(64 * 1024)];
    loop {
        let read = file.read(&mut chunk, None)?;
        if read == 0 {
            return Ok(Some(bytes));
        }
        bytes.extend_from_slice(&chunk[..read]);
        if bytes.len() > budget {
            return Ok(None);
        }
    }
}

/// The same filesystem object, by device and inode.
fn same_object(a: &Stat, b: &Stat) -> bool {
    a.dev == b.dev && a.ino == b.ino
}

/// Linux only: `/proc/self/fd/<fd>` names the very directory an open descriptor holds, so a walk
/// through it is `openat`: renaming or replacing a directory on the path after it was opened
/// cannot move the walk elsewhere.
fn walks_descriptors() -> bool {
    cfg!(target_os = "linux") && sync::exists("/proc/self/fd")
}

#[cfg(unix)]
fn through(open: &File, at: &str) -> String {
    use std::os::fd::AsRawFd;
    if walks_descriptors() {
        format!("/proc/self/fd/{}", open.as_std().as_raw_fd())
    } else {
        at.to_owned()
    }
}

#[cfg(not(unix))]
fn through(_: &File, at: &str) -> String {
    at.to_owned()
}

/// Whether no one but root or the daemon's own account can replace anything at `dir` or above it:
/// each directory up to `/` is owned by one of them and writable by neither group nor others,
/// unless it is sticky (like `/tmp`), where others cannot rename or remove what they do not own.
fn trusted_ancestors(dir: &str) -> Result<bool, NodeError> {
    let uid = process::getuid();
    let mut at = dir;
    loop {
        let info = sync::lstat(at)?;
        if !info.is_directory() || (info.uid != 0 && Some(info.uid) != uid) {
            return Ok(false);
        }
        if info.mode & 0o022 != 0 && info.mode & 0o1000 == 0 {
            return Ok(false);
        }
        let above = path::dirname(at);
        if above == at {
            return Ok(true);
        }
        at = above;
    }
}

/// `sha256:` over a skill's files: each file's path relative to the skill (POSIX separators), its
/// size and its bytes, in sorted path order. Computed from the bytes given, so content read once
/// can be both hashed and delivered.
pub fn skill_files_digest(files: &[SkillFile]) -> String {
    let mut hash = Sha256::new();
    for file in files {
        hash.update(format!("{}\0{}\0", string::to_utf8(&file.rel), file.bytes.len()));
        hash.update(&file.bytes);
    }
    format!("sha256:{}", buffer::to_hex(&hash.finalize()))
}

/// A skill's content digest as it is on disk now.
pub fn skill_digest(skill_path: &str, base_dir: Option<&str>) -> Result<String, SkillRefusal> {
    let read = read_skill_files(skill_path, base_dir, &ReadSkillOptions::default())?;
    Ok(skill_files_digest(&read.files))
}

/// The most skill bytes one step may carry inline in its prompts, names and URIs included.
pub const SKILL_DELIVERY_MAX_BYTES: usize = 256 * 1024;
/// The most files and directories all of a step's skills may bring together.
pub const SKILL_DELIVERY_MAX_FILES: usize = 64;

/// What a step's skills may still use (#337): shared by every skill the step selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkillDeliveryBudget {
    pub bytes: usize,
    pub entries: usize,
}

impl Default for SkillDeliveryBudget {
    fn default() -> Self {
        SkillDeliveryBudget {
            bytes: SKILL_DELIVERY_MAX_BYTES,
            entries: SKILL_DELIVERY_MAX_FILES,
        }
    }
}

/// The URI a delivered skill file is named by: `orrery-skill://<id>/<file>?digest=<sha256:...>`.
pub fn skill_resource_uri(id: &str, rel: &str, digest: &str) -> String {
    let rel: Vec<_> = rel.split('/').map(uri::encode_component).collect();
    format!(
        "orrery-skill://{}/{}?digest={digest}",
        uri::encode_component(id),
        rel.join("/")
    )
}

/// A resource block's fixed fields beyond its URI and text, generously.
const RESOURCE_BLOCK_OVERHEAD: usize = 96;
const DIGEST_LENGTH: usize = "sha256:".len() + 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveredSkillFile {
    pub rel: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveredSkill {
    pub files: Vec<DeliveredSkillFile>,
    pub digest: String,
}

/// A selected skill as it will be delivered: its files read once, digest computed over the very
/// bytes that will be sent, and each file decoded as UTF-8 text. The read is bounded by what
/// `budget` has left, each file charged its content and the block naming it; on success the budget
/// is spent by what this skill used. Refused when it no longer hashes to `expected` (what the
/// launch recorded), is not text, or does not fit (`too_large`).
pub fn read_skill_for_delivery(
    id: &str,
    skill_path: &str,
    base_dir: Option<&str>,
    expected: Option<&str>,
    budget: &mut SkillDeliveryBudget,
) -> Result<DeliveredSkill, SkillRefusal> {
    let stand_in = "x".repeat(DIGEST_LENGTH);
    let options = ReadSkillOptions {
        max_bytes: budget.bytes,
        max_entries: budget.entries,
        metadata_bytes: &|rel| skill_resource_uri(id, rel, &stand_in).len() + RESOURCE_BLOCK_OVERHEAD,
        anchored: true,
    };
    let read = read_skill_files(skill_path, base_dir, &options)?;
    let digest = skill_files_digest(&read.files);
    if expected.is_some_and(|expected| expected != digest) {
        return Err(SkillRefusal::new(format!(
            "skill '{id}' changed since the run was launched (now {digest}); start a new run to use it"
        )));
    }
    let mut files = Vec::with_capacity(read.files.len());
    for file in read.files {
        // A leading byte-order mark stays: the text sent is exactly the bytes the digest names.
        let Ok(text) = String::from_utf8(file.bytes) else {
            return Err(SkillRefusal::new(format!(
                "skill '{id}' file '{}' is not UTF-8 text, and skills are delivered as text",
                file.rel
            )));
        };
        files.push(DeliveredSkillFile { rel: file.rel, text });
    }
    budget.bytes -= read.bytes;
    budget.entries -= read.entries;
    Ok(DeliveredSkill { files, digest })
}
