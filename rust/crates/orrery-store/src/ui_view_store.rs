//! The view journal (#1966, incubating flag `agent-ui`): one append-only log per agent-designed
//! view, the source of truth for its revisions, its current revision, its pin and its comments.
//!
//! Every append is checked against the view it follows ([`apply_ui_view_event`]) before it is
//! written, so a journal on disk always replays cleanly. The check and the write are tied by the
//! gap-free sequence number: the event is built for the `seq` the check saw, and the write refuses any
//! other, so a concurrent writer makes this append re-check rather than land unchecked (as the
//! memory journal does, memory_store.rs).
//!
//! Files on every durable backend: `<store>/ui-views/<viewId>.jsonl`, sequenced on disk by
//! `JsonlLogDir`, also on a store whose metadata is in SQLite. A new table there would need a
//! schema migration, and a released Orrery refuses a database newer than its own schema; a new
//! directory is one an older Orrery never opens, so no store format or epoch changes. Nothing
//! constructs this journal unless the flag is on, constructing one touches nothing on disk, and
//! only an append creates the directory: reading a store that has no views leaves it as it was.
//!
//! Two changes are not appends, and both rewrite events to content-free `view.redacted` events at
//! the same `seq`, crash-safe by rename, and check that the rewritten journal replays to exactly
//! the state it had:
//! - `purge` empties a deleted view's journal of its title, specs and comments.
//! - `compact` empties a live view's journal of the revisions the quota already dropped, so the log
//!   is bounded by the revisions a view holds and not by how many were ever proposed.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, Json, Logger, OrreryError, Result, finish, json, node_path, system_clock};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::ui_view::{
    UiViewState, apply_ui_view_event, compact_ui_view_events, purge_ui_view_events, reduce_ui_view,
};
use orrery_js::json as js;
use orrery_model::{
    UI_VIEW_EVENT_SCHEMA, UI_VIEW_ID_SCHEMA, UI_VIEW_LIMITS, UiViewEvent, UiViewEventInput, UiViewEventPayload,
    UiViewEventType,
};

use crate::event_log::{APPEND_ATTEMPTS, EventFiles, EventLog, EventsInMemory, sequence_moved, unless_moved};
use crate::jsonl_log::Sequenced;
use crate::memory_store::{WriteGuard, run_guard};
use crate::queue::Queues;
use crate::schemas::parse;

/// The directory under a store root that holds view journals.
pub const UI_VIEW_JOURNAL_DIR: &str = "ui-views";

/// Copies of a view's text a purge cannot reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiViewPurgeRemainder {
    Backups,
    ExportedCopies,
}

impl UiViewPurgeRemainder {
    pub fn as_str(self) -> &'static str {
        match self {
            UiViewPurgeRemainder::Backups => "backups",
            UiViewPurgeRemainder::ExportedCopies => "exported-copies",
        }
    }
}

/// Named in every purge result so a caller can say so: a backup of the store taken before the purge,
/// and anything already exported or copied out of it (a spec a client fetched, a file somebody
/// saved).
pub const UI_VIEW_PURGE_REMAINS: &[UiViewPurgeRemainder] =
    &[UiViewPurgeRemainder::Backups, UiViewPurgeRemainder::ExportedCopies];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiViewPurgeResult {
    /// How many events were rewritten; `0` when the journal was already purged.
    pub rewritten: usize,
    /// What this purge cannot remove.
    pub remains: &'static [UiViewPurgeRemainder],
}

#[derive(Clone, Default)]
pub struct UiViewAppendOptions {
    /// An authority that was withdrawn while the append waited in line is refused here.
    pub guard: Option<WriteGuard>,
}

#[derive(Clone, Default)]
pub struct UiViewJournalOptions {
    pub clock: Option<Rc<dyn Clock>>,
    pub logger: Option<Rc<dyn Logger>>,
}

#[async_trait(?Send)]
pub trait UiViewJournal {
    /// Check `input` against the view's journal and append it. A change that does not apply is
    /// refused with `UI_VIEW_INVALID` (`details.reason` says why, `ui_view_refusal`) and nothing is
    /// written; a journal that kept moving under the append is `RETRY_CONFLICT`. A `view.created`
    /// is appended to the journal of the id it names.
    async fn append(&self, view_id: &str, input: UiViewEventInput, options: UiViewAppendOptions)
    -> Result<UiViewEvent>;
    /// Every event of the view, in sequence order; empty for a view never written.
    async fn read(&self, view_id: &str) -> Result<Vec<UiViewEvent>>;
    /// The journal folded into the view (or its tombstone).
    async fn state(&self, view_id: &str) -> Result<UiViewState>;
    /// The ids of the views in this store, deleted ones included, sorted.
    async fn list(&self) -> Result<Vec<String>>;
    /// Remove a deleted view's text from its journal: its title, every spec, digest and change note,
    /// every comment. Its id, owner, times and authors still replay. A view that is not deleted is
    /// refused with `UI_VIEW_INVALID`, reason `not-deleted`.
    async fn purge(&self, view_id: &str) -> Result<UiViewPurgeResult>;
    /// Remove from a live view's journal the specs of the revisions the view no longer holds. Returns
    /// how many events were rewritten; `0` when there was nothing to remove, and the journal is not
    /// touched.
    async fn compact(&self, view_id: &str) -> Result<usize>;
}

