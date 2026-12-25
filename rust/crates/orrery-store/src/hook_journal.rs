//! Hooks (#1937, experimental flag `hooks`; docs/hooks.md): the hook journal, where every observe
//! delivery is recorded before anything acts on it. One delivery is one hook told of one lifecycle
//! event. It moves `pending` -> `running` -> `succeeded` | `failed` | `skipped`, or from `running`
//! back to `pending` for another attempt, at most [`HOOK_DELIVERY_ATTEMPTS`] of them. Each change is
//! one record; the journal folds them and refuses a change its fold does not allow, so a delivery
//! has exactly one final state and the journal always replays. A `failed` delivery with attempts
//! left may be reopened (`reopen`, #1944: `hooks.deliveries.retry`), back to `pending` under the
//! same delivery id; that starts a new round, whose own final state is its one final state.
//!
//! **Same shape as `DurableInbox`** (feedback triggers, #1874): a log per journal id, records unique
//! by a key derived from the change (`opened:<id>`, `started:<id>:<n>`, `retried:<id>:<n>`,
//! `settled:<id>`, and after a reopen `reopened:<id>:<r>` and `settled:<id>:<r>` for round `r`), a
//! caller's `guard` awaited under the lock before any byte changes, and "committed" meaning
//! newline-terminated for readers and writers alike. Proposing a key the journal already holds
//! returns that record (`fresh: false`), synced again, rather than a second one; the same key with
//! different content is `RETRY_CONFLICT`. An open replays whatever state the delivery reached, so a
//! restart that sees the same event again records nothing new. There is no fence: one daemon owns a
//! store.
//!
//! **A refusal writes nothing, on every path.** A write takes the journal's lock, then awaits its
//! guard, then folds the committed records and decides. Only then may it change bytes: cut off what
//! follows the last newline, append its line, flush the file (and the directories when the file is
//! new). A line without its newline was never acknowledged, so nothing acted on it; it is not a
//! record, whether or not it parses, and the next write that goes ahead cuts it off. That is the
//! fix for the shared JSONL tail-repair defect (a refused write completing another writer's
//! unterminated record): here nothing is repaired, completed or cut before the guard and the
//! decision pass.
//!
//! **What a record holds**: the delivery id, the hook's reference and id, the event's name, where
//! it sits in its log (`cursor`), the run and step ids, attempt numbers, fixed reason codes, and an
//! attempt's completion, exit code and duration. Never an envelope, stdout, stderr, a reason a hook
//! wrote or an error's message. A run, plan or memory event is read back from its own log by its
//! cursor; a daemon record has no log, so a daemon-level delivery keeps its lifecycle event, whose
//! payload is Orrery's own ids and codes only ([`HOOK_JOURNAL_DAEMON_EVENTS`]).
//!
//! Files on every durable backend, as the memory journal: `<store>/hook-journal/<journalId>.jsonl`,
//! also on a store whose metadata is in SQLite, so it adds no table, migration or format epoch.
//! Readers take no lock and never write. Nothing opens it unless the flag is on.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, Json, LocalBoxFuture, OrreryError, Result, finish, json, node_path, system_clock};
use orrery_core::util::jsonl::split_jsonl_lines;
use orrery_js::json as js;
use orrery_model::hooks::{canonical_hook_json, is_hook_gate_event};
use orrery_model::{HookEventName, LifecycleEvent};
use orrery_schema::{Function, Parse as _, Schema};
use orrery_sys::durable_file::{sync_directory, sync_file};
use orrery_sys::file_lock::{FileLockOptions, HeldLock, with_file_lock};
use orrery_sys::fs::{self, FileHandle, OpenFlags};
use orrery_sys::{SysResult, SysResultExt as _, crypto};

use crate::files::committed_end;
pub use crate::generated::hook_journal::{
    HOOK_JOURNAL_RECORD_SCHEMA, HookAttemptOutcome, HookAttemptOutcomeCompletion, HookDeliveryState, HookFailureReason,
    HookJournalCursor, HookJournalCursorSource, HookJournalRecord, HookSkipReason, OpenedHook as HookDeliveryHook,
    SettledReason as HookDeliveryReason, SettledState as HookDeliveryFinalState,
};
use crate::generated::hook_journal::{Opened, Reopened, Retried, Settled, Started};
use crate::jsonl_log::line_of;
use crate::queue::Queues;

/// The directory under a store root that holds hook journals.
pub const HOOK_JOURNAL_DIR: &str = "hook-journal";
/// The most attempts one delivery gets.
pub const HOOK_DELIVERY_ATTEMPTS: i64 = 5;

/// The daemon's own events, the only ones a journal keeps whole (they cannot be read back).
pub const HOOK_JOURNAL_DAEMON_EVENTS: [HookEventName; 4] = [
    HookEventName::DaemonStarted,
    HookEventName::DaemonStopping,
    HookEventName::ConfigApplied,
    HookEventName::RemoteChanged,
];

