//! Verify inputs bound independently (#1852, #2150; experimental flag `feedback-triggers`). Design:
//! docs/feedback-triggers.md, "Verify inputs".
//!
//! What a feedback trigger's verify step needs before a receipt may say `input-bound`: the bytes a
//! verify command can read from the project are fixed, read-only while it runs, and recorded.
//! This module is the mechanism; `address_feedback_candidate` decides when it is used.
//!
//! - [`materialize_feedback_tree`] writes exactly a tree, by its object id, into a fresh directory
//!   (`git checkout-index` from a private index; no hook, filter driver, fsmonitor or attribute
//!   conversion; no `.git`). [`prove_feedback_tree`] then checks the directory against the tree
//!   independently: every entry is walked without following links and hashed as a git blob, and
//!   paths, file types, the executable bit, blob ids and link targets must be exactly the tree's,
//!   nothing missing and (strictly) nothing more. A submodule cannot be materialized: refused.
//! - [`digest_feedback_work`] is the content digest of a whole directory: every path, its type, the
//!   executable bit, the sha256 of its content or link target. Anything but a directory, a regular
//!   file or a link is refused, as is a name that is not UTF-8.
//! - [`run_feedback_isolated`] runs one command through the system's bubblewrap: user, pid, ipc, uts
//!   and network namespaces of its own (no network but loopback), no nested user namespace, no
//!   capabilities, a cleared environment ([`feedback_isolated_env`]), the work directory at
//!   [`FEEDBACK_VERIFY_WORK`] (read-only, or writable for prepare), `HOME` and `/tmp` on tmpfs of
//!   the namespace's own (scratch: gone when it ends, never read back), and a read-only root.
//!   Of the host, only an explicitly scoped toolchain is there, read-only: the system's program
//!   and library roots ([`FEEDBACK_VERIFY_SYSTEM_ROOTS`]) with `/usr/local` covered by an empty
//!   directory (an administrator's own, which may hold private configuration), the few entries of
//!   `/etc` the dynamic linker and program alternatives need ([`FEEDBACK_VERIFY_SYSTEM_FILES`]; not
//!   `/etc` itself), and the toolchain directories the daemon names (`toolchain`, each checked by
//!   [`feedback_toolchain_problem`]: never `/opt`, `/usr` or `/usr/local` whole, never `/etc`, a home,
//!   `/var`, `/tmp` or `/run`, nor anything above or inside those). Not `/opt`, `/etc`, `/var`,
//!   `/srv`, `/run`, a home directory, the repository, `.git`, the run's checkout, Orrery's own
//!   directories or the host's `/tmp`. The namespace's processes end with it; the result is given
//!   once bubblewrap has exited.
//! - `scratch` (#453) names directories inside the work directory that a verify command gets as an
//!   empty tmpfs of its own, for tools that must write beside what they read. The rest of the work
//!   directory stays read-only. [`prepare_feedback_scratch`] makes each mount point on the host before
//!   the digest, and refuses one the snapshot tracks, one reached through a link, and one that already
//!   holds something: a mount never hides an input the digest covers.
//! - [`probe_feedback_verify_isolation`] shows, inside a namespace made exactly as a verify command's
//!   is, that a write to the work directory is refused; that the mount table holds exactly the
//!   mounts named above and no other of the host's, the work directory, the root, each host entry
//!   and the cover read-only, each `scratch` a writable tmpfs; that scratch is writable; and that
//!   loopback is the only network device. Anything else is a refusal. [`system_feedback_verify_isolation`] is what a host offers:
//!   Linux, a bubblewrap the system installed (`system_bubblewrap`), an acceptable toolchain, and a
//!   probe that passes; `None` otherwise.
//!
//! Not covered, said plainly: what a command can read is kept to the toolchain above, which is
//! named, not digested, and is not secret-free by construction: a file someone put in a system
//! or toolchain directory is readable (read-only), and a command's output is returned. A process
//! of the same user outside the namespace could still change the work directory on the host
//! while a command runs; a caller digests it again afterwards, which shows a lasting change only.
//! Linux with bubblewrap only. Experimental, not a certified guard.

use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{AbortReason, AbortSignal, ErrorCode, ExecFile, NodeResult, OrreryError, Result, node_path};
use orrery_guards::codex_exec_isolation::system_bubblewrap;
use orrery_js::{buffer, regexp, string};
use orrery_model::feedback_triggers::feedback_scratch_path_issue;
use orrery_model::generated::{FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS, FEEDBACK_TOOLCHAIN_WHOLE_ROOTS};
use orrery_sys::fs::{self, RmOptions};
use orrery_sys::spawn::{ChildStream, SpawnOptions, spawn};
use orrery_sys::{SysResultExt as _, os};
use serde_json::json;
use sha2::Digest;

