//! Tool-call telemetry records (#1000), kept per run and session beside the run's other data.
//!
//! Files, on either metadata backend, like claims and leases:
//!
//! ```text
//! <store>/diagnostics/                          0700; agents may not touch it (C4-01 `noAccess`)
//! <store>/diagnostics/tool-calls/<run>/<session>.jsonl   0600, one record per line
//! <store>/diagnostics/tool-calls/<run>/<session>.deleted session deleted: refuse late records
//! <store>/diagnostics/tool-calls/.deleted/<run>          run deleted: refuse late records
//! <store>/diagnostics/tool-calls/.locks/<run>.lock       the run's lock, outside its directory
//! ```
//!
//! This is a new directory, not a change to any file the store already has: the store's format epoch
//! is unchanged, an Orrery that predates it ignores the directory, and a store copy (backup,
//! carryover, SQLite conversion) copies it with the rest of the store.
//!
//! **Boundary.** Only Orrery writes here. The whole `diagnostics/` directory is in the store's
//! agent-denied set (`orreryProtectedPaths` in the CLI), so no agent tool may read or write it; a hook
//! hands its lines to Orrery through a spool in Orrery's private directory instead (`hook_telemetry` in
//! orrery-agents). Owner-only modes alone do not stop a process of the same user, so every open here is
//! also checked: directories are made owner-only and must be real directories (not links), owned by
//! this user and not open to group or others; files are opened without following links and must be
//! regular files of this user, owner-only, with one name. Anything else is refused, never read or
//! written through.
//!
//! **POSIX only.** Those checks rest on `O_NOFOLLOW` and POSIX owners and modes, which Windows does not
//! have. On Windows the file store refuses every operation (`NOT_SUPPORTED`), and the backends keep no
//! telemetry store at all ([`file_tool_telemetry_store`]), so nothing is recorded and the CLI says so.
//!
//! **Serialization.** Every change to a run (an append, a deletion, an expiry sweep of it) holds the
//! run's lock, which lives outside the run's directory so that removing the directory never removes a
//! lock somebody holds.
//!
//! **Deletion is final for the scope, from the moment its marker is written.** Deleting a run's (or a
//! session's) records first writes a small marker (a new file, flushed, renamed into place, its
//! directory flushed), then removes the records. What that buys is bounded: the first marker or record
//! under a new directory does not flush every ancestor that was just made, so a power cut right after a
//! first write can lose the marker. An Orrery crash cannot. The marker is authoritative: from then on
//! the scope's records are never listed, exported or counted, and an append for it is refused and
//! dropped, so a live session's late records do not bring deleted diagnostics back. If deletion stops
//! after the marker (a crash, an error), the records still on disk stay hidden and the next
//! [`prune`](ToolTelemetryStore::prune) removes them. If it stops before the marker is written, nothing
//! was deleted, and deleting again is the remedy. Markers are kept for good: the store cannot know that
//! no producer for the run is still alive (a resumed run can open sessions much later), and a marker is
//! a few bytes.
//!
//! **Retention** is enforced when records are read as well as by the sweep: an expired record is never
//! listed or exported, whether or not `prune` has run.
//!
//! Reads parse every line again and skip anything that is not a record, so a torn last line, or a file
//! edited by hand, costs that line and nothing else.

use std::cell::RefCell;
use std::collections::HashSet;

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, OrreryError, Result, finish, json, node_path, system_clock};
use orrery_js::{date, json as js, string};
use orrery_model::DiagnosticsRecord;
use orrery_sys::durable_file::{replace_file, sync_directory};
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs::{self, FileHandle, OpenFlags, RmOptions, Stat};
use orrery_sys::{SysResult, SysResultExt as _, crypto, os, process};

use crate::files::ignore_missing;
use crate::jsonl_log::line_of;
use crate::schemas::{check, parse};

/// The agent-denied diagnostics directory, under the store directory.
pub const DIAGNOSTICS_DIR: &str = "diagnostics";