impl Sequenced for UiViewEvent {
    fn seq(&self) -> i64 {
        self.seq
    }
}

fn invalid(message: impl AsRef<str>, details: Json) -> OrreryError {
    OrreryError::new(ErrorCode::UiViewInvalid, message).with_details(details)
}

/// The one event type that only a rewrite writes. The input type has it, but no caller may append it.
fn refuse_rewrite_only(view_id: &str, payload: &UiViewEventPayload) -> Result<()> {
    let kind = payload.event_type();
    if kind != UiViewEventType::ViewRedacted {
        return Ok(());
    }
    let kind = kind.as_str();
    Err(invalid(
        format!("a {kind} event is written by a purge or a compaction, never appended"),
        json!({ "reason": "event", "viewId": view_id, "type": kind }),
    ))
}

fn is_view_id(view_id: &str) -> bool {
    UI_VIEW_ID_SCHEMA.accepts(&json!(view_id))
}

/// A view id is also a file name, so it has exactly one spelling (`UiViewIdSchema`): a lower-case or
/// mixed-case spelling is not a view id, so two ids never name one file on a case-insensitive volume,
/// and no view id is a name Windows reserves for a device, or a path.
fn check_view_id(view_id: &str) -> Result<()> {
    if is_view_id(view_id) {
        return Ok(());
    }
    Err(invalid(
        format!("\"{view_id}\" is not a view id"),
        json!({ "reason": "event", "viewId": view_id }),
    ))
}

struct Journal<L> {
    log: L,
    clock: Rc<dyn Clock>,
    /// Appends from this journal queue per view, so each is checked against the one before it and
    /// none of them spends its attempts losing to a sibling. The sequence check is still what holds
    /// against another process, or a second journal over the same store.
    queues: Queues,
}

/// What a rewrite does to the events, given the time it is done at.
type Rewrite = fn(&[UiViewEvent], &str) -> Result<Option<Vec<UiViewEvent>>>;

impl<L: EventLog<UiViewEvent>> Journal<L> {
    async fn state(&self, view_id: &str) -> Result<UiViewState> {
        reduce_ui_view(&self.log.read(view_id).await?, &UiViewState::default())
    }

    async fn append(&self, view_id: &str, input: UiViewEventInput, guard: Option<&WriteGuard>) -> Result<UiViewEvent> {
        for _ in 0..APPEND_ATTEMPTS {
            let current = self.state(view_id).await?;
            let id = new_id_at(IdPrefix::UiViewEvent, self.clock.now().try_into().unwrap_or(0));
            let event = input.clone().into_event(id, current.next_seq, self.clock.iso_now());
            let event: UiViewEvent = UI_VIEW_EVENT_SCHEMA.read(&js::to_value(&event)).map_err(|error| {
                invalid(
                    format!("not a view event: {error}"),
                    json!({ "reason": "event", "viewId": view_id }),
                )
                .with_cause(error)
            })?;
            refuse_rewrite_only(view_id, &event.payload)?;
            apply_ui_view_event(&current, &event)?; // nothing is written when it does not apply
            let (bytes, limit) = (js::stringify(&event).len(), UI_VIEW_LIMITS.event_bytes);
            if bytes as i64 > limit {
                return Err(invalid(
                    format!("a view event of {bytes} bytes is over the {limit} a journal takes"),
                    json!({ "reason": "quota", "viewId": view_id, "bytes": bytes, "limit": limit }),
                ));
            }
            let build = |seq| {
                if seq != event.seq {
                    return Err(sequence_moved());
                }
                run_guard(guard)?;
                Ok(event)
            };
            if let Some(event) = unless_moved(self.log.append(view_id, build).await)? {
                return Ok(event);
            }
        }
        let message = format!("view journal {view_id} kept moving under this append; try again");
        Err(OrreryError::new(ErrorCode::RetryConflict, message).with_details(json!({ "viewId": view_id })))
    }