use crate::publish::git_publisher::{own_path, read_prefix};

#[cfg(test)]
mod tests;

/// Where the work directory is in a verify command's namespace, and its working directory.
pub const FEEDBACK_VERIFY_WORK: &str = "/orrery/work";
/// The command's `HOME`: a tmpfs of the namespace's own.
const SCRATCH_HOME: &str = "/orrery/home";
/// The system's program and library roots a command may read, read-only, when present.
pub const FEEDBACK_VERIFY_SYSTEM_ROOTS: [&str; 7] = ["/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32"];
/// Covered by an empty read-only directory inside a system root: the administrator's own tree.
pub const FEEDBACK_VERIFY_COVERED: [&str; 1] = ["/usr/local"];
/// The only entries of `/etc` a command may read, when present: the dynamic linker's and alternatives.
pub const FEEDBACK_VERIFY_SYSTEM_FILES: [&str; 5] = [
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/alternatives",
    "/etc/localtime",
];
/// Bytes of each output stream kept; the rest is dropped.
pub const FEEDBACK_ISOLATED_OUTPUT_CAP: usize = 1024 * 1024;
/// The exit code a command stopped at its deadline is given, as `timeout(1)` does.
pub const FEEDBACK_ISOLATED_TIMEOUT_EXIT: i64 = 124;
/// At most this many entries in a work directory; a larger one is refused.
const MAX_ENTRIES: usize = 500_000;
const PROBE_MS: i64 = 30_000;

/// A host entry as it is given to the namespace: bound read-only at its own path, or the same link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackVerifyHostRoot {
    pub path: String,
    /// Set when the entry is a link (`/bin` -> `usr/bin`): the same link is made inside.
    pub link: Option<String>,
}

/// What this host offers to run verify commands on bound inputs ([`system_feedback_verify_isolation`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackVerifyIsolation {
    /// The system's bubblewrap.
    pub bubblewrap: String,
    /// Its `--version`, recorded with each receipt.
    pub version: String,
    /// Every host entry a command can read, in mount order: system roots, `/etc` entries, toolchain.
    pub host_roots: Vec<FeedbackVerifyHostRoot>,
    /// Directories inside a system root covered by an empty read-only one ([`FEEDBACK_VERIFY_COVERED`]).
    pub covered: Vec<String>,
    /// Directories in the work directory, relative to it, that a verify command gets empty and writable.
    pub scratch: Vec<String>,
}

impl FeedbackVerifyIsolation {
    /// Where each scratch directory is in a verify command's namespace.
    fn scratch_mounts(&self) -> Vec<String> {
        let mount = |path| format!("{FEEDBACK_VERIFY_WORK}/{path}");
        self.scratch.iter().map(mount).collect()
    }
}

/// What one isolated command did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackIsolatedResult {
    pub exit_code: i64,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: i64,
}

fn refuse(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message.as_ref())
}

/// A git runner over the repository that holds the tree. It gives the output without the white space
/// around it.
#[async_trait(?Send)]
pub trait FeedbackTreeGit {
    /// `index`: the index file the command uses, in place of the repository's own.
    async fn git(&self, args: &[&str], index: Option<&str>) -> Result<String>;
}

/// What an entry of a tree or of a directory is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryType {
    Dir,
    File,
    Exec,
    Link,
}

impl EntryType {
    /// As the digest of a work directory spells it.
    fn name(self) -> &'static str {
        match self {
            EntryType::Dir => "dir",
            EntryType::File => "file",
            EntryType::Exec => "exec",
            EntryType::Link => "link",
        }
    }
}

/// One entry of a tree, as `git ls-tree -r` lists it.
#[derive(Debug)]
struct TreeEntry {
    r#type: EntryType,
    oid: String,
}

