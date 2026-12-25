//! The mailbox journal (#375, experimental flag `peer-collaboration`, ADR 0013): the ninth store seam,
//! one append-only log per collaboration scope holding its participants and messages together, so
//! that one lock gives one order for registration, admission, quota counts and fencing.
//!
//! It is a thin wrapper over the shared [`DurableInbox`] base (durable_inbox.rs, #450), never a
//! second inbox: every journal event is one inbox item whose body is the event and whose key is
//! `seq:<n>`, so the inbox's gap-free item order is the journal's `seq`. The inbox gives the
//! durability (file and directories synced before a write is acknowledged), the per-log lock, the
//! `expected_seq` check and the `guard` hook; this module adds the reducer. An event another writer
//! left without its newline is not committed: an append meets it as `tail-unsettled`, settles it
//! through the inbox's `settle_tail` under its own guard, and decides again.
//!
//! Every append is decided against the journal as it stands: the caller's `decide` sees the folded
//! state at the exact `seq` the write will take, the event is checked by [`apply_peer_event`] (with
//! the admission rules, `limits`), and the inbox writes it only if the log has not moved since
//! (`expected_seq`). When another writer took that `seq` first, the append folds again and decides
//! again. An event that does not apply is refused with its peer code and nothing is written, so a
//! stored journal always replays.
//!
//! Files on every durable backend: `<store>/peers/<scope id, lower case>.jsonl`, also beside a
//! SQLite database (the memory journal's precedent): no table, no migration, no store format epoch.
//! The memory backend keeps it in memory and does not offer `mailbox.durable`, so a production
//! daemon refuses collaboration on it ([`require_durable_mailbox`]). Nothing touches this journal
//! while the flag is off.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, Json, Logger, OrreryError, Result, finish, json, node_path};
use orrery_core::peers::{PeerLimits, PeerScopeState, apply_peer_event, replay_peer_events, with_peer_event_seq};
use orrery_js::json as js;
use orrery_model::{PEER_EVENT_SCHEMA, PEER_SCOPE_ID_SCHEMA, PeerEvent};

use crate::document_store::Stores;
use crate::durable_inbox::{
    DurableInbox, InMemoryDurableInbox, InboxAppend, InboxAppended, InboxGuard, InboxSettleOptions, InboxWriteOptions,
    JsonlDurableInbox, JsonlDurableInboxOptions,
};
use crate::event_log::APPEND_ATTEMPTS;
use crate::memory_store::{WriteGuard, run_guard};
use crate::queue::Queues;
use crate::schemas::parse;
use crate::store_contracts::{StoreCapability, StoreCapabilityMatrix};

/// The directory under a store root that holds mailbox journals.
pub const MAILBOX_JOURNAL_DIR: &str = "peers";

#[derive(Clone, Default)]
pub struct MailboxAppendOptions {
    /// Apply the reducer's admission rules with these limits (the writer's, at this moment).
    pub limits: Option<PeerLimits>,
    /// The place to check that this process still holds the run's lease. Called before the journal
    /// is touched at all, and again under the journal's lock before any byte changes: with the
    /// event built and nothing written (the last point a write can be refused), and before another
    /// writer's unterminated last line is committed. A refusal at any of these changes no byte and
    /// nothing a reader sees.
    pub guard: Option<WriteGuard>,
}

/// What `decide` returns: the event to write, or `None` when there is nothing to write. Its `seq` says
/// nothing yet; the journal gives it one.
pub type MailboxDecision = Option<PeerEvent>;

pub type MailboxDecide = Rc<dyn Fn(&PeerScopeState) -> Result<MailboxDecision>>;

#[derive(Clone, Debug, PartialEq)]
pub struct MailboxAppendResult {
    /// The event written, or `None` when `decide` wrote nothing.
    pub event: Option<Rc<PeerEvent>>,
    /// The journal's state after the write (or as it stood, when nothing was written).
    pub state: Rc<PeerScopeState>,
}

#[async_trait(?Send)]
pub trait MailboxJournal {
    /// Whether an acknowledged append survives the process (`mailbox.durable`).
    fn durable(&self) -> bool;
    /// Fold the journal, call `decide` with its state at the `seq` the write will take, check the
    /// event it returns with the reducer and append it durably. `decide` may run more than once when
    /// another writer appends first; it must not have side effects. A refused event fails with its
    /// peer code and writes nothing. `scope_id` must be a scope id (`PEER_INVALID` otherwise), and a
    /// journal's `scope.opened` must name the scope it is stored under.
    async fn append(
        &self,
        scope_id: &str,
        decide: MailboxDecide,
        options: MailboxAppendOptions,
    ) -> Result<MailboxAppendResult>;
    /// Every event of the scope, in `seq` order; empty for a scope never written. Served only from a
    /// journal that replays: one that does not fails the read, as `state` does.
    async fn read(&self, scope_id: &str) -> Result<Vec<Rc<PeerEvent>>>;
    /// The scope's journal folded (structural rules only). The empty state for a scope never
    /// written.
    async fn state(&self, scope_id: &str) -> Result<Rc<PeerScopeState>>;
    /// The scope ids with a journal in this store.
    async fn list(&self) -> Result<Vec<String>>;
}

