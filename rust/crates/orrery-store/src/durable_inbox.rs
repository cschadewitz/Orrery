//! A durable inbox (#450; intended as the shared base for #375's peer mailboxes): an append-only
//! log of items that are unique by a caller-supplied key, read by named consumers that each keep
//! their own durable cursor, and optionally written only by the holder of a fence token.
//! Incubating: a base for seams, not a certified guard of anything by itself.
//!
//! It is a base, not a store seam of its own: a seam (the intake journal, a peer mailbox) wraps it
//! with its own body schema, ids and contract section.
//!
//! One log per inbox id holds every record: items (`inbox.item`), cursor moves (`inbox.cursor`)
//! and fence acquisitions (`inbox.fence`), so one lock and one gap-free `seq` order them all.
//! **Committed** means newline-terminated, for readers and writers alike. A write takes the lock,
//! folds the committed records and then, before any byte changes:
//!
//! 1. **Authorizes** it: the fence check (`REVISION_STALE`), then the caller's `guard`, awaited.
//! 2. **Decides** it against the committed log (`decide`): the record it replays, the record to
//!    append, or a refusal (`RETRY_CONFLICT`, `REVISION_STALE`, `INBOX_INVALID`).
//! 3. **Appends** a new record only when the log ends at a committed record. A complete record
//!    that another writer left without its newline (it wrote the bytes and lost its
//!    acknowledgement) is not committed and no write publishes it: a write that would append is
//!    `REVISION_STALE` (`tail-unsettled`). A torn (incomplete) tail is not a record; the next
//!    append cuts it off.
//!
//! A refused write changes no byte and nothing a reader sees, on every path. Only `settle_tail`
//! makes an unterminated record committed: an operation of its own, authorized like a write (the
//! fence and the guard; on a fenced inbox, the current fence or a takeover guard that passes),
//! whose outcome names the record it published. A writer refused with
//! `tail-unsettled` settles and retries; a positional key (`seq:<n>`) then moves on to the next
//! position, so no writer is wedged behind another's tail.
//!
//! - **Append-unique.** The same key with the same content digest and the same stream returns the
//!   item already stored (`fresh: false`), re-synced to disk, never a second copy. The same key
//!   with another digest or another stream is `RETRY_CONFLICT` and replaces nothing.
//! - **Ordering.** `seq` is per inbox, gap-free and monotonic. An item may name a `stream` (a
//!   recipient, say); `stream_seq` numbers the items of one stream gap-free from 0.
//! - **Cursors.** A consumer's cursor is the `seq` of the last record it has handled. It only moves
//!   forward, never past the end, and survives the process. Consumers never take items from each
//!   other: each reads the whole inbox through its own cursor.
//! - **Fencing.** `acquire_fence` writes a fence with the next token. From then on every write must
//!   present the current fence, so a writer that lost the lease deciding who writes is refused
//!   (`REVISION_STALE`) even when it resumes late. The token does not decide who may acquire it;
//!   the caller does, and may check its own lease in `guard` (awaited under the inbox's lock). A
//!   guard is a check, not a fence: a lease lost just after it passes is what the token is for.
//!
//! Files on every durable backend, as the memory journal: `<dir>/<inboxId>.jsonl`, written under
//! `JsonlLogDir::with_locked_log`, and synced (the file, and its directories except on Windows)
//! before a write is acknowledged. On a SQLite store the inbox is the same files beside the
//! database: no table, no migration, no store format epoch. Reads take no lock and never write:
//! they see committed (newline-terminated) records only, and a log that does not replay fails them
//! (`INBOX_INVALID`). Bodies are stored as the caller gave them and parsed by the schema once per
//! read, on every backend. A log is bounded (`INBOX_MAX_LOG_BYTES`): each write reads all of it.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{
    Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, Logger, OrreryError, Result, finish, json, system_clock,
};
use orrery_core::util::jsonl::split_jsonl_lines;
use orrery_js::{json as js, regexp, string};
use orrery_sys::SysResultExt as _;
use orrery_sys::fs::{self, OpenFlags};
use serde::Serialize;

use crate::files::committed_end;
use crate::jsonl_log::{JsonlLogDir, LockedJsonlLog, Parser, line_of};
use crate::queue::Queues;
use crate::store_contracts::{MAX_SAFE_INTEGER, document_version};