async fn tree_entries(git: &dyn FeedbackTreeGit, tree: &str) -> Result<IndexMap<String, TreeEntry>> {
    let args = ["ls-tree", "-r", "-z", "--full-tree", "--end-of-options", tree];
    let out = git.git(&args, None).await?;
    let record_of = regexp!(r"^(\d{6}) (\w+) ([0-9a-f]{40,64})\t(.+)$", "s");
    let mut entries = IndexMap::new();
    for record in out.split('\0').filter(|record| !record.is_empty()) {
        let Some(m) = record_of.exec(record) else {
            return Err(refuse("the snapshot's tree could not be read"));
        };
        let field = |at| m.get(at).unwrap_or_default();
        let (kind, path) = (field(2), field(4));
        let r#type = match field(1) {
            "100644" => Some(EntryType::File),
            "100755" => Some(EntryType::Exec),
            "120000" => Some(EntryType::Link),
            _ => None,
        };
        // A submodule (160000) or anything else cannot be materialized from this repository alone.
        let Some(r#type) = r#type.filter(|_| kind == "blob") else {
            return Err(refuse(format!(
                "the snapshot holds {path} as a {kind}, which cannot be bound"
            )));
        };
        let oid = field(3).to_owned();
        entries.insert(path.to_owned(), TreeEntry { r#type, oid });
    }
    Ok(entries)
}

/// Whether `tree` can be materialized here: every entry a file or a link (no submodule).
pub async fn feedback_tree_bindable(git: &dyn FeedbackTreeGit, tree: &str) -> bool {
    tree_entries(git, tree).await.is_ok()
}

/// Write exactly `tree` into `dir` (which must not exist yet, under an existing parent), then
/// prove it ([`prove_feedback_tree`], strictly). `git` runs in the repository that holds the tree,
/// with no hook, fsmonitor or filter driver (the caller's `CONTAINED` and `no_filters`).
pub async fn materialize_feedback_tree(git: &dyn FeedbackTreeGit, tree: &str, dir: &str) -> Result<()> {
    let scratch = scratch_dir("orrery-feedback-materialize-").await?;
    let index = node_path::join(&[&scratch, "index"]);
    let write = async {
        // Attributes from an empty tree: no end-of-line or other conversion of what is written.
        let empty = git
            .git(&["hash-object", "-t", "tree", "-w", "--", "/dev/null"], None)
            .await?;
        git.git(&["read-tree", "--end-of-options", tree], Some(&index)).await?;
        let (attributes, prefix) = (format!("attr.tree={empty}"), format!("--prefix={dir}/"));
        let args = ["-c", &attributes, "checkout-index", "--all", &prefix];
        git.git(&args, Some(&index)).await
    };
    let written = write.await;
    remove(&scratch).await?;
    written?;
    prove_feedback_tree(git, tree, dir, TreeProof::Exact).await
}

async fn scratch_dir(prefix: &str) -> Result<String> {
    fs::mkdtemp(node_path::join(&[&os::tmpdir(), prefix]))
        .await
        .map_err(OrreryError::foreign)
}

async fn remove(dir: &str) -> Result<()> {
    fs::rm(dir, RmOptions::all()).await.map_err(OrreryError::foreign)
}

/// One entry of a walked directory.
#[derive(Debug)]
struct Walked {
    r#type: EntryType,
    content: Content,
    size: u64,
}

#[derive(Debug)]
enum Content {
    None,
    /// The file at this path.
    File(String),
    /// A link's target.
    Target(Vec<u8>),
}

/// Every entry under `dir`, by its path relative to `dir` with `/`, without following links.
/// It blocks, as all below it does.
fn walk(dir: &str) -> Result<IndexMap<String, Walked>> {
    let mut found = IndexMap::new();
    let mut pending = vec![String::new()];
    while let Some(rel) = pending.pop() {
        for name in names_in(&if rel.is_empty() {
            dir.to_owned()
        } else {
            node_path::join(&[dir, &rel])
        })? {
            let name = name
                .into_string()
                .map_err(|_| refuse("the work directory holds a name that is not UTF-8"))?;
            let path = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            let full = node_path::join(&[dir, &path]);
            let info = fs::sync::lstat(&full).map_err(OrreryError::foreign)?;
            if found.len() >= MAX_ENTRIES {
                return Err(refuse("the work directory holds too many entries to bind"));
            }
            let entry = if info.is_directory() {
                pending.push(path.clone());
                Walked {
                    r#type: EntryType::Dir,
                    content: Content::None,
                    size: 0,
                }
            } else if info.is_file() {
                let executable = info.mode & 0o100 != 0;
                Walked {
                    r#type: if executable { EntryType::Exec } else { EntryType::File },
                    content: Content::File(full),
                    size: info.size,
                }
            } else if info.is_symbolic_link() {
                let target = std::fs::read_link(&full).node("readlink", &full)?;
                let target = target.into_os_string().into_encoded_bytes();
                Walked {
                    r#type: EntryType::Link,
                    size: target.len() as u64,
                    content: Content::Target(target),
                }
            } else {
                return Err(refuse(format!(
                    "the work directory holds {path}, which is neither a file, a directory nor a link"
                )));
            };
            found.insert(path, entry);
        }
    }
    Ok(found)
}

/// The names in a directory, in the order Node lists them.
fn names_in(dir: &str) -> Result<Vec<OsString>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir).node("scandir", dir)? {
        names.push(entry.node("scandir", dir)?.file_name());
    }
    names.sort_unstable();
    Ok(names)
}

