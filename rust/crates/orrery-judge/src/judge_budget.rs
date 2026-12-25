//! The plain-rule judge's daily call budget: one per daemon, durable and shared (#701). Every prepared
//! judge the daemon makes reserves from the same file, one count per UTC day for each key (destination
//! and key reference), so a restart, a second session or a re-preparation does not start again at zero.
//!
//! Durability. A reservation is acknowledged only after it is committed: the new count is written to a
//! temporary file, that file is synced, renamed over the budget file, and the directory is synced; then
//! the same is done for the anchor (below). Only then does `reserve` answer `true`. Any failure on that
//! path answers `false`, and the call is not made. (Node cannot sync a directory on Windows, so there
//! the replacement protocol is not verified.) Reads and writes are serialized across processes with the
//! policy files' strict-ownership lock; a lock left by a crashed process is never taken over, so calls
//! are refused (the person is asked) until it is removed.
//!
//! No silent recovery. The file is created only by `initialize` or `replace`, explicit owner steps, and
//! a fresh file starts with today's budget fully spent for every key: the first calls are allowed on
//! the next UTC day. A missing file is not an empty budget (it refuses), and neither is one that cannot
//! be read, parsed or trusted, nor one dated after today (a clock moved back). `initialize` never
//! overwrites an existing budget file.
//!
//! Rollback, across restarts. Every commit also writes a high-water mark (budget id, sequence and day)
//! to an anchor file in a separate directory that the daemon keeps outside its state directory, so
//! restoring the state directory (or the budget file alone) from a backup does not restore the anchor.
//! Every reservation, including the first after a restart, compares the two: a budget whose id differs
//! from the anchor's, whose sequence is below it, or which has no anchor is refused until the owner runs
//! `initialize` again, which spends that day. The anchor is written after the budget, so a crash between
//! the two leaves the anchor behind, never ahead; every acknowledged reservation is in both. The two
//! directories must not contain one another. What this cannot detect is a coordinated rollback of both
//! directories to the same earlier pair; that is out of scope, as for the engine's revision runtime.
//!
//! Unqualified. This primitive takes the two directories as given: it only checks that their paths do
//! not contain one another, which does not show that they are physically separate, that the anchor is
//! excluded from the daemon's supported restore, or that the platform's replacement protocol is verified
//! (Windows is not). So it reports `durable: false`, and activation, which requires `true`, refuses it.
//! Only a reviewed daemon integration that enforces those prerequisites at its construction boundary may
//! present a budget as durable.
//!
//! From packages/agents/src/review-judge/judge-budget.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::node_path::{dirname, resolve};
use orrery_base::{LocalBoxFuture, OrreryError, Result, finish, json};
use orrery_guards::permission_file::{PolicyLock, PolicyLockOptions, with_policy_lock};
use orrery_js::{date, number, regexp};
use orrery_sys::crypto::random_uuid;
use orrery_sys::fs::{self, OpenFlags, RmOptions};
use orrery_sys::process;
use serde_json::{Map, Value};

use crate::plain_rule_providers::sha256_text;

pub const JUDGE_BUDGET_FILE_VERSION: i64 = 3;
/// Where a daemon keeps its one budget, under its state directory.
pub const JUDGE_BUDGET_FILENAME: [&str; 2] = ["review-judge", "budget.json"];
/// Where it keeps the budget's high-water mark, under its anchor directory (outside the state
/// directory).
pub const JUDGE_BUDGET_ANCHOR_FILENAME: [&str; 2] = ["review-judge", "budget-anchor.json"];
const DAY_MS: f64 = 86_400_000.0;
const MAX_LIMIT: i64 = 100_000;

/// The clock a judge reads: milliseconds since 1970, or `NaN` for one that cannot be read.
pub type JudgeClock = Rc<dyn Fn() -> f64>;

pub(crate) fn system_clock() -> JudgeClock {
    Rc::new(|| date::now() as f64)
}

