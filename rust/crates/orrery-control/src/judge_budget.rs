//! The daemon's qualified judge budget (#701, item 2 of the activation plan): the one place that may
//! present the plain-rule judge's daily budget as durable.
//!
//! `daemon_judge_budget` (`orrery_judge::judge_budget`, #1029) keeps the count at
//! `<store>/review-judge/budget.json` and a high-water mark at
//! `<anchor>/review-judge/budget-anchor.json`, so restoring the store from a backup cannot hand back
//! budget that was already spent. On its own it is not durable, because it only checks that the two
//! paths are spelled apart. This module enforces what that primitive cannot, at construction, and again
//! before every reservation:
//!
//! - **A supported platform.** Linux and macOS only. Windows (and anything else) is unavailable: the
//!   replacement protocol syncs the directory, which is not verified there, so the judge stays off.
//! - **A per-machine anchor directory that Orrery chose,** never a configured path: a per-user state
//!   directory outside every workspace, one directory per workspace identity
//!   ([`judge_budget_anchor_dir`]). It is created owner-only (0700), and refused if it is a link, not a
//!   directory, not the daemon user's, or open to anyone else.
//! - **Physically separate directories.** Both are resolved to their real paths, and the file-system
//!   identity (device and inode) of every directory from each up to the root is compared: neither
//!   directory may be, or be inside, the other. So a symbolic link, a bind mount or a second name for the
//!   same directory cannot place the anchor inside the store, or the store inside the anchor.
//! - **Outside every supported restore.** Every restore Orrery supports writes only inside the store or a
//!   store it creates beside it ([`supported_restore_roots`]): carry-forward and its format backups
//!   (`<store>/format-backups/`), the SQLite switch back, `orrery store sqlite restore`
//!   (`<store>/metadata.sqlite`), workspace identity repair, and `orrery store sqlite convert`, which
//!   copies the store into `<store>-sqlite`. The anchor must lie outside all of them. So restoring any of
//!   them cannot restore the anchor, and a budget rolled back with the store is refused until the owner
//!   initializes it again, which spends that day.
//! - **Checked where the ledger is written.** The primitive runs the storage check
//!   (`Storage::ledger_separated`) before it creates a directory, once it holds the budget lock, and again
//!   just before each rename. The check looks at the actual parents of both ledger files
//!   (`review-judge`): plain directories at their real paths, the store and anchor directories still the
//!   ones qualified, and by device and inode no supported restore root, `<store>-sqlite` included, above
//!   the anchor's ledger, and no anchor above the store's. Anything else refuses the operation and leaves
//!   the ledger as it was.
//! - **Read-only status.** [`inspect_judge_budget`] runs the same checks without creating the anchor
//!   directory or taking the lock, and reports whether the budget is uninitialized, ready, or refused.
//!
//! What durable claims, and its scope. A budget file put back by any restore Orrery supports, or by
//! copying an older store or budget file into place, is refused, and so is a clock moved back before a day
//! the anchor records. This holds for the supported topology: the store and the anchor directory are
//! ordinary local directories, the anchor directory is the one Orrery chose under the user's own state
//! directory, and nothing other than Orrery rearranges their directories while the daemon runs. The
//! storage check is a check at points in time (before the directories are created, once the lock is held,
//! just before each rename), not a hold on the directories. So it does not claim to defend against a
//! process of the same user swapping a ledger directory for a link, or mounting something over it, in the
//! instant between the last check and the rename, nor against mounts added above either directory while
//! the daemon runs; such a process can rewrite the files directly anyway. Also not covered: rolling back
//! both the store and the anchor to the same earlier pair (for example restoring a whole disk or home
//! directory from an image or snapshot that holds both), the same boundary as #1029's coordinated
//! rollback. The two may share a file system.
//!
//! Nothing here turns the judge on. Activation (item 3a) prepares the judge with this budget and refuses
//! unless it is durable.
//!
//! From daemon/src/judge-budget.ts.

