//! The usage ledger's journal (#345, incubating flag `usage-ledger`): append-only JSONL under
//! `<store>/usage/`, one file for each UTC month a turn started in (`2026-12.jsonl`), so reading a
//! window opens only its months. All revisions of a turn are in one file: `record` refuses an entry that
//! says anything else than the one held about what turn it is, its start included, in whichever month.
//!
//! `record` compares each entry with the one that stands, under the ledger's lock, and writes only what
//! is new, corrected or read further on ([`usage_revision`]). Recording a run again, from this process or
//! another, adds nothing. An old revision stays in the file, which is the trace of an adjustment.
//!
//! A last line with no newline was never acknowledged: reads leave it out and the next write removes
//! it. Any other line that is not a record means the file is damaged; it is refused (`USAGE_INVALID`)
//! rather than skipped, because a sum without it would look complete. The run logs still hold what the
//! file did: with the damaged file moved away, recording the runs again writes it anew.
//!
//! Files on every backend, in a directory an older Orrery never opens. With the flag off every call is
//! refused before any I/O, and a read never creates the directory.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, Logger, OrreryError, Result, finish, json, node_path, system_clock};
use orrery_core::usage::{
    UsageWindow, current_usage, in_usage_window, run_usage_entries, usage_revision, usage_turn_conflict,
};
use orrery_js::{date, json as js, string};
use orrery_model::features::{FeatureContext, feature_enabled_in};
use orrery_model::{USAGE_LEDGER_EVENT_TYPES, USAGE_LEDGER_FLAG, UsageEntry, UsageRecord};
use orrery_schema::Parse as _;
use orrery_sys::SysResultExt as _;
use orrery_sys::file_lock::{FileLockOptions, HeldLock, with_file_lock};
use orrery_sys::fs;

use crate::coordinator_store::ReadEnv;
use crate::event_store::{EventRange, EventStore};
use crate::jsonl_log::{JsonlLogDir, LockedJsonlLog, line_of};
use crate::queue::Queues;

/// The directory under a store root that holds the ledger.
pub const USAGE_LEDGER_DIR: &str = "usage";

#[derive(Clone, Default)]
pub struct UsageLedgerOptions {
    pub clock: Option<Rc<dyn Clock>>,
    pub logger: Option<Rc<dyn Logger>>,
    /// Where the flag is read from; the process's environment by default.
    pub env: Option<ReadEnv>,
}

#[derive(Clone)]
pub struct UsageLedger(Rc<Files>);

struct Files {
    logs: JsonlLogDir,
    /// Recordings from this process queue, so only one of them contends for the lock at a time.
    recording: Queues,
    clock: Rc<dyn Clock>,
    env: Option<ReadEnv>,
}

/// `<runId>#<seq>`: the run is in the id, so one id cannot be of two runs.
fn is_id_of(entry: &UsageEntry) -> bool {
    let seq = entry
        .id
        .strip_prefix(&entry.run_id)
        .and_then(|rest| rest.strip_prefix('#'));
    seq.is_some_and(|seq| !seq.is_empty() && seq.bytes().all(|byte| byte.is_ascii_digit()))
}

fn month_of(at: &str) -> Option<String> {
    Some(string::slice(&date::to_iso_string(date::parse(at)?), 0, Some(7)))
}

fn is_month(name: &str) -> bool {
    let digit = |place: usize, byte: &u8| {
        if place == 4 {
            *byte == b'-'
        } else {
            byte.is_ascii_digit()
        }
    };
    name.len() == 7 && name.bytes().enumerate().all(|(place, byte)| digit(place, &byte))
}

impl UsageLedger {
    /// Constructing touches nothing on disk; only a record makes the directory.
    pub fn new(dir: &str, options: UsageLedgerOptions) -> Self {
        UsageLedger(Rc::new(Files {
            logs: JsonlLogDir::logged(node_path::join(&[dir, USAGE_LEDGER_DIR]), options.logger),
            recording: Queues::default(),
            clock: options.clock.unwrap_or_else(system_clock),
            env: options.env,
        }))
    }