/// The functions that the journal's schemas call.
pub(crate) const FUNCTIONS: &[Function] = &[Function::is(
    "store/src/hook-journal.ts#ObserveEventSchema",
    "b297f59733b95e83",
    |name| {
        let name = name.as_str().and_then(HookEventName::parse);
        !name.is_some_and(is_hook_gate_event)
    },
)];

/// A journal id: one portable file name, the memory journal's rule. Never a path.
fn is_journal_id(id: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = id.as_bytes();
    let named = (1..=128).contains(&bytes.len())
        && plain(bytes[0])
        && bytes.iter().all(|byte| plain(*byte) || matches!(byte, b'_' | b'-'));
    named && !is_windows_device(id)
}

fn is_windows_device(id: &str) -> bool {
    let numbered = |name: &str| {
        id.strip_prefix(name)
            .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
    };
    matches!(id, "con" | "prn" | "aux" | "nul") || numbered("com") || numbered("lpt")
}

/// What opens a delivery.
#[derive(Clone, Debug, PartialEq)]
pub struct HookDeliveryOpen {
    pub delivery_id: String,
    pub hook: HookDeliveryHook,
    /// An observe event: a gate's is refused.
    pub event: HookEventName,
    pub cursor: HookJournalCursor,
    pub run_id: Option<String>,
    pub step_run_id: Option<String>,
    /// Daemon-level deliveries only ([`HOOK_JOURNAL_DAEMON_EVENTS`]): the event itself.
    pub lifecycle: Option<LifecycleEvent>,
    /// Open it already skipped.
    pub skipped: Option<HookSkipReason>,
}

/// Why an attempt is to be followed by another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookDeliveryRetry {
    pub reason: HookFailureReason,
    /// Not to be attempted again before this time.
    pub not_before: Option<String>,
    pub outcome: Option<HookAttemptOutcome>,
}

/// How a delivery ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookDeliverySettle {
    Succeeded {
        outcome: Option<HookAttemptOutcome>,
    },
    Failed {
        reason: HookFailureReason,
        outcome: Option<HookAttemptOutcome>,
    },
    Skipped {
        reason: HookSkipReason,
    },
}

/// What `reopen` expects of the delivery: the round it starts, and the attempts it failed with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookDeliveryReopen {
    pub round: i64,
    pub attempts: i64,
}

/// One delivery, folded from its records.
#[derive(Clone, Debug, PartialEq)]
pub struct HookDelivery {
    pub journal_id: String,
    pub delivery_id: String,
    pub hook: HookDeliveryHook,
    pub event: HookEventName,
    pub cursor: HookJournalCursor,
    pub run_id: Option<String>,
    pub step_run_id: Option<String>,
    pub lifecycle: Option<LifecycleEvent>,
    pub state: HookDeliveryState,
    /// Attempts started so far.
    pub attempts: i64,
    /// Why the last attempt failed or why it was skipped.
    pub reason: Option<HookDeliveryReason>,
    pub not_before: Option<String>,
    pub outcome: Option<HookAttemptOutcome>,
    pub opened_at: String,
    pub updated_at: String,
    /// How many times it was started from `pending` again after a crash (`interrupted`).
    pub redeliveries: i64,
    /// How many times it was reopened after failing (`reopen`, #1944); absent when never.
    pub reopened: Option<i64>,
}

/// Awaited under the journal's lock before any byte changes and before a replay is acknowledged.
/// Fail to refuse; the journal is left exactly as it was.
pub type HookJournalGuard = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>;

