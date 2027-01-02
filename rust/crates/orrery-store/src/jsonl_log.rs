//! A directory of append-only JSONL logs, one file per key, whose records carry a gap-free `seq` per
//! file. The run event store (`runs/<runId>.jsonl`) and the plan journal (`plans/<planId>.jsonl`)
//! are both this under different names.
//!
//! `seq` is decided on disk, not in memory. Every append takes the file's lock (`<key>.jsonl.lock`)
//! and numbers the record after the last one already in the file, so two processes over one
//! directory extend one log consistently. An in-process counter cannot: it only knows about its own
//! writes. The lock is also what keeps lines whole: an append is a plain `O_APPEND` write, which is
//! atomic per `write(2)` but not per line.
//!
//! Re-reading a multi-megabyte `agent.update` log on every append would be quadratic, so the last
//! `seq` and the file's size and inode are cached per key, and the cache is trusted only while
//! `stat` reports the same size and inode. The file is append-only, so any write by another process
//! grows it and invalidates the cache; a delete-and-recreate changes the inode.
//!
//! A process that dies mid-append leaves a torn last line with no newline. Reads skip lines that are
//! not JSON (logged as warnings) rather than failing, so a journal with one torn line stays
//! readable. The next append, holding the lock, truncates the torn tail before it writes: the
//! append that produced it never completed, so nothing observed that record as durable, and the
//! sequence continues from the last complete one.
//!
//! Only writers create the directory. A read, scan or list of a directory that does not exist
//! answers empty and leaves the disk alone, so a reader on a read-only store never writes.
//!
//! A caller that wants a slice rather than the whole log scans it: `scan_lines` walks forward from
//! the start and `scan_lines_backward` walks backward from the end, both a chunk at a time and both
//! stopping the moment the callback says it has enough. Neither holds the file in memory, which is
//! what lets a page of a multi-megabyte `agent.update` log cost a page's worth of reading.
//!
//! The methods that hold a lock must run to their end: a store calls them inside
//! [`orrery_base::finish`].

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, Logger, OrreryError, Result, json, node_path, silent_logger};
use orrery_core::util::jsonl::split_jsonl_lines;
use orrery_js::{json as js, number};
use orrery_sys::SysResultExt as _;
use orrery_sys::durable_file::replace_file;
use orrery_sys::file_lock::{FileLockOptions, HeldLock, LockHolder, with_file_lock};
use orrery_sys::fs::{self, FileHandle, OpenFlags};
use serde::Serialize;

use crate::files::{self, Fingerprint, READ_TO_SYNC, committed_end, read_at, sync_directories};
use crate::queue::Queues;
use crate::store_contracts::MAX_SAFE_INTEGER;

/// `JsonlParser<T>`: a schema's `parse`.
pub type Parser<T> = fn(Json) -> Result<T>;

/// A record that knows its place in its log.
pub trait Sequenced: Serialize {
    fn seq(&self) -> i64;
}

#[derive(Clone, Default)]
pub struct JsonlLogDirOptions {
    /// Where torn tails, corrupt lines and broken locks are reported. Silent by default.
    pub logger: Option<Rc<dyn Logger>>,
    pub lock: FileLockOptions,
}

/// Internal persistence callbacks, never a wire API. Caller holds the run execution fence.
pub struct DurableUniqueAppend<F, B> {
    /// Next sequence observed at the authorized boundary. Checked only for a new correlation.
    pub expected_seq: i64,
    pub stale: Option<Box<dyn Fn() -> OrreryError>>,
    /// Return a validated, equivalent existing record or `None`. Conflicts must fail.
    pub find_existing: F,
    /// May seal private execution material before returning the public marker.
    pub build: B,
}

/// What an append that happens once did: `{ record, fresh }`.
#[derive(Clone, Debug, PartialEq)]
pub struct Appended<T> {
    pub record: T,
    pub fresh: bool,
}