#[async_trait(?Send)]
pub trait JudgeBudget {
    /// Whether the call was reserved and durably committed. Every refusal is `false`; never fails.
    async fn reserve(&self, key: &str, limit: i64) -> bool;

    /// Whether the count is the daemon's qualified durable one. Activation requires `true`. The budget
    /// here does not report it: only a reviewed daemon integration that enforces the storage
    /// prerequisites may.
    fn durable(&self) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgeBudgetInitRefusal {
    /// A budget already exists (`initialize` only).
    Exists,
    /// The clock is unreadable or before the day floor.
    Clock,
    /// An anchor exists that cannot be read, so no floor can be trusted.
    Anchor,
    /// The storage check refused.
    Storage,
    /// A write failed before any rename.
    Write,
}

impl JudgeBudgetInitRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exists => "exists",
            Self::Clock => "clock",
            Self::Anchor => "anchor",
            Self::Storage => "storage",
            Self::Write => "write",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JudgeBudgetInitResult {
    Initialized {
        day: String,
    },
    /// Nothing was changed.
    Refused {
        reason: JudgeBudgetInitRefusal,
    },
    /// A rename had begun when the step failed: the old budget, the new one, or the new budget without
    /// its anchor may be in place, and either may already be durable. Nothing is promised about which;
    /// `inspect` reads what is there, and `replace` starts again (never before the day floor).
    Uncertain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgeBudgetRefusal {
    Unreadable,
    /// No anchor, or another budget's, or one behind it.
    Anchor,
    /// A clock before a recorded day: wait for that day, or fix the clock.
    Clock,
}

impl JudgeBudgetRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreadable => "unreadable",
            Self::Anchor => "anchor",
            Self::Clock => "clock",
        }
    }
}

/// What a budget's files say, read without the lock and without changing anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JudgeBudgetState {
    /// No budget file: `initialize` creates one.
    Uninitialized,
    /// A budget that agrees with its anchor and with the clock, as a reservation checks them: its
    /// current day, the day it was started, and whether that first day is today (and so already spent).
    /// Not checked: whether the budget lock is free, and how much of today's limit is left.
    Ready {
        day: String,
        initialized_day: String,
        first_day_spent: bool,
    },
    /// A budget that reservations refuse. `replace` starts again, never before the day floor.
    Refused { reason: JudgeBudgetRefusal },
}

/// The key a judge reserves under: its destination and key reference, never a value.
pub fn judge_budget_key(destination: &str, credential_ref_id: &str) -> String {
    let named = orrery_js::json::stringify(&[destination, credential_ref_id]);
    format!("sha256:{}", sha256_text(&named))
}

fn utc_day(now: f64) -> Option<String> {
    let start = (now / DAY_MS).floor() * DAY_MS;
    // Past what a date can hold, `toISOString` has no text for it.
    (start.abs() <= 8.64e15).then(|| date::to_iso_string(start as i64)[..10].to_owned())
}

fn valid_limit(limit: i64) -> bool {
    limit > 0 && limit <= MAX_LIMIT
}

#[derive(Clone, Debug)]
struct BudgetFile {
    /// Random at `initialize`; a different one is a different budget.
    budget_id: String,
    /// Incremented by every committed write.
    sequence: i64,
    day: String,
    /// Today's count per key.
    counts: IndexMap<String, i64>,
    /// The day the file was initialized: every key counts as spent on that day.
    initialized_day: String,
}

struct AnchorFile {
    budget_id: String,
    sequence: i64,
    /// The budget's day at that commit: the trusted day floor, kept outside the state directory.
    day: String,
}

fn count(value: &Value) -> Option<i64> {
    let value = value.as_f64().filter(|n| number::is_safe_integer(*n) && *n >= 0.0)?;
    Some(value as i64)
}

fn day(value: &Value) -> Option<&str> {
    value.as_str().filter(|day| regexp!(r"^\d{4}-\d{2}-\d{2}$").test(day))
}