/// The hash, in hex, of `header` and the entry's content.
fn hash_of<D: Digest>(entry: &Walked, header: &str) -> Result<String> {
    let mut hash = D::new();
    hash.update(header);
    let mut size = 0;
    match &entry.content {
        Content::None => {}
        Content::Target(target) => {
            size += target.len() as u64;
            hash.update(target);
        }
        Content::File(path) => {
            let mut file = File::open(path).node("open", path)?;
            let mut chunk = vec![0; 64 * 1024];
            loop {
                let read = file.read(&mut chunk).node_call("read")?;
                if read == 0 {
                    break;
                }
                size += read as u64;
                hash.update(&chunk[..read]);
            }
        }
    }
    // A file that changed size while it was read is not the file that was listed.
    if size != entry.size {
        return Err(refuse("a file in the work directory changed while it was read"));
    }
    Ok(buffer::to_hex(&hash.finalize()))
}

/// How much of a directory [`prove_feedback_tree`] checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeProof {
    /// The directory holds the tree and nothing else.
    Exact,
    /// Other entries may be there (prepare's outputs).
    Tracked,
}

/// Check `dir` against `tree`: each entry of the tree is there, of the same type and executable
/// bit, with the same blob id (content or link target hashed as git would); with `Exact`, nothing
/// else is there either. With `Tracked`, other entries may be there (prepare's outputs), but every
/// tracked path still is exactly the tree's. A mismatch is a refusal.
pub async fn prove_feedback_tree(git: &dyn FeedbackTreeGit, tree: &str, dir: &str, mode: TreeProof) -> Result<()> {
    let expected = tree_entries(git, tree).await?;
    let format = git.git(&["rev-parse", "--show-object-format"], None).await?;
    let dir = dir.to_owned();
    fs::blocking(move || prove_entries(&expected, format == "sha256", &dir, mode)).await
}