/// Where records live, under the store directory.
pub const TOOL_TELEMETRY_DIR: &str = if cfg!(windows) {
    "diagnostics\\tool-calls"
} else {
    "diagnostics/tool-calls"
};

/// What to read or remove: one run, or one session of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolTelemetryScope {
    pub run_id: String,
    pub session_id: Option<String>,
}

impl ToolTelemetryScope {
    pub fn run(run_id: impl Into<String>) -> Self {
        ToolTelemetryScope {
            run_id: run_id.into(),
            session_id: None,
        }
    }

    pub fn session(run_id: impl Into<String>, session_id: impl Into<String>) -> Self {
        ToolTelemetryScope {
            run_id: run_id.into(),
            session_id: Some(session_id.into()),
        }
    }

    /// `Some` with the session's records, when `record` is of this scope.
    fn holds(&self, record: &DiagnosticsRecord) -> bool {
        record.run_id() == self.run_id && self.session_id.as_deref().is_none_or(|id| record.session_id() == id)
    }
}

/// Times are `Date.getTime()`: milliseconds since the epoch.
#[async_trait(?Send)]
pub trait ToolTelemetryStore {
    /// Append records. Every record must belong to the same run and session. Returns how many were
    /// kept: 0 when that run or session was deleted.
    async fn append(&self, records: Vec<DiagnosticsRecord>) -> Result<usize>;
    /// The unexpired records of a run (or one session of it), in session then ingestion order.
    /// `now` is the system clock's when absent.
    async fn list(&self, scope: &ToolTelemetryScope, now: Option<i64>) -> Result<Vec<DiagnosticsRecord>>;
    /// The runs that have any unexpired records.
    async fn runs(&self, now: Option<i64>) -> Result<Vec<String>>;
    /// Remove a run's records (or one session's), and refuse any that arrive for it later. Returns
    /// how many were removed.
    async fn delete(&self, scope: &ToolTelemetryScope) -> Result<usize>;
    /// Remove every record whose `expiresAt` is at or before `now`. Returns how many.
    async fn prune(&self, now: i64) -> Result<usize>;
}

/// The run and session that every one of `records` belongs to; `None` when there are no records.
fn same_scope(records: &[DiagnosticsRecord]) -> Result<Option<(String, String)>> {
    let Some(first) = records.first() else { return Ok(None) };
    let scope = (first.run_id(), first.session_id());
    if records
        .iter()
        .any(|record| (record.run_id(), record.session_id()) != scope)
    {
        let message = "tool telemetry: one append must hold records of one run and session";
        return Err(OrreryError::plain(message));
    }
    Ok(Some((scope.0.to_owned(), scope.1.to_owned())))
}

fn expired(record: &DiagnosticsRecord, now: i64) -> bool {
    // A record whose expiry cannot be read is not kept forever.
    date::parse(record.expires_at()).is_none_or(|at| at <= now)
}

/// A path segment for an id: the id itself when it is plainly safe (Orrery's own ids always are),
/// otherwise a digest of it, so no id can name a path outside its directory or collide with a marker or
/// lock.
pub fn tool_telemetry_segment(id: &str) -> String {
    // No dots: a segment can never end in `.jsonl`, `.deleted` or `.lock`, or start one.
    let safe = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
    if (1..=128).contains(&id.len()) && id.bytes().all(safe) {
        return id.to_owned();
    }
    let digest = crypto::sha256_hex(id);
    format!("x-{}", digest.get(..40).unwrap_or(&digest))
}

/// The lines of `text` that hold something.
fn filled_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').filter(|line| !string::trim(line).is_empty())
}

fn parse_lines(text: &str) -> Vec<DiagnosticsRecord> {
    filled_lines(text)
        .filter_map(|line| parse(js::parse(line).ok()?).ok())
        .collect()
}