/// What both files say of the budget: its id, sequence and day.
fn parse_mark(object: &Map<String, Value>) -> Option<AnchorFile> {
    if count(object.get("version")?)? != JUDGE_BUDGET_FILE_VERSION {
        return None;
    }
    let budget_id = object.get("budgetId")?.as_str()?;
    if !regexp!(r"^[0-9a-f-]{36}$").test(budget_id) {
        return None;
    }
    Some(AnchorFile {
        budget_id: budget_id.to_owned(),
        sequence: count(object.get("sequence")?)?,
        day: day(object.get("day")?)?.to_owned(),
    })
}

fn parse_budget(text: &str) -> Option<BudgetFile> {
    let value = orrery_js::json::parse(text).ok()?;
    let object = value.as_object().filter(|object| object.len() == 6)?;
    let mark = parse_mark(object)?;
    let initialized_day = day(object.get("initializedDay")?).filter(|day| *day <= mark.day.as_str())?;
    let counts = object.get("counts")?.as_object()?;
    Some(BudgetFile {
        budget_id: mark.budget_id,
        sequence: mark.sequence,
        day: mark.day,
        initialized_day: initialized_day.to_owned(),
        counts: counts
            .iter()
            .map(|(key, n)| Some((key.clone(), count(n)?)))
            .collect::<Option<_>>()?,
    })
}

fn parse_anchor(text: &str) -> Option<AnchorFile> {
    let value = orrery_js::json::parse(text).ok()?;
    parse_mark(value.as_object().filter(|object| object.len() == 4)?)
}

impl BudgetFile {
    fn text(&self) -> String {
        line(&json!({
            "version": JUDGE_BUDGET_FILE_VERSION,
            "budgetId": self.budget_id,
            "sequence": self.sequence,
            "day": self.day,
            "counts": self.counts,
            "initializedDay": self.initialized_day,
        }))
    }

    fn anchor_text(&self) -> String {
        line(&json!({
            "version": JUDGE_BUDGET_FILE_VERSION,
            "budgetId": self.budget_id,
            "sequence": self.sequence,
            "day": self.day,
        }))
    }
}

fn line(value: &Value) -> String {
    format!("{}\n", orrery_js::json::stringify(value))
}

/// The file system steps a commit takes. Tests inject them to check order and failures.
#[async_trait(?Send)]
pub trait JudgeBudgetIo {
    async fn write_synced(&self, path: &str, text: &str) -> Result<()>;
    async fn rename(&self, from: &str, to: &str) -> Result<()>;
    async fn sync_directory(&self, dir: &str) -> Result<()>;

    /// A platform's own verified replacement, used instead of write, sync, rename and directory sync
    /// when there is one (Windows, #701: the first-run native layer's flushed temp file and handle
    /// rename). It is done only once the new contents are committed; when it fails the file may or may
    /// not have been replaced.
    fn replace<'a>(&'a self, _path: &'a str, _text: &'a str) -> Option<LocalBoxFuture<'a, Result<()>>> {
        None
    }

    /// Creates a ledger directory owner-only, when the platform needs more than a 0700 mode (Windows: a
    /// protected DACL).
    fn mkdir_private<'a>(&'a self, _dir: &'a str) -> Option<LocalBoxFuture<'a, Result<()>>> {
        None
    }
}

/// `NODE_IO`: the plain file system.
pub struct PlainJudgeBudgetIo;

#[async_trait(?Send)]
impl JudgeBudgetIo for PlainJudgeBudgetIo {
    async fn write_synced(&self, path: &str, text: &str) -> Result<()> {
        let flags = OpenFlags::WRONLY | OpenFlags::CREAT | OpenFlags::EXCL | OpenFlags::TRUNC;
        let handle = fs::open_mode(path, flags, 0o600).await?;
        let written = match handle.write_file(text).await {
            Ok(()) => handle.sync().await,
            failed => failed,
        };
        handle.close().await?;
        Ok(written?)
    }

    async fn rename(&self, from: &str, to: &str) -> Result<()> {
        Ok(fs::rename(from, to).await?)
    }