/// The largest record a write may append, as one JSON line. Large bodies belong in protected storage.
pub const INBOX_MAX_RECORD_BYTES: usize = 64 * 1024;
/// The largest an inbox's log may grow. Every write reads and folds the whole log under its lock,
/// and nothing is removed, so a seam must start a new inbox (per run, per day) well before this.
/// A write that would pass it is `INBOX_INVALID` (`too-large-log`).
pub const INBOX_MAX_LOG_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct InboxItem<T> {
    pub seq: i64,
    pub at: String,
    pub key: String,
    pub digest: String,
    pub stream: Option<String>,
    pub stream_seq: i64,
    pub body: T,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxCursorRecord {
    pub seq: i64,
    pub at: String,
    pub consumer: String,
    pub after: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxFenceRecord {
    pub seq: i64,
    pub at: String,
    pub holder: String,
    pub token: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InboxRecord<T> {
    /// `inbox.item`
    Item(InboxItem<T>),
    /// `inbox.cursor`
    Cursor(InboxCursorRecord),
    /// `inbox.fence`
    Fence(InboxFenceRecord),
}

impl<T> InboxRecord<T> {
    pub fn seq(&self) -> i64 {
        match self {
            InboxRecord::Item(record) => record.seq,
            InboxRecord::Cursor(record) => record.seq,
            InboxRecord::Fence(record) => record.seq,
        }
    }

    pub fn as_item(&self) -> Option<&InboxItem<T>> {
        match self {
            InboxRecord::Item(item) => Some(item),
            InboxRecord::Cursor(_) | InboxRecord::Fence(_) => None,
        }
    }

    pub fn into_item(self) -> Option<InboxItem<T>> {
        match self {
            InboxRecord::Item(item) => Some(item),
            InboxRecord::Cursor(_) | InboxRecord::Fence(_) => None,
        }
    }
}

impl<T: Serialize> InboxRecord<T> {
    /// The record as it is stored. `v` is the record envelope's version, so a later change has
    /// something to key a migration on.
    pub fn to_json(&self) -> Json {
        match self {
            InboxRecord::Item(record) => {
                let mut stored = json!({
                    "type": "inbox.item",
                    "v": 1,
                    "seq": record.seq,
                    "at": record.at,
                    "key": record.key,
                    "digest": record.digest,
                });
                if let Some(stream) = &record.stream {
                    stored["stream"] = json!(stream);
                }
                stored["streamSeq"] = json!(record.stream_seq);
                stored["body"] = js::to_value(&record.body);
                stored
            }
            InboxRecord::Cursor(record) => json!({
                "type": "inbox.cursor",
                "v": 1,
                "seq": record.seq,
                "at": record.at,
                "consumer": record.consumer,
                "after": record.after,
            }),
            InboxRecord::Fence(record) => json!({
                "type": "inbox.fence",
                "v": 1,
                "seq": record.seq,
                "at": record.at,
                "holder": record.holder,
                "token": record.token,
            }),
        }
    }
}

/// A fence as `acquire_fence` hands it out: both fields must match the inbox's current fence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxFence {
    pub holder: String,
    pub token: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InboxState {
    /// The `seq` the next record takes: how many records the inbox holds.
    pub next_seq: i64,
    /// Each consumer's cursor: the `seq` of the last record it has handled.
    pub cursors: IndexMap<String, i64>,
    /// The current fence; absent while none was ever acquired.
    pub fence: Option<InboxFence>,
}

#[derive(Clone, Debug, Default)]
pub struct InboxAppend<T> {
    /// The idempotency key: unique within the inbox, chosen by the caller.
    pub key: String,
    /// Stored as given (plain JSON) and parsed by the inbox's schema on every read.
    pub body: T,
    /// What "the same content" means for this key. Defaults to `inbox_digest(body)` of the body as
    /// given; a caller whose body carries fields a retry changes (a time, a fresh id) passes a
    /// digest of the rest.
    pub digest: Option<String>,
    /// Orders this item within a stream as well (`stream_seq`). Part of the item's identity.
    pub stream: Option<String>,
}

impl<T> InboxAppend<T> {
    pub fn new(key: impl Into<String>, body: T) -> Self {
        InboxAppend {
            key: key.into(),
            body,
            digest: None,
            stream: None,
        }
    }
}

/// Awaited under the inbox's lock on every write, a replay included, after the fence check and
/// before any byte of the log changes or a replay is acknowledged. Fail to refuse; the log is left
/// exactly as it was. Where a caller re-checks its own lease (for a `LeaseStore` lease, a `get`
/// compared with the lease it holds); a check, not a fence (see the module comment).
pub type InboxGuard = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>;

#[derive(Clone, Default)]
pub struct InboxWriteOptions {
    /// The fence this writer holds. Required once the inbox has one, refused while it has none.
    pub fence: Option<InboxFence>,
    /// Write only while the inbox's next `seq` is this one: the `seq` a caller's own check saw, so
    /// the check and the write cannot be split by another writer (`REVISION_STALE`, reason `moved`).
    /// Not applied to a replay, which appends nothing.
    pub expected_seq: Option<i64>,
    pub guard: Option<InboxGuard>,
}

/// What `acquire_fence` may present: a write's options but the fence, which it writes.
#[derive(Clone, Default)]
pub struct InboxFenceOptions {
    pub expected_seq: Option<i64>,
    pub guard: Option<InboxGuard>,
}

/// What `settle_tail` may present: the fence and guard of a write.
#[derive(Clone, Default)]
pub struct InboxSettleOptions {
    pub fence: Option<InboxFence>,
    pub guard: Option<InboxGuard>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InboxItemQuery {
    /// Only items whose `seq` is greater (an exclusive cursor).
    pub after: Option<i64>,
    pub stream: Option<String>,
    /// At most this many, oldest first.
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InboxAppended<T> {
    pub item: InboxItem<T>,
    pub fresh: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InboxAdvanced {
    pub after: i64,
    pub fresh: bool,
}

#[async_trait(?Send)]
pub trait DurableInbox<T> {
    /// Append `input` once per key, durably; see the module comment for replays and conflicts.
    async fn append(
        &self,
        inbox_id: &str,
        input: InboxAppend<T>,
        options: InboxWriteOptions,
    ) -> Result<InboxAppended<T>>;
    /// Move `consumer`'s cursor forward to `after`. Moving it to where it is returns `fresh: false`
    /// and writes nothing; behind where it is is `REVISION_STALE` (`cursor-behind`); at or past the
    /// end is `INBOX_INVALID` (`cursor-past-end`).
    async fn advance(
        &self,
        inbox_id: &str,
        consumer: &str,
        after: i64,
        options: InboxWriteOptions,
    ) -> Result<InboxAdvanced>;
    /// Write a fence for `holder` with the next token; every earlier fence is stale from then on.
    /// Not idempotent: a retry after a lost acknowledgement writes another fence with a new token.
    async fn acquire_fence(&self, inbox_id: &str, holder: &str, options: InboxFenceOptions) -> Result<InboxFence>;
    /// Make committed a complete record another writer left without its newline, the one way such a
    /// record becomes visible (see the module comment), and name it; `None` when the log ended at a
    /// committed record (or a torn one) and nothing changed. Authorized under the lock before any
    /// byte changes: a presented `fence` must be the current committed one, the `guard` is awaited.
    /// On a fenced inbox a caller presenting no fence must present a `guard` instead, and only its
    /// success authorizes the settle (a takeover, as for `acquire_fence`), so a caller taking the
    /// inbox over is not wedged: the record was authorized against this same committed log by the
    /// writer that wrote it, and settling adds nothing of the settler's. Neither a fence nor a guard
    /// there is `REVISION_STALE` (`fence-required`); an unfenced inbox needs neither. A record that
    /// could not follow the log is `INBOX_INVALID`; a refused settle changes nothing. A torn tail is
    /// left for the next append to cut off.
    async fn settle_tail(&self, inbox_id: &str, options: InboxSettleOptions) -> Result<Option<InboxRecord<T>>>;
    async fn get(&self, inbox_id: &str, key: &str) -> Result<Option<InboxItem<T>>>;
    async fn items(&self, inbox_id: &str, query: InboxItemQuery) -> Result<Vec<InboxItem<T>>>;
    /// The items after `consumer`'s cursor (every item when it has none), from one read. The
    /// query's own `after` is not used.
    async fn pending(&self, inbox_id: &str, consumer: &str, query: InboxItemQuery) -> Result<Vec<InboxItem<T>>>;
    async fn state(&self, inbox_id: &str) -> Result<InboxState>;
    /// Every record, oldest first; empty for an inbox never written.
    async fn read(&self, inbox_id: &str) -> Result<Vec<InboxRecord<T>>>;
    /// The ids of the inboxes holding at least one committed record.
    async fn list(&self) -> Result<Vec<String>>;
}

/// The default content digest: SHA-256 of the body's canonical JSON (sorted keys).
pub fn inbox_digest<B: Serialize + ?Sized>(body: &B) -> String {
    format!("sha256:{}", document_version(body))
}

/// Whether `error` is an inbox's `REVISION_STALE` for `reason`.
pub(crate) fn is_stale(error: &OrreryError, reason: &str) -> bool {
    error.is(ErrorCode::RevisionStale) && error.detail("reason").and_then(Json::as_str) == Some(reason)
}

/// One write to `inbox`. Refused for another writer's unsettled tail, it settles that tail under the
/// same fence and guard and is made once more: decided again against the log that now includes the
/// settled record, so it replays, conflicts or (with an `expected_seq`, which that record moved
/// past) is refused as `moved`.
pub(crate) async fn settling_tail<T, R>(
    inbox: &dyn DurableInbox<T>,
    inbox_id: &str,
    options: &InboxWriteOptions,
    write: impl AsyncFn() -> Result<R>,
) -> Result<R> {
    match write().await {
        Err(error) if is_stale(&error, "tail-unsettled") => {}
        result => return result,
    }
    let settle = InboxSettleOptions {
        fence: options.fence.clone(),
        guard: options.guard.clone(),
    };
    inbox.settle_tail(inbox_id, settle).await?;
    write().await
}

// ---------------------------------------------------------------- what a record may hold

/// One portable file name per inbox, the same spelling rule as memory journal ids.
fn is_inbox_id(id: &str) -> bool {
    regexp!("^[a-z0-9][a-z0-9_-]{0,127}$").test(id) && !regexp!("^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])$").test(id)
}

/// Consumer and stream names: identifiers inside a record, never paths.
fn is_name(name: &str) -> bool {
    regexp!("^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$").test(name)
}

fn is_seq(seq: i64) -> bool {
    (0..=MAX_SAFE_INTEGER).contains(&seq)
}

/// A string of 1 to `max` characters.
fn is_text(text: &str, max: usize) -> bool {
    (1..=max).contains(&string::code_point_len(text))
}

const KEY_MAX: usize = 512;
const DIGEST_MAX: usize = 256;
const HOLDER_MAX: usize = 256;

/// One stored record with its body still raw; `None` when it is not one.
fn read_record(raw: &Json) -> Option<InboxRecord<Json>> {
    let fields = raw.as_object()?;
    let text = |name: &str| Some(fields.get(name)?.as_str()?.to_owned());
    let short = |name: &str, max| text(name).filter(|text| is_text(text, max));
    let named = |name: &str| text(name).filter(|name| is_name(name));
    let count = |name: &str| fields.get(name)?.as_i64().filter(|seq| is_seq(*seq));
    if fields.get("v")?.as_i64() != Some(1) {
        return None;
    }
    let (seq, at) = (count("seq")?, text("at")?);
    Some(match fields.get("type")?.as_str()? {
        "inbox.item" => InboxRecord::Item(InboxItem {
            seq,
            at,
            key: short("key", KEY_MAX)?,
            digest: short("digest", DIGEST_MAX)?,
            stream: match fields.get("stream") {
                Some(_) => Some(named("stream")?),
                None => None,
            },
            stream_seq: count("streamSeq")?,
            body: fields.get("body").cloned().unwrap_or_default(),
        }),
        "inbox.cursor" => InboxRecord::Cursor(InboxCursorRecord {
            seq,
            at,
            consumer: named("consumer")?,
            after: count("after")?,
        }),
        "inbox.fence" => InboxRecord::Fence(InboxFenceRecord {
            seq,
            at,
            holder: short("holder", HOLDER_MAX)?,
            token: count("token").filter(|token| *token > 0)?,
        }),
        _ => return None,
    })
}

// ---------------------------------------------------------------- the fold

/// An inbox's log folded for deciding a write: the records, and where each key's item is.
struct Fold<T> {
    records: Vec<InboxRecord<T>>,
    items: HashMap<String, usize>,
    /// The next `stream_seq` of each stream; items of none share one.
    streams: HashMap<Option<String>, i64>,
    /// Where each consumer's current cursor is.
    cursors: IndexMap<String, usize>,
    fence: Option<InboxFenceRecord>,
}

fn invalid(reason: &str, message: impl AsRef<str>, details: Json) -> OrreryError {
    OrreryError::new(ErrorCode::InboxInvalid, message).with_details(reasoned(reason, details))
}

fn stale(reason: &str, message: impl AsRef<str>, details: Json) -> OrreryError {
    OrreryError::new(ErrorCode::RevisionStale, message).with_details(reasoned(reason, details))
}

fn reasoned(reason: &str, details: Json) -> Json {
    let mut all = JsonObject::new();
    all.insert("reason".to_owned(), json!(reason));
    if let Json::Object(details) = details {
        all.extend(details);
    }
    Json::Object(all)
}

impl<T> Fold<T> {
    fn of(inbox_id: &str, records: Vec<InboxRecord<T>>) -> Result<Self> {
        let mut fold = Fold {
            records: Vec::with_capacity(records.len()),
            items: HashMap::new(),
            streams: HashMap::new(),
            cursors: IndexMap::new(),
            fence: None,
        };
        for record in records {
            fold.apply(inbox_id, record)?;
        }
        Ok(fold)
    }

    fn next_seq(&self) -> i64 {
        i64::try_from(self.records.len()).unwrap_or(i64::MAX)
    }

    fn cursor(&self, consumer: &str) -> Option<i64> {
        match &self.records[*self.cursors.get(consumer)?] {
            InboxRecord::Cursor(record) => Some(record.after),
            InboxRecord::Item(_) | InboxRecord::Fence(_) => None,
        }
    }

    /// Add `record`, or fail with `INBOX_INVALID` when a log holding it could not have been written.
    fn apply(&mut self, inbox_id: &str, record: InboxRecord<T>) -> Result<()> {
        let seq = record.seq();
        let broken = |what: &str| {
            let message = format!("inbox {inbox_id}: record {seq} {what}");
            Err(invalid(
                "unreadable",
                message,
                json!({ "inboxId": inbox_id, "seq": seq }),
            ))
        };
        if seq != self.next_seq() {
            return broken("is out of sequence");
        }
        let index = self.records.len();
        match &record {
            InboxRecord::Item(item) => {
                if self.items.contains_key(&item.key) {
                    return broken("repeats a key");
                }
                let next = self.streams.entry(item.stream.clone()).or_default();
                if item.stream_seq != *next {
                    return broken("is out of sequence in its stream");
                }
                *next += 1;
                self.items.insert(item.key.clone(), index);
            }
            InboxRecord::Cursor(move_) => {
                let current = self.cursor(&move_.consumer);
                if move_.after >= seq || current.is_some_and(|current| move_.after <= current) {
                    return broken("moves a cursor back");
                }
                self.cursors.insert(move_.consumer.clone(), index);
            }
            InboxRecord::Fence(fence) => {
                if fence.token != self.fence.as_ref().map_or(0, |fence| fence.token) + 1 {
                    return broken("skips a fence token");
                }
                self.fence = Some(fence.clone());
            }
        }
        self.records.push(record);
        Ok(())
    }

    fn state(&self) -> InboxState {
        InboxState {
            next_seq: self.next_seq(),
            cursors: self
                .cursors
                .keys()
                .filter_map(|consumer| Some((consumer.clone(), self.cursor(consumer)?)))
                .collect(),
            fence: self.fence.as_ref().map(|fence| InboxFence {
                holder: fence.holder.clone(),
                token: fence.token,
            }),
        }
    }

    /// The record at `index`, given up by the fold.
    fn take(mut self, index: usize) -> InboxRecord<T> {
        self.records.swap_remove(index)
    }
}

/// A write, already validated and normalized. An item's body is kept as the caller gave it.
enum Op {
    Append {
        key: String,
        digest: String,
        stream: Option<String>,
        body: Json,
    },
    Advance {
        consumer: String,
        after: i64,
    },
    Fence {
        holder: String,
    },
}

/// A decided write.
enum Decision {
    /// The stored record it replays, by its place in the log.
    Existing(usize),
    /// The new record (as stored) to append.
    Record(InboxRecord<Json>),
}

/// May this caller write at all: the fence check, then its guard. Runs under the lock before any
/// byte changes, on every path.
async fn authorize<T>(
    inbox_id: &str,
    fold: &Fold<T>,
    fence: Option<&Option<InboxFence>>,
    guard: Option<&InboxGuard>,
) -> Result<()> {
    if let Some(fence) = fence {
        check_fence(inbox_id, fold, fence.as_ref())?;
    }
    match guard {
        Some(guard) => guard().await,
        None => Ok(()),
    }
}

fn tail_unsettled(inbox_id: &str, seq: i64) -> OrreryError {
    stale(
        "tail-unsettled",
        format!("inbox {inbox_id} ends in a record not yet committed; settle it first"),
        json!({ "inboxId": inbox_id, "seq": seq }),
    )
}

/// Decide `op` against the whole log: the record it replays, the record to write, or a refusal.
fn decide<T>(inbox_id: &str, fold: &Fold<T>, op: Op, expected_seq: Option<i64>, at: String) -> Result<Decision> {
    match &op {
        Op::Append {
            key, digest, stream, ..
        } => {
            if let Some(index) = fold.items.get(key).copied()
                && let Some(stored) = fold.records[index].as_item()
            {
                if stored.digest == *digest && stored.stream == *stream {
                    return Ok(Decision::Existing(index));
                }
                return Err(OrreryError::new(
                    ErrorCode::RetryConflict,
                    format!("inbox {inbox_id}: key already holds different content"),
                )
                .with_details(json!({ "reason": "key-conflict", "inboxId": inbox_id, "seq": stored.seq })));
            }
        }
        Op::Advance { consumer, after } => {
            let (after, current) = (*after, fold.cursor(consumer));
            if current == Some(after) {
                return Ok(Decision::Existing(fold.cursors[consumer]));
            }
            if let Some(current) = current
                && after < current
            {
                return Err(stale(
                    "cursor-behind",
                    format!("inbox {inbox_id}: cursor {consumer} is already further on"),
                    json!({ "inboxId": inbox_id, "consumer": consumer, "after": after, "current": current }),
                ));
            }
            if after >= fold.next_seq() {
                return Err(invalid(
                    "cursor-past-end",
                    format!("inbox {inbox_id}: cursor {consumer} cannot pass the last record"),
                    json!({ "inboxId": inbox_id, "consumer": consumer, "after": after, "nextSeq": fold.next_seq() }),
                ));
            }
        }
        Op::Fence { .. } => {}
    }
    let seq = fold.next_seq();
    if let Some(expected) = expected_seq
        && expected != seq
    {
        return Err(stale(
            "moved",
            format!("inbox {inbox_id} moved since the caller's check"),
            json!({ "inboxId": inbox_id, "expectedSeq": expected, "nextSeq": seq }),
        ));
    }
    let record = match op {
        Op::Append {
            key,
            digest,
            stream,
            body,
        } => InboxRecord::Item(InboxItem {
            seq,
            at,
            key,
            digest,
            stream_seq: fold.streams.get(&stream).copied().unwrap_or(0),
            stream,
            body,
        }),
        Op::Advance { consumer, after } => InboxRecord::Cursor(InboxCursorRecord {
            seq,
            at,
            consumer,
            after,
        }),
        Op::Fence { holder } => InboxRecord::Fence(InboxFenceRecord {
            seq,
            at,
            holder,
            token: fold.fence.as_ref().map_or(0, |fence| fence.token) + 1,
        }),
    };
    check_record_size(inbox_id, &record)?;
    Ok(Decision::Record(record))
}

fn check_record_size(inbox_id: &str, record: &InboxRecord<Json>) -> Result<()> {
    let bytes = line_of(&record.to_json()).len();
    if bytes <= INBOX_MAX_RECORD_BYTES {
        return Ok(());
    }
    Err(invalid(
        "too-large",
        format!("inbox {inbox_id}: a record of {bytes} bytes is over the bound"),
        json!({ "inboxId": inbox_id, "bytes": bytes, "max": INBOX_MAX_RECORD_BYTES }),
    ))
}

fn check_log_size(inbox_id: &str, bytes: usize) -> Result<()> {
    if bytes <= INBOX_MAX_LOG_BYTES {
        return Ok(());
    }
    Err(invalid(
        "too-large-log",
        format!("inbox {inbox_id}: the log would grow to {bytes} bytes, over its bound"),
        json!({ "inboxId": inbox_id, "bytes": bytes, "max": INBOX_MAX_LOG_BYTES }),
    ))
}

fn check_fence<T>(inbox_id: &str, fold: &Fold<T>, fence: Option<&InboxFence>) -> Result<()> {
    let reason = match (&fold.fence, fence) {
        (None, None) => return Ok(()),
        (Some(current), Some(fence)) if current.token == fence.token && current.holder == fence.holder => {
            return Ok(());
        }
        (None, Some(_)) => "fence-unknown",
        (Some(_), None) => "fence-required",
        (Some(_), Some(_)) => "fence-stale",
    };
    let mut details = json!({ "inboxId": inbox_id });
    if let Some(fence) = fence {
        details["token"] = json!(fence.token);
    }
    if let Some(current) = &fold.fence {
        details["current"] = json!(current.token);
    }
    let message = format!("inbox {inbox_id}: this write's fence is not the current one");
    Err(stale(reason, message, details))
}

/// What follows a log's last newline.
enum Tail {
    None,
    /// An append that never finished.
    Torn,
    /// One complete record without its newline.
    Complete(Json),
}

/// A log's bytes split into committed lines and what follows the last newline.
struct SplitLog<'a> {
    /// Where the committed lines end: just past the last newline.
    end: usize,
    lines: Vec<&'a str>,
    tail: Tail,
}

fn split_log<'a>(inbox_id: &str, bytes: &'a [u8]) -> Result<SplitLog<'a>> {
    let end = committed_end(bytes);
    let committed = std::str::from_utf8(&bytes[..end]).map_err(|_| {
        let message = format!("inbox {inbox_id} holds a record that is not UTF-8");
        invalid("unreadable", message, json!({ "inboxId": inbox_id }))
    })?;
    // Records are JSON objects written whole, so no cut-short record parses: a tail that does is
    // a complete record, and one that does not is an append that never finished.
    let tail = if end == bytes.len() {
        Tail::None
    } else {
        js::parse_slice(&bytes[end..]).map_or(Tail::Torn, Tail::Complete)
    };
    Ok(SplitLog {
        end,
        lines: split_jsonl_lines(committed).collect(),
        tail,
    })
}

// ---------------------------------------------------------------- the base

/// Storing a decision atomically is the backend's; validation, normalization and reads are shared
/// by every backend, in `DurableInbox for B` below.
#[async_trait(?Send)]
trait Backend<T> {
    fn shape(&self) -> &Shape<T>;
    /// Authorize and decide `op` against the log under the backend's exclusion; store a new record,
    /// if any. The record, and whether it is new.
    async fn commit(&self, inbox_id: &str, op: Op, options: InboxWriteOptions) -> Result<(InboxRecord<T>, bool)>;
    /// `settle_tail` under the backend's exclusion.
    async fn settle(&self, inbox_id: &str, options: InboxSettleOptions) -> Result<Option<InboxRecord<T>>>;
    /// Every committed record, parsed; never writes.
    async fn records(&self, inbox_id: &str) -> Result<Vec<InboxRecord<T>>>;
    async fn list(&self) -> Result<Vec<String>>;
}

/// The body schema and the clock of an inbox.
struct Shape<T> {
    schema: Parser<T>,
    clock: Rc<dyn Clock>,
}

impl<T> Shape<T> {
    /// Parse one stored record, its body by the inbox's schema.
    fn parse_record(&self, inbox_id: &str, raw: &Json) -> Result<InboxRecord<T>> {
        let refuse = |what: &str| {
            let mut details = json!({ "inboxId": inbox_id });
            if let Some(seq) = raw.get("seq") {
                details["seq"] = seq.clone();
            }
            invalid("unreadable", format!("inbox {inbox_id} holds {what}"), details)
        };
        Ok(
            match read_record(raw).ok_or_else(|| refuse("a record that is not one"))? {
                InboxRecord::Item(item) => {
                    let InboxItem {
                        seq,
                        at,
                        key,
                        digest,
                        stream,
                        stream_seq,
                        body,
                    } = item;
                    InboxRecord::Item(InboxItem {
                        seq,
                        at,
                        key,
                        digest,
                        stream,
                        stream_seq,
                        body: (self.schema)(body).map_err(|_| refuse("a body its schema refuses"))?,
                    })
                }
                InboxRecord::Cursor(record) => InboxRecord::Cursor(record),
                InboxRecord::Fence(record) => InboxRecord::Fence(record),
            },
        )
    }

    /// Parse stored JSON lines, strictly: a line that is not a record fails the whole read.
    fn parse_lines<'a>(&self, inbox_id: &str, lines: impl IntoIterator<Item = &'a str>) -> Result<Vec<InboxRecord<T>>> {
        lines
            .into_iter()
            .map(|line| {
                let raw = js::parse(line).map_err(|_| {
                    let message = format!("inbox {inbox_id} holds a line that is not JSON");
                    invalid("unreadable", message, json!({ "inboxId": inbox_id }))
                })?;
                self.parse_record(inbox_id, &raw)
            })
            .collect()
    }

    fn fold_lines<'a>(&self, inbox_id: &str, lines: impl IntoIterator<Item = &'a str>) -> Result<Fold<T>> {
        Fold::of(inbox_id, self.parse_lines(inbox_id, lines)?)
    }

    /// Authorize `op`, then decide it, against `fold`: the committed log under the backend's
    /// exclusion. A fence skips the fence check: it writes the next one.
    async fn authorize_and_decide(
        &self,
        inbox_id: &str,
        fold: &Fold<T>,
        op: Op,
        options: &InboxWriteOptions,
    ) -> Result<Decision> {
        let fence = (!matches!(op, Op::Fence { .. })).then_some(&options.fence);
        authorize(inbox_id, fold, fence, options.guard.as_ref()).await?;
        decide(inbox_id, fold, op, options.expected_seq, self.clock.iso_now())
    }
}

/// Authorize a settle against `fold`, the committed log under the backend's exclusion. One that
/// presents no fence but a guard is a takeover, which that guard must pass. One that presents
/// neither gets the fence check, so it passes only on an unfenced inbox (no fence to present there)
/// and is `fence-required` on a fenced one.
async fn authorize_settle<T>(inbox_id: &str, fold: &Fold<T>, options: &InboxSettleOptions) -> Result<()> {
    let takeover = options.fence.is_none() && options.guard.is_some();
    let fence = (!takeover).then_some(&options.fence);
    authorize(inbox_id, fold, fence, options.guard.as_ref()).await
}

#[async_trait(?Send)]
impl<T: Serialize + 'static, B: Backend<T>> DurableInbox<T> for B {
    async fn append(
        &self,
        inbox_id: &str,
        input: InboxAppend<T>,
        options: InboxWriteOptions,
    ) -> Result<InboxAppended<T>> {
        check_inbox_id(inbox_id)?;
        let InboxAppend {
            key,
            body,
            digest,
            stream,
        } = input;
        let here = || json!({ "inboxId": inbox_id });
        if !is_text(&key, KEY_MAX) {
            let message = format!("inbox {inbox_id}: a key is 1 to 512 characters");
            return Err(invalid("key", message, here()));
        }
        if let Some(stream) = stream.as_ref().filter(|stream| !is_name(stream)) {
            let message = format!("inbox {inbox_id}: \"{stream}\" is not a stream name");
            return Err(invalid("stream", message, here()));
        }
        if digest.as_ref().is_some_and(|digest| !is_text(digest, DIGEST_MAX)) {
            let message = format!("inbox {inbox_id}: a digest is 1 to 256 characters");
            return Err(invalid("digest", message, here()));
        }
        // Stored as the JSON the caller gave, on every backend, and parsed by the schema on each
        // read, so a write returns exactly what a read of it returns, even for a schema that
        // transforms.
        let body = js::to_value(&body);
        if (self.shape().schema)(body.clone()).is_err() {
            let message = format!("inbox {inbox_id}: the body does not match the inbox's schema");
            return Err(invalid("body", message, here()));
        }
        let digest = digest.unwrap_or_else(|| inbox_digest(&body));
        // Refused before any I/O, on a record at least as long as the one the write builds.
        let longest = InboxItem {
            seq: MAX_SAFE_INTEGER,
            at: self.shape().clock.iso_now(),
            key: key.clone(),
            digest: digest.clone(),
            stream: stream.clone(),
            stream_seq: MAX_SAFE_INTEGER,
            body: body.clone(),
        };
        check_record_size(inbox_id, &InboxRecord::Item(longest))?;
        let op = Op::Append {
            key,
            digest,
            stream,
            body,
        };
        let (record, fresh) = self.commit(inbox_id, op, options).await?;
        let item = record.into_item().ok_or_else(|| wrong_record(inbox_id))?;
        Ok(InboxAppended { item, fresh })
    }

    async fn advance(
        &self,
        inbox_id: &str,
        consumer: &str,
        after: i64,
        options: InboxWriteOptions,
    ) -> Result<InboxAdvanced> {
        check_inbox_id(inbox_id)?;
        check_consumer(inbox_id, consumer)?;
        if !is_seq(after) {
            let message = format!("inbox {inbox_id}: a cursor is a seq");
            return Err(invalid(
                "cursor",
                message,
                json!({ "inboxId": inbox_id, "after": after }),
            ));
        }
        let op = Op::Advance {
            consumer: consumer.to_owned(),
            after,
        };
        let (_, fresh) = self.commit(inbox_id, op, options).await?;
        Ok(InboxAdvanced { after, fresh })
    }

    async fn acquire_fence(&self, inbox_id: &str, holder: &str, options: InboxFenceOptions) -> Result<InboxFence> {
        check_inbox_id(inbox_id)?;
        if !is_text(holder, HOLDER_MAX) {
            let message = format!("inbox {inbox_id}: a fence holder is 1 to 256 characters");
            return Err(invalid("holder", message, json!({ "inboxId": inbox_id })));
        }
        let op = Op::Fence {
            holder: holder.to_owned(),
        };
        let InboxFenceOptions { expected_seq, guard } = options;
        let options = InboxWriteOptions {
            fence: None,
            expected_seq,
            guard,
        };
        match self.commit(inbox_id, op, options).await? {
            (InboxRecord::Fence(InboxFenceRecord { holder, token, .. }), _) => Ok(InboxFence { holder, token }),
            _ => Err(wrong_record(inbox_id)),
        }
    }

    async fn settle_tail(&self, inbox_id: &str, options: InboxSettleOptions) -> Result<Option<InboxRecord<T>>> {
        check_inbox_id(inbox_id)?;
        self.settle(inbox_id, options).await
    }

    async fn get(&self, inbox_id: &str, key: &str) -> Result<Option<InboxItem<T>>> {
        check_inbox_id(inbox_id)?;
        let fold = Fold::of(inbox_id, self.records(inbox_id).await?)?;
        let index = fold.items.get(key).copied();
        Ok(index.and_then(|index| fold.take(index).into_item()))
    }

    async fn items(&self, inbox_id: &str, query: InboxItemQuery) -> Result<Vec<InboxItem<T>>> {
        select_items(self.read(inbox_id).await?, &query)
    }

    async fn pending(&self, inbox_id: &str, consumer: &str, query: InboxItemQuery) -> Result<Vec<InboxItem<T>>> {
        check_consumer(inbox_id, consumer)?;
        check_inbox_id(inbox_id)?;
        let fold = Fold::of(inbox_id, self.records(inbox_id).await?)?;
        let query = InboxItemQuery {
            after: fold.cursor(consumer),
            ..query
        };
        select_items(fold.records, &query)
    }

    async fn state(&self, inbox_id: &str) -> Result<InboxState> {
        check_inbox_id(inbox_id)?;
        Ok(Fold::of(inbox_id, self.records(inbox_id).await?)?.state())
    }

    async fn read(&self, inbox_id: &str) -> Result<Vec<InboxRecord<T>>> {
        check_inbox_id(inbox_id)?;
        // A log that does not replay fails every read.
        Ok(Fold::of(inbox_id, self.records(inbox_id).await?)?.records)
    }

    async fn list(&self) -> Result<Vec<String>> {
        Backend::list(self).await
    }
}