fn refused(path: &str, why: &str) -> OrreryError {
    let message = format!("tool telemetry: {path} {why}; it is not Orrery's to read or write, so it is left alone");
    OrreryError::new(ErrorCode::StoreWrite, message).with_details(json!({ "path": path }))
}

fn check_owner(path: &str, stat: &Stat) -> Result<()> {
    if process::getuid().is_some_and(|me| stat.uid != me) {
        return Err(refused(path, "is owned by another user"));
    }
    if !cfg!(windows) && stat.mode & 0o077 != 0 {
        return Err(refused(path, "is open to group or others"));
    }
    Ok(())
}

/// A directory Orrery made: real, this user's, owner-only. `stat` is of the path itself, not of what a
/// link there names.
fn check_directory(path: &str, stat: &Stat) -> Result<()> {
    if stat.is_symbolic_link() || !stat.is_directory() {
        return Err(refused(path, "is not a directory"));
    }
    check_owner(path, stat)
}

/// A file Orrery wrote: regular, this user's, owner-only, one name.
fn check_file(path: &str, stat: &Stat) -> Result<()> {
    if !stat.is_file() {
        return Err(refused(path, "is not a regular file"));
    }
    check_owner(path, stat)?;
    if stat.nlink != 1 {
        return Err(refused(path, "has another name"));
    }
    Ok(())
}

/// Make `path` (owner-only) if it is missing, and check it either way.
async fn ensure_directory(path: &str) -> Result<()> {
    fs::mkdir_mode(path, 0o700).await.unless("EEXIST")?;
    check_directory(path, &fs::lstat(path).await?)
}

/// Check `path` if it exists; false when it does not.
async fn existing_directory(path: &str) -> Result<bool> {
    match fs::lstat(path).await.unless("ENOENT")? {
        Some(stat) => check_directory(path, &stat).map(|()| true),
        None => Ok(false),
    }
}

/// `NONBLOCK` is so that a FIFO or device put where a file should be does not hold the open: it opens at
/// once and then fails the type check. It changes nothing for a regular file, whose reads and writes are
/// ordinary file I/O.
async fn open(path: &str, flags: OpenFlags) -> SysResult<FileHandle> {
    let flags = flags | OpenFlags::NOFOLLOW | OpenFlags::NONBLOCK;
    fs::open_mode(path, flags, 0o600).await
}

/// `handle`, if it is of a file that Orrery wrote.
async fn checked(path: &str, handle: FileHandle) -> Result<FileHandle> {
    check_file(path, &handle.stat().await?)?;
    Ok(handle)
}

async fn read_checked(path: &str) -> Result<Option<String>> {
    let Some(handle) = open(path, OpenFlags::RDONLY).await.unless("ENOENT")? else {
        return Ok(None);
    };
    Ok(Some(checked(path, handle).await?.read_text().await?))
}

async fn is_there(path: &str) -> Result<bool> {
    Ok(fs::lstat(path).await.unless("ENOENT")?.is_some())
}

async fn unlink_if_present(path: &str) -> Result<()> {
    Ok(ignore_missing(fs::unlink(path).await)?)
}

async fn list_directory(dir: &str) -> Result<Vec<String>> {
    let mut names = fs::readdir(dir).await.unless("ENOENT")?.unwrap_or_default();
    names.sort_by(|a, b| string::compare(a, b));
    Ok(names)
}

/// The sessions whose files in a run's directory a marker hides.
fn marked_sessions(names: &[String]) -> HashSet<&str> {
    names.iter().filter_map(|name| name.strip_suffix(".deleted")).collect()
}

/// Write a new owner-only file holding `text`, flushed.
async fn write_new(path: &str, text: String) -> Result<()> {
    let handle = open(path, OpenFlags::WRONLY | OpenFlags::CREAT | OpenFlags::EXCL).await?;
    handle.write_file(text).await?;
    handle.sync().await?;
    Ok(handle.close().await?)
}