fn prove_entries(expected: &IndexMap<String, TreeEntry>, sha256: bool, dir: &str, mode: TreeProof) -> Result<()> {
    let found = walk(dir)?;
    // In the order they are first met, which is the order they are checked in.
    let mut parents = IndexSet::new();
    for (path, want) in expected {
        parents.extend(path.match_indices('/').map(|(at, _)| &path[..at]));
        let differs = || refuse(format!("the work directory does not hold {path} as the snapshot does"));
        let have = found
            .get(path)
            .filter(|have| have.r#type == want.r#type)
            .ok_or_else(differs)?;
        let header = format!("blob {}\0", have.size);
        let oid = if sha256 {
            hash_of::<sha2::Sha256>(have, &header)?
        } else {
            hash_of::<sha1::Sha1>(have, &header)?
        };
        if oid != want.oid {
            return Err(differs());
        }
    }
    let is_dir = |path: &str| found.get(path).is_some_and(|entry| entry.r#type == EntryType::Dir);
    if let Some(parent) = parents.iter().find(|parent| !is_dir(parent)) {
        return Err(refuse(format!(
            "the work directory does not hold {parent} as a directory"
        )));
    }
    let known = |path: &str| expected.contains_key(path) || parents.contains(path);
    match found.keys().find(|path| mode == TreeProof::Exact && !known(path)) {
        Some(path) => Err(refuse(format!(
            "the work directory holds {path}, which the snapshot does not"
        ))),
        None => Ok(()),
    }
}

/// The content digest of everything under `dir` (see the module comment): `sha256:<hex>`.
pub async fn digest_feedback_work(dir: &str) -> Result<String> {
    let dir = dir.to_owned();
    fs::blocking(move || {
        let mut found = walk(&dir)?;
        found.sort_unstable_keys();
        let mut digest = sha2::Sha256::new();
        for (path, entry) in &found {
            let content = match entry.r#type {
                EntryType::Dir => "-".to_owned(),
                EntryType::File | EntryType::Exec | EntryType::Link => hash_of::<sha2::Sha256>(entry, "")?,
            };
            digest.update(format!("{} {content} {path}\0", entry.r#type.name()));
        }
        Ok(format!("sha256:{}", buffer::to_hex(&digest.finalize())))
    })
    .await
}

/// Make the mount point of each of `scratch` in `work`: a directory, empty, reached through real
/// directories only. `snapshot` is the tree the work directory was written from, when it was, and the
/// repository that holds it. Called once prepare has ended and before the directory is proved and
/// digested, so what is made here (empty directories) is in the digest. A path the tree tracks, or
/// anything already in one of them, is refused: the mount would hide it from the command while the
/// digest still said it was read.
pub async fn prepare_feedback_scratch(
    work: &str,
    scratch: &[String],
    snapshot: Option<(&dyn FeedbackTreeGit, &str)>,
) -> Result<()> {
    if scratch.is_empty() {
        return Ok(());
    }
    let tracked = match snapshot {
        Some((git, tree)) => tree_entries(git, tree).await?,
        None => IndexMap::new(),
    };
    for path in scratch {
        if let Some(issue) = feedback_scratch_path_issue(path) {
            return Err(refuse(format!(
                "the verify scratch directory is not acceptable: {issue}"
            )));
        }
        if tracked.keys().any(|entry| entry == path || is_inside(entry, path)) {
            return Err(refuse(format!(
                "the verify scratch directory {path} holds files the snapshot tracks"
            )));
        }
        let mut at = work.to_owned();
        for segment in path.split('/') {
            at = node_path::join(&[&at, segment]);
            let found = fs::lstat(&at).await.unless("ENOENT").map_err(OrreryError::foreign)?;
            match found {
                None => fs::mkdir_mode(&at, 0o755).await.map_err(OrreryError::foreign)?,
                Some(info) if info.is_directory() => {}
                Some(_) => {
                    return Err(refuse(format!(
                        "the verify scratch directory {path} is, or is reached through, something else than a directory"
                    )));
                }
            }
        }
        if !fs::readdir(&at).await.map_err(OrreryError::foreign)?.is_empty() {
            return Err(refuse(format!(
                "the verify scratch directory {path} is not empty after prepare; a verify command would not see it"
            )));
        }
    }
    Ok(())
}

/// The environment a verify command runs with, and nothing else of the daemon's.
pub fn feedback_isolated_env() -> Vec<(String, String)> {
    let path = own_path()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".to_owned());
    vec![
        ("PATH".to_owned(), path),
        ("HOME".to_owned(), SCRATCH_HOME.to_owned()),
        ("TMPDIR".to_owned(), "/tmp".to_owned()),
        ("LANG".to_owned(), "C.UTF-8".to_owned()),
    ]
}

/// One command to run in a namespace.
#[derive(Debug, Clone, Default)]
pub struct FeedbackIsolatedCommand {
    /// The work directory on the host.
    pub work: String,
    /// Whether the command may write it: only for prepare.
    pub writable: bool,
    pub argv: Vec<String>,
    /// Default: [`feedback_isolated_env`].
    pub env: Option<Vec<(String, String)>>,
    pub signal: Option<AbortSignal>,
    /// No deadline when it is `None` or 0.
    pub timeout_ms: Option<i64>,
}

/// bubblewrap's arguments for a command on its work directory (writable only for prepare).
pub fn feedback_isolated_args(isolation: &FeedbackVerifyIsolation, command: &FeedbackIsolatedCommand) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let mut push = |more: &[&str]| args.extend(more.iter().map(|&arg| arg.to_owned()));
    push(&[
        "--unshare-user",
        "--unshare-ipc",
        "--unshare-pid",
        "--unshare-net",
        "--unshare-uts",
        "--unshare-cgroup-try",
        "--disable-userns",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--clearenv",
    ]);
    for (name, value) in command.env.clone().unwrap_or_else(feedback_isolated_env) {
        push(&["--setenv", &name, &value]);
    }
    // System roots first, then the covers inside them, then what is bound in `/etc` or a toolchain.
    let mut bind = |system: bool| {
        for root in &isolation.host_roots {
            if FEEDBACK_VERIFY_SYSTEM_ROOTS.contains(&root.path.as_str()) != system {
                continue;
            }
            match &root.link {
                Some(link) => push(&["--symlink", link, &root.path]),
                None => push(&["--ro-bind", &root.path, &root.path]),
            }
        }
        if system {
            for cover in &isolation.covered {
                push(&["--tmpfs", cover]);
            }
        }
    };
    bind(true);
    bind(false);
    push(&[
        "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--dir", "/orrery",
    ]);
    push(&["--tmpfs", SCRATCH_HOME]);
    let mount = if command.writable { "--bind" } else { "--ro-bind" };
    push(&[mount, &command.work, FEEDBACK_VERIFY_WORK]);
    if !command.writable {
        for path in isolation.scratch_mounts() {
            push(&["--tmpfs", &path]);
        }
    }
    for cover in &isolation.covered {
        push(&["--remount-ro", cover]);
    }
    push(&["--remount-ro", "/", "--chdir", FEEDBACK_VERIFY_WORK, "--"]);
    args.extend(command.argv.iter().cloned());
    args
}

/// Why an isolated command was killed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stopped {
    Timeout,
    Cancelled,
}

/// Run a command in a namespace on its work directory (see the module comment). Resolves once
/// bubblewrap has exited: past `timeout_ms` the command is killed and given
/// [`FEEDBACK_ISOLATED_TIMEOUT_EXIT`]; on `signal` it is killed and the call fails with `CANCELLED`,
/// the stop confirmed by that exit. A bubblewrap that could not be started is an error: nothing ran.
pub async fn run_feedback_isolated(
    isolation: &FeedbackVerifyIsolation,
    command: FeedbackIsolatedCommand,
) -> Result<FeedbackIsolatedResult> {
    const SIGKILL: i32 = 9;
    let started = Instant::now();
    if command.argv.first().is_none_or(String::is_empty) {
        return Err(refuse("an isolated command needs a command"));
    }
    let signal = command.signal.clone().unwrap_or_else(AbortSignal::never);
    if signal.aborted() {
        return Err(OrreryError::new(ErrorCode::Cancelled, "cancelled"));
    }
    let options = SpawnOptions {
        env: Some(Vec::new()),
        stdin: ChildStream::Ignore,
        ..SpawnOptions::default()
    };
    let child = spawn(
        &isolation.bubblewrap,
        feedback_isolated_args(isolation, &command),
        options,
    )
    .map_err(|error| refuse(format!("bubblewrap could not be started: {error}")))?;
    let handle = child.handle.clone();
    let ended = async {
        tokio::join!(
            child.handle.exited(),
            read_prefix(child.stdout, FEEDBACK_ISOLATED_OUTPUT_CAP),
            read_prefix(child.stderr, FEEDBACK_ISOLATED_OUTPUT_CAP),
        )
    };
    let mut ended = std::pin::pin!(ended);
    let deadline = async {
        match command.timeout_ms {
            Some(ms @ 1..) => tokio::time::sleep(Duration::from_millis(ms.unsigned_abs())).await,
            _ => std::future::pending().await,
        }
    };
    let first = tokio::select! {
        biased;
        _ = signal.wait() => Err(Stopped::Cancelled),
        ended = &mut ended => Ok(ended),
        () = deadline => Err(Stopped::Timeout),
    };
    let ((exit, (stdout, _), (stderr, _)), stopped) = match first {
        Ok(ended) => (ended, None),
        Err(why) => {
            handle.kill(SIGKILL);
            (ended.await, Some(why))
        }
    };
    let killed = exit.signal.map_or(1, |signal| 128 + i64::from(signal));
    let (mut exit_code, mut stderr) = (exit.code.map_or(killed, i64::from), buffer::to_utf8(&stderr));
    match stopped {
        None => {}
        Some(Stopped::Timeout) => {
            exit_code = FEEDBACK_ISOLATED_TIMEOUT_EXIT;
            stderr.push_str("\n[orrery] stopped at its deadline");
        }
        Some(Stopped::Cancelled) => {
            let reason = signal.reason().unwrap_or(AbortReason::Default).to_js_string();
            return Err(OrreryError::new(ErrorCode::Cancelled, reason).with_details(json!({ "cancel": "confirmed" })));
        }
    }
    Ok(FeedbackIsolatedResult {
        exit_code,
        stdout: buffer::to_utf8(&stdout),
        stderr,
        duration_ms: started.elapsed().as_millis() as i64,
    })
}

/// The probe a namespace runs: refused write to the work directory, writable scratch, then the tables.
fn probe_script() -> String {
    [
        &format!("if ( : > {FEEDBACK_VERIFY_WORK}/.orrery-probe ) 2>/dev/null; then echo work-writable; exit 3; fi"),
        r#": > "$HOME/.orrery-probe" || exit 4"#,
        r#": > "$TMPDIR/.orrery-probe" || exit 5"#,
        "cat /proc/self/mountinfo || exit 6",
        "echo ---",
        "cat /proc/net/dev || exit 7",
    ]
    .join("\n")
}

/// Why a probe's output does not show the isolation a verify command needs, or `None` when it does.
pub fn feedback_probe_problem(isolation: &FeedbackVerifyIsolation, result: &FeedbackIsolatedResult) -> Option<String> {
    if result.exit_code != 0 {
        return Some(format!("the probe exited {}", result.exit_code));
    }
    let mut parts = result.stdout.split("\n---\n");
    let (mounts, net) = (parts.next().unwrap_or_default(), parts.next());
    let Some(net) = net else {
        return Some("the probe gave no network table".to_owned());
    };
    // mountinfo: id parent major:minor root mount-point options ...
    let mut options: IndexMap<&str, Vec<&str>> = IndexMap::new();
    let mut types: IndexMap<&str, Option<&str>> = IndexMap::new();
    for line in mounts.split('\n') {
        if let [_, _, _, _, point, flags, ref more @ ..] = line.split(' ').collect::<Vec<_>>()[..] {
            options.insert(point, flags.split(',').collect());
            // ... optional fields, `-`, then the filesystem type.
            types.insert(point, more.iter().skip_while(|&&field| field != "-").nth(1).copied());
        }
    }
    let bound = isolation.host_roots.iter().filter(|root| root.link.is_none());
    let read_only: Vec<&str> = [FEEDBACK_VERIFY_WORK, "/"]
        .into_iter()
        .chain(bound.map(|root| root.path.as_str()))
        .chain(isolation.covered.iter().map(String::as_str))
        .collect();
    let is_read_only = |point: &str| options.get(point).is_some_and(|flags| flags.contains(&"ro"));
    if let Some(point) = read_only.iter().find(|point| !is_read_only(point)) {
        return Some(format!("the probe's mount table does not show {point} read-only"));
    }
    let scratch = isolation.scratch_mounts();
    let is_scratch = |point: &str| {
        let is_writable = options.get(point).is_some_and(|flags| flags.contains(&"rw"));
        is_writable && types.get(point) == Some(&Some("tmpfs"))
    };
    if let Some(point) = scratch.iter().find(|point| !is_scratch(point)) {
        return Some(format!(
            "the probe's mount table does not show {point} as writable scratch"
        ));
    }
    // Exactly those, scratch and the namespace's own /proc and /dev: nothing else of the host's.
    let expected = |point: &str| {
        read_only.contains(&point)
            || scratch.iter().any(|mount| mount == point)
            || ["/tmp", SCRATCH_HOME, "/proc", "/dev"].contains(&point)
            || point.starts_with("/proc/")
            || point.starts_with("/dev/")
    };
    if let Some(point) = options.keys().find(|point| !expected(point)) {
        return Some(format!(
            "the probe's mount table shows {point}, which a verify command is not given"
        ));
    }
    let devices = net
        .split('\n')
        .skip(2)
        .filter_map(|line| string::trim(line).split(':').next());
    if !devices.filter(|name| !name.is_empty()).eq(["lo"]) {
        return Some("the probe's namespace has a network device besides loopback".to_owned());
    }
    None
}

/// Show that a verify command on `work` would run as the module comment says; a refusal otherwise.
pub async fn probe_feedback_verify_isolation(isolation: &FeedbackVerifyIsolation, work: &str) -> Result<()> {
    let command = FeedbackIsolatedCommand {
        work: work.to_owned(),
        argv: vec!["/bin/sh".to_owned(), "-c".to_owned(), probe_script()],
        timeout_ms: Some(PROBE_MS),
        ..FeedbackIsolatedCommand::default()
    };
    let result = run_feedback_isolated(isolation, command).await?;
    match feedback_probe_problem(isolation, &result) {
        Some(problem) => Err(refuse(format!("verify inputs cannot be bound on this host: {problem}"))),
        None => Ok(()),
    }
}

/// Whether `path` is `root` or a directory it is in.
fn is_above(path: &str, root: &str) -> bool {
    path == "/" || is_inside(root, path) || root == path
}

fn is_inside(path: &str, root: &str) -> bool {
    path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))
}