    async fn sync_directory(&self, dir: &str) -> Result<()> {
        if cfg!(windows) {
            return Ok(());
        }
        let handle = fs::open(dir, OpenFlags::RDONLY).await?;
        let synced = handle.sync().await;
        handle.close().await?;
        Ok(synced?)
    }
}

/// A check of the storage the budget lives in, supplied by a qualified integration (the daemon's). It
/// runs before the directories are created, again once the lock is held, and again just before every
/// rename, so the ledger is never read or replaced in a location that failed it. `false` refuses, and so
/// does a failure.
pub type JudgeBudgetStorageCheck = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<bool>>>;

#[derive(Debug)]
struct StorageRefused;

impl fmt::Display for StorageRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the judge budget's storage was refused")
    }
}

impl std::error::Error for StorageRefused {}

/// The highest sequence this process has seen for a budget file, to refuse a rollback.
#[derive(Clone, PartialEq, Eq)]
struct Seen {
    budget_id: String,
    sequence: i64,
}

static SEEN: Mutex<Option<HashMap<String, Seen>>> = Mutex::new(None);

fn seen(file: &str) -> Option<Seen> {
    let seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    seen.as_ref()?.get(file).cloned()
}

fn set_seen(file: &str, budget_id: &str, sequence: i64) {
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    seen.get_or_insert_default().insert(
        file.to_owned(),
        Seen {
            budget_id: budget_id.to_owned(),
            sequence,
        },
    );
}

/// The budget is behind what this process has seen, or is another one.
fn rolled_back(file: &str, current: &BudgetFile) -> bool {
    seen(file).is_some_and(|last| last.budget_id != current.budget_id || current.sequence < last.sequence)
}

struct Files {
    file: String,
    anchor: String,
    now: JudgeClock,
    io: Rc<dyn JudgeBudgetIo>,
    lock_timeout_ms: u64,
    check: Option<JudgeBudgetStorageCheck>,
}

/// The lock while it is held, and the storage as it was checked.
struct Owned<'a> {
    files: &'a Files,
    lock: &'a PolicyLock<'a>,
}

impl Owned<'_> {
    async fn check(&self) -> Result<()> {
        self.lock.check().await?;
        self.files.verified().await
    }
}

impl Files {
    async fn verified(&self) -> Result<()> {
        let Some(check) = &self.check else {
            return Ok(());
        };
        match check().await {
            Ok(true) => Ok(()),
            _ => Err(OrreryError::foreign(StorageRefused)),
        }
    }