/// A deletion marker, flushed with its directory before it returns: present means hidden and refused.
async fn write_marker(path: &str, dir: &str, at: i64) -> Result<()> {
    let scratch = format!("{path}.{}.tmp", crypto::random_uuid());
    write_new(&scratch, line_of(&json!({ "deletedAt": date::to_iso_string(at) }))).await?;
    replace_file(&scratch, path).await?;
    Ok(sync_directory(dir).await?)
}

/// Whether this host can keep telemetry: everywhere but Windows. Always the real host; nothing a caller
/// passes can make an unsupported host look supported.
pub const fn tool_telemetry_supported() -> bool {
    !cfg!(windows)
}

pub const TOOL_TELEMETRY_UNSUPPORTED: &str =
    "tool-call diagnostics are not supported on Windows: Orrery cannot open their files there without following links";

/// The file store for a backend, or none on a host where it is not supported, so nothing is recorded.
pub fn file_tool_telemetry_store(store_dir: &str) -> Option<FileToolTelemetryStore> {
    tool_telemetry_supported().then(|| FileToolTelemetryStore::new(store_dir))
}

#[derive(Clone)]
pub struct FileToolTelemetryStore {
    diagnostics: String,
    root: String,
    denied: bool,
}

impl FileToolTelemetryStore {
    pub fn new(store_dir: &str) -> Self {
        FileToolTelemetryStore {
            diagnostics: node_path::join(&[store_dir, DIAGNOSTICS_DIR]),
            root: node_path::join(&[store_dir, TOOL_TELEMETRY_DIR]),
            denied: false,
        }
    }

    /// One that refuses as an unsupported host does, for tests of that path on a supported one.
    pub fn unsupported(store_dir: &str) -> Self {
        FileToolTelemetryStore {
            denied: true,
            ..Self::new(store_dir)
        }
    }

    /// Fail closed where the file checks have no equivalent (see the module comment).
    fn refuse_unsupported(&self) -> Result<()> {
        if self.denied || !tool_telemetry_supported() {
            return Err(OrreryError::new(ErrorCode::NotSupported, TOOL_TELEMETRY_UNSUPPORTED)
                .with_details(json!({ "platform": os::PLATFORM })));
        }
        Ok(())
    }

    fn at(&self, segments: &[&str]) -> String {
        node_path::join(&[&[self.root.as_str()], segments].concat())
    }

    /// The root, checked; false when nothing was ever written.
    async fn rooted(&self) -> Result<bool> {
        Ok(existing_directory(&self.diagnostics).await? && existing_directory(&self.root).await?)
    }

    /// Make (and check) the directories a write needs.
    async fn ensure_root(&self) -> Result<()> {
        ensure_directory(&self.diagnostics).await?;
        ensure_directory(&self.root).await?;
        ensure_directory(&self.at(&[".locks"])).await?;
        ensure_directory(&self.at(&[".deleted"])).await
    }

    /// Every change to one run holds this.
    async fn with_run<T>(&self, segment: &str, work: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        self.ensure_root().await?;
        let lock = self.at(&[".locks", &format!("{segment}.lock")]);
        with_file_lock(lock, &FileLockOptions::default(), async |_| work().await).await
    }

    async fn append_now(&self, records: &[DiagnosticsRecord]) -> Result<usize> {
        let Some((run_id, session_id)) = same_scope(records)? else {
            return Ok(0);
        };
        let mut text = String::new();
        for record in records {
            text += &line_of(&check(record)?);
        }
        let (run, session) = (tool_telemetry_segment(&run_id), tool_telemetry_segment(&session_id));
        self.with_run(&run, async || {
            if is_there(&self.at(&[".deleted", &run])).await? {
                return Ok(0);
            }
            ensure_directory(&self.at(&[&run])).await?;
            if is_there(&self.at(&[&run, &format!("{session}.deleted")])).await? {
                return Ok(0);
            }
            let file = self.at(&[&run, &format!("{session}.jsonl")]);
            let flags = OpenFlags::WRONLY | OpenFlags::APPEND | OpenFlags::CREAT;
            let handle = checked(&file, open(&file, flags).await?).await?;
            handle.write_file(text).await?;
            handle.sync().await?;
            handle.close().await?;
            Ok(records.len())
        })
        .await
    }