/// Why `path` may not be a toolchain directory, or `None` when it may: it must be an absolute,
/// real directory (no link on the way), and neither a private root (`/etc`, a home, `/var`, `/tmp`,
/// `/run`, ...) nor above or inside one, nor `/opt`, `/usr` or `/usr/local` whole or above them.
/// The configuration checks the same of the text alone.
pub async fn feedback_toolchain_problem(path: &str) -> Result<Option<String>> {
    if !path.starts_with('/') || path != node_path::join(&[path]) || (path.len() > 1 && path.ends_with('/')) {
        return Ok(Some(format!("{path} is not an absolute, normal path")));
    }
    let (home, tmp) = (os::homedir().map_err(OrreryError::foreign)?, os::tmpdir());
    let mut private = FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS.iter().copied().chain([&*home, &*tmp]);
    if private.any(|root| is_above(path, root) || is_inside(path, root)) {
        return Ok(Some(format!(
            "{path} is, holds or is inside a directory a verify command may not read"
        )));
    }
    if FEEDBACK_TOOLCHAIN_WHOLE_ROOTS.iter().any(|root| is_above(path, root)) {
        let roots = FEEDBACK_TOOLCHAIN_WHOLE_ROOTS.join(", ");
        return Ok(Some(format!("{path} is, or holds, {roots} whole")));
    }
    if fs::realpath(path).await.ok().as_deref() != Some(path) {
        return Ok(Some(format!("{path} is not a directory's own path")));
    }
    let info = fs::lstat(path).await.map_err(OrreryError::foreign)?;
    Ok((!info.is_directory()).then(|| format!("{path} is not a directory")))
}