    async fn locked<T>(&self, run: impl AsyncFnOnce(&Owned<'_>) -> Result<T>) -> Result<T> {
        let options = PolicyLockOptions {
            timeout_ms: Some(self.lock_timeout_ms),
            recover_dead_owner: false,
        };
        with_policy_lock(&self.file, options, async |lock| {
            self.verified().await?;
            run(&Owned { files: self, lock }).await
        })
        .await
    }

    /// Write, sync, rename, sync the directory. Done only once the new contents are committed.
    /// `renaming` is called just before the rename: from then on the file may have been replaced.
    async fn commit(&self, file: &str, text: &str, owned: &Owned<'_>, renaming: impl FnOnce()) -> Result<()> {
        if let Some(replace) = self.io.replace(file, text) {
            owned.check().await?;
            renaming();
            return replace.await;
        }
        let tmp = format!("{file}.{}.{}.tmp", process::pid(), random_uuid());
        let renamed = async {
            self.io.write_synced(&tmp, text).await?;
            owned.check().await?;
            renaming();
            self.io.rename(&tmp, file).await
        };
        if let Err(error) = renamed.await {
            fs::rm(&tmp, RmOptions::force()).await?;
            return Err(error);
        }
        self.io.sync_directory(dirname(file)).await
    }

    /// Commit the budget, then its anchor. Done only once both are committed.
    async fn commit_both(&self, next: &BudgetFile, owned: &Owned<'_>, renaming: impl FnOnce()) -> Result<()> {
        self.commit(&self.file, &next.text(), owned, renaming).await?;
        self.commit(&self.anchor, &next.anchor_text(), owned, || ()).await
    }

    /// Start a new budget whose first day is spent: only where none exists (`initialize`), or over any
    /// (`replace`).
    async fn start(&self, over: bool) -> JudgeBudgetInitResult {
        let refused = |reason| JudgeBudgetInitResult::Refused { reason };
        let Some(today) = utc_day((self.now)()) else {
            return refused(JudgeBudgetInitRefusal::Clock);
        };
        let renamed = Cell::new(false);
        let started = async {
            self.verified().await?;
            for file in [&self.file, &self.anchor] {
                let dir = dirname(file);
                match self.io.mkdir_private(dir) {
                    Some(made) => made.await?,
                    None => {
                        fs::mkdir_all_mode(dir, 0o700).await?;
                    }
                }
            }
            self.locked(async |owned| {
                if !over {
                    match fs::read_file(&self.file).await {
                        Ok(_) => return Ok(refused(JudgeBudgetInitRefusal::Exists)),
                        Err(error) if error.code != "ENOENT" => return Ok(refused(JudgeBudgetInitRefusal::Write)),
                        Err(_) => {}
                    }
                }
                // The day floor: a new budget never starts before a day already recorded, so moving the
                // clock back and starting again cannot make a spent day available. The anchor's day is
                // trusted (it is outside the state directory); the budget's own day is honoured too when
                // it can be read. An unreadable anchor that exists cannot vouch for any floor, so it
                // refuses rather than guess.
                let Ok(floor) = self.day_floor().await else {
                    return Ok(refused(JudgeBudgetInitRefusal::Anchor));
                };
                if floor.is_some_and(|floor| today < floor) {
                    return Ok(refused(JudgeBudgetInitRefusal::Clock));
                }
                let fresh = BudgetFile {
                    budget_id: random_uuid(),
                    sequence: 0,
                    day: today.clone(),
                    counts: IndexMap::new(),
                    initialized_day: today.clone(),
                };
                // Replaces any earlier anchor (and, for `replace`, the budget): this explicit owner step
                // starts a new budget. Until the rename the earlier budget is untouched.
                self.commit_both(&fresh, owned, || renamed.set(true)).await?;
                set_seen(&self.file, &fresh.budget_id, 0);
                Ok(JudgeBudgetInitResult::Initialized { day: today.clone() })
            })
            .await
        };
        match started.await {
            Ok(result) => result,
            Err(_) if renamed.get() => JudgeBudgetInitResult::Uncertain,
            Err(error) if error.downcast_ref::<StorageRefused>().is_some() => refused(JudgeBudgetInitRefusal::Storage),
            Err(_) => refused(JudgeBudgetInitRefusal::Write),
        }
    }

    /// The latest day the anchor or the budget records; `None` when neither exists; a failure if the
    /// anchor is unreadable.
    async fn day_floor(&self) -> std::result::Result<Option<String>, ()> {
        let mut floor = match fs::read_text(&self.anchor).await {
            Ok(text) => Some(parse_anchor(&text).ok_or(())?.day),
            Err(error) if error.code == "ENOENT" => None,
            Err(_) => return Err(()),
        };
        // No budget, or an unreadable one: the anchor's day is the floor.
        if let Ok(text) = fs::read_text(&self.file).await
            && let Some(current) = parse_budget(&text)
            && floor.as_ref().is_none_or(|floor| current.day > *floor)
        {
            floor = Some(current.day);
        }
        Ok(floor)
    }

    async fn inspect(&self) -> JudgeBudgetState {
        let refused = |reason| JudgeBudgetState::Refused { reason };
        let current = match fs::read_text(&self.file).await {
            Ok(text) => parse_budget(&text),
            Err(error) if error.code == "ENOENT" => return JudgeBudgetState::Uninitialized,
            Err(_) => None,
        };
        let Some(current) = current else {
            return refused(JudgeBudgetRefusal::Unreadable);
        };
        let anchor = fs::read_text(&self.anchor).await;
        let mark = anchor.ok().and_then(|text| parse_anchor(&text));
        // The budget is committed first, so it may be one ahead of its anchor while a reservation is in
        // flight.
        let Some(mark) = mark.filter(|mark| mark.budget_id == current.budget_id && current.sequence >= mark.sequence)
        else {
            return refused(JudgeBudgetRefusal::Anchor);
        };
        if rolled_back(&self.file, &current) {
            return refused(JudgeBudgetRefusal::Anchor);
        }
        match utc_day((self.now)()) {
            Some(today) if current.day <= today && mark.day <= today => JudgeBudgetState::Ready {
                first_day_spent: current.initialized_day == today,
                day: current.day,
                initialized_day: current.initialized_day,
            },
            _ => refused(JudgeBudgetRefusal::Clock),
        }
    }

    async fn reserve(&self, key: &str, limit: i64) -> bool {
        if key.is_empty() || !valid_limit(limit) {
            return false;
        }
        let reserved = async {
            self.verified().await?;
            self.locked(async |owned| {
                let Some(next) = self.next(key, limit).await else {
                    return Ok(false);
                };
                self.commit_both(&next, owned, || ()).await?;
                set_seen(&self.file, &next.budget_id, next.sequence);
                Ok(true)
            })
            .await
        };
        reserved.await.unwrap_or(false)
    }

    /// The budget with one more call for `key`, or `None` when it cannot have it.
    async fn next(&self, key: &str, limit: i64) -> Option<BudgetFile> {
        let today = utc_day((self.now)())?;
        // Missing included: only `initialize` creates a budget.
        let current = parse_budget(&fs::read_text(&self.file).await.ok()?)?;
        // A rollback across restarts: the anchor, outside the state directory, holds the last committed
        // mark. No anchor: the budget cannot be trusted as current.
        let mark = parse_anchor(&fs::read_text(&self.anchor).await.ok()?)?;
        if mark.budget_id != current.budget_id || current.sequence < mark.sequence {
            return None;
        }
        // The anchor's day floor: the clock moved back before a day already recorded outside the state
        // directory.
        if mark.day > today {
            return None;
        }
        // A rollback within this process's life (restored copy, replaced file): refuse from now on.
        if rolled_back(&self.file, &current) {
            set_seen(&self.file, "rolled-back", number::MAX_SAFE_INTEGER);
            return None;
        }
        set_seen(&self.file, &current.budget_id, current.sequence);
        // The clock moved back before the file's day: refuse until that day passes, never reset early.
        if current.day > today {
            return None;
        }
        // The day the budget was initialized counts as fully spent.
        if current.initialized_day == today {
            return None;
        }
        let mut counts = if current.day == today {
            current.counts
        } else {
            IndexMap::new()
        };
        let used = counts.get(key).copied().unwrap_or(0);
        if used >= limit {
            return None;
        }
        counts.insert(key.to_owned(), used + 1);
        Some(BudgetFile {
            sequence: current.sequence + 1,
            day: today,
            counts,
            ..current
        })
    }
}

/// The daemon's budget on disk. A clone is the same one.
#[derive(Clone)]
pub struct FileJudgeBudget(Rc<Files>);

impl FileJudgeBudget {
    // Each step runs to its end whoever waits for it: a lock dropped half way would stay.