    /// The session files of a run that no marker hides; none when the run is marked.
    async fn visible_files(&self, scope: &ToolTelemetryScope) -> Result<Vec<String>> {
        let run = tool_telemetry_segment(&scope.run_id);
        if !self.rooted().await? || is_there(&self.at(&[".deleted", &run])).await? {
            return Ok(Vec::new());
        }
        let dir = self.at(&[&run]);
        if !existing_directory(&dir).await? {
            return Ok(Vec::new());
        }
        let names = list_directory(&dir).await?;
        let marked = marked_sessions(&names);
        let sessions = match &scope.session_id {
            Some(session_id) => vec![tool_telemetry_segment(session_id)],
            None => {
                let sessions = names.iter().filter_map(|name| name.strip_suffix(".jsonl"));
                sessions.map(str::to_owned).collect()
            }
        };
        let visible = sessions.iter().filter(|session| !marked.contains(session.as_str()));
        Ok(visible
            .map(|session| node_path::join(&[&dir, &format!("{session}.jsonl")]))
            .collect())
    }

    async fn read_run(&self, scope: &ToolTelemetryScope) -> Result<Vec<DiagnosticsRecord>> {
        let mut records = Vec::new();
        for file in self.visible_files(scope).await? {
            let Some(text) = read_checked(&file).await? else {
                continue;
            };
            // A digest-named file holds only its own ids; anything else in it is not this scope's.
            records.extend(parse_lines(&text).into_iter().filter(|record| scope.holds(record)));
        }
        Ok(records)
    }

    async fn delete_now(&self, scope: &ToolTelemetryScope) -> Result<usize> {
        let now = system_clock().now();
        let run = tool_telemetry_segment(&scope.run_id);
        self.with_run(&run, async || {
            let removed = self.read_run(scope).await?.len();
            let dir = self.at(&[&run]);
            if let Some(session_id) = &scope.session_id {
                let session = tool_telemetry_segment(session_id);
                ensure_directory(&dir).await?;
                // The marker first, durably: from then on the scope is hidden and refused, and an
                // interrupted removal is finished by prune.
                write_marker(&self.at(&[&run, &format!("{session}.deleted")]), &dir, now).await?;
                unlink_if_present(&self.at(&[&run, &format!("{session}.jsonl")])).await?;
            } else {
                write_marker(&self.at(&[".deleted", &run]), &self.at(&[".deleted"]), now).await?;
                if existing_directory(&dir).await? {
                    fs::rm(&dir, RmOptions::all()).await?;
                }
            }
            Ok(removed)
        })
        .await
    }

    async fn prune_now(&self, now: i64) -> Result<usize> {
        if !self.rooted().await? {
            return Ok(0);
        }
        let mut removed = 0;
        for name in list_directory(&self.root).await? {
            if !name.starts_with('.') {
                removed += self.with_run(&name, async || self.prune_run(&name, now).await).await?;
            }
        }
        Ok(removed)
    }

