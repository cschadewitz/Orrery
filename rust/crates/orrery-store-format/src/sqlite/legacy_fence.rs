//! Keeping released Orrery versions that never read the format marker out of a store switched to
//! SQLite (#339).
//!
//! v0.7.0 and v0.6.0 open a standalone store without looking at `store-format.json`, so the SQLite
//! epoch alone does not stop them: they would open the file metadata the switch leaves behind, which
//! no longer keeps up, and write to it. The switch therefore takes every path they read before they
//! write and puts a *marker* there that is not what they expect:
//!
//! - `private-execution/.execution-key` and `private-workflows/.execution-key`: the key is
//!   hard-linked to `.execution-key.sqlite` (`protected_file` in orrery-sys, where this Orrery looks
//!   for it) and a marker file that is not a 32-byte key takes its place. v0.7.0 reads these keys
//!   while it starts, finds them unreadable, and refuses (`RUN_STATE`) before its first write.
//! - the collection files (`requests.json`, `work-items.json`, `plans.json`, `dependencies.json`,
//!   `risks.json`, `decisions.json`): a marker file that is not a JSON array, which their reads
//!   reject; the writes are read-modify-write under a lock, so they fail before writing.
//! - the log directories (`runs`, `plans`): a marker *file*, so creating or reading anything in them
//!   fails (`EEXIST`, `ENOTDIR`); v0.6.0 opens one of these, or a collection, before its first write.
//! - `workflows` (pinned workflow versions written before 0.7, still read by this Orrery): moved to
//!   `workflows.sqlite` ([`SQLITE_LEGACY_WORKFLOWS_DIR`], where orrery-store reads it), with a marker
//!   file in its place.
//! - the artifact index `artifacts/index.jsonl`: a marker *directory* (`EISDIR`). The blobs beside it
//!   stay where they are; this Orrery's SQLite backend uses them.
//!
//! The other originals go to `<store>/.sqlite-switch/aside/` (keys stay as the hard link), with a
//! journal naming the switch, until the marker publishes the switch; then they are dropped, since the
//! database and the switch's backup hold them. Every step is reversible until then:
//! [`unfence_legacy_metadata`] puts each original back and removes each marker, which is how a refused
//! or interrupted switch leaves the store on files exactly as it was.
//!
//! The keys and the collection files are replaced by one rename each, so there is never a moment when
//! they are missing. A log directory or the artifact index is renamed aside before its marker goes in;
//! for that instant the path is absent, which matters only to a released Orrery started inside that
//! instant whose earlier reads (keys, collections) did not already stop it.

use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, Json, LocalBoxFuture, OrreryError, Result, json, node_path};
use orrery_js::{json as js, uri};
pub use orrery_store::SQLITE_LEGACY_WORKFLOWS_DIR;
use orrery_sys::durable_file::{create_durable, sync_directory};
use orrery_sys::fs::{self, RmOptions};
use orrery_sys::protected_file::SQLITE_KEY_FILE;
use orrery_sys::{SysResultExt as _, crypto};

pub const SQLITE_SWITCH_DIR: &str = ".sqlite-switch";
const JOURNAL: &str = "journal.json";
const ASIDE: &str = "aside";
// rename-keep-start: a fence marker is compared byte for byte with what existing stores hold
/// What a marker says, for a person who finds one.
pub const LEGACY_FENCE_NOTE: &str = "This ORCA store keeps its metadata in SQLite (metadata.sqlite); this file only keeps ORCA versions from before 0.7.1 out of it.";
const MARKER_README: &str = "ORCA-SQLITE-STORE.json";

fn marker() -> String {
    js::stringify(&json!({ "orcaStore": "sqlite", "note": LEGACY_FENCE_NOTE })) + "\n"
}
// rename-keep-end

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FenceKind {
    Key,
    File,
    Dir,
    Relocate,
    Index,
}

#[derive(Clone, Copy, Debug)]
pub struct Fence {
    pub path: &'static str,
    kind: FenceKind,
}

