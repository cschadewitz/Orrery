//! How often each memory entry was read (#1404, experimental flag `project-memory`; ADR 0012): put
//! into a brief or returned by a search. One of the two counters the promotion ladder moves entries
//! by; the other, how often later work confirmed an entry, is already in the journal
//! (`memory_confirmations`) and is counted from it.
//!
//! Reads are not journal events. A brief is composed for every agent step, so recording each read
//! in the journal would grow it with every step and rewrite nothing it needs. They are kept beside
//! it instead, one small file per journal: `<store>/memory/usage/<journalId>.json`, holding for each
//! entry only its id, its read count and when it was last read, and for each pin suggestion a person
//! declined (#1404 part 2) when, and the entry's confirmations then. Never text. A write replaces the
//! whole file (write, flush, rename, under a lock) and keeps only the entries the caller names as
//! still live, so the file holds at most one line per entry memory holds, and a forgotten entry's
//! count goes with it.
//!
//! A missing file is no reads yet. A file that is there but cannot be read (damaged JSON, the wrong
//! shape, an I/O error) is unknown, never zero: `read` and `record` refuse it with `MEMORY_INVALID`
//! (reason `usage-unreadable`) and leave it as it is. A brief or a search then ranks without counts
//! and goes on; the promotion pass, which would move notes on them, moves nothing and says why.
//! Removing the file starts the counts again from zero.

use std::cell::RefCell;
use std::collections::HashMap;

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, OrreryError, Result, finish, json, node_path};
use orrery_js::json as js;
use orrery_sys::SysResultExt as _;
use orrery_sys::durable_file::replace_file;
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs::{self, OpenFlags};

use crate::files::scratch_name;
use crate::generated::memory_usage::UsageFile;
use crate::memory_store::is_journal_id;
use crate::schemas::parse;

/// A pin suggestion a person said no to (#1404 part 2), with the entry's confirmations then: it is
/// not suggested again until later work confirms the entry once more.
pub use crate::generated::memory_usage::UsageFileDeclined as MemoryPinDecline;
/// One entry's read counter: how often, and when it was last put into a brief or a search result.
pub use crate::generated::memory_usage::UsageFileEntries as MemoryUsage;

pub type MemoryPinDeclines = IndexMap<String, MemoryPinDecline>;

pub type MemoryUsageCounts = IndexMap<String, MemoryUsage>;

#[async_trait(?Send)]
pub trait MemoryUsageLog {
    /// Each entry's reads in `journal_id`; an entry never read is absent.
    async fn read(&self, journal_id: &str) -> Result<MemoryUsageCounts>;
    /// Count one read of each of `entry_ids` at `at` (an id named twice counts once), keeping only
    /// the entries in `live`: what the journal holds now. Ids not in `live` are not counted.
    async fn record(&self, journal_id: &str, entry_ids: &[String], at: &str, live: &IndexSet<String>) -> Result<()>;
    /// Drop `entry_id`'s counter and any decline: it was forgotten.
    async fn forget(&self, journal_id: &str, entry_id: &str) -> Result<()>;
    /// The pin suggestions a person declined in `journal_id`, by entry (#1404 part 2).
    async fn declines(&self, journal_id: &str) -> Result<MemoryPinDeclines>;
    /// Record that a person declined pinning `entry_id` at `decline.at`, when it had
    /// `decline.confirmations`, keeping only the entries in `live`. A later decline replaces an
    /// earlier one.
    async fn decline(
        &self,
        journal_id: &str,
        entry_id: &str,
        decline: MemoryPinDecline,
        live: &IndexSet<String>,
    ) -> Result<()>;
}

fn check_journal_id(journal_id: &str) -> Result<()> {
    if is_journal_id(journal_id) {
        return Ok(());
    }
    let message = format!("not a memory journal id: {journal_id}");
    Err(OrreryError::new(ErrorCode::MemoryInvalid, message).with_details(json!({ "journalId": journal_id })))
}

/// What one journal's counters are.
#[derive(Clone, Default)]
struct Usage {
    entries: MemoryUsageCounts,
    declined: MemoryPinDeclines,
}

impl Usage {
    /// Only what is in `live`.
    fn keep(&mut self, live: &IndexSet<String>) {
        self.entries.retain(|id, _| live.contains(id));
        self.declined.retain(|id, _| live.contains(id));
    }

    /// One read of each of `ids` at `at`, kept to `live`.
    fn count(&mut self, ids: &[String], at: &str, live: &IndexSet<String>) {
        self.keep(live);
        let read: IndexSet<&String> = ids.iter().filter(|id| live.contains(*id)).collect();
        for id in read {
            let reads = self.entries.get(id).map_or(0, |usage| usage.reads) + 1;
            let last_read = at.to_owned();
            self.entries.insert(id.clone(), MemoryUsage { reads, last_read });
        }
    }

    fn decline(&mut self, id: &str, decline: MemoryPinDecline, live: &IndexSet<String>) {
        self.keep(live);
        if live.contains(id) {
            self.declined.insert(id.to_owned(), decline);
        }
    }

    /// Drop what is held of `id`. False when that is nothing.
    fn forget(&mut self, id: &str) -> bool {
        let read = self.entries.shift_remove(id).is_some();
        self.declined.shift_remove(id).is_some() || read
    }
}