    /// Create the budget where none exists; its first day counts as spent. Never over an existing file.
    pub async fn initialize(&self) -> JudgeBudgetInitResult {
        let files = Rc::clone(&self.0);
        finish(async move { files.start(false).await }).await
    }

    /// Replace the budget, whatever it holds, with a new one whose first day counts as spent: the
    /// owner's way back from a refused budget. Under the lock; the earlier budget is left as it was on
    /// any failure before its replacement.
    pub async fn replace(&self) -> JudgeBudgetInitResult {
        let files = Rc::clone(&self.0);
        finish(async move { files.start(true).await }).await
    }

    /// Read-only: what the files say now, checked against the clock as a reservation would check them.
    /// No lock, no write, no directory created. Whether the lock is free and how much of today's limit
    /// is left are not part of it.
    pub async fn inspect(&self) -> JudgeBudgetState {
        self.0.inspect().await
    }

    /// The same budget object: `Object.is` in the TypeScript.
    pub fn same_as(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

#[async_trait(?Send)]
impl JudgeBudget for FileJudgeBudget {
    async fn reserve(&self, key: &str, limit: i64) -> bool {
        let (files, key) = (Rc::clone(&self.0), key.to_owned());
        finish(async move { files.reserve(&key, limit).await }).await
    }

    /// Unqualified: see the module comment. Never signals activation readiness on its own.
    fn durable(&self) -> bool {
        false
    }
}

/// Where the daemon keeps the budget and its anchor. The two must not contain one another.
#[derive(Clone, Debug)]
pub struct DaemonJudgeBudgetDirs {
    /// The daemon's state directory: the budget is `<state_dir>/review-judge/budget.json`.
    pub state_dir: String,
    /// A per-machine directory outside the state directory and outside anything restored with it: the
    /// anchor is `<anchor_dir>/review-judge/budget-anchor.json`.
    pub anchor_dir: String,
}

#[derive(Default)]
pub struct DaemonJudgeBudgetOptions {
    pub now: Option<JudgeClock>,
    pub io: Option<Rc<dyn JudgeBudgetIo>>,
    /// 5 seconds unless set.
    pub lock_timeout_ms: Option<u64>,
    pub check: Option<JudgeBudgetStorageCheck>,
}

fn within(parent: &str, child: &str) -> bool {
    let sep = std::path::MAIN_SEPARATOR;
    child == parent
        || child
            .strip_prefix(parent)
            .is_some_and(|rest| parent.ends_with(sep) || rest.starts_with(sep))
}

thread_local! {
    /// One budget object per budget and anchor file, so the daemon has a single one however often it is
    /// asked.
    static BUDGETS: RefCell<HashMap<(String, String), FileJudgeBudget>> = RefCell::default();
}

/// The daemon's one budget. The same object is returned for the same files within a process. Call
/// `initialize` once, as an owner step, before the first use. Fails when the anchor directory and the
/// state directory overlap.
pub fn daemon_judge_budget(dirs: &DaemonJudgeBudgetDirs, options: DaemonJudgeBudgetOptions) -> Result<FileJudgeBudget> {
    let state_dir = resolve(&[&dirs.state_dir]);
    let anchor_dir = resolve(&[&dirs.anchor_dir]);
    if within(&state_dir, &anchor_dir) || within(&anchor_dir, &state_dir) {
        return Err(OrreryError::plain(
            "the judge budget's anchor directory must be outside its state directory, and the other way round",
        ));
    }
    let [dir, name] = JUDGE_BUDGET_FILENAME;
    let file = resolve(&[&state_dir, dir, name]);
    let [dir, name] = JUDGE_BUDGET_ANCHOR_FILENAME;
    let anchor = resolve(&[&anchor_dir, dir, name]);
    let shared = options.now.is_none() && options.io.is_none() && options.check.is_none();
    let id = (file.clone(), anchor.clone());
    let make = || {
        FileJudgeBudget(Rc::new(Files {
            file,
            anchor,
            now: options.now.unwrap_or_else(system_clock),
            io: options.io.unwrap_or_else(|| Rc::new(PlainJudgeBudgetIo)),
            lock_timeout_ms: options.lock_timeout_ms.unwrap_or(5_000),
            check: options.check,
        }))
    };
    if !shared {
        return Ok(make());
    }
    Ok(BUDGETS.with_borrow_mut(|budgets| budgets.entry(id).or_insert_with(make).clone()))
}

#[cfg(test)]
mod tests;