    /// How many events `rewrite` changed. It removes content and changes nothing a reader sees.
    async fn rewrite(&self, view_id: &str, rewrite: Rewrite, done: &str) -> Result<usize> {
        let mut rewritten = 0;
        self.log
            .rewrite(view_id, |events| {
                rewritten = 0;
                let before = reduce_ui_view(&events, &UiViewState::default())?;
                let Some(changed) = rewrite(&events, &self.clock.iso_now())? else {
                    return Ok(None);
                };
                if reduce_ui_view(&changed, &UiViewState::default())? != before {
                    let message = format!("view journal {view_id}: the {done} journal does not replay");
                    return Err(
                        OrreryError::new(ErrorCode::Internal, message).with_details(json!({ "viewId": view_id }))
                    );
                }
                rewritten = changed.iter().zip(&events).filter(|(new, old)| new != old).count();
                Ok(Some(changed))
            })
            .await?;
        Ok(rewritten)
    }
}

/// Validation and retry are shared; storing an event at exactly its `seq` is the log's. Clones are the
/// same journal.
pub struct BaseUiViewJournal<L>(Rc<Journal<L>>);

impl<L> Clone for BaseUiViewJournal<L> {
    fn clone(&self) -> Self {
        BaseUiViewJournal(self.0.clone())
    }
}

impl<L> BaseUiViewJournal<L> {
    fn over(log: L, clock: Option<Rc<dyn Clock>>) -> Self {
        BaseUiViewJournal(Rc::new(Journal {
            log,
            clock: clock.unwrap_or_else(system_clock),
            queues: Queues::default(),
        }))
    }
}

pub type InMemoryUiViewJournal = BaseUiViewJournal<EventsInMemory<UiViewEvent>>;

impl InMemoryUiViewJournal {
    pub fn new(options: UiViewJournalOptions) -> Self {
        Self::over(EventsInMemory::default(), options.clock)
    }
}

/// `<dir>/ui-views/<viewId>.jsonl`, one JSON event per line.
pub type JsonlUiViewJournal = BaseUiViewJournal<EventFiles<UiViewEvent>>;

impl JsonlUiViewJournal {
    pub fn new(dir: &str, options: UiViewJournalOptions) -> Self {
        let not_an_event = |view_id: &str| {
            invalid(
                format!("view journal {view_id} holds a line that is not an event"),
                json!({ "reason": "event", "viewId": view_id }),
            )
        };
        let dir = node_path::join(&[dir, UI_VIEW_JOURNAL_DIR]);
        let logs = EventFiles::new(dir, options.logger, parse, not_an_event).only_a_directory();
        Self::over(logs, options.clock)
    }
}

#[async_trait(?Send)]
impl<L: EventLog<UiViewEvent> + 'static> UiViewJournal for BaseUiViewJournal<L> {
    async fn append(
        &self,
        view_id: &str,
        input: UiViewEventInput,
        options: UiViewAppendOptions,
    ) -> Result<UiViewEvent> {
        check_view_id(view_id)?;
        refuse_rewrite_only(view_id, &input.payload)?;
        if matches!(&input.payload, UiViewEventPayload::ViewCreated(created) if created.view_id != view_id) {
            return Err(invalid(
                "a view is created in its own journal",
                json!({ "reason": "event", "viewId": view_id }),
            ));
        }
        let (journal, view_id) = (self.0.clone(), view_id.to_owned());
        finish(async move {
            let append = journal.append(&view_id, input, options.guard.as_ref());
            journal.queues.run(&view_id, append).await
        })
        .await
    }

    async fn read(&self, view_id: &str) -> Result<Vec<UiViewEvent>> {
        check_view_id(view_id)?;
        self.0.log.read(view_id).await
    }

    async fn state(&self, view_id: &str) -> Result<UiViewState> {
        check_view_id(view_id)?;
        self.0.state(view_id).await
    }

    async fn list(&self) -> Result<Vec<String>> {
        // A file that is not named by a view id is not a view's journal, whoever put it there.
        let mut ids = self.0.log.keys().await?;
        ids.retain(|key| is_view_id(key));
        ids.sort_unstable();
        Ok(ids)
    }

    async fn purge(&self, view_id: &str) -> Result<UiViewPurgeResult> {
        check_view_id(view_id)?;
        let (journal, view_id) = (self.0.clone(), view_id.to_owned());
        // Refuses a view that is not deleted.
        let purge = async move { journal.rewrite(&view_id, purge_ui_view_events, "purged").await };
        Ok(UiViewPurgeResult {
            rewritten: finish(purge).await?,
            remains: UI_VIEW_PURGE_REMAINS,
        })
    }

    async fn compact(&self, view_id: &str) -> Result<usize> {
        check_view_id(view_id)?;
        let (journal, view_id) = (self.0.clone(), view_id.to_owned());
        finish(async move { journal.rewrite(&view_id, compact_ui_view_events, "compacted").await }).await
    }
}