/// A backend answered a write with another kind of record: its log changed under its own lock.
fn wrong_record(inbox_id: &str) -> OrreryError {
    let message = format!("inbox {inbox_id} holds a record that is not one");
    invalid("unreadable", message, json!({ "inboxId": inbox_id }))
}

fn select_items<T>(records: Vec<InboxRecord<T>>, query: &InboxItemQuery) -> Result<Vec<InboxItem<T>>> {
    let limit = match query.limit {
        Some(limit) if !(1..=MAX_SAFE_INTEGER).contains(&limit) => {
            let message = format!("inbox query limit must be a positive integer, got {limit}");
            return Err(OrreryError::plain(message));
        }
        Some(limit) => usize::try_from(limit).unwrap_or(usize::MAX),
        None => usize::MAX,
    };
    let wanted = |item: &InboxItem<T>| {
        query.after.is_none_or(|after| item.seq > after)
            && query
                .stream
                .as_ref()
                .is_none_or(|stream| item.stream.as_ref() == Some(stream))
    };
    let items = records.into_iter().filter_map(InboxRecord::into_item).filter(wanted);
    Ok(items.take(limit).collect())
}

fn check_inbox_id(inbox_id: &str) -> Result<()> {
    if is_inbox_id(inbox_id) {
        return Ok(());
    }
    let message = format!("\"{inbox_id}\" is not an inbox id (lower-case letters, digits, \"_\" and \"-\")");
    Err(invalid("inbox-id", message, json!({ "inboxId": inbox_id })))
}