    /// Record what `run_id`'s log says its turns used. Answers how many entries were new or corrected.
    pub async fn record_run(&self, events: &dyn EventStore, run_id: &str) -> Result<usize> {
        self.0.check()?;
        let range = EventRange {
            types: Some(USAGE_LEDGER_EVENT_TYPES.iter().map(|one| (*one).to_owned()).collect()),
            usage_updates_only: true,
            ..EventRange::default()
        };
        let read = events.read_range(run_id, range).await?;
        self.record(&run_usage_entries(&read)).await
    }

    /// Write the entries that are new, corrected or read further on, and answer how many were new or
    /// corrected, once they are on disk. `USAGE_INVALID`, with nothing written, for an entry that is not of
    /// the turn its id names.
    pub async fn record(&self, entries: &[UsageEntry]) -> Result<usize> {
        self.0.check()?;
        let mut months: IndexMap<String, Vec<UsageEntry>> = IndexMap::new();
        let mut turns: HashMap<String, UsageEntry> = HashMap::new();
        for given in entries {
            let entry = UsageEntry::parse(&js::to_value(given)).map_err(OrreryError::from)?;
            if !is_id_of(&entry) {
                return Err(conflict(&entry, "runId"));
            }
            if let Some(held) = turns.insert(entry.id.clone(), entry.clone()) {
                same_turn(&held, &entry)?;
            }
            let month = month_of(&entry.at).unwrap_or_default();
            months.entry(month).or_default().push(entry);
        }
        if months.is_empty() {
            return Ok(0);
        }
        let files = self.0.clone();
        finish(async move {
            let record = async {
                fs::mkdir_all(files.logs.dir()).await?;
                // One lock over all months: no month's own could keep a turn out of two of them.
                let lock = node_path::join(&[files.logs.dir(), "record.lock"]);
                with_file_lock(lock, &FileLockOptions::default(), async |ledger: &HeldLock| {
                    files.check_turns(&turns).await?;
                    let mut written = 0;
                    for (month, entries) in &months {
                        let append =
                            async |log: LockedJsonlLog<'_>| files.append_locked(month, entries, ledger, log).await;
                        written += files.logs.with_locked_log(month, append).await?;
                    }
                    Ok(written)
                })
                .await
            };
            files.recording.run("", record).await
        })
        .await
    }

    /// The entries that stand for turns started in `window`, in the order the turns started.
    pub async fn entries(&self, window: &UsageWindow) -> Result<Vec<UsageEntry>> {
        let mut out = Vec::new();
        for month in self.0.months(window).await? {
            let current = current_usage(self.0.records(&month).await?);
            let entries = current.into_values().map(|record| record.entry);
            out.extend(entries.filter(|entry| in_usage_window(entry, window)));
        }
        out.sort_by(|a, b| {
            date::parse(&a.at)
                .cmp(&date::parse(&b.at))
                .then_with(|| string::compare(&a.id, &b.id))
        });
        Ok(out)
    }

    /// When each run in the ledger last had an entry written.
    pub async fn recorded_at(&self) -> Result<HashMap<String, String>> {
        let mut latest: HashMap<String, String> = HashMap::new();
        for month in self.0.months(&UsageWindow::default()).await? {
            for UsageRecord { recorded_at, entry, .. } in self.0.records(&month).await? {
                let last = latest.entry(entry.run_id).or_default();
                if recorded_at > *last {
                    *last = recorded_at;
                }
            }
        }
        Ok(latest)
    }

    /// Every record of the entry `id` of a turn started `at`, oldest first: how its figures came to be what
    /// they are. One at the revision before it is the same figures, read further on.
    pub async fn history(&self, id: &str, at: &str) -> Result<Vec<UsageRecord>> {
        self.0.check()?;
        let mut records = self.0.records(&month_of(at).unwrap_or_default()).await?;
        records.retain(|record| record.entry.id == id);
        Ok(records)
    }
}