/// The host entries present here, as they are given to the namespace, with `toolchain` last.
async fn host_roots(toolchain: &[String]) -> Result<Vec<FeedbackVerifyHostRoot>> {
    let mut roots = Vec::new();
    for path in FEEDBACK_VERIFY_SYSTEM_ROOTS
        .into_iter()
        .chain(FEEDBACK_VERIFY_SYSTEM_FILES)
    {
        let Ok(info) = fs::lstat(path).await else { continue };
        let link = if info.is_symbolic_link() {
            Some(fs::readlink(path).await.map_err(OrreryError::foreign)?)
        } else if info.is_directory() || info.is_file() {
            None
        } else {
            continue;
        };
        let path = path.to_owned();
        roots.push(FeedbackVerifyHostRoot { path, link });
    }
    for path in toolchain {
        if let Some(problem) = feedback_toolchain_problem(path).await? {
            return Err(refuse(format!("the verify toolchain is not acceptable: {problem}")));
        }
        let path = path.clone();
        roots.push(FeedbackVerifyHostRoot { path, link: None });
    }
    Ok(roots)
}

/// What this host offers to bind verify inputs, or `None` when it offers nothing: not Linux, no
/// bubblewrap the system installed, a toolchain directory [`feedback_toolchain_problem`] refuses, or a
/// probe on an empty work directory that does not pass. `toolchain` names the directories, beyond
/// the system's, that verify commands need (a language runtime's install, say); nothing else of
/// the host is offered. `scratch` names the directories of the work directory a verify command gets
/// empty and writable; the probe shows them on an empty one.
pub async fn system_feedback_verify_isolation(
    toolchain: &[String],
    scratch: &[String],
) -> Result<Option<FeedbackVerifyIsolation>> {
    if !cfg!(target_os = "linux") {
        return Ok(None);
    }
    let Some(bubblewrap) = system_bubblewrap() else {
        return Ok(None);
    };
    let dir = scratch_dir("orrery-verify-probe-").await?;
    let isolation = offered_isolation(bubblewrap, toolchain, scratch, &dir).await;
    remove(&dir).await?;
    Ok(isolation.ok())
}

async fn offered_isolation(
    bubblewrap: String,
    toolchain: &[String],
    scratch: &[String],
    work: &str,
) -> Result<FeedbackVerifyIsolation> {
    let version = ExecFile::new(&bubblewrap, ["--version"])
        .clear_env()
        .timeout(Duration::from_millis(PROBE_MS.unsigned_abs()))
        .run()
        .await?;
    let mut covered = Vec::new();
    for path in FEEDBACK_VERIFY_COVERED {
        if fs::lstat(path).await.is_ok_and(|info| info.is_directory()) {
            covered.push(path.to_owned());
        }
    }
    let isolation = FeedbackVerifyIsolation {
        bubblewrap,
        version: string::trim(&version.stdout).to_owned(),
        host_roots: host_roots(toolchain).await?,
        covered,
        scratch: scratch.to_vec(),
    };
    prepare_feedback_scratch(work, scratch, None).await?;
    probe_feedback_verify_isolation(&isolation, work).await?;
    Ok(isolation)
}