fn check_consumer(inbox_id: &str, name: &str) -> Result<()> {
    if is_name(name) {
        return Ok(());
    }
    let message = format!("inbox {inbox_id}: \"{name}\" is not a consumer name");
    Err(invalid("consumer", message, json!({ "inboxId": inbox_id })))
}

// ------------------------------------------------------------- the backends

/// Keeps each inbox as the lines a file would hold and parses them on every read, as the file
/// backend does, so both return the same thing. Writes to one inbox are serialized, guard
/// included. No durability and nothing shared with another process.
pub struct InMemoryDurableInbox<T> {
    shape: Shape<T>,
    inboxes: RefCell<BTreeMap<String, String>>,
    chains: Queues,
}

impl<T> InMemoryDurableInbox<T> {
    /// `clock` is the system's when absent.
    pub fn new(schema: Parser<T>, clock: Option<Rc<dyn Clock>>) -> Self {
        InMemoryDurableInbox {
            shape: Shape {
                schema,
                clock: clock.unwrap_or_else(system_clock),
            },
            inboxes: RefCell::default(),
            chains: Queues::default(),
        }
    }

    fn log(&self, inbox_id: &str) -> String {
        self.inboxes.borrow().get(inbox_id).cloned().unwrap_or_default()
    }

    async fn commit_locked(
        &self,
        inbox_id: &str,
        op: Op,
        options: InboxWriteOptions,
    ) -> Result<(InboxRecord<T>, bool)> {
        let log = self.log(inbox_id);
        let fold = self.shape.fold_lines(inbox_id, log.lines())?;
        match self.shape.authorize_and_decide(inbox_id, &fold, op, &options).await? {
            Decision::Existing(index) => Ok((fold.take(index), false)),
            Decision::Record(record) => {
                let stored = record.to_json();
                let line = line_of(&stored);
                check_log_size(inbox_id, log.len() + line.len())?;
                self.inboxes
                    .borrow_mut()
                    .entry(inbox_id.to_owned())
                    .or_default()
                    .push_str(&line);
                Ok((self.shape.parse_record(inbox_id, &stored)?, true))
            }
        }
    }
}