/// The inbox id of a scope: scope ids are Crockford base32, so lower case names the same scope.
pub fn mailbox_inbox_id(scope_id: &str) -> String {
    scope_id.to_ascii_lowercase()
}

/// The scope an inbox is of: `/^psc_[0-9a-hjkmnp-tv-z]{26}$/`.
fn scope_of_inbox(inbox_id: &str) -> Option<String> {
    let id = inbox_id.strip_prefix("psc_")?;
    let base32 =
        |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'h' | b'j' | b'k' | b'm' | b'n' | b'p'..=b't' | b'v'..=b'z');
    (id.len() == 26 && id.bytes().all(base32)).then(|| format!("psc_{}", id.to_ascii_uppercase()))
}

/// How many scopes' folded states one handle keeps; the least recently used go first.
const CACHED_SCOPES: usize = 256;

/// A scope's journal as of its first `events.len()` items.
#[derive(Clone, Default)]
struct Fold {
    /// The inbox digest of the last of them: this is used only while the log still begins with it.
    last_digest: Option<String>,
    state: Rc<PeerScopeState>,
    events: Rc<Vec<Rc<PeerEvent>>>,
}

fn peer_invalid(message: impl AsRef<str>, details: Json) -> OrreryError {
    OrreryError::new(ErrorCode::PeerInvalid, message).with_details(details)
}

/// Scope ids have one spelling.
fn check_scope_id(scope_id: &str) -> Result<()> {
    if PEER_SCOPE_ID_SCHEMA.accepts(&json!(scope_id)) {
        return Ok(());
    }
    let message = format!("mailbox: \"{scope_id}\" is not a peer scope id");
    Err(peer_invalid(message, json!({ "scopeId": scope_id })))
}

/// The scope that `event` opens, when it opens one.
fn opened_scope(event: &PeerEvent) -> Option<&str> {
    match event {
        PeerEvent::ScopeOpened(opened) => Some(opened.scope.scope_id()),
        _ => None,
    }
}

fn reason_of(error: &OrreryError) -> Option<&str> {
    error.detail("reason").and_then(Json::as_str)
}

fn tail_unsettled(error: &OrreryError) -> bool {
    error.is(ErrorCode::RevisionStale) && reason_of(error) == Some("tail-unsettled")
}

fn moved(error: &OrreryError) -> bool {
    match reason_of(error) {
        Some("moved") => error.is(ErrorCode::RevisionStale),
        Some("key-conflict" | "contended") => error.is(ErrorCode::RetryConflict),
        _ => false,
    }
}

fn inbox_guard(guard: Option<&WriteGuard>) -> Option<InboxGuard> {
    let guard = guard?.clone();
    Some(Rc::new(move || {
        let guard = guard.clone();
        Box::pin(async move { guard() })
    }))
}

struct Mailbox<I> {
    inbox: I,
    durable: bool,
    /// The folded state of each scope, so a read folds only what is new.
    cache: RefCell<IndexMap<String, Fold>>,
    /// Appends to one scope from this handle run one at a time; other processes are met by
    /// `expected_seq`.
    queues: Queues,
}