impl Files {
    fn check(&self) -> Result<()> {
        let read = self.env.as_deref();
        let context = FeatureContext {
            env: read.map(|read| read as &dyn Fn(&str) -> Option<String>),
            ..Default::default()
        };
        if feature_enabled_in(USAGE_LEDGER_FLAG, &context) {
            return Ok(());
        }
        Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!("the usage ledger is off (incubating flag `{USAGE_LEDGER_FLAG}`)"),
        ))
    }

    /// Refuses an entry whose turn is held as another one, looking in every month that names its run.
    async fn check_turns(&self, turns: &HashMap<String, UsageEntry>) -> Result<()> {
        let runs: HashSet<&str> = turns.values().map(|entry| entry.run_id.as_str()).collect();
        let runs: Vec<String> = runs
            .into_iter()
            .map(|run| format!("\"runId\":{}", js::stringify(run)))
            .collect();
        for month in self.months(&UsageWindow::default()).await? {
            let bytes = fs::read_file(self.logs.file(&month)).await?;
            if !runs
                .iter()
                .any(|run| memchr::memmem::find(&bytes, run.as_bytes()).is_some())
            {
                continue;
            }
            for record in replay(&month, &bytes)?.0 {
                if let Some(next) = turns.get(&record.entry.id) {
                    same_turn(&record.entry, next)?;
                }
            }
        }
        Ok(())
    }

    /// `ledger` is asked too before each write: once its lock is another's, that writer may have put a turn
    /// elsewhere.
    async fn append_locked(
        &self,
        month: &str,
        entries: &[UsageEntry],
        ledger: &HeldLock,
        log: LockedJsonlLog<'_>,
    ) -> Result<usize> {
        let (records, end) = replay(month, &log.bytes)?;
        let mut current = current_usage(records);
        let recorded_at = self.clock.iso_now();
        let (mut lines, mut changed) = (String::new(), 0);
        for entry in entries {
            let held = current.get(&entry.id);
            let Some(next) = usage_revision(held, entry) else {
                continue;
            };
            changed += usize::from(held.is_none_or(|held| held.revision != next.revision));
            let record = UsageRecord {
                revision: next.revision,
                recorded_at: recorded_at.clone(),
                entry: next.entry,
            };
            lines.push_str(&line_of(&record));
            current.insert(entry.id.clone(), record);
        }
        if lines.is_empty() {
            return Ok(0);
        }
        if end < log.bytes.len() {
            ledger.still_held().await?;
            log.still_held().await?;
            log.truncate(end).await?;
        }
        ledger.still_held().await?;
        log.still_held().await?;
        log.append(lines).await?;
        log.sync().await?;
        Ok(changed)
    }

    async fn months(&self, window: &UsageWindow) -> Result<Vec<String>> {
        self.check()?;
        let names = fs::readdir(self.logs.dir()).await.unless("ENOENT")?.unwrap_or_default();
        let (from, to) = (
            window.from.as_deref().and_then(month_of),
            window.to.as_deref().and_then(month_of),
        );
        let wanted = |month: &str| {
            is_month(month)
                && from.as_deref().is_none_or(|from| month >= from)
                && to.as_deref().is_none_or(|to| month <= to)
        };
        let months = names.iter().filter_map(|name| name.strip_suffix(".jsonl"));
        let mut months: Vec<String> = months.filter(|month| wanted(month)).map(str::to_owned).collect();
        months.sort();
        Ok(months)
    }

    async fn records(&self, month: &str) -> Result<Vec<UsageRecord>> {
        let bytes = fs::read_file(self.logs.file(month)).await.unless("ENOENT")?;
        Ok(replay(month, &bytes.unwrap_or_default())?.0)
    }
}

fn conflict(entry: &UsageEntry, field: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::UsageInvalid,
        format!("usage entry {}: its {field} is not that of the turn", entry.id),
    )
    .with_details(json!({ "id": entry.id, "field": field }))
}

/// An error unless `next` is of the turn `held` is of.
fn same_turn(held: &UsageEntry, next: &UsageEntry) -> Result<()> {
    usage_turn_conflict(held, next).map_or(Ok(()), |field| Err(conflict(next, field)))
}

/// The acknowledged records of a file, and where they end.
fn replay(month: &str, bytes: &[u8]) -> Result<(Vec<UsageRecord>, usize)> {
    let end = memchr::memrchr(b'\n', bytes).map_or(0, |last| last + 1);
    let mut records = Vec::new();
    for line in bytes[..end].split_inclusive(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let stored = js::parse(&String::from_utf8_lossy(line)).ok();
        let Some(record) = stored.and_then(|stored| UsageRecord::parse(&stored).ok()) else {
            let number = records.len() + 1;
            return Err(OrreryError::new(
                ErrorCode::UsageInvalid,
                format!("usage ledger {month}: line {number} is not a usage record"),
            )
            .with_details(json!({ "month": month, "line": number })));
        };
        records.push(record);
    }
    Ok((records, end))
}