#[async_trait(?Send)]
impl<T> Backend<T> for InMemoryDurableInbox<T> {
    fn shape(&self) -> &Shape<T> {
        &self.shape
    }

    async fn commit(&self, inbox_id: &str, op: Op, options: InboxWriteOptions) -> Result<(InboxRecord<T>, bool)> {
        self.chains
            .run(inbox_id, self.commit_locked(inbox_id, op, options))
            .await
    }

    /// Every line is whole here, so there is never a tail: only the authorization runs.
    async fn settle(&self, inbox_id: &str, options: InboxSettleOptions) -> Result<Option<InboxRecord<T>>> {
        let settle = async {
            let fold = self.shape.fold_lines(inbox_id, self.log(inbox_id).lines())?;
            authorize_settle(inbox_id, &fold, &options).await?;
            Ok(None)
        };
        self.chains.run(inbox_id, settle).await
    }

    async fn records(&self, inbox_id: &str) -> Result<Vec<InboxRecord<T>>> {
        self.shape.parse_lines(inbox_id, self.log(inbox_id).lines())
    }

    async fn list(&self) -> Result<Vec<String>> {
        Ok(self.inboxes.borrow().keys().cloned().collect())
    }
}

#[derive(Clone, Default)]
pub struct JsonlDurableInboxOptions {
    pub clock: Option<Rc<dyn Clock>>,
    pub logger: Option<Rc<dyn Logger>>,
}