#[derive(Clone, Default)]
pub struct HookJournalWriteOptions {
    pub guard: Option<HookJournalGuard>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HookJournalWrite {
    pub delivery: HookDelivery,
    /// False when the journal already held this change: nothing new was written.
    pub fresh: bool,
}

#[async_trait(?Send)]
pub trait HookJournal {
    /// Record a delivery, `pending` or already `skipped`. Once per delivery id.
    async fn open(
        &self,
        journal_id: &str,
        input: HookDeliveryOpen,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite>;
    /// `pending` -> `running`, attempt `attempt` (the next one). Recorded before the hook runs.
    async fn start(
        &self,
        journal_id: &str,
        delivery_id: &str,
        attempt: i64,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite>;
    /// `running` -> `pending`: attempt `attempt` failed, or was interrupted, and another may follow.
    async fn retry(
        &self,
        journal_id: &str,
        delivery_id: &str,
        attempt: i64,
        retry: HookDeliveryRetry,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite>;
    /// `pending` or `running` -> its one final state. `succeeded` only from `running`.
    async fn settle(
        &self,
        journal_id: &str,
        delivery_id: &str,
        attempt: i64,
        settle: HookDeliverySettle,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite>;
    /// `failed` -> `pending` again (#1944, `hooks.deliveries.retry`): round `expected.round`, from the
    /// `expected.attempts` it failed with, under the same delivery id. Refused (`REVISION_STALE`)
    /// unless the delivery is `failed`, is in the round before, has those attempts and has one left.
    async fn reopen(
        &self,
        journal_id: &str,
        delivery_id: &str,
        expected: HookDeliveryReopen,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite>;
    /// Every committed record, oldest first; empty for a journal never written.
    async fn read(&self, journal_id: &str) -> Result<Vec<HookJournalRecord>>;
    /// Every delivery of `journal_id`, in the order they were opened.
    async fn deliveries(&self, journal_id: &str) -> Result<Vec<HookDelivery>>;
    /// The ids of the journals in this store.
    async fn list(&self) -> Result<Vec<String>>;
}

/// The journal a lifecycle log's deliveries go to: `daemon`, or the source and a digest of its key.
pub fn hook_journal_id(source: HookJournalCursorSource, key: &str) -> String {
    if source == HookJournalCursorSource::Daemon {
        return "daemon".to_owned();
    }
    format!("{}-{}", source.as_str(), &crypto::sha256_hex(key)[..40])
}

fn check_journal_id(journal_id: &str) -> Result<()> {
    if is_journal_id(journal_id) {
        return Ok(());
    }
    Err(OrreryError::new(
        ErrorCode::Internal,
        format!("\"{journal_id}\" is not a hook journal id"),
    ))
}

fn damaged(journal_id: &str, message: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::StoreFormat,
        format!("hook journal {journal_id} is damaged: {message}"),
    )
    .with_details(json!({ "journalId": journal_id }))
}

/// The key that makes a change unique.
fn key_of(record: &HookJournalRecord) -> String {
    use HookJournalRecord as Record;
    match record {
        Record::HookDeliveryOpened(body) => format!("opened:{}", body.delivery_id),
        Record::HookDeliveryStarted(body) => format!("started:{}:{}", body.delivery_id, body.attempt),
        Record::HookDeliveryRetried(body) => format!("retried:{}:{}", body.delivery_id, body.attempt),
        Record::HookDeliveryReopened(body) => format!("reopened:{}:{}", body.delivery_id, body.round),
        Record::HookDeliverySettled(body) => match body.round {
            None => format!("settled:{}", body.delivery_id),
            Some(round) => format!("settled:{}:{round}", body.delivery_id),
        },
    }
}

/// What makes two records with one key the same change. An open is the same delivery whatever
/// state it was opened in (a restart may see the same event under another trust answer); any
/// other change is the same only when it says the same.
fn identity(record: &HookJournalRecord) -> String {
    if let HookJournalRecord::HookDeliveryOpened(opened) = record {
        return canonical_hook_json(&json!({
            "deliveryId": opened.delivery_id,
            "hook": opened.hook,
            "event": opened.event,
            "cursor": opened.cursor,
            "runId": opened.run_id,
            "stepRunId": opened.step_run_id,
        }));
    }
    let mut rest = js::to_value(record);
    if let Json::Object(fields) = &mut rest {
        for place in ["v", "seq", "at"] {
            fields.shift_remove(place);
        }
    }
    canonical_hook_json(&rest)
}

/// `record` at `seq`, stamped `at`.
fn placed(mut record: HookJournalRecord, seq: i64, at: String) -> HookJournalRecord {
    use HookJournalRecord as Record;
    let place = match &mut record {
        Record::HookDeliveryOpened(body) => (&mut body.seq, &mut body.at),
        Record::HookDeliveryStarted(body) => (&mut body.seq, &mut body.at),
        Record::HookDeliveryRetried(body) => (&mut body.seq, &mut body.at),
        Record::HookDeliverySettled(body) => (&mut body.seq, &mut body.at),
        Record::HookDeliveryReopened(body) => (&mut body.seq, &mut body.at),
    };
    (*place.0, *place.1) = (seq, at);
    record
}

struct Fold {
    deliveries: IndexMap<String, HookDelivery>,
    keys: HashMap<String, HookJournalRecord>,
}

/// The delivery after `record`, or why the record cannot follow.
fn transition(
    current: Option<&HookDelivery>,
    journal_id: &str,
    record: &HookJournalRecord,
) -> std::result::Result<HookDelivery, String> {
    use HookDeliveryState as State;
    use HookJournalRecord as Record;
    let refuse = |why: &str| Err(why.to_owned());
    if let Record::HookDeliveryOpened(opened) = record {
        if current.is_some() {
            return refuse("it is already open");
        }
        return open_delivery(journal_id, opened);
    }
    let Some(current) = current else {
        return refuse("it was never opened");
    };
    let is = |state: State| Err(format!("it is {}", state.as_str()));
    match record {
        Record::HookDeliveryOpened(_) => unreachable!("handled above"),
        Record::HookDeliveryStarted(started) => {
            if current.state != State::Pending {
                return is(current.state);
            }
            if started.attempt != current.attempts + 1 {
                return Err(format!("its next attempt is {}", current.attempts + 1));
            }
            if started.redelivery != (started.attempt > 1) {
                return refuse("only an attempt after the first is a redelivery");
            }
            let interrupted = current.reason == Some(HookDeliveryReason::Interrupted);
            Ok(HookDelivery {
                attempts: started.attempt,
                redeliveries: current.redeliveries + i64::from(interrupted),
                ..moved(current, State::Running, &started.at)
            })
        }
        Record::HookDeliveryRetried(retried) => {
            if current.state != State::Running {
                return is(current.state);
            }
            if retried.attempt != current.attempts {
                return Err(format!("it is running attempt {}", current.attempts));
            }
            if retried.attempt >= HOOK_DELIVERY_ATTEMPTS && retried.reason != HookFailureReason::Interrupted {
                return refuse("it has no attempt left");
            }
            Ok(HookDelivery {
                reason: Some(retried.reason.into()),
                not_before: retried.not_before.clone(),
                outcome: retried.outcome.clone(),
                ..moved(current, State::Pending, &retried.at)
            })
        }
        Record::HookDeliverySettled(settled) => settle_delivery(current, settled),
        Record::HookDeliveryReopened(reopened) => {
            if current.state != State::Failed {
                return is(current.state);
            }
            let next = current.reopened.unwrap_or(0) + 1;
            if reopened.round != next {
                return Err(format!("its next round is {next}"));
            }
            if reopened.attempt != current.attempts {
                return Err(format!("it failed after attempt {}", current.attempts));
            }
            if current.attempts >= HOOK_DELIVERY_ATTEMPTS {
                return refuse("it has no attempt left");
            }
            Ok(HookDelivery {
                reopened: Some(reopened.round),
                ..moved(current, State::Pending, &reopened.at)
            })
        }
    }
}

fn open_delivery(journal_id: &str, opened: &Opened) -> std::result::Result<HookDelivery, String> {
    let daemon = opened.cursor.source == HookJournalCursorSource::Daemon;
    if daemon != opened.lifecycle.is_some() {
        return Err("a daemon-level delivery, and only one, keeps its lifecycle event".to_owned());
    }
    if let Some(lifecycle) = &opened.lifecycle {
        if lifecycle.name() != opened.event.as_str() {
            return Err("its lifecycle event is another event".to_owned());
        }
        if !HOOK_JOURNAL_DAEMON_EVENTS.contains(&opened.event) {
            return Err("only the daemon's own events are kept whole".to_owned());
        }
    }
    Ok(HookDelivery {
        journal_id: journal_id.to_owned(),
        delivery_id: opened.delivery_id.clone(),
        hook: opened.hook.clone(),
        event: opened.event,
        cursor: opened.cursor.clone(),
        run_id: opened.run_id.clone(),
        step_run_id: opened.step_run_id.clone(),
        lifecycle: opened.lifecycle.clone(),
        state: if opened.skipped.is_some() {
            HookDeliveryState::Skipped
        } else {
            HookDeliveryState::Pending
        },
        attempts: 0,
        reason: opened.skipped.map(Into::into),
        not_before: None,
        outcome: None,
        opened_at: opened.at.clone(),
        updated_at: opened.at.clone(),
        redeliveries: 0,
        reopened: None,
    })
}

fn settle_delivery(current: &HookDelivery, settled: &Settled) -> std::result::Result<HookDelivery, String> {
    use HookDeliveryFinalState as Final;
    use HookDeliveryState as State;
    let refuse = |why: &str| Err(why.to_owned());
    if !matches!(current.state, State::Pending | State::Running) {
        return Err(format!("it is already {}", current.state.as_str()));
    }
    if settled.attempt != current.attempts {
        return Err(format!("its last attempt is {}", current.attempts));
    }
    if settled.state == Final::Succeeded && current.state != State::Running {
        return refuse("only a running attempt succeeds");
    }
    let reason = settled.reason.map(HookDeliveryReason::as_str);
    let state = match (settled.state, reason) {
        (Final::Succeeded, None) => State::Succeeded,
        (Final::Succeeded, Some(_)) | (Final::Failed | Final::Skipped, None) => {
            return refuse("a failure or a skip, and only those, has a reason");
        }
        (Final::Skipped, Some(reason)) => {
            if HookSkipReason::parse(reason).is_none() {
                return refuse("a skip's reason is a skip reason");
            }
            State::Skipped
        }
        (Final::Failed, Some(reason)) => {
            if HookFailureReason::parse(reason).is_none() {
                return refuse("a failure's reason is a failure reason");
            }
            State::Failed
        }
    };
    let round = current.reopened.unwrap_or(0);
    if settled.round.unwrap_or(0) != round {
        return Err(format!("it is in round {round}"));
    }
    Ok(HookDelivery {
        reason: settled.reason,
        outcome: settled.outcome.clone(),
        ..moved(current, state, &settled.at)
    })
}

/// `delivery` in `state` at `at`, without what its last wait left.
fn moved(delivery: &HookDelivery, state: HookDeliveryState, at: &str) -> HookDelivery {
    HookDelivery {
        state,
        updated_at: at.to_owned(),
        not_before: None,
        reason: None,
        outcome: None,
        ..delivery.clone()
    }
}

/// Fold committed records, checking each follows the ones before it.
fn fold_records(journal_id: &str, records: &[HookJournalRecord]) -> Result<Fold> {
    let mut fold = Fold {
        deliveries: IndexMap::new(),
        keys: HashMap::with_capacity(records.len()),
    };
    for (seq, record) in records.iter().enumerate() {
        if usize::try_from(record.seq()) != Ok(seq) {
            return Err(damaged(journal_id, &format!("record {} is at {seq}", record.seq())));
        }
        let key = key_of(record);
        if fold.keys.contains_key(&key) {
            return Err(damaged(journal_id, &format!("{key} is recorded twice")));
        }
        let current = fold.deliveries.get(record.delivery_id());
        let next = transition(current, journal_id, record)
            .map_err(|problem| damaged(journal_id, &format!("record {seq} cannot follow: {problem}")))?;
        fold.deliveries.insert(record.delivery_id().to_owned(), next);
        fold.keys.insert(key, record.clone());
    }
    Ok(fold)
}

/// Decide `proposed` against the committed records: the change to append, or `None` when they hold
/// it already. An error refuses it; nothing has been written.
fn decide(
    journal_id: &str,
    records: &[HookJournalRecord],
    proposed: HookJournalRecord,
) -> Result<Option<HookJournalRecord>> {
    let fold = fold_records(journal_id, records)?;
    // A settle names no round: it ends the round its delivery is in. The same settle of an earlier
    // round, sent again (a replay), is that round's record, never a new end of this one.
    let earlier = fold.keys.get(&key_of(&proposed));
    if earlier.is_some_and(|earlier| identity(earlier) == identity(&proposed)) {
        return Ok(None);
    }
    let current = fold.deliveries.get(proposed.delivery_id());
    let mut body = proposed;
    if let HookJournalRecord::HookDeliverySettled(settled) = &mut body
        && settled.round.is_none()
    {
        settled.round = current.and_then(|delivery| delivery.reopened);
    }
    let key = key_of(&body);
    if let Some(existing) = fold.keys.get(&key) {
        if identity(existing) == identity(&body) {
            return Ok(None);
        }
        return Err(OrreryError::new(
            ErrorCode::RetryConflict,
            format!("hook journal {journal_id} already holds {key} with other content; nothing was written"),
        )
        .with_details(json!({ "journalId": journal_id, "deliveryId": body.delivery_id() })));
    }
    if let Err(problem) = transition(current, journal_id, &body) {
        let change = body.r#type().trim_start_matches("hook.delivery.");
        let id = body.delivery_id();
        return Err(OrreryError::new(
            ErrorCode::RevisionStale,
            format!("hook delivery {id} cannot be {change}: {problem}; nothing was written"),
        )
        .with_details(json!({ "journalId": journal_id, "deliveryId": id, "reason": "transition" })));
    }
    Ok(Some(body))
}

fn parse_line(journal_id: &str, line: &str, seq: usize) -> Result<HookJournalRecord> {
    let raw = js::parse(line).map_err(|_| damaged(journal_id, &format!("record {seq} is not JSON")))?;
    HookJournalRecord::parse(&raw)
        .map_err(|_| damaged(journal_id, &format!("record {seq} is not a hook journal record")))
}

/// Where a journal's records are kept: storing a record at exactly its `seq` is the backend's.
pub trait HookJournalBackend: 'static {
    /// Under the journal's lock: await `guard`, then read the committed records and `decide`; append
    /// what it returns at the next `seq`, stamped now, or sync the record that is there. Nothing may
    /// change before `decide` returns.
    fn commit(
        &self,
        journal_id: &str,
        change: HookJournalRecord,
        guard: Option<HookJournalGuard>,
        clock: &dyn Clock,
    ) -> impl Future<Output = Result<Committed>>;
    fn read_records(&self, journal_id: &str) -> impl Future<Output = Result<Vec<HookJournalRecord>>>;
    fn list(&self) -> impl Future<Output = Result<Vec<String>>>;
}

/// The journal's records after a write, and whether it wrote one.
pub struct Committed {
    records: Vec<HookJournalRecord>,
    fresh: bool,
}

/// `change` as the record at `seq`, stamped now.
fn build(change: HookJournalRecord, seq: usize, clock: &dyn Clock) -> Result<HookJournalRecord> {
    let record = placed(change, seq as i64, clock.iso_now());
    Ok(HookJournalRecord::parse(&js::to_value(&record))?)
}

/// Validation, folding and the typed changes, over a backend.
pub struct BaseHookJournal<B> {
    backend: Rc<B>,
    clock: Rc<dyn Clock>,
}

impl<B: HookJournalBackend> BaseHookJournal<B> {
    fn over(backend: B, clock: Option<Rc<dyn Clock>>) -> Self {
        BaseHookJournal {
            backend: Rc::new(backend),
            clock: clock.unwrap_or_else(system_clock),
        }
    }

    async fn write(
        &self,
        journal_id: &str,
        proposed: HookJournalRecord,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        check_journal_id(journal_id)?;
        // Checked whole before the lock, so a malformed change is refused before any I/O.
        let proposed = placed(proposed, 0, self.clock.iso_now());
        let delivery_id = proposed.delivery_id().to_owned();
        let checked = checked(&HOOK_JOURNAL_RECORD_SCHEMA, &proposed).map_err(|fields| {
            // Orrery's own fault: name the fields, never their values.
            OrreryError::new(ErrorCode::Internal, format!("not a hook journal change: {fields}"))
                .with_details(json!({ "journalId": journal_id, "deliveryId": delivery_id }))
        })?;
        let (backend, clock, id) = (self.backend.clone(), self.clock.clone(), journal_id.to_owned());
        let Committed { records, fresh } =
            finish(async move { backend.commit(&id, checked, options.guard, &*clock).await }).await?;
        let mut fold = fold_records(journal_id, &records)?;
        let delivery = fold.deliveries.swap_remove(&delivery_id).ok_or_else(|| {
            OrreryError::new(
                ErrorCode::Internal,
                format!("hook delivery {delivery_id} is not in its journal after a write"),
            )
        })?;
        Ok(HookJournalWrite { delivery, fresh })
    }
}

/// `schema.safeParse(record)`: the record, or the paths of what is wrong with it, each once.
fn checked(schema: &Schema, record: &HookJournalRecord) -> std::result::Result<HookJournalRecord, String> {
    schema.read(&js::to_value(record)).map_err(|error| {
        let mut fields = Vec::<String>::new();
        for issue in &error.issues {
            let path = issue.path.iter().map(ToString::to_string).collect::<Vec<_>>().join(".");
            let field = if path.is_empty() { "(root)".to_owned() } else { path };
            if !fields.contains(&field) {
                fields.push(field);
            }
        }
        fields.join(", ")
    })
}

#[async_trait(?Send)]
impl<B: HookJournalBackend> HookJournal for BaseHookJournal<B> {
    async fn open(
        &self,
        journal_id: &str,
        input: HookDeliveryOpen,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        let opened = Opened {
            run_id: input.run_id,
            step_run_id: input.step_run_id,
            lifecycle: input.lifecycle,
            skipped: input.skipped,
            ..Opened::new(
                0,
                String::new(),
                input.delivery_id,
                input.hook,
                input.event,
                input.cursor,
            )
        };
        self.write(journal_id, opened.into(), options).await
    }

    async fn start(
        &self,
        journal_id: &str,
        delivery_id: &str,
        attempt: i64,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        let started = Started {
            seq: 0,
            at: String::new(),
            delivery_id: delivery_id.to_owned(),
            attempt,
            redelivery: attempt > 1,
        };
        self.write(journal_id, started.into(), options).await
    }

    async fn retry(
        &self,
        journal_id: &str,
        delivery_id: &str,
        attempt: i64,
        retry: HookDeliveryRetry,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        let retried = Retried {
            not_before: retry.not_before,
            outcome: retry.outcome,
            ..Retried::new(0, String::new(), delivery_id.to_owned(), attempt, retry.reason)
        };
        self.write(journal_id, retried.into(), options).await
    }

    async fn settle(
        &self,
        journal_id: &str,
        delivery_id: &str,
        attempt: i64,
        settle: HookDeliverySettle,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        use HookDeliveryFinalState as Final;
        let (state, reason, outcome) = match settle {
            HookDeliverySettle::Succeeded { outcome } => (Final::Succeeded, None, outcome),
            HookDeliverySettle::Failed { reason, outcome } => (Final::Failed, Some(reason.into()), outcome),
            HookDeliverySettle::Skipped { reason } => (Final::Skipped, Some(reason.into()), None),
        };
        let settled = Settled {
            reason,
            outcome,
            ..Settled::new(0, String::new(), delivery_id.to_owned(), attempt, state)
        };
        self.write(journal_id, settled.into(), options).await
    }

    async fn reopen(
        &self,
        journal_id: &str,
        delivery_id: &str,
        expected: HookDeliveryReopen,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        let reopened = Reopened {
            seq: 0,
            at: String::new(),
            delivery_id: delivery_id.to_owned(),
            round: expected.round,
            attempt: expected.attempts,
        };
        self.write(journal_id, reopened.into(), options).await
    }

    async fn read(&self, journal_id: &str) -> Result<Vec<HookJournalRecord>> {
        check_journal_id(journal_id)?;
        let records = self.backend.read_records(journal_id).await?;
        fold_records(journal_id, &records)?;
        Ok(records)
    }

    async fn deliveries(&self, journal_id: &str) -> Result<Vec<HookDelivery>> {
        check_journal_id(journal_id)?;
        let records = self.backend.read_records(journal_id).await?;
        let fold = fold_records(journal_id, &records)?;
        Ok(fold.deliveries.into_values().collect())
    }

    async fn list(&self) -> Result<Vec<String>> {
        self.backend.list().await
    }
}

/// One process only; keeps its own copies, as the file backend does by serializing.
pub type InMemoryHookJournal = BaseHookJournal<HookJournalsInMemory>;

#[derive(Default)]
pub struct HookJournalsInMemory {
    journals: RefCell<IndexMap<String, Vec<HookJournalRecord>>>,
    queue: Queues,
}

impl InMemoryHookJournal {
    pub fn new(clock: Option<Rc<dyn Clock>>) -> Self {
        Self::over(HookJournalsInMemory::default(), clock)
    }
}

impl HookJournalsInMemory {
    fn records(&self, journal_id: &str) -> Vec<HookJournalRecord> {
        self.journals.borrow().get(journal_id).cloned().unwrap_or_default()
    }
}

impl HookJournalBackend for HookJournalsInMemory {
    async fn commit(
        &self,
        journal_id: &str,
        change: HookJournalRecord,
        guard: Option<HookJournalGuard>,
        clock: &dyn Clock,
    ) -> Result<Committed> {
        let work = async {
            if let Some(guard) = guard {
                guard().await?;
            }
            let mut records = self.records(journal_id);
            let Some(change) = decide(journal_id, &records, change)? else {
                return Ok(Committed { records, fresh: false });
            };
            records.push(build(change, records.len(), clock)?);
            let mut journals = self.journals.borrow_mut();
            journals.insert(journal_id.to_owned(), records.clone());
            Ok(Committed { records, fresh: true })
        };
        // One chain for them all, as one process writes them.
        self.queue.run("", work).await
    }

    async fn read_records(&self, journal_id: &str) -> Result<Vec<HookJournalRecord>> {
        Ok(self.records(journal_id))
    }

    async fn list(&self) -> Result<Vec<String>> {
        let mut ids: Vec<String> = self.journals.borrow().keys().cloned().collect();
        ids.sort();
        Ok(ids)
    }
}

/// One positioned write, and how many bytes it took. Given only by tests that need a short write;
/// production uses the handle as it is.
pub type HookJournalWriteAt = Rc<dyn Fn(FileHandle, Vec<u8>, u64) -> LocalBoxFuture<'static, SysResult<usize>>>;

/// `<store>/hook-journal/<journalId>.jsonl`, one record per line.
pub type JsonlHookJournal = BaseHookJournal<HookJournalFiles>;

pub struct HookJournalFiles {
    dir: String,
    queues: Queues,
    dir_durable: Cell<bool>,
    write_at: HookJournalWriteAt,
}

impl JsonlHookJournal {
    pub fn new(store_dir: &str, clock: Option<Rc<dyn Clock>>) -> Self {
        let plain = |handle: FileHandle, bytes: Vec<u8>, position| -> LocalBoxFuture<'static, SysResult<usize>> {
            Box::pin(async move { handle.write(bytes, Some(position)).await })
        };
        Self::writing_with(store_dir, clock, Rc::new(plain))
    }

    pub fn writing_with(store_dir: &str, clock: Option<Rc<dyn Clock>>, write_at: HookJournalWriteAt) -> Self {
        let files = HookJournalFiles {
            dir: node_path::join(&[store_dir, HOOK_JOURNAL_DIR]),
            queues: Queues::default(),
            dir_durable: Cell::new(false),
            write_at,
        };
        Self::over(files, clock)
    }

    pub fn dir(&self) -> &str {
        &self.backend.dir
    }

    pub fn file(&self, journal_id: &str) -> String {
        self.backend.file(journal_id)
    }
}

impl HookJournalFiles {
    fn file(&self, journal_id: &str) -> String {
        node_path::join(&[&self.dir, &format!("{journal_id}.jsonl")])
    }

    async fn commit_locked(
        &self,
        journal_id: &str,
        change: HookJournalRecord,
        guard: Option<HookJournalGuard>,
        clock: &dyn Clock,
        lock: &HeldLock,
    ) -> Result<Committed> {
        let file = self.file(journal_id);
        // Authorize first: before reading for a decision, and before any byte can change.
        if let Some(guard) = guard {
            guard().await?;
        }
        let bytes = read_if_present(&file).await?;
        let end = bytes.as_deref().map_or(0, committed_end);
        let mut records = committed_records(journal_id, bytes.as_deref().unwrap_or_default(), end)?;
        let Some(change) = decide(journal_id, &records, change)? else {
            // A change written once and not acknowledged: make sure it is durable before saying so.
            if bytes.is_some() {
                sync_file(&file).await?;
                sync_directory(&self.dir).await?;
            }
            self.ensure_directory_durable().await?;
            return Ok(Committed { records, fresh: false });
        };
        let built = build(change, records.len(), clock)?;
        let line = line_of(&built).into_bytes();
        lock.still_held().await?;
        // From here on bytes change. What follows the last newline was never acknowledged.
        let flags = if bytes.is_some() {
            OpenFlags::R_PLUS
        } else {
            OpenFlags::WX
        };
        let handle = fs::open(&file, flags).await?;
        let written = async {
            if bytes.as_ref().is_some_and(|bytes| end != bytes.len()) {
                handle.truncate(end as u64).await?;
            }
            // A short write must never be acknowledged: replay reads only newline-ended lines.
            self.write_fully(&handle, &line, end as u64).await?;
            Ok::<_, OrreryError>(handle.sync().await?)
        }
        .await;
        handle.close().await?;
        written?;
        if bytes.is_none() {
            sync_directory(&self.dir).await?;
        }
        self.ensure_directory_durable().await?;
        records.push(built);
        Ok(Committed { records, fresh: true })
    }

    /// Writes every byte of `line` at `position`, or fails; never returns after a partial line.
    async fn write_fully(&self, handle: &FileHandle, line: &[u8], position: u64) -> Result<()> {
        let mut done = 0;
        while done < line.len() {
            let rest = line[done..].to_vec();
            let left = rest.len();
            let written = (self.write_at)(handle.clone(), rest, position + done as u64).await?;
            if written == 0 || written > left {
                return Err(OrreryError::new(
                    ErrorCode::Internal,
                    format!(
                        "hook journal write stopped after {done} of {} bytes; the record was not acknowledged",
                        line.len()
                    ),
                ));
            }
            done += written;
        }
        Ok(())
    }

    /// The journal directory's own entry in the store directory. An earlier call, here or in another
    /// process, may have created it and then been refused or interrupted before syncing, so every
    /// acknowledgement makes sure of it once per journal instance, not only the call that created it.
    async fn ensure_directory_durable(&self) -> Result<()> {
        if self.dir_durable.get() {
            return Ok(());
        }
        sync_directory(&self.dir).await?;
        sync_directory(node_path::dirname(&self.dir)).await?;
        self.dir_durable.set(true);
        Ok(())
    }
}

impl HookJournalBackend for HookJournalFiles {
    async fn commit(
        &self,
        journal_id: &str,
        change: HookJournalRecord,
        guard: Option<HookJournalGuard>,
        clock: &dyn Clock,
    ) -> Result<Committed> {
        let work = async {
            fs::mkdir_all(&self.dir).await?;
            let lock = format!("{}.lock", self.file(journal_id));
            let locked = async |lock: &HeldLock| self.commit_locked(journal_id, change, guard, clock, lock).await;
            with_file_lock(lock, &FileLockOptions::default(), locked).await
        };
        self.queues.run(journal_id, work).await
    }

    async fn read_records(&self, journal_id: &str) -> Result<Vec<HookJournalRecord>> {
        let bytes = read_if_present(&self.file(journal_id)).await?.unwrap_or_default();
        committed_records(journal_id, &bytes, committed_end(&bytes))
    }

    async fn list(&self) -> Result<Vec<String>> {
        let names = fs::readdir(&self.dir).await.unless("ENOENT")?.unwrap_or_default();
        let ids = names.iter().filter_map(|name| name.strip_suffix(".jsonl"));
        let mut ids: Vec<String> = ids.filter(|id| is_journal_id(id)).map(str::to_owned).collect();
        ids.sort();
        Ok(ids)
    }
}

async fn read_if_present(file: &str) -> Result<Option<Vec<u8>>> {
    Ok(fs::read_file(file).await.unless("ENOENT")?)
}

/// The newline-terminated records of `bytes`, strictly: a line that is not one is a damaged journal.
fn committed_records(journal_id: &str, bytes: &[u8], end: usize) -> Result<Vec<HookJournalRecord>> {
    let text = std::str::from_utf8(&bytes[..end]).map_err(|_| damaged(journal_id, "a record is not UTF-8"))?;
    let lines = split_jsonl_lines(text).enumerate();
    lines.map(|(seq, line)| parse_line(journal_id, line, seq)).collect()
}

/// The hook journal of the store at `store_dir`. Opened only with the `hooks` flag on.
pub fn open_hook_journal(store_dir: &str, clock: Option<Rc<dyn Clock>>) -> JsonlHookJournal {
    JsonlHookJournal::new(store_dir, clock)
}