use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::node_path::{SEP, basename, dirname, is_absolute, join, resolve, win32};
use orrery_base::{LocalBoxFuture, OrreryError, Result};
use orrery_js::regexp;
use orrery_judge::judge_budget::{
    DaemonJudgeBudgetDirs, DaemonJudgeBudgetOptions, FileJudgeBudget, JUDGE_BUDGET_FILENAME, JudgeBudget,
    JudgeBudgetInitResult, JudgeBudgetIo, JudgeBudgetRefusal, JudgeBudgetState, JudgeClock, daemon_judge_budget,
};
use orrery_sys::first_run_windows::{WindowsDirectoryMode, windows_directory, windows_private_child, windows_write};
use orrery_sys::fs::{self, Stat};
use orrery_sys::{SysResult, SysResultExt as _, os, process};

/// The platforms whose replacement protocol (write, sync, rename, sync the directory) is verified.
pub const JUDGE_BUDGET_PLATFORMS: [&str; 2] = ["linux", "darwin"];

/// Whether Windows may keep the budget durably (#701). The Windows ledger replaces the plain file steps
/// with the first-run native layer ([`WindowsLedgerBoundary`]): protected owner-only DACLs on creation, a
/// DACL and ancestry check of both directories before every reservation, and a flushed temporary file
/// renamed by handle. It stays `false`, and Windows stays [`JudgeBudgetUnavailableReason::Platform`], until
/// that replacement is accepted as the budget's durability evidence on Windows.
pub const JUDGE_BUDGET_WINDOWS_DURABLE: bool = false;

/// What a converted store's name ends with, beside its source: `CONVERTED_STORE_SUFFIX` of
/// store/src/store-convert.ts.
const CONVERTED_STORE_SUFFIX: &str = "-sqlite";

const ANCHORS: &str = "orca-judge-budget-anchors"; // rename-keep: existing budget anchors live under this name

/// The subdirectory of both ledger files: the budget and its anchor share its name.
const LEDGER_DIR: &str = JUDGE_BUDGET_FILENAME[0];

/// The first-run native Windows layer, as the budget uses it. Each call fails on anything it cannot
/// verify.
pub trait WindowsLedgerBoundary {
    /// Verifies an existing directory: a plain directory, owned by this user, with a protected owner-only
    /// DACL.
    fn directory(&self, path: &str) -> Result<()>;
    /// Creates one directory, under an existing parent, with a protected owner-only DACL. Never adopts
    /// one.
    fn mkdir_private(&self, path: &str) -> Result<()>;
    /// Replaces `budget.json` or `budget-anchor.json`: owner-only temporary file, flushed, renamed by
    /// handle, flushed.
    fn replace(&self, path: &str, text: &str) -> Result<()>;
}

/// The real native layer. Elsewhere than on Windows each call fails.
struct NativeWindowsBoundary;

impl WindowsLedgerBoundary for NativeWindowsBoundary {
    fn directory(&self, path: &str) -> Result<()> {
        windows_directory(path, WindowsDirectoryMode::Directory).map(drop)
    }

    fn mkdir_private(&self, path: &str) -> Result<()> {
        windows_private_child(path, None).map(drop)
    }

    fn replace(&self, path: &str, text: &str) -> Result<()> {
        windows_write(path, text, true)
    }
}

/// Verifies `dir` with the native layer when it is there, and says whether it is.
async fn verified_if_there(windows: &dyn WindowsLedgerBoundary, dir: &str) -> Result<bool> {
    let verified = match fs::lstat(dir).await {
        Ok(_) => windows.directory(dir),
        Err(error) => Err(error.into()),
    };
    match verified {
        Ok(()) => Ok(true),
        Err(error) if error.is_errno("ENOENT") => Ok(false),
        Err(error) => Err(error),
    }
}

/// The budget's file steps on Windows: the native replacement and private directories. The plain steps are
/// refused.
struct WindowsLedgerIo(Rc<dyn WindowsLedgerBoundary>);

fn not_on_windows() -> Result<()> {
    Err(OrreryError::plain("not used on Windows"))
}