/// `<dir>/<inboxId>.jsonl`, one JSON record per line, written under the log's lock and synced.
pub struct JsonlDurableInbox<T>(Rc<Files<T>>);

struct Files<T> {
    shape: Shape<T>,
    logs: JsonlLogDir,
}

impl<T> JsonlDurableInbox<T> {
    pub fn new(dir: impl Into<String>, schema: Parser<T>, options: JsonlDurableInboxOptions) -> Self {
        JsonlDurableInbox(Rc::new(Files {
            shape: Shape {
                schema,
                clock: options.clock.unwrap_or_else(system_clock),
            },
            logs: JsonlLogDir::logged(dir, options.logger),
        }))
    }

    pub fn dir(&self) -> &str {
        self.0.logs.dir()
    }
}

impl<T> Files<T> {
    /// See the module comment: authorize, decide, append only after a committed record; a refusal
    /// changes nothing.
    async fn commit_locked(
        &self,
        inbox_id: &str,
        op: Op,
        options: InboxWriteOptions,
        log: LockedJsonlLog<'_>,
    ) -> Result<(InboxRecord<T>, bool)> {
        let SplitLog { end, lines, tail } = split_log(inbox_id, &log.bytes)?;
        let fold = self.shape.fold_lines(inbox_id, lines)?;
        let record = match self.shape.authorize_and_decide(inbox_id, &fold, op, &options).await? {
            Decision::Existing(index) => {
                // Committed already; synced again, as the acknowledgement it replays may follow a
                // failed sync.
                log.sync().await?;
                return Ok((fold.take(index), false));
            }
            Decision::Record(record) => record,
        };
        // Another writer's record without its newline: not committed, and not this write's to publish.
        if let Tail::Complete(_) = tail {
            return Err(tail_unsettled(inbox_id, fold.next_seq()));
        }
        let stored = record.to_json();
        let line = line_of(&stored);
        check_log_size(inbox_id, end + line.len())?;
        log.still_held().await?;
        if let Tail::Torn = tail {
            log.truncate(end).await?;
        }
        log.append(line).await?;
        log.sync().await?;
        Ok((self.shape.parse_record(inbox_id, &stored)?, true))
    }