/// In the order they are put in place: the keys first, since they stop v0.7.0 earliest.
pub const LEGACY_FENCES: [Fence; 12] = {
    use FenceKind::*;
    const fn fence(path: &'static str, kind: FenceKind) -> Fence {
        Fence { path, kind }
    }
    [
        fence("private-execution/.execution-key", Key),
        fence("private-workflows/.execution-key", Key),
        fence("requests.json", File),
        fence("work-items.json", File),
        fence("plans.json", File),
        fence("dependencies.json", File),
        fence("risks.json", File),
        fence("decisions.json", File),
        fence("runs", Dir),
        fence("plans", Dir),
        fence("workflows", Relocate),
        fence("artifacts/index.jsonl", Index),
    ]
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqliteSwitchJournal {
    pub sqlite_id: String,
    pub backup: String,
    /// `to: "files"`: the switch back from SQLite to files (`switch_store_to_files`), whose metadata
    /// was written out to [`staged_files_dir`] before this journal. Otherwise a switch to SQLite.
    pub to_files: bool,
    /// The database file this switch started from or built (`<dev>:<ino>:<birth time in ns>` of
    /// `metadata.sqlite` when the journal was written, `<dev>:<ino>` where the platform cannot vouch
    /// for a birth time; see `database_identity`): recovery keeps, fences or drops only that file,
    /// never a replacement that happens to be bound to the same store or reused its inode. Always
    /// written; a switch to SQLite journaled by an earlier build has none and is judged by its binding
    /// alone, and a switch back without a birth time is kept for review rather than settled (#1344).
    pub database: Option<String>,
}

impl SqliteSwitchJournal {
    fn read(value: &Json) -> Option<Self> {
        let text = |name: &str| value.get(name)?.as_str().map(str::to_owned);
        let to_files = match value.get("to") {
            None => false,
            Some(to) if to == "files" => true,
            Some(_) => return None,
        };
        let database = text("database");
        // A switch back always names its database; a switch to SQLite may be older than that.
        if value.get("format")?.as_f64()? != 1.0 || database.is_none() && (to_files || value.get("database").is_some())
        {
            return None;
        }
        Some(SqliteSwitchJournal {
            sqlite_id: text("sqliteId")?,
            backup: text("backup")?,
            to_files,
            database,
        })
    }

    fn write(&self) -> String {
        let mut value = json!({ "format": 1, "sqliteId": self.sqlite_id, "backup": self.backup });
        if self.to_files {
            value["to"] = "files".into();
        }
        if let Some(database) = &self.database {
            value["database"] = database.clone().into();
        }
        js::stringify(&value) + "\n"
    }
}

/// Where the switch back to files writes the file metadata before it restores it into place.
pub fn staged_files_dir(store_dir: &str) -> String {
    node_path::join(&[&sqlite_switch_dir(store_dir), "files"])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    File,
    Dir,
}

async fn kind_of(path: &str) -> Result<Option<Found>> {
    let Some(info) = fs::lstat(path).await.unless("ENOENT")? else {
        return Ok(None);
    };
    if info.is_symbolic_link() {
        let link = OrreryError::new(ErrorCode::StoreFormat, format!("{path} is a link"));
        return Err(link.with_details(json!({ "reason": "UNREADABLE" })));
    }
    Ok(Some(if info.is_directory() { Found::Dir } else { Found::File }))
}

/// Whether `path` is a marker this module put there.
async fn is_marker(path: &str) -> Result<bool> {
    let file = match kind_of(path).await? {
        Some(Found::Dir) => node_path::join(&[path, MARKER_README]),
        Some(Found::File) => path.to_owned(),
        None => return Ok(false),
    };
    Ok(fs::read_text(file).await.is_ok_and(|text| text == marker()))
}

fn beside(path: &str) -> String {
    format!("{path}.{}.fence", crypto::random_uuid())
}

async fn write_marker_file(path: &str) -> Result<()> {
    let tmp = beside(path);
    create_durable(&tmp, marker()).await?;
    Ok(fs::rename(tmp, path).await?)
}

async fn write_marker_dir(path: &str) -> Result<()> {
    let tmp = beside(path);
    fs::mkdir_mode(&tmp, 0o700).await?;
    create_durable(node_path::join(&[&tmp, MARKER_README]), marker()).await?;
    Ok(fs::rename(tmp, path).await?)
}

pub fn sqlite_switch_dir(store_dir: &str) -> String {
    node_path::join(&[store_dir, SQLITE_SWITCH_DIR])
}

fn journal_file(store_dir: &str) -> String {
    node_path::join(&[&sqlite_switch_dir(store_dir), JOURNAL])
}

pub async fn read_sqlite_switch_journal(store_dir: &str) -> Result<Option<SqliteSwitchJournal>> {
    let file = journal_file(store_dir);
    let Some(text) = fs::read_text(&file).await.unless("ENOENT")? else {
        return Ok(None);
    };
    let journal = js::parse(&text).ok().as_ref().and_then(SqliteSwitchJournal::read);
    journal.map(Some).ok_or_else(|| {
        OrreryError::new(
            ErrorCode::StoreFormat,
            format!("{file} is damaged; restore the store from its format backup."),
        )
        .with_details(json!({ "reason": "DAMAGED", "storeDir": store_dir }))
    })
}

/// Record, durably, that a switch is about to fence the store; before the first marker.
pub async fn begin_sqlite_switch_journal(store_dir: &str, journal: &SqliteSwitchJournal) -> Result<()> {
    prepare_sqlite_switch_dir(store_dir).await?;
    record_sqlite_switch_journal(store_dir, journal).await
}

/// A fresh, empty switch directory (with its `aside/`), before anything is written into it. Only under
/// the format lock, with no journal: what an earlier switch left without one never fenced or restored
/// anything.
pub async fn prepare_sqlite_switch_dir(store_dir: &str) -> Result<()> {
    let dir = sqlite_switch_dir(store_dir);
    fs::rm(&dir, RmOptions::all()).await?;
    fs::mkdir_all_mode(node_path::join(&[&dir, ASIDE]), 0o700).await?;
    Ok(())
}

/// Write the journal into the prepared switch directory, durably.
pub async fn record_sqlite_switch_journal(store_dir: &str, journal: &SqliteSwitchJournal) -> Result<()> {
    create_durable(journal_file(store_dir), journal.write()).await?;
    sync_directory(sqlite_switch_dir(store_dir)).await?;
    Ok(sync_directory(store_dir).await?)
}

/// Drop the journal and the originals set aside: the switch is published, or rolled back.
pub async fn end_sqlite_switch_journal(store_dir: &str) -> Result<()> {
    fs::rm(sqlite_switch_dir(store_dir), RmOptions::all()).await?;
    Ok(sync_directory(store_dir).await?)
}

/// Runs after each path (tests: interruption points).
pub type PathHook = Rc<dyn Fn(&str) -> LocalBoxFuture<'static, Result<()>>>;

async fn after(step: Option<&PathHook>, path: &str) -> Result<()> {
    match step {
        Some(step) => step(path).await,
        None => Ok(()),
    }
}

/// Put every marker in place, setting the originals aside. Idempotent: a path that already holds its
/// marker is left as it is.
pub async fn fence_legacy_metadata(store_dir: &str, after_step: Option<&PathHook>) -> Result<()> {
    for fence in LEGACY_FENCES {
        if !is_marker(&at(store_dir, fence)).await? {
            put_up(store_dir, fence).await?;
        }
        after(after_step, fence.path).await?;
    }
    Ok(sync_directory(aside_dir(store_dir)).await?)
}

async fn put_up(store_dir: &str, fence: Fence) -> Result<()> {
    let path = at(store_dir, fence);
    let parent = node_path::join(&[&path, ".."]);
    let found = kind_of(&path).await?;
    let kept = kept_path(store_dir, fence);
    match fence.kind {
        FenceKind::Key => match found {
            Some(Found::Dir) => return Err(unexpected(&path)),
            // The directory exists only once a record was written; nothing to keep a key for then.
            None => return Ok(()),
            Some(Found::File) => {
                if kind_of(&kept).await?.is_none() {
                    fs::link(&path, &kept).await?;
                }
                write_marker_file(&path).await?;
            }
        },
        FenceKind::File => {
            match found {
                Some(Found::Dir) => return Err(unexpected(&path)),
                Some(Found::File) if kind_of(&kept).await?.is_none() => fs::link(&path, &kept).await?,
                _ => {}
            }
            write_marker_file(&path).await?;
        }
        FenceKind::Dir | FenceKind::Relocate | FenceKind::Index => {
            if found.is_some() {
                if found != Some(fence.holds()) {
                    return Err(unexpected(&path));
                }
                if kind_of(&kept).await?.is_some() {
                    return Err(unexpected(&kept));
                }
                fs::rename(&path, &kept).await?;
            } else if fence.kind == FenceKind::Relocate && kind_of(&kept).await?.is_none() {
                // Always there on a switched store, so this Orrery never reads the marker in its place.
                fs::mkdir_mode(&kept, 0o700).await?;
            }
            if fence.kind == FenceKind::Index {
                write_marker_dir(&path).await?;
            } else {
                write_marker_file(&path).await?;
            }
        }
    }
    Ok(sync_directory(parent).await?)
}

/// Undo [`fence_legacy_metadata`], path by path in reverse: each original back where it was, each
/// marker gone. Refuses (`INTERRUPTED`) where something other than a marker now stands at a path whose
/// original was set aside, rather than choose between them.
pub async fn unfence_legacy_metadata(store_dir: &str) -> Result<()> {
    for fence in LEGACY_FENCES.into_iter().rev() {
        take_down(store_dir, fence).await?;
    }
    // Every directory a rename or unlink above touched, so the rollback is durable before the caller
    // drops the journal that would otherwise redo it.
    let mut touched = IndexSet::from([store_dir.to_owned(), aside_dir(store_dir)]);
    touched.extend(LEGACY_FENCES.map(|fence| node_path::join(&[store_dir, fence.path, ".."])));
    for dir in touched {
        sync_directory(dir).await.unless("ENOENT")?;
    }
    Ok(())
}

async fn take_down(store_dir: &str, fence: Fence) -> Result<()> {
    let path = at(store_dir, fence);
    let kept = kept_path(store_dir, fence);
    let marked = is_marker(&path).await?;
    let original = kind_of(&kept).await?;
    if fence.kind == FenceKind::Key {
        if marked {
            if original != Some(Found::File) {
                return Err(conflict(store_dir, &path));
            }
            fs::rename(&kept, &path).await?;
        } else if original == Some(Found::File) {
            // The marker never went in: the key is still there, and the link to it goes.
            let link = fs::lstat(&kept).await?.ino;
            if !fs::lstat(&path).await.is_ok_and(|info| info.ino == link) {
                return Err(conflict(store_dir, &path));
            }
            fs::unlink(&kept).await?;
        }
        return Ok(());
    }
    if marked {
        remove_marker(&path, fence).await?;
        if original.is_some() {
            fs::rename(&kept, &path).await?;
        } else if fence.kind == FenceKind::File {
            fs::unlink(&path).await?;
        }
    } else if original.is_some() {
        match kind_of(&path).await? {
            None => fs::rename(&kept, &path).await?,
            Some(Found::File) if fence.kind == FenceKind::File => {
                // Never replaced: the aside copy is a link to it.
                if fs::lstat(&kept).await?.ino != fs::lstat(&path).await?.ino {
                    return Err(conflict(store_dir, &path));
                }
                fs::unlink(&kept).await?;
            }
            Some(_) => return Err(conflict(store_dir, &path)),
        }
    }
    Ok(())
}

/// Clears the way for a directory or the index. A file's marker stays until something takes its place.
async fn remove_marker(path: &str, fence: Fence) -> Result<()> {
    match fence.kind {
        FenceKind::Index => {
            let whole = RmOptions {
                recursive: true,
                ..RmOptions::default()
            };
            fs::rm(path, whole).await?;
        }
        FenceKind::Dir | FenceKind::Relocate => fs::unlink(path).await?,
        FenceKind::Key | FenceKind::File => {}
    }
    Ok(())
}

/// The switch back to files (#339): every marker replaced by the file metadata written out to `staged`
/// ([`staged_files_dir`]), in the reverse of the fence's order, so the keys, which stop v0.7.0
/// earliest, come back last. Each step is idempotent, and [`fence_legacy_metadata`] undoes any prefix
/// of them (setting what was restored aside):
///
/// - a key: its link `.execution-key.sqlite` renamed over the marker (one rename, never missing);
/// - a collection file: the staged file renamed over the marker, or the marker removed when the
///   collection is empty;
/// - `runs`, `plans`: the marker file removed, then the staged directory renamed into place;
/// - `workflows`: the marker removed, then `workflows.sqlite` renamed back;
/// - the artifact index: the marker directory removed, then the staged index renamed into place.
///
/// Refuses (`INTERRUPTED`) where neither a marker nor what this restores stands at a path.
pub async fn restore_legacy_metadata(store_dir: &str, staged: &str, after_step: Option<&PathHook>) -> Result<()> {
    for fence in LEGACY_FENCES.into_iter().rev() {
        restore(store_dir, staged, fence).await?;
        after(after_step, fence.path).await?;
    }
    Ok(())
}

async fn restore(store_dir: &str, staged: &str, fence: Fence) -> Result<()> {
    let path = at(store_dir, fence);
    let parent = node_path::join(&[&path, ".."]);
    let marked = is_marker(&path).await?;
    // The keys and the workflows never left the store.
    let source = match fence.kind {
        FenceKind::Key | FenceKind::Relocate => kept_path(store_dir, fence),
        _ => node_path::join(&[staged, fence.path]),
    };
    match fence.kind {
        FenceKind::Key => {
            let from = kind_of(&source).await?;
            if !marked {
                return if from.is_some() {
                    Err(conflict(store_dir, &path))
                } else {
                    Ok(())
                };
            }
            if from != Some(Found::File) {
                return Err(conflict(store_dir, &path));
            }
            fs::rename(&source, &path).await?;
        }
        FenceKind::File => {
            if !marked {
                return Ok(());
            }
            if kind_of(&source).await? == Some(Found::File) {
                fs::rename(&source, &path).await?;
            } else {
                fs::unlink(&path).await?;
            }
        }
        FenceKind::Dir | FenceKind::Relocate | FenceKind::Index => {
            if marked {
                remove_marker(&path, fence).await?;
            }
            let now = kind_of(&path).await?;
            let from = kind_of(&source).await?;
            let want = Some(fence.holds());
            if now.is_none() && from == want {
                fs::rename(&source, &path).await?;
            } else if now.is_some() && now != want {
                return Err(conflict(store_dir, &path));
            }
        }
    }
    Ok(sync_directory(parent).await?)
}

/// Every path holds its marker (or, for a key directory that has none, has nothing).
pub async fn legacy_fence_complete(store_dir: &str) -> Result<bool> {
    for fence in LEGACY_FENCES {
        let path = at(store_dir, fence);
        if is_marker(&path).await? || fence.kind == FenceKind::Key && kind_of(&path).await?.is_none() {
            continue;
        }
        return Ok(false);
    }
    Ok(true)
}

/// The store's files as they were before the fence went in, for comparing with a snapshot taken before
/// it: each original read where it was set aside, each key from its link, markers left out. A write
/// that landed during the fence shows up as a difference.
pub async fn unfenced_paths(store_dir: &str) -> Result<IndexMap<String, String>> {
    let aside = aside_dir(store_dir);
    let mut out = IndexMap::new();
    for name in fs::readdir(&aside).await.unless("ENOENT")?.unwrap_or_default() {
        let path = uri::decode_component(&name).ok_or_else(|| OrreryError::plain("URI malformed"))?;
        out.insert(path, node_path::join(&[&aside, &name]));
    }
    for fence in LEGACY_FENCES {
        let kept = kept_path(store_dir, fence);
        if matches!(fence.kind, FenceKind::Key | FenceKind::Relocate) && kind_of(&kept).await? == Some(fence.holds()) {
            out.insert(fence.path.to_owned(), kept);
        }
    }
    Ok(out)
}

impl Fence {
    /// What an original is.
    fn holds(self) -> Found {
        match self.kind {
            FenceKind::Dir | FenceKind::Relocate => Found::Dir,
            FenceKind::Key | FenceKind::File | FenceKind::Index => Found::File,
        }
    }
}

fn at(store_dir: &str, fence: Fence) -> String {
    node_path::join(&[store_dir, fence.path])
}

fn aside_dir(store_dir: &str) -> String {
    node_path::join(&[&sqlite_switch_dir(store_dir), ASIDE])
}

/// Where an original is kept while the fence stands: set aside, linked beside it (a key), or
/// (workflows) moved for good.
fn kept_path(store_dir: &str, fence: Fence) -> String {
    match fence.kind {
        FenceKind::Key => node_path::join(&[store_dir, fence.path, "..", SQLITE_KEY_FILE]),
        FenceKind::Relocate => node_path::join(&[store_dir, SQLITE_LEGACY_WORKFLOWS_DIR]),
        _ => node_path::join(&[&aside_dir(store_dir), &uri::encode_component(fence.path)]),
    }
}

fn unexpected(path: &str) -> OrreryError {
    let message = format!(
        "{path} is not what an Orrery store keeps there, so the store was not switched. Nothing else was changed."
    );
    OrreryError::new(ErrorCode::StoreFormat, message).with_details(json!({ "reason": "UNREADABLE", "path": path }))
}

fn conflict(store_dir: &str, path: &str) -> OrreryError {
    let message = format!(
        "An interrupted switch between files and SQLite left {path} changed since it began, so it cannot be undone automatically. Restore the store from the backup its switch took (see {}).",
        journal_file(store_dir)
    );
    let details = json!({ "reason": "INTERRUPTED", "storeDir": store_dir, "path": path });
    OrreryError::new(ErrorCode::StoreFormat, message).with_details(details)
}