#[async_trait(?Send)]
impl JudgeBudgetIo for WindowsLedgerIo {
    async fn write_synced(&self, _path: &str, _text: &str) -> Result<()> {
        not_on_windows()
    }

    async fn rename(&self, _from: &str, _to: &str) -> Result<()> {
        not_on_windows()
    }

    async fn sync_directory(&self, _dir: &str) -> Result<()> {
        not_on_windows()
    }

    fn replace<'a>(&'a self, path: &'a str, text: &'a str) -> Option<LocalBoxFuture<'a, Result<()>>> {
        Some(Box::pin(async move { self.0.replace(path, text) }))
    }

    fn mkdir_private<'a>(&'a self, dir: &'a str) -> Option<LocalBoxFuture<'a, Result<()>>> {
        Some(Box::pin(async move {
            if verified_if_there(&*self.0, dir).await? {
                return Ok(());
            }
            self.0.mkdir_private(dir)
        }))
    }
}

fn is_workspace_id(text: &str) -> bool {
    regexp!("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$", "i").test(text)
}

/// Why this machine cannot keep the budget durably.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgeBudgetUnavailableReason {
    /// Not Linux or macOS, nor Windows once its native layer is accepted
    /// ([`JUDGE_BUDGET_WINDOWS_DURABLE`]).
    Platform,
    /// The workspace identity is not one.
    Workspace,
    /// The store directory is missing, a link, or not a directory.
    Store,
    /// The anchor directory could not be created, or is a link, not a directory, not this user's, or not
    /// private.
    Anchor,
    /// The anchor is, or is inside, the store or a supported restore's target, or the store is inside the
    /// anchor.
    NotSeparate,
}

impl JudgeBudgetUnavailableReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Platform => "platform",
            Self::Workspace => "workspace",
            Self::Store => "store",
            Self::Anchor => "anchor",
            Self::NotSeparate => "not-separate",
        }
    }
}

/// Why no qualified budget was handed out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QualifiedJudgeBudgetReason {
    Unavailable(JudgeBudgetUnavailableReason),
    /// Only from [`existing_judge_budget`], when no budget was created or it is refused.
    NotReady,
}

impl QualifiedJudgeBudgetReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable(reason) => reason.as_str(),
            Self::NotReady => "not-ready",
        }
    }
}

impl From<JudgeBudgetUnavailableReason> for QualifiedJudgeBudgetReason {
    fn from(reason: JudgeBudgetUnavailableReason) -> Self {
        Self::Unavailable(reason)
    }
}

/// A judge's budget with the owner's steps, as [`FileJudgeBudget`] has them.
#[async_trait(?Send)]
pub trait OwnerJudgeBudget: JudgeBudget {
    async fn initialize(&self) -> JudgeBudgetInitResult;
    async fn replace(&self) -> JudgeBudgetInitResult;
}

#[derive(Clone)]
pub enum QualifiedJudgeBudget {
    Durable {
        /// Reports durable. It is an `Rc<dyn JudgeBudget>` wherever one is wanted.
        budget: Rc<dyn OwnerJudgeBudget>,
        store_dir: String,
        anchor_dir: String,
    },
    Unavailable {
        reason: QualifiedJudgeBudgetReason,
    },
}

/// The budget on disk once its storage is qualified.
struct DurableJudgeBudget(FileJudgeBudget);

#[async_trait(?Send)]
impl JudgeBudget for DurableJudgeBudget {
    async fn reserve(&self, key: &str, limit: i64) -> bool {
        self.0.reserve(key, limit).await
    }

    fn durable(&self) -> bool {
        true
    }
}

#[async_trait(?Send)]
impl OwnerJudgeBudget for DurableJudgeBudget {
    async fn initialize(&self) -> JudgeBudgetInitResult {
        self.0.initialize().await
    }

    async fn replace(&self) -> JudgeBudgetInitResult {
        self.0.replace().await
    }
}