/// A log held under its lock by [`JsonlLogDir::with_locked_log`]: the bytes as read under the lock,
/// and the only ways to change them. Nothing is interpreted or repaired on the caller's behalf.
pub struct LockedJsonlLog<'a> {
    /// The whole file as it was when the lock was taken; empty for a log never written.
    pub bytes: Vec<u8>,
    held: &'a HeldLock,
    handle: &'a FileHandle,
    dir: &'a str,
}

impl LockedJsonlLog<'_> {
    /// `STORE_LOCK_LOST` unless this holder still owns the lock: call it before changing a byte.
    pub async fn still_held(&self) -> Result<()> {
        self.held.still_held().await
    }

    /// Cut the file back to `size` bytes.
    pub async fn truncate(&self, size: usize) -> Result<()> {
        Ok(self.handle.cut(size as u64).await?)
    }

    /// Append `text` at the end of the file.
    pub async fn append(&self, text: String) -> Result<()> {
        Ok(self.handle.write_file(text).await?)
    }

    /// Sync the file and, except on Windows, its directories.
    pub async fn sync(&self) -> Result<()> {
        self.handle.sync().await?;
        Ok(sync_directories(self.dir).await?)
    }
}

#[derive(Clone, Copy)]
struct Tail {
    identity: (u64, u64),
    size: u64,
    next_seq: i64,
}

/// How much of a log a scan reads at once. Big enough that a page is one or two reads, small enough
/// to be nothing.
const SCAN_CHUNK: usize = 64 * 1024;

pub struct JsonlLogDir {
    dir: String,
    tails: RefCell<HashMap<String, Tail>>,
    /// Appends from this process queue per key, so only one of them contends for the lock file at a
    /// time.
    chains: Queues,
    logger: Rc<dyn Logger>,
    lock: FileLockOptions,
    ready: Cell<bool>,
}