    /// Expire one run's records, and finish any deletion that stopped after its marker: a marked run's
    /// directory, a marked session's file. Markers stay. The directory goes once empty.
    async fn prune_run(&self, segment: &str, now: i64) -> Result<usize> {
        let dir = self.at(&[segment]);
        if !existing_directory(&dir).await? {
            return Ok(0);
        }
        if is_there(&self.at(&[".deleted", segment])).await? {
            fs::rm(&dir, RmOptions::all()).await?;
            return Ok(0);
        }
        let mut removed = 0;
        let names = list_directory(&dir).await?;
        let marked = marked_sessions(&names);
        for name in &names {
            let path = node_path::join(&[&dir, name]);
            if name.ends_with(".tmp") {
                // A marker or rewrite a crash left half done: never the authoritative copy.
                unlink_if_present(&path).await?;
                continue;
            }
            let Some(session) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if marked.contains(session) {
                unlink_if_present(&path).await?;
                continue;
            }
            let Some(text) = read_checked(&path).await? else {
                continue;
            };
            let records = parse_lines(&text);
            let keep: Vec<_> = records.iter().filter(|record| !expired(record, now)).collect();
            removed += records.len() - keep.len();
            if keep.is_empty() {
                unlink_if_present(&path).await?;
                continue;
            }
            // Nothing expired and nothing unreadable: leave the file exactly as it is.
            if keep.len() == records.len() && filled_lines(&text).count() == records.len() {
                continue;
            }
            let scratch = format!("{path}.{}.tmp", crypto::random_uuid());
            write_new(&scratch, keep.into_iter().map(line_of).collect()).await?;
            replace_file(&scratch, &path).await?;
            // The rewrite is in place; only its durability is in doubt.
            let _ = sync_directory(&dir).await;
        }
        if list_directory(&dir).await?.is_empty() {
            let _ = fs::rmdir(&dir).await;
        }
        Ok(removed)
    }

    /// A run that has an unexpired record in `name`, a directory of the root.
    async fn live_runs(&self, name: &str, now: i64) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        // Markers are checked before anything they hide is opened: what an interrupted deletion left
        // behind is never read, so it cannot stop other runs being listed.
        if is_there(&self.at(&[".deleted", name])).await? {
            return Ok(ids);
        }
        let dir = self.at(&[name]);
        if !existing_directory(&dir).await? {
            return Ok(ids);
        }
        let names = list_directory(&dir).await?;
        let marked = marked_sessions(&names);
        for file in &names {
            let Some(session) = file.strip_suffix(".jsonl").filter(|session| !marked.contains(session)) else {
                continue;
            };
            let text = read_checked(&node_path::join(&[&dir, file])).await?.unwrap_or_default();
            // Only a record that belongs where it was found names the run: a run's directory and file are
            // named for its own ids.
            let live = parse_lines(&text).into_iter().find(|record| {
                !expired(record, now)
                    && tool_telemetry_segment(record.run_id()) == name
                    && tool_telemetry_segment(record.session_id()) == session
            });
            ids.extend(live.map(|record| record.run_id().to_owned()));
        }
        Ok(ids)
    }
}

fn or_now(now: Option<i64>) -> i64 {
    now.unwrap_or_else(|| system_clock().now())
}

#[async_trait(?Send)]
impl ToolTelemetryStore for FileToolTelemetryStore {
    async fn append(&self, records: Vec<DiagnosticsRecord>) -> Result<usize> {
        self.refuse_unsupported()?;
        let store = self.clone();
        finish(async move { store.append_now(&records).await }).await
    }

    async fn list(&self, scope: &ToolTelemetryScope, now: Option<i64>) -> Result<Vec<DiagnosticsRecord>> {
        self.refuse_unsupported()?;
        let now = or_now(now);
        let mut records = self.read_run(scope).await?;
        records.retain(|record| !expired(record, now));
        Ok(records)
    }

    async fn runs(&self, now: Option<i64>) -> Result<Vec<String>> {
        self.refuse_unsupported()?;
        let now = or_now(now);
        if !self.rooted().await? {
            return Ok(Vec::new());
        }
        let mut ids = IndexSet::new();
        for name in list_directory(&self.root).await? {
            if !name.starts_with('.') {
                ids.extend(self.live_runs(&name, now).await?);
            }
        }
        ids.sort_by(|a, b| string::compare(a, b));
        Ok(ids.into_iter().collect())
    }

    async fn delete(&self, scope: &ToolTelemetryScope) -> Result<usize> {
        self.refuse_unsupported()?;
        let (store, scope) = (self.clone(), scope.clone());
        finish(async move { store.delete_now(&scope).await }).await
    }