/// The process's own, where not given.
#[derive(Clone, Debug, Default)]
pub struct JudgeBudgetEnvironment {
    pub platform: Option<&'static str>,
    pub home: Option<String>,
    pub env: Option<HashMap<String, String>>,
}

impl JudgeBudgetEnvironment {
    fn platform(&self) -> &'static str {
        self.platform.unwrap_or(os::PLATFORM)
    }

    fn variable(&self, name: &str) -> Option<String> {
        match &self.env {
            Some(env) => env.get(name).cloned(),
            None => std::env::var_os(name).map(|value| value.to_string_lossy().into_owned()),
        }
    }
}

/// Where Orrery keeps the budget anchors on this machine for this user: `$XDG_STATE_HOME` (or
/// `~/.local/state`) on Linux, `~/Library/Application Support` on macOS, then
/// `orca-judge-budget-anchors`; `%LOCALAPPDATA%\Orrery\judge-budget-anchors` on Windows (not roamed). `None`
/// on any other platform, and when the user's home cannot be told.
pub fn judge_budget_anchor_root(environment: &JudgeBudgetEnvironment) -> Option<String> {
    let platform = environment.platform();
    let home = match &environment.home {
        Some(home) => home.clone(),
        None => os::homedir().ok()?,
    };
    if platform == "win32" {
        let local = environment.variable("LOCALAPPDATA")?;
        return win32::is_absolute(&local).then(|| win32::join(&[&local, "Orrery", "judge-budget-anchors"]));
    }
    if !JUDGE_BUDGET_PLATFORMS.contains(&platform) || !is_absolute(&home) {
        return None;
    }
    if platform == "darwin" {
        return Some(join(&[&home, "Library", "Application Support", ANCHORS]));
    }
    let xdg = environment.variable("XDG_STATE_HOME").filter(|xdg| is_absolute(xdg));
    let state = xdg.unwrap_or_else(|| join(&[&home, ".local", "state"]));
    Some(join(&[&state, ANCHORS]))
}

/// The anchor directory for one workspace: `<root>/<workspace id>`.
pub fn judge_budget_anchor_dir(workspace_id: &str, environment: &JudgeBudgetEnvironment) -> Option<String> {
    let root = judge_budget_anchor_root(environment)?;
    let join = if environment.platform() == "win32" {
        win32::join
    } else {
        join
    };
    is_workspace_id(workspace_id).then(|| join(&[&root, &workspace_id.to_lowercase()]))
}

/// The directories a supported restore or conversion writes in, for a store at `store_dir` (a real path).
/// The anchor must be outside every one of them. Keep this list in step with the store's restore and
/// convert operations.
pub fn supported_restore_roots(store_dir: &str) -> [String; 2] {
    [store_dir.to_owned(), format!("{store_dir}{CONVERTED_STORE_SUFFIX}")]
}

fn within(parent: &str, child: &str) -> bool {
    child
        .strip_prefix(parent)
        .is_some_and(|rest| rest.is_empty() || parent.ends_with(SEP) || rest.starts_with(SEP))
}

/// `path` is, or is inside, the store or another supported restore's target, or the store is inside it.
fn overlaps(store_dir: &str, path: &str) -> bool {
    supported_restore_roots(store_dir).iter().any(|root| within(root, path)) || within(path, store_dir)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    dev: u64,
    ino: u64,
}

impl From<Stat> for Identity {
    fn from(Stat { dev, ino, .. }: Stat) -> Self {
        Identity { dev, ino }
    }
}

/// The identities of `path` (a real path) and every directory above it, up to the root.
async fn lineage(path: &str) -> SysResult<Vec<Identity>> {
    let mut out = Vec::new();
    let mut at = path;
    loop {
        out.push(fs::stat(at).await?.into());
        if dirname(at) == at {
            return Ok(out);
        }
        at = dirname(at);
    }
}