#[derive(Default)]
pub struct InMemoryMemoryUsage(RefCell<HashMap<String, Usage>>);

impl InMemoryMemoryUsage {
    fn with<T>(&self, journal_id: &str, work: impl FnOnce(&mut Usage) -> T) -> Result<T> {
        check_journal_id(journal_id)?;
        Ok(work(self.0.borrow_mut().entry(journal_id.to_owned()).or_default()))
    }
}

#[async_trait(?Send)]
impl MemoryUsageLog for InMemoryMemoryUsage {
    async fn read(&self, journal_id: &str) -> Result<MemoryUsageCounts> {
        self.with(journal_id, |usage| usage.entries.clone())
    }

    async fn record(&self, journal_id: &str, entry_ids: &[String], at: &str, live: &IndexSet<String>) -> Result<()> {
        self.with(journal_id, |usage| usage.count(entry_ids, at, live))
    }

    async fn forget(&self, journal_id: &str, entry_id: &str) -> Result<()> {
        self.with(journal_id, |usage| {
            usage.forget(entry_id);
        })
    }

    async fn declines(&self, journal_id: &str) -> Result<MemoryPinDeclines> {
        self.with(journal_id, |usage| usage.declined.clone())
    }

    async fn decline(
        &self,
        journal_id: &str,
        entry_id: &str,
        decline: MemoryPinDecline,
        live: &IndexSet<String>,
    ) -> Result<()> {
        self.with(journal_id, |usage| usage.decline(entry_id, decline, live))
    }
}

/// `<dir>/<journalId>.json`, replaced whole on each write.
pub struct FileMemoryUsage {
    dir: String,
}

async fn load(file: &str) -> Result<Usage> {
    let Some(raw) = fs::read_text(file).await.unless("ENOENT")? else {
        return Ok(Usage::default());
    };
    let parsed = js::parse(&raw).ok().and_then(|raw| parse::<UsageFile>(raw).ok());
    let UsageFile { entries, declined } = parsed.ok_or_else(|| {
        let message = format!("the memory read counters in {file} cannot be read");
        OrreryError::new(ErrorCode::MemoryInvalid, message)
            .with_details(json!({ "reason": "usage-unreadable", "file": file }))
    })?;
    Ok(Usage {
        entries,
        declined: declined.unwrap_or_default(),
    })
}

impl FileMemoryUsage {
    pub fn new(dir: impl Into<String>) -> Self {
        FileMemoryUsage { dir: dir.into() }
    }

    fn file(&self, journal_id: &str) -> Result<String> {
        check_journal_id(journal_id)?;
        Ok(node_path::join(&[&self.dir, &format!("{journal_id}.json")]))
    }

    /// Replace the counters with what `change` makes of them, unless it says that it changed nothing.
    async fn update(&self, journal_id: &str, change: impl FnOnce(&mut Usage) -> bool + 'static) -> Result<()> {
        let (dir, file) = (self.dir.clone(), self.file(journal_id)?);
        finish(async move {
            fs::mkdir_all(&dir).await?;
            with_file_lock(format!("{file}.lock"), &FileLockOptions::default(), async |_| {
                // Inside the lock, so no other write lands between this read and the rename.
                let mut usage = load(&file).await?;
                if !change(&mut usage) {
                    return Ok(());
                }
                let body = UsageFile {
                    entries: usage.entries,
                    declined: Some(usage.declined).filter(|declined| !declined.is_empty()),
                };
                let scratch = scratch_name(&file)?;
                let handle = fs::open(&scratch, OpenFlags::W).await?;
                handle.write_file(js::stringify(&body)).await?;
                handle.sync().await?;
                handle.close().await?;
                Ok(replace_file(&scratch, &file).await?)
            })
            .await
        })
        .await
    }
}

#[async_trait(?Send)]
impl MemoryUsageLog for FileMemoryUsage {
    async fn read(&self, journal_id: &str) -> Result<MemoryUsageCounts> {
        Ok(load(&self.file(journal_id)?).await?.entries)
    }

    async fn record(&self, journal_id: &str, entry_ids: &[String], at: &str, live: &IndexSet<String>) -> Result<()> {
        let (ids, at, live) = (entry_ids.to_vec(), at.to_owned(), live.clone());
        let count = move |usage: &mut Usage| {
            usage.count(&ids, &at, &live);
            true
        };
        self.update(journal_id, count).await
    }

    async fn forget(&self, journal_id: &str, entry_id: &str) -> Result<()> {
        let entry_id = entry_id.to_owned();
        self.update(journal_id, move |usage| usage.forget(&entry_id)).await
    }

    async fn declines(&self, journal_id: &str) -> Result<MemoryPinDeclines> {
        Ok(load(&self.file(journal_id)?).await?.declined)
    }

    async fn decline(
        &self,
        journal_id: &str,
        entry_id: &str,
        decline: MemoryPinDecline,
        live: &IndexSet<String>,
    ) -> Result<()> {
        let (entry_id, live) = (entry_id.to_owned(), live.clone());
        let change = move |usage: &mut Usage| {
            usage.decline(&entry_id, decline, &live);
            true
        };
        self.update(journal_id, change).await
    }
}