    /// Authorize, then check the tail follows the committed log, then finish its newline and sync.
    async fn settle_locked(
        &self,
        inbox_id: &str,
        options: InboxSettleOptions,
        log: LockedJsonlLog<'_>,
    ) -> Result<Option<InboxRecord<T>>> {
        let SplitLog { lines, tail, .. } = split_log(inbox_id, &log.bytes)?;
        let mut fold = self.shape.fold_lines(inbox_id, lines)?;
        authorize_settle(inbox_id, &fold, &options).await?;
        let Tail::Complete(raw) = tail else { return Ok(None) };
        let index = fold.records.len();
        // INBOX_INVALID, changing nothing, unless it follows the log.
        fold.apply(inbox_id, self.shape.parse_record(inbox_id, &raw)?)?;
        log.still_held().await?;
        log.append("\n".to_owned()).await?;
        log.sync().await?;
        Ok(Some(fold.take(index)))
    }
}

#[async_trait(?Send)]
impl<T: 'static> Backend<T> for JsonlDurableInbox<T> {
    fn shape(&self) -> &Shape<T> {
        &self.0.shape
    }

    async fn commit(&self, inbox_id: &str, op: Op, options: InboxWriteOptions) -> Result<(InboxRecord<T>, bool)> {
        let (files, id) = (self.0.clone(), inbox_id.to_owned());
        finish(async move {
            let commit = async |log: LockedJsonlLog<'_>| files.commit_locked(&id, op, options, log).await;
            files.logs.with_locked_log(&id, commit).await
        })
        .await
    }

    async fn settle(&self, inbox_id: &str, options: InboxSettleOptions) -> Result<Option<InboxRecord<T>>> {
        let (files, id) = (self.0.clone(), inbox_id.to_owned());
        finish(async move {
            let settle = async |log: LockedJsonlLog<'_>| files.settle_locked(&id, options, log).await;
            files.logs.with_locked_log(&id, settle).await
        })
        .await
    }

    /// Committed records only, strictly: a complete line that does not parse fails the read.
    async fn records(&self, inbox_id: &str) -> Result<Vec<InboxRecord<T>>> {
        let Some(bytes) = fs::read_file(self.0.logs.file(inbox_id)).await.unless("ENOENT")? else {
            return Ok(Vec::new());
        };
        // A last line with no newline is not committed: only `settle_tail` commits it, an append
        // cuts a torn one.
        self.0.shape.parse_lines(inbox_id, split_log(inbox_id, &bytes)?.lines)
    }

    async fn list(&self) -> Result<Vec<String>> {
        let names = fs::readdir(self.dir()).await.unless("ENOENT")?.unwrap_or_default();
        let mut ids = Vec::new();
        for id in names.iter().filter_map(|name| name.strip_suffix(".jsonl")) {
            // A refused write can leave an empty log, and a crash a torn first line: neither is an
            // inbox.
            if is_inbox_id(id) && has_committed_record(&self.0.logs.file(id)).await? {
                ids.push(id.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }
}

/// Whether `file` holds a newline within the first record's bound: at least one committed record.
async fn has_committed_record(file: &str) -> Result<bool> {
    let Some(handle) = fs::open(file, OpenFlags::R).await.unless("ENOENT")? else {
        return Ok(false);
    };
    let start = handle.read(INBOX_MAX_RECORD_BYTES, Some(0)).await?;
    Ok(memchr::memchr(b'\n', &start).is_some())
}