/// `path` with its deepest existing ancestor resolved to its real path, or `None` if that cannot be read.
async fn real_as_far_as_exists(path: &str) -> Option<String> {
    let mut rest = Vec::new();
    let mut at = path;
    loop {
        match fs::realpath(at).await {
            Ok(real) => {
                rest.push(&*real);
                rest.reverse();
                return Some(join(&rest));
            }
            Err(error) if !error.is("ENOENT") || dirname(at) == at => return None,
            Err(_) => rest.push(basename(at)),
        }
        at = dirname(at);
    }
}

/// A plain directory: a link, or a junction on Windows, is not one.
async fn plain_directory(path: &str) -> Option<Stat> {
    fs::lstat(path).await.ok().filter(Stat::is_directory)
}

/// A plain directory that is also this user's and owner-only: by uid and mode, or on Windows (`windows`) by
/// the native layer's DACL, owner and ancestry check.
async fn private_directory(path: &str, windows: Option<&dyn WindowsLedgerBoundary>) -> Option<Identity> {
    let info = plain_directory(path).await?;
    match windows {
        Some(windows) => windows.directory(path).ok()?,
        None if process::getuid() != Some(info.uid) || info.mode & 0o077 != 0 => return None,
        None => {}
    }
    Some(info.into())
}

/// Where a ledger file's parent is, for a directory at a real path: its `review-judge` subdirectory when
/// that is a plain directory at exactly that real path, the directory itself while the subdirectory does not
/// exist yet, and `None` for anything else (a link, a file, another real path, unreadable).
async fn ledger_parent(dir: &str) -> SysResult<Option<String>> {
    let sub = join(&[dir, LEDGER_DIR]);
    let Some(info) = fs::lstat(&sub).await.unless("ENOENT")? else {
        return Ok(Some(dir.to_owned()));
    };
    if !info.is_directory() {
        return Ok(None);
    }
    // Gone since: as if it had not been there.
    Ok(match fs::realpath(&sub).await.unless("ENOENT")? {
        Some(real) => (real == sub).then_some(sub),
        None => Some(dir.to_owned()),
    })
}

/// The nearest existing directory at or above `path` (a path with real existing ancestors).
async fn nearest_existing(path: &str) -> SysResult<&str> {
    let mut at = path;
    while let Err(error) = fs::stat(at).await {
        if !error.is("ENOENT") || dirname(at) == at {
            return Err(error);
        }
        at = dirname(at);
    }
    Ok(at)
}

struct Storage {
    /// The store's real path.
    store_dir: String,
    /// The anchor directory's real path (or, while it does not exist, its path through its real existing
    /// ancestors).
    anchor_dir: String,
    store_id: Identity,
    /// `None` while the anchor directory does not exist (read-only inspection).
    anchor_id: Option<Identity>,
    /// Windows only: the native layer that checks the anchor directory and its ledger directory.
    windows: Option<Rc<dyn WindowsLedgerBoundary>>,
}

impl Storage {
    /// The storage check, at construction and inside every locked budget operation: the store and anchor
    /// directories are still the ones qualified; each ledger's actual parent (`review-judge`, or the
    /// directory while that is missing) is a plain directory at its real path; no directory from the
    /// anchor's ledger parent up to the root is the store, the store converted beside it, or any other
    /// supported restore root (by device and inode, and by real path); and no directory from the store's
    /// ledger parent up to the root is the anchor directory. Anything that cannot be read refuses.
    async fn ledger_separated(&self) -> bool {
        self.compare().await.unwrap_or(false)
    }