    async fn prune(&self, now: i64) -> Result<usize> {
        self.refuse_unsupported()?;
        let store = self.clone();
        finish(async move { store.prune_now(now).await }).await
    }
}

#[derive(Default)]
struct Kept {
    /// Records by session, by run.
    by_run: IndexMap<String, IndexMap<String, Vec<DiagnosticsRecord>>>,
    deleted_runs: HashSet<String>,
    deleted_sessions: HashSet<(String, String)>,
}

impl Kept {
    /// A scope's records, in session then ingestion order.
    fn all<'a>(&'a self, scope: &'a ToolTelemetryScope) -> impl Iterator<Item = &'a DiagnosticsRecord> {
        let mut sessions: Vec<_> = self.by_run.get(&scope.run_id).into_iter().flatten().collect();
        sessions.sort_by(|(a, _), (b, _)| string::compare(a, b));
        let records = sessions.into_iter().flat_map(|(_, records)| records);
        records.filter(|record| scope.holds(record))
    }
}

#[derive(Default)]
pub struct InMemoryToolTelemetryStore(RefCell<Kept>);

impl InMemoryToolTelemetryStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait(?Send)]
impl ToolTelemetryStore for InMemoryToolTelemetryStore {
    async fn append(&self, records: Vec<DiagnosticsRecord>) -> Result<usize> {
        let Some(scope) = same_scope(&records)? else {
            return Ok(0);
        };
        let mut kept = self.0.borrow_mut();
        if kept.deleted_runs.contains(&scope.0) || kept.deleted_sessions.contains(&scope) {
            return Ok(0);
        }
        let parsed: Vec<_> = records.iter().map(check).collect::<Result<_>>()?;
        let count = parsed.len();
        let (run_id, session_id) = scope;
        kept.by_run
            .entry(run_id)
            .or_default()
            .entry(session_id)
            .or_default()
            .extend(parsed);
        Ok(count)
    }

    async fn list(&self, scope: &ToolTelemetryScope, now: Option<i64>) -> Result<Vec<DiagnosticsRecord>> {
        let now = or_now(now);
        let kept = self.0.borrow();
        Ok(kept
            .all(scope)
            .filter(|record| !expired(record, now))
            .cloned()
            .collect())
    }

    async fn runs(&self, now: Option<i64>) -> Result<Vec<String>> {
        let now = or_now(now);
        let kept = self.0.borrow();
        let live = kept.by_run.iter().filter(|(_, sessions)| {
            let mut records = sessions.values().flatten();
            records.any(|record| !expired(record, now))
        });
        let mut ids: Vec<_> = live.map(|(run_id, _)| run_id.clone()).collect();
        ids.sort_by(|a, b| string::compare(a, b));
        Ok(ids)
    }

    async fn delete(&self, scope: &ToolTelemetryScope) -> Result<usize> {
        let mut kept = self.0.borrow_mut();
        let removed = kept.all(scope).count();
        let run_id = scope.run_id.clone();
        if let Some(session_id) = &scope.session_id {
            if let Some(sessions) = kept.by_run.get_mut(&run_id) {
                sessions.shift_remove(session_id);
                if sessions.is_empty() {
                    kept.by_run.shift_remove(&run_id);
                }
            }
            kept.deleted_sessions.insert((run_id, session_id.clone()));
        } else {
            kept.by_run.shift_remove(&run_id);
            kept.deleted_runs.insert(run_id);
        }
        Ok(removed)
    }

    async fn prune(&self, now: i64) -> Result<usize> {
        let mut removed = 0;
        self.0.borrow_mut().by_run.retain(|_, sessions| {
            sessions.retain(|_, records| {
                let before = records.len();
                records.retain(|record| !expired(record, now));
                removed += before - records.len();
                !records.is_empty()
            });
            !sessions.is_empty()
        });
        Ok(removed)
    }
}