fn run_state(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

fn has_seq(record: &Json, seq: i64) -> bool {
    record.get("seq").is_some_and(|own| own.as_i64() == Some(seq))
}

/// `line + "\n"` as a record is stored.
pub(crate) fn line_of<T: Serialize + ?Sized>(record: &T) -> String {
    let mut line = js::stringify(record);
    line.push('\n');
    line
}

impl JsonlLogDir {
    pub fn new(dir: impl Into<String>, options: JsonlLogDirOptions) -> Self {
        let dir = dir.into();
        let logger = options.logger.unwrap_or_else(silent_logger);
        let lock = FileLockOptions {
            on_broken: Some({
                let (logger, dir, theirs) = (logger.clone(), dir.clone(), options.lock.on_broken.clone());
                Rc::new(move |holder: LockHolder| {
                    logger.warn(
                        "jsonl log: broke a stale lock",
                        json!({ "dir": dir, "pid": holder.pid, "ageMs": orrery_js::json::number(orrery_js::date::now() as f64 - holder.at) }),
                    );
                    if let Some(theirs) = &theirs {
                        theirs(holder);
                    }
                })
            }),
            ..options.lock
        };
        JsonlLogDir {
            dir,
            tails: RefCell::default(),
            chains: Queues::default(),
            logger,
            lock,
            ready: Cell::new(false),
        }
    }

    /// A log directory with a logger and nothing else set.
    pub fn logged(dir: impl Into<String>, logger: Option<Rc<dyn Logger>>) -> Self {
        let options = JsonlLogDirOptions {
            logger,
            ..Default::default()
        };
        Self::new(dir, options)
    }

    pub fn dir(&self) -> &str {
        &self.dir
    }

    pub fn file(&self, key: &str) -> String {
        node_path::join(&[&self.dir, &format!("{key}.jsonl")])
    }

    fn lock_file(&self, key: &str) -> String {
        format!("{}.lock", self.file(key))
    }

    /// Makes the directory; only writers call this. A reader treats a missing directory as empty.
    async fn init(&self) -> Result<()> {
        if !self.ready.get() {
            fs::mkdir_all(&self.dir).await?;
            self.ready.set(true);
        }
        Ok(())
    }

    /// Append the record `build(seq)` to `key`'s log and return it. `build` runs under the lock, so
    /// ids and timestamps it assigns are ordered like the records themselves.
    pub async fn append<T: Serialize>(&self, key: &str, build: impl FnOnce(i64) -> Result<T>) -> Result<T> {
        let append = async |_: &HeldLock| {
            let file = self.file(key);
            let next_seq = self.next_seq(key, &file).await?;
            let record = build(next_seq)?;
            let line = line_of(&record).into_bytes();
            let written = fs::blocking({
                let file = file.clone();
                move || {
                    let out = fs::sync::open(&file, OpenFlags::A)?;
                    out.write_all(&line)?;
                    out.close()?;
                    fs::sync::stat(&file)
                }
            })
            .await?;
            let tail = Tail {
                identity: Fingerprint::from(&written).identity,
                size: written.size,
                next_seq: next_seq + 1,
            };
            self.tails.borrow_mut().insert(key.to_owned(), tail);
            Ok(record)
        };
        let work = async {
            self.init().await?;
            with_file_lock(&self.lock_file(key), &self.lock, append).await
        };
        self.chains.run(key, Box::pin(work)).await
    }

    /// Opt-in durable CAS append. A complete marker left by a lost acknowledgement is re-synced
    /// rather than appended twice. A partial final line cannot be a commit and is repaired under the
    /// ordinary log mutex. Complete corruption or gaps fail closed instead of silently rewriting run
    /// history. The caller must also hold the run fence: a log lock alone is not execution
    /// authority.
    pub async fn append_durable_unique<T: Sequenced>(
        &self,
        key: &str,
        options: DurableUniqueAppend<impl AsyncFn(Json) -> Result<Option<T>>, impl AsyncFnOnce(i64) -> Result<T>>,
    ) -> Result<Appended<T>> {
        if !(0..=MAX_SAFE_INTEGER).contains(&options.expected_seq) {
            return Err(run_state("Invalid durable journal boundary"));
        }
        self.chains
            .run(key, async {
                self.init().await?;
                with_file_lock(&self.lock_file(key), &self.lock, async |_: &HeldLock| {
                    let handle = fs::open(self.file(key), OpenFlags::A_PLUS).await?;
                    let result = self.append_unique_locked(&handle, options).await;
                    // A failed write or sync must not leave an ordinary append trusting an old tail.
                    self.tails.borrow_mut().remove(key);
                    let appended = result?;
                    handle.close().await?;
                    Ok(appended)
                })
                .await
            })
            .await
    }

    async fn append_unique_locked<T: Sequenced>(
        &self,
        handle: &FileHandle,
        options: DurableUniqueAppend<impl AsyncFn(Json) -> Result<Option<T>>, impl AsyncFnOnce(i64) -> Result<T>>,
    ) -> Result<Appended<T>> {
        let bytes = handle.read_file().await?;
        let end = committed_end(&bytes);
        let mut next_seq = 0;
        let mut existing = None;
        for line in split_jsonl_lines(&orrery_js::buffer::to_utf8(&bytes[..end])) {
            let raw = js::parse(line).map_err(|_| run_state("Durable journal contains an invalid complete record"))?;
            if !has_seq(&raw, next_seq) {
                return Err(run_state("Durable journal sequence is inconsistent"));
            }
            next_seq += 1;
            if let Some(found) = (options.find_existing)(raw).await? {
                if existing.is_some() {
                    return Err(run_state("Durable journal contains duplicate correlations"));
                }
                existing = Some(found);
            }
        }
        // A complete JSON marker can survive a short write that omitted only its newline. Preserve
        // its stable correlation rather than manufacture another marker/private reference. An
        // actually incomplete JSON tail is repairable.
        let mut finish_existing_line = false;
        if end != bytes.len()
            && let Ok(tail) = js::parse(&orrery_js::buffer::to_utf8(&bytes[end..]))
        {
            let in_sequence = has_seq(&tail, next_seq);
            let found = (options.find_existing)(tail)
                .await?
                .ok_or_else(|| run_state("A complete unrelated journal tail requires explicit recovery"))?;
            if existing.is_some() || !in_sequence {
                return Err(run_state("Durable journal trailing correlation is inconsistent"));
            }
            existing = Some(found);
            finish_existing_line = true;
        }
        if existing.is_none() && next_seq != options.expected_seq {
            return Err(options
                .stale
                .map_or_else(|| run_state("Durable journal boundary changed"), |stale| stale()));
        }
        let fresh = existing.is_none();
        let record = match existing {
            Some(record) => record,
            None => {
                let record = (options.build)(next_seq).await?;
                if record.seq() != next_seq {
                    return Err(run_state("Durable journal record has an invalid sequence"));
                }
                // Prepare completely before touching a torn tail or extending the journal.
                let serialized = line_of(&record);
                if end != bytes.len() {
                    handle.cut(end as u64).await?;
                }
                handle.write_file(serialized).await?;
                record
            }
        };
        if finish_existing_line {
            handle.write_file("\n").await?;
        }
        // Even an existing marker might follow a previous sync failure. Never infer durability
        // merely because its complete bytes can currently be read.
        handle.sync().await?;
        sync_directories(&self.dir).await?;
        Ok(Appended { record, fresh })
    }

    /// Hold `key`'s lock (and this process's queue for it) over its log, opened for appending, while
    /// `work` decides a write from the whole file itself, its tail included. For a caller with its
    /// own rules for what an unterminated tail means and who may settle it (the durable inbox);
    /// nothing here reads records or repairs anything. The tail cache is dropped afterwards.
    pub async fn with_locked_log<R>(
        &self,
        key: &str,
        work: impl AsyncFnOnce(LockedJsonlLog<'_>) -> Result<R>,
    ) -> Result<R> {
        self.chains
            .run(key, async {
                self.init().await?;
                with_file_lock(&self.lock_file(key), &self.lock, async |held: &HeldLock| {
                    let handle = fs::open(self.file(key), OpenFlags::A_PLUS).await?;
                    let result = async {
                        let bytes = handle.read_file().await?;
                        let log = LockedJsonlLog {
                            bytes,
                            held,
                            handle: &handle,
                            dir: &self.dir,
                        };
                        work(log).await
                    }
                    .await;
                    self.tails.borrow_mut().remove(key);
                    let worked = result?;
                    handle.close().await?;
                    Ok(worked)
                })
                .await
            })
            .await
    }

    /// Replace `key`'s records with `transform(records)`, under the log's lock, without moving a
    /// `seq`: the transform returns one record for each it was given, at the same `seq`, or `None`
    /// to leave the log as it is. This is how a purge removes content from a log that is otherwise
    /// append-only (#1394). True when the log was replaced.
    ///
    /// Crash-safe by rename: the new records go to `<key>.jsonl.rewrite`, which is synced before it
    /// replaces the log, so an interrupted rewrite leaves the old log or the new one, never a torn
    /// one, and a leftover `.rewrite` file is never read as a log and is replaced by the next
    /// rewrite. The new file has a new inode, so a process whose tail cache still describes the old
    /// one reads the log again before its next append.
    ///
    /// Strict where `read` is forgiving: a complete line that is not valid UTF-8 or does not parse
    /// fails the rewrite rather than being changed or dropped, and an interrupted final append (a
    /// torn tail) is left out, as the next append would truncate it.
    pub async fn rewrite<T: Sequenced>(
        &self,
        key: &str,
        parser: Parser<T>,
        transform: &mut dyn FnMut(Vec<T>) -> Result<Option<Vec<T>>>,
    ) -> Result<bool> {
        self.chains
            .run(key, async {
                let file = self.file(key);
                // A log that does not exist is rewritten as empty without making its directory or
                // lock file: a transform that leaves it alone (or refuses) writes nothing, as if it
                // ran before the log was created. Only a transform that adds records goes on to the
                // locked read below.
                if files::stat(&file).await?.is_none()
                    && transform(Vec::new())?.is_none_or(|records| records.is_empty())
                {
                    return Ok(false);
                }
                self.init().await?;
                with_file_lock(&self.lock_file(key), &self.lock, async |_: &HeldLock| {
                    self.rewrite_locked(key, &file, parser, transform).await
                })
                .await
            })
            .await
    }

    async fn rewrite_locked<T: Sequenced>(
        &self,
        key: &str,
        file: &str,
        parser: Parser<T>,
        transform: &mut dyn FnMut(Vec<T>) -> Result<Option<Vec<T>>>,
    ) -> Result<bool> {
        let refuse =
            |what: &str| OrreryError::new(ErrorCode::StoreWrite, format!("{file}: {what}; nothing was rewritten"));
        let bytes = fs::read_file(file).await.unless("ENOENT")?.unwrap_or_default();
        // Decoding would replace invalid UTF-8 and still parse; the rewrite would then commit
        // changed text in records it was never asked to touch.
        let text = std::str::from_utf8(&bytes[..committed_end(&bytes)])
            .map_err(|_| refuse("a record that is not valid UTF-8"))?;
        let mut records = Vec::new();
        for (seq, line) in (0i64..).zip(split_jsonl_lines(text)) {
            let raw =
                js::parse(line).map_err(|_| refuse("a record that is not JSON").with_details(json!({ "seq": seq })))?;
            if !has_seq(&raw, seq) {
                return Err(refuse("records out of sequence").with_details(json!({ "seq": seq })));
            }
            records.push(parser(raw)?);
        }
        let count = records.len();
        let Some(replaced) = transform(records)? else {
            return Ok(false);
        };
        if replaced.len() != count || (0i64..).zip(&replaced).any(|(seq, record)| record.seq() != seq) {
            return Err(refuse("a rewrite keeps every record at its seq"));
        }
        let scratch = format!("{file}.rewrite");
        files::ignore_missing(fs::unlink(&scratch).await)?;
        let handle = fs::open(&scratch, OpenFlags::WX).await?;
        let text: String = replaced.iter().map(line_of).collect();
        handle.write_file(text).await?;
        handle.sync().await?;
        handle.close().await?;
        // From here the old log's tail is stale whatever happens.
        self.tails.borrow_mut().remove(key);
        replace_file(&scratch, file).await?;
        sync_directories(&self.dir).await?;
        Ok(true)
    }

    /// Read-only confirmation. Missing or incomplete markers cannot be reconstructed here.
    pub async fn synchronize_existing(&self, key: &str, matches: &mut dyn FnMut(Json) -> Result<bool>) -> Result<()> {
        let confirm = async |_: &HeldLock| {
            // Do not initialize the directory or create/truncate a missing marker.
            let handle = fs::open(self.file(key), READ_TO_SYNC).await?;
            let bytes = handle.read_file().await?;
            if bytes.last().is_some_and(|last| *last != b'\n') {
                return Err(run_state("Journal synchronization requires complete records"));
            }
            let mut found = false;
            for (seq, line) in (0i64..).zip(split_jsonl_lines(&orrery_js::buffer::to_utf8(&bytes))) {
                let raw =
                    js::parse(line).map_err(|_| run_state("Durable journal contains an invalid complete record"))?;
                if !has_seq(&raw, seq) {
                    return Err(run_state("Durable journal sequence is inconsistent"));
                }
                if matches(raw)? {
                    if found {
                        return Err(run_state("Durable journal contains duplicate correlations"));
                    }
                    found = true;
                }
            }
            if !found {
                return Err(run_state("The durable journal marker is missing"));
            }
            handle.sync().await?;
            sync_directories(&self.dir).await?;
            Ok(handle.close().await?)
        };
        self.chains
            .run(key, with_file_lock(&self.lock_file(key), &self.lock, confirm))
            .await
    }

    /// A complete bounded snapshot under the append mutex, with no execution lease. Never
    /// initializes or repairs persistence, skips corruption, logs, or trusts the tail cache. The
    /// callback only parses public records; private hydration happens after this lock.
    pub async fn read_observation<T>(
        &self,
        key: &str,
        max_records: i64,
        max_bytes: i64,
        parser: &mut dyn FnMut(Json) -> Result<T>,
    ) -> Result<Vec<T>> {
        let valid = 1..=MAX_SAFE_INTEGER;
        if !valid.contains(&max_records) || !valid.contains(&max_bytes) {
            return Err(run_state("Invalid event observation limits"));
        }
        // Observations must not emit even the append path's stale-lock warning.
        let lock = FileLockOptions {
            on_broken: None,
            ..self.lock.clone()
        };
        let read = async |_: &HeldLock| self.observe_locked(key, max_records, max_bytes, parser).await;
        self.chains
            .run(key, with_file_lock(&self.lock_file(key), &lock, read))
            .await
            .map_err(|error| {
                if error.is(ErrorCode::RunState) {
                    error
                } else {
                    run_state("Event observation could not verify complete existing history")
                }
            })
    }

    async fn observe_locked<T>(
        &self,
        key: &str,
        max_records: i64,
        max_bytes: i64,
        parser: &mut dyn FnMut(Json) -> Result<T>,
    ) -> Result<Vec<T>> {
        let changed = || run_state("Event observation changed during its read");
        let file = self.file(key);
        let handle = fs::open(&file, READ_TO_SYNC).await?;
        let before = handle.stat().await?;
        if !before.is_file() || before.size == 0 {
            return Err(run_state("Event observation requires an existing history"));
        }
        if before.size > max_bytes as u64 {
            return Err(run_state("Event observation exceeds its byte limit"));
        }
        let size = usize::try_from(before.size).map_err(OrreryError::foreign)?;
        let bytes = read_at(&handle, 0, size).await?;
        let end = committed_end(&bytes);
        let mut records = Vec::new();
        for (seq, line) in (0i64..).zip(bytes[..end].split_inclusive(|byte| *byte == b'\n')) {
            if seq >= max_records {
                return Err(run_state("Event observation exceeds its event limit"));
            }
            let text = std::str::from_utf8(&line[..line.len() - 1])
                .map_err(|_| run_state("Event observation contains invalid UTF-8"))?;
            let raw = js::parse(text).map_err(OrreryError::foreign)?;
            if !has_seq(&raw, seq) {
                return Err(run_state("Event observation sequence is inconsistent"));
            }
            records.push(parser(raw)?);
        }
        if bytes.len() < size {
            return Err(changed());
        }
        if end != bytes.len() {
            return Err(run_state("Event observation requires complete records"));
        }
        handle.sync().await?;
        sync_directories(&self.dir).await?;
        let same = |now: &fs::Stat| Fingerprint::from(now) == Fingerprint::from(&before);
        if !same(&handle.stat().await?) || !same(&fs::stat(&file).await?) {
            return Err(changed());
        }
        handle.close().await?;
        Ok(records)
    }

    /// Where the log ends right now: from the cache when the file is unchanged, otherwise from disk.
    async fn next_seq(&self, key: &str, file: &str) -> Result<i64> {
        let Some(now) = files::stat(file).await? else {
            self.tails.borrow_mut().remove(key);
            return Ok(0);
        };
        let cached = self.tails.borrow().get(key).copied();
        if let Some(tail) = cached
            && tail.identity == Fingerprint::from(&now).identity
            && tail.size == now.size
        {
            return Ok(tail.next_seq);
        }
        let bytes = fs::read_file(file).await?;
        let end = committed_end(&bytes);
        if end != bytes.len() {
            self.logger.warn(
                "jsonl log: discarding torn tail left by an interrupted append",
                json!({ "file": file, "bytes": bytes.len() - end }),
            );
            fs::truncate(file, end as u64).await?;
        }
        let text = orrery_js::buffer::to_utf8(&bytes[..end]);
        let lines: Vec<_> = split_jsonl_lines(&text).collect();
        for line in lines.into_iter().rev() {
            let raw = self.parse_line(key, line, Ok)?;
            // A whole number of any size counts: one too large for a safe integer is a float here.
            let seq = raw.as_ref().and_then(|raw| raw.get("seq")).and_then(Json::as_f64);
            if let Some(seq) = seq.filter(|seq| number::is_integer(*seq) && *seq >= 0.0) {
                return Ok((seq as i64).saturating_add(1));
            }
        }
        Ok(0)
    }

    fn corrupt(&self, key: &str, line: &str) {
        self.logger.warn(
            "jsonl log: skipping a line that is not JSON",
            json!({ "file": self.file(key), "bytes": line.len() }),
        );
    }

    /// Parse one line from [`lines`](Self::lines); `None` for a line that is not JSON.
    pub fn parse_line<T>(&self, key: &str, line: &str, parser: impl FnOnce(Json) -> Result<T>) -> Result<Option<T>> {
        match js::parse(line) {
            Ok(raw) => parser(raw).map(Some),
            Err(_) => {
                self.corrupt(key, line);
                Ok(None)
            }
        }
    }

    fn parse_lines<T>(&self, key: &str, text: &str, parser: Parser<T>) -> Result<Vec<T>> {
        let mut records = Vec::new();
        for line in split_jsonl_lines(text) {
            records.extend(self.parse_line(key, line, parser)?);
        }
        Ok(records)
    }

    /// Every record of `key`'s log, in file order; a missing log reads as empty.
    pub async fn read<T>(&self, key: &str, parser: Parser<T>) -> Result<Vec<T>> {
        match fs::read_text(self.file(key)).await.unless("ENOENT")? {
            Some(text) => self.parse_lines(key, &text, parser),
            None => Ok(Vec::new()),
        }
    }

    /// Only newline-terminated records: an interrupted final append is not committed.
    pub async fn read_committed<T>(&self, key: &str, parser: Parser<T>) -> Result<Vec<T>> {
        let file = self.file(key);
        let Some(text) = fs::read_text(&file).await.unless("ENOENT")? else {
            return Ok(Vec::new());
        };
        let end = committed_end(text.as_bytes());
        if end < text.len() {
            self.logger.warn(
                "jsonl log: skipping uncommitted trailing record",
                json!({ "file": file }),
            );
        }
        self.parse_lines(key, &text[..end], parser)
    }

    /// The raw lines of `key`'s log, for callers that want to pre-select before parsing.
    pub async fn lines(&self, key: &str) -> Result<Vec<String>> {
        let text = fs::read_text(self.file(key))
            .await
            .unless("ENOENT")?
            .unwrap_or_default();
        Ok(split_jsonl_lines(&text).map(str::to_owned).collect())
    }

    /// The raw lines of `key`'s log in file order, a chunk at a time. `on_line` returns `false` to
    /// stop the scan, and the file is read no further, so a caller that wants the first `n` records
    /// of a large log pays for `n` records plus one chunk.
    ///
    /// Blank lines are skipped and a trailing `\r` trimmed, exactly as [`lines`](Self::lines) does,
    /// so a scan and a whole-file read see the same lines. A torn tail is left alone here: it is a
    /// line like any other and `parse_line` is what declines it, which is how [`read`](Self::read)
    /// treats it too.
    pub async fn scan_lines(&self, key: &str, on_line: &mut dyn FnMut(&str) -> Result<bool>) -> Result<()> {
        let Some(handle) = self.open_for_scan(key).await? else {
            return Ok(());
        };
        let mut rest = Vec::new();
        let mut position = 0;
        loop {
            let read = read_at(&handle, position, SCAN_CHUNK).await?;
            if read.is_empty() {
                break;
            }
            position += read.len() as u64;
            // Only what is new can hold a newline.
            let mut from = rest.len();
            rest.extend_from_slice(&read);
            let mut start = 0;
            while let Some(found) = memchr::memchr(b'\n', &rest[from..]) {
                let newline = from + found;
                let going = scanned(&rest[start..newline], on_line)?;
                start = newline + 1;
                from = start;
                if !going {
                    return Ok(());
                }
            }
            rest.drain(..start);
        }
        scanned(&rest, on_line).map(|_| ())
    }

    /// The same lines as [`scan_lines`](Self::scan_lines), newest first, read backwards from the end
    /// of the file a chunk at a time. This is how a backward page is taken: the client's first "load
    /// earlier" asks for the events before a sequence number at or past the end of the log, and a
    /// backward scan finds them without touching the rest of it.
    ///
    /// The cost is the distance from the *end* of the log, not the size of the log: paging back to
    /// the very first events of a long run walks all of it.
    pub async fn scan_lines_backward(&self, key: &str, on_line: &mut dyn FnMut(&str) -> Result<bool>) -> Result<()> {
        let Some(handle) = self.open_for_scan(key).await? else {
            return Ok(());
        };
        let mut position = handle.stat().await?.size;
        // What is left of the line that the last chunk began in: its later part, by chunk, newest
        // first, so a long line is put together once.
        let mut rest: Vec<Vec<u8>> = Vec::new();
        let assemble = |first: &[u8], rest: &mut Vec<Vec<u8>>| {
            let mut line = first.to_vec();
            rest.drain(..).rev().for_each(|part| line.extend(part));
            line
        };
        while position > 0 {
            let length = position.min(SCAN_CHUNK as u64);
            position -= length;
            let mut chunk = read_at(&handle, position, length as usize).await?;
            while let Some(newline) = memchr::memrchr(b'\n', &chunk) {
                let line = assemble(&chunk[newline + 1..], &mut rest);
                chunk.truncate(newline);
                if !scanned(&line, on_line)? {
                    return Ok(());
                }
            }
            rest.push(chunk);
        }
        let first = assemble(&[], &mut rest);
        scanned(&first, on_line).map(|_| ())
    }

    /// The log's file open for reading, or `None` when there is no log: a missing log scans as empty.
    async fn open_for_scan(&self, key: &str) -> Result<Option<FileHandle>> {
        Ok(fs::open(self.file(key), OpenFlags::R).await.unless("ENOENT")?)
    }

    /// The identity, size and times of `key`'s file: an append grows it, a replacement is another file.
    pub async fn revision(&self, key: &str) -> Result<Option<String>> {
        let Some(stat) = files::stat(&self.file(key)).await? else {
            return Ok(None);
        };
        let Fingerprint {
            identity: (dev, ino),
            size,
            modified,
            changed,
        } = Fingerprint::from(&stat);
        Ok(Some(format!("{dev}:{ino}:{size}:{modified}:{changed}")))
    }

    /// Every key with a log file, sorted. Lock and scratch files are not logs. A missing directory
    /// has none.
    pub async fn keys(&self) -> Result<Vec<String>> {
        let names = fs::readdir(&self.dir).await.unless("ENOENT")?.unwrap_or_default();
        let mut keys: Vec<_> = names
            .iter()
            .filter_map(|name| name.strip_suffix(".jsonl"))
            .map(str::to_owned)
            .collect();
        keys.sort_by(|a, b| orrery_js::string::compare(a, b));
        Ok(keys)
    }
}

/// Give `on_line` one raw line, unless it is blank. False when it has enough.
fn scanned(bytes: &[u8], on_line: &mut dyn FnMut(&str) -> Result<bool>) -> Result<bool> {
    let text = String::from_utf8_lossy(bytes);
    let line = orrery_js::string::trim(&text);
    if line.is_empty() { Ok(true) } else { on_line(line) }
}