    async fn compare(&self) -> Result<bool> {
        let (store_dir, anchor_dir) = (&*self.store_dir, &*self.anchor_dir);
        let store = plain_directory(store_dir).await.map(Identity::from);
        if store != Some(self.store_id) {
            return Ok(false);
        }
        if self.anchor_id.is_some() {
            let windows = self.windows.as_deref();
            if private_directory(anchor_dir, windows).await != self.anchor_id {
                return Ok(false);
            }
            // Windows: the anchor's ledger directory is checked by the native layer too, once it exists.
            if let Some(windows) = windows {
                verified_if_there(windows, &join(&[anchor_dir, LEDGER_DIR])).await?;
            }
        } else if fs::lstat(anchor_dir).await.unless("ENOENT")?.is_some() {
            // Appeared since: inspect again.
            return Ok(false);
        }
        let store_ledger = ledger_parent(store_dir).await?;
        let anchor_ledger = match self.anchor_id {
            Some(_) => ledger_parent(anchor_dir).await?,
            None => Some(anchor_dir.to_owned()),
        };
        let (Some(store_ledger), Some(anchor_ledger)) = (store_ledger, anchor_ledger) else {
            return Ok(false);
        };
        if overlaps(store_dir, &anchor_ledger) {
            return Ok(false);
        }
        let mut root_ids: Vec<Identity> = Vec::new();
        for root in supported_restore_roots(store_dir) {
            root_ids.extend(fs::stat(root).await.unless("ENOENT")?.map(Identity::from));
        }
        let (store_line, anchor_line) = tokio::try_join!(lineage(&store_ledger), async {
            match self.anchor_id {
                Some(_) => lineage(&anchor_ledger).await,
                None => lineage(nearest_existing(&anchor_ledger).await?).await,
            }
        })?;
        if anchor_line.iter().any(|id| root_ids.contains(id)) {
            return Ok(false);
        }
        Ok(self.anchor_id.is_none_or(|anchor| !store_line.contains(&anchor)))
    }

    /// The budget in this storage, which it checks again in every locked operation.
    fn budget(
        self: &Rc<Self>,
        options: &QualifiedJudgeBudgetOptions,
    ) -> Result<FileJudgeBudget, JudgeBudgetUnavailableReason> {
        let dirs = DaemonJudgeBudgetDirs {
            state_dir: self.store_dir.clone(),
            anchor_dir: self.anchor_dir.clone(),
        };
        let native = || {
            let windows = self.windows.clone()?;
            Some(Rc::new(WindowsLedgerIo(windows)) as Rc<dyn JudgeBudgetIo>)
        };
        let storage = Rc::clone(self);
        let options = DaemonJudgeBudgetOptions {
            now: options.now.clone(),
            io: options.io.clone().or_else(native),
            lock_timeout_ms: options.lock_timeout_ms,
            check: Some(Rc::new(move || {
                let storage = Rc::clone(&storage);
                Box::pin(async move { Ok(storage.ledger_separated().await) })
            })),
        };
        daemon_judge_budget(&dirs, options).map_err(|_| JudgeBudgetUnavailableReason::NotSeparate)
    }
}

#[derive(Clone, Default)]
pub struct QualifiedJudgeBudgetOptions {
    /// The store directory (the configuration's, resolved).
    pub store_dir: String,
    /// The store's workspace identity.
    pub workspace_id: String,
    pub environment: JudgeBudgetEnvironment,
    /// Tests only: an anchor directory instead of the per-user one. It must still pass every check.
    pub anchor_dir: Option<String>,
    /// Tests only.
    pub now: Option<JudgeClock>,
    /// Tests only.
    pub io: Option<Rc<dyn JudgeBudgetIo>>,
    pub lock_timeout_ms: Option<u64>,
    /// Tests only: the Windows native layer, instead of the real one.
    pub windows: Option<Rc<dyn WindowsLedgerBoundary>>,
    /// Tests only: whether Windows may keep the budget durably, instead of
    /// [`JUDGE_BUDGET_WINDOWS_DURABLE`].
    pub windows_durable: Option<bool>,
}

/// Creates the anchor directory and what is missing above it, for this user alone.
async fn create_anchor(path: &str, windows: Option<&dyn WindowsLedgerBoundary>) -> Result<()> {
    let Some(windows) = windows else {
        fs::mkdir_all_mode(path, 0o700).await?;
        return Ok(());
    };
    // Each missing level is created owner-only by the native layer, never adopted.
    let mut missing = Vec::new();
    let mut at = path;
    while let Err(error) = fs::lstat(at).await {
        if !error.is("ENOENT") || dirname(at) == at {
            return Err(error.into());
        }
        missing.push(at);
        at = dirname(at);
    }
    missing.iter().rev().try_for_each(|dir| windows.mkdir_private(dir))
}