impl<I: DurableInbox<PeerEvent>> Mailbox<I> {
    async fn append(
        &self,
        scope_id: &str,
        decide: &MailboxDecide,
        options: &MailboxAppendOptions,
    ) -> Result<MailboxAppendResult> {
        let inbox_id = mailbox_inbox_id(scope_id);
        let guard = options.guard.as_ref();
        for _ in 0..APPEND_ATTEMPTS {
            let before = self.fold(scope_id).await?;
            let state = before.state;
            let Some(draft) = decide(&state)? else {
                return Ok(MailboxAppendResult { event: None, state });
            };
            let draft = js::to_value(&with_peer_event_seq(draft, state.next_seq));
            let event: PeerEvent = PEER_EVENT_SCHEMA.read(&draft).map_err(|error| {
                let issue = |issue: &orrery_schema::Issue| {
                    let path: Vec<_> = issue.path.iter().map(ToString::to_string).collect();
                    json!({ "path": path, "message": issue.message })
                };
                let issues: Vec<_> = error.issues.iter().map(issue).collect();
                peer_invalid(
                    format!("mailbox {scope_id}: the proposed event is malformed"),
                    json!({ "scopeId": scope_id, "issues": issues }),
                )
            })?;
            if let Some(opened) = opened_scope(&event).filter(|opened| *opened != scope_id) {
                return Err(peer_invalid(
                    format!("mailbox {scope_id}: the journal cannot open another scope"),
                    json!({ "scopeId": scope_id, "opened": opened }),
                ));
            }
            let next = Rc::new(apply_peer_event(&state, &event, options.limits.as_ref())?);
            // Refuse before touching the journal; the inbox calls the guard again under its lock before
            // any byte changes, on the append and on a settle alike.
            run_guard(guard)?;
            let seq = event.seq();
            let item = InboxAppend::new(format!("seq:{seq}"), event.clone());
            let write = InboxWriteOptions {
                // The journal has nothing but items, so its next record has the next event's seq.
                expected_seq: Some(seq),
                guard: inbox_guard(guard),
                ..Default::default()
            };
            match self.inbox.append(&inbox_id, item, write).await {
                Ok(InboxAppended { item, fresh }) => {
                    if !fresh || item.stream_seq != seq {
                        continue; // another writer's event: decide again
                    }
                    let event = Rc::new(event);
                    let mut events = before.events;
                    Rc::make_mut(&mut events).push(event.clone());
                    self.remember(
                        scope_id,
                        Fold {
                            last_digest: Some(item.digest),
                            state: next.clone(),
                            events,
                        },
                    );
                    return Ok(MailboxAppendResult {
                        event: Some(event),
                        state: next,
                    });
                }
                Err(error) if moved(&error) => {}
                // Another writer left a whole event without its newline. Only `settle_tail` commits
                // it, and only once this writer's guard passes under the lock; a refusal changes no
                // byte. Then the event is folded and decided again like any other writer's.
                Err(error) if tail_unsettled(&error) => {
                    let settle = InboxSettleOptions {
                        guard: inbox_guard(guard),
                        ..Default::default()
                    };
                    self.inbox.settle_tail(&inbox_id, settle).await?;
                }
                // Not a configured limit: the record bound counts the event as JSON, so escaping can
                // make a body within `maxBodyBytes` too large for one record. Said as itself, never
                // as a limit.
                Err(error) if error.is(ErrorCode::InboxInvalid) && reason_of(&error) == Some("too-large") => {
                    let message = format!("mailbox {scope_id}: the event is larger than one journal record");
                    return Err(OrreryError::new(ErrorCode::PeerLimit, message)
                        .with_details(json!({ "reason": "record-too-large", "scopeId": scope_id })));
                }
                Err(error) => return Err(error),
            }
        }
        let message = format!("mailbox {scope_id} kept moving under this write; try again");
        Err(OrreryError::new(ErrorCode::RetryConflict, message)
            .with_details(json!({ "reason": "contended", "scopeId": scope_id })))
    }

    fn remember(&self, scope_id: &str, fold: Fold) {
        let mut cache = self.cache.borrow_mut();
        cache.shift_remove(scope_id);
        cache.insert(scope_id.to_owned(), fold);
        if cache.len() > CACHED_SCOPES {
            cache.shift_remove_index(0);
        }
    }

    /// The folded state and its events from one read, folding only what the cache lacks. Fails closed
    /// (`PEER_INVALID`) on a record that is not a journal item in place, and on a journal opened for
    /// another scope.
    async fn fold(&self, scope_id: &str) -> Result<Fold> {
        let records = self.inbox.read(&mailbox_inbox_id(scope_id)).await?;
        let mut items = Vec::with_capacity(records.len());
        for (seq, record) in (0i64..).zip(records) {
            let in_place = record.seq() == seq;
            let item = record.into_item().filter(|item| {
                in_place && item.stream_seq == seq && item.body.seq() == seq && item.key == format!("seq:{seq}")
            });
            items.push(item.ok_or_else(|| {
                peer_invalid(
                    format!("mailbox {scope_id}: record {seq} is not the journal's event {seq}"),
                    json!({ "scopeId": scope_id, "seq": seq }),
                )
            })?);
        }
        let opened = items.first().and_then(|item| opened_scope(&item.body));
        if let Some(opened) = opened.filter(|opened| *opened != scope_id) {
            return Err(peer_invalid(
                format!("mailbox {scope_id}: the journal stored here opened another scope"),
                json!({ "scopeId": scope_id, "opened": opened }),
            ));
        }
        let begins_with = |fold: &Fold| match fold.events.len().checked_sub(1) {
            Some(last) => items.get(last).map(|item| &item.digest) == fold.last_digest.as_ref(),
            None => true,
        };
        let cached = self
            .cache
            .borrow()
            .get(scope_id)
            .filter(|fold| begins_with(fold))
            .cloned();
        let mut fold = cached.unwrap_or_default();
        let last_digest = items.last().map(|item| item.digest.clone());
        let added: Vec<_> = items
            .into_iter()
            .skip(fold.events.len())
            .map(|item| Rc::new(item.body))
            .collect();
        if !added.is_empty() {
            fold.state = Rc::new(replay_peer_events(added.iter().map(Rc::as_ref), &fold.state)?);
            Rc::make_mut(&mut fold.events).extend(added);
            fold.last_digest = last_digest;
        }
        self.remember(scope_id, fold.clone());
        Ok(fold)
    }
}