/// Find and check the two directories. Creates the anchor directory only with `create`.
async fn locate(
    options: &QualifiedJudgeBudgetOptions,
    create: bool,
) -> Result<Rc<Storage>, JudgeBudgetUnavailableReason> {
    use JudgeBudgetUnavailableReason::{Anchor, NotSeparate, Platform, Store, Workspace};
    let platform = options.environment.platform();
    let mut native: Option<Rc<dyn WindowsLedgerBoundary>> = None;
    if platform == "win32" {
        if !options.windows_durable.unwrap_or(JUDGE_BUDGET_WINDOWS_DURABLE) {
            return Err(Platform);
        }
        native = Some(
            options
                .windows
                .clone()
                .unwrap_or_else(|| Rc::new(NativeWindowsBoundary)),
        );
    } else if !JUDGE_BUDGET_PLATFORMS.contains(&platform) {
        return Err(Platform);
    }
    let windows = native.as_deref();
    if !is_workspace_id(&options.workspace_id) {
        return Err(Workspace);
    }
    let chosen = match &options.anchor_dir {
        Some(dir) => Some(dir.clone()).filter(|dir| !dir.is_empty()),
        None => judge_budget_anchor_dir(&options.workspace_id, &options.environment),
    };
    let chosen = chosen.ok_or(Anchor)?;

    // The store: an existing plain directory, at its real path.
    let given_store = resolve(&[&options.store_dir]);
    let store_id = plain_directory(&given_store).await.ok_or(Store)?.into();
    let store_dir = fs::realpath(&given_store).await.map_err(|_| Store)?;

    // Inside the store or a restore target, as spelled or through a link above it: refused before anything
    // is created.
    let given_anchor = resolve(&[&chosen]);
    let spelled = real_as_far_as_exists(&given_anchor).await.ok_or(NotSeparate)?;
    if overlaps(&store_dir, &given_anchor) || overlaps(&store_dir, &spelled) {
        return Err(NotSeparate);
    }

    let there = fs::lstat(&given_anchor).await.unless("ENOENT").map_err(|_| Anchor)?;
    if there.is_none() && create {
        create_anchor(&given_anchor, windows).await.map_err(|_| Anchor)?;
    }
    let (anchor_dir, anchor_id) = if there.is_some() || create {
        let id = private_directory(&given_anchor, windows).await.ok_or(Anchor)?;
        (fs::realpath(&given_anchor).await.map_err(|_| Anchor)?, Some(id))
    } else {
        (spelled, None)
    };
    let storage = Storage {
        store_dir,
        anchor_dir,
        store_id,
        anchor_id,
        windows: native,
    };
    if !storage.ledger_separated().await {
        return Err(NotSeparate);
    }
    Ok(Rc::new(storage))
}

/// The daemon's budget, qualified: durable only when every prerequisite above holds, and every locked budget
/// operation checks the storage again. Creates the anchor directory if it is missing, nothing else. Never
/// fails. The owner's `orrery judge budget init` and `reset` use it, so they and the daemon share the files.
pub async fn qualified_judge_budget(options: &QualifiedJudgeBudgetOptions) -> QualifiedJudgeBudget {
    qualify(options, true)
        .await
        .unwrap_or_else(|reason| QualifiedJudgeBudget::Unavailable { reason })
}

/// For session preparation (#701 activation review): the qualified budget only when the owner already
/// created it (`orrery judge budget init`) and it is ready. Creates nothing (no anchor directory, no budget
/// file, no lock) and takes no lock to look; anything else is `NotReady`, and the session opens without a
/// judge. Only a reservation, at a judge call, writes the budget, and only one that already exists.
pub async fn existing_judge_budget(options: &QualifiedJudgeBudgetOptions) -> QualifiedJudgeBudget {
    qualify(options, false)
        .await
        .unwrap_or_else(|reason| QualifiedJudgeBudget::Unavailable { reason })
}

async fn qualify(
    options: &QualifiedJudgeBudgetOptions,
    create: bool,
) -> Result<QualifiedJudgeBudget, QualifiedJudgeBudgetReason> {
    let storage = locate(options, create).await?;
    if !create && storage.anchor_id.is_none() {
        return Err(QualifiedJudgeBudgetReason::NotReady);
    }
    let inner = storage.budget(options)?;
    if !create && !matches!(inner.inspect().await, JudgeBudgetState::Ready { .. }) {
        return Err(QualifiedJudgeBudgetReason::NotReady);
    }
    Ok(QualifiedJudgeBudget::Durable {
        budget: Rc::new(DurableJudgeBudget(inner)),
        store_dir: storage.store_dir.clone(),
        anchor_dir: storage.anchor_dir.clone(),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JudgeBudgetInspection {
    Eligible {
        store_dir: String,
        anchor_dir: String,
        /// Whether the anchor directory exists yet (`init` creates it).
        anchor_created: bool,
        budget: JudgeBudgetState,
    },
    Unavailable {
        reason: JudgeBudgetUnavailableReason,
    },
}

/// Read-only: whether this machine can keep the budget durably, and what the budget's files say. Creates
/// nothing, takes no lock. `Ready` is the state a reservation would accept; `Refused` needs
/// `orrery judge budget reset`.
pub async fn inspect_judge_budget(options: &QualifiedJudgeBudgetOptions) -> JudgeBudgetInspection {
    inspect(options)
        .await
        .unwrap_or_else(|reason| JudgeBudgetInspection::Unavailable { reason })
}

async fn inspect(options: &QualifiedJudgeBudgetOptions) -> Result<JudgeBudgetInspection, JudgeBudgetUnavailableReason> {
    let storage = locate(options, false).await?;
    let anchor_created = storage.anchor_id.is_some();
    let budget = if anchor_created {
        storage.budget(options)?.inspect().await
    } else {
        // No anchor yet: a budget file without one is refused; none at all is uninitialized.
        let [dir, name] = JUDGE_BUDGET_FILENAME;
        match fs::lstat(join(&[&storage.store_dir, dir, name])).await {
            Err(error) if error.is("ENOENT") => JudgeBudgetState::Uninitialized,
            _ => JudgeBudgetState::Refused {
                reason: JudgeBudgetRefusal::Anchor,
            },
        }
    };
    Ok(JudgeBudgetInspection::Eligible {
        store_dir: storage.store_dir.clone(),
        anchor_dir: storage.anchor_dir.clone(),
        anchor_created,
        budget,
    })
}

/// Plain words for an unavailable budget, for the owner's command line.
pub fn describe_judge_budget_unavailable(reason: impl Into<QualifiedJudgeBudgetReason>) -> &'static str {
    use JudgeBudgetUnavailableReason::{Anchor, NotSeparate, Platform, Store, Workspace};
    use QualifiedJudgeBudgetReason::{NotReady, Unavailable};
    match reason.into() {
        NotReady => {
            "The plain-language rule judge's budget has not been created, or it was refused. Run `orrery judge budget status` to see which."
        }
        Unavailable(Platform) => {
            "The plain-language rule judge's budget cannot be kept durably on this platform, so the judge is not available here. It is supported on Linux and macOS; Windows is not supported yet, or this daemon has no Windows native layer."
        }
        Unavailable(Workspace) => {
            "This store has no valid workspace identity, so the judge's budget has nowhere to keep its anchor."
        }
        Unavailable(Store) => {
            "The store directory is missing, is a link, or is not a directory, so the judge's budget cannot be kept there."
        }
        Unavailable(Anchor) => {
            "Orrery could not create or trust the per-user directory that holds the judge budget's anchor. It must be a plain directory owned by you and open to no one else."
        }
        Unavailable(NotSeparate) => {
            "The judge budget's anchor directory is inside the store (or the store is inside it), so restoring the store could roll the budget back. The anchor must be outside the store."
        }
    }
}