/// The reducer over a [`DurableInbox`]; the backends differ only in the inbox they wrap. Clones are the
/// same journal.
pub struct InboxMailboxJournal<I>(Rc<Mailbox<I>>);

impl<I> Clone for InboxMailboxJournal<I> {
    fn clone(&self) -> Self {
        InboxMailboxJournal(self.0.clone())
    }
}

impl<I> InboxMailboxJournal<I> {
    pub fn over(inbox: I, durable: bool) -> Self {
        InboxMailboxJournal(Rc::new(Mailbox {
            inbox,
            durable,
            cache: RefCell::default(),
            queues: Queues::default(),
        }))
    }
}

#[async_trait(?Send)]
impl<I: DurableInbox<PeerEvent> + 'static> MailboxJournal for InboxMailboxJournal<I> {
    fn durable(&self) -> bool {
        self.0.durable
    }

    async fn append(
        &self,
        scope_id: &str,
        decide: MailboxDecide,
        options: MailboxAppendOptions,
    ) -> Result<MailboxAppendResult> {
        check_scope_id(scope_id)?;
        let (mailbox, scope_id) = (self.0.clone(), scope_id.to_owned());
        finish(async move {
            let append = mailbox.append(&scope_id, &decide, &options);
            mailbox.queues.run(&scope_id, append).await
        })
        .await
    }

    async fn read(&self, scope_id: &str) -> Result<Vec<Rc<PeerEvent>>> {
        check_scope_id(scope_id)?;
        Ok(self.0.fold(scope_id).await?.events.to_vec())
    }

    async fn state(&self, scope_id: &str) -> Result<Rc<PeerScopeState>> {
        check_scope_id(scope_id)?;
        Ok(self.0.fold(scope_id).await?.state)
    }

    async fn list(&self) -> Result<Vec<String>> {
        let ids = self.0.inbox.list().await?;
        Ok(ids.iter().filter_map(|id| scope_of_inbox(id)).collect())
    }
}

/// `<store>/peers/<scopeId>.jsonl`, durable: the file and SQLite backends.
pub type JsonlMailboxJournal = InboxMailboxJournal<JsonlDurableInbox<PeerEvent>>;

impl JsonlMailboxJournal {
    pub fn new(store_dir: &str, clock: Rc<dyn Clock>, logger: Option<Rc<dyn Logger>>) -> Self {
        let dir = node_path::join(&[store_dir, MAILBOX_JOURNAL_DIR]);
        let options = JsonlDurableInboxOptions {
            clock: Some(clock),
            logger,
        };
        Self::over(JsonlDurableInbox::new(dir, parse, options), true)
    }
}

/// In memory only, not durable: for tests and the memory backend.
pub type InMemoryMailboxJournal = InboxMailboxJournal<InMemoryDurableInbox<PeerEvent>>;

impl InMemoryMailboxJournal {
    pub fn new(clock: Rc<dyn Clock>) -> Self {
        Self::over(InMemoryDurableInbox::new(parse, Some(clock)), false)
    }
}

/// Refuse peer collaboration on a store that cannot keep a mailbox durably (`PEER_UNAVAILABLE`): no
/// journal, or a backend without `mailbox.durable`. `allow_memory` lets a test use the memory backend;
/// a production daemon never passes it.
pub fn require_durable_mailbox(stores: &Stores, allow_memory: bool) -> Result<Rc<dyn MailboxJournal>> {
    let offered = |matrix: &StoreCapabilityMatrix| matrix.offers(StoreCapability::MailboxDurable);
    let durable = stores.capabilities.as_ref().is_some_and(offered);
    if let Some(journal) = &stores.peers
        && (allow_memory || durable && journal.durable())
    {
        return Ok(journal.clone());
    }
    let mut details = json!({ "capability": "mailbox.durable" });
    if let Some(matrix) = &stores.capabilities {
        details["backend"] = json!(matrix.backend);
    }
    let message = "this store cannot keep a peer mailbox durably (mailbox.durable)";
    Err(OrreryError::new(ErrorCode::PeerUnavailable, message).with_details(details))
}
