//! The coordinator's daemon methods (#1880, protocol 2.83; incubating flag `coordinator`, ADR 0014).
//!
//! `CoordinatorModel` is what a method's context holds: every method of the wire surface, each
//! naming the verified actor the guard bound to the call. A thread belongs to the principal that
//! opened it, and every read and write is checked against that: another principal's thread answers
//! exactly as a thread that does not exist does. Nothing here takes an owner or a principal from the
//! params.
//!
//! `StubCoordinatorModel` is the thread journal (#1879) behind the methods, and no agent. It opens,
//! reads, lists and closes threads and records a person's messages; `coordinator.send` starts no
//! turn, `coordinator.cancelTurn` ends only the turn it names and only while that one runs,
//! `coordinator.stop` has nothing of the caller's to end, and the tool gateway offers no tool and
//! refuses every call. `coordinator.threads.get` answers one bounded page (protocol coordinator.ts,
//! "Paging a thread"). A close or send that loses a race with another writer answers from the journal
//! as it then is: a close stays idempotent, and a send to a thread closed under it is refused with
//! `reason: "closed"`. The service (#1881) stands before it behind the same interface. Constructed
//! only while the flag is on, so with it off the methods are not in the table at all and answer as
//! unknown methods do.
//!
//! The views here hold what the protocol's schemas name. TypeScript spreads a turn's `fires`, a call
//! result's `coveredBy` and an action's `held`, `delivery` and `notified` into its views too, where
//! every client's schema drops them. They count towards the bytes of a page there, so a thread that has
//! them can be cut into pages at another item; following the cursor gives every item either way.

use std::cmp::{Ordering, Reverse};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, Listeners, OrreryError, Result, Subscription, json, system_clock};
use orrery_core::coordinator::{CoordinatorThreadState, reduce_coordinator_thread};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_js::{date, json as js, string};
use orrery_model::coordinator::*;
use orrery_model::*;
use orrery_protocol::*;
use orrery_store::CoordinatorJournal;

/// One change a subscriber may hear about, already narrowed to its own threads.
#[derive(Clone, Debug, PartialEq)]
pub enum CoordinatorChange {
    Changed {
        thread_id: String,
        seq: i64,
        status: CoordinatorThreadStatus,
        at: String,
    },
    Update {
        thread_id: String,
        turn_id: String,
        updates: Vec<CoordinatorUpdateItem>,
        at: String,
    },
}

/// Who hears the changes, read as each change lands.
pub type CoordinatorViewer = Rc<dyn Fn() -> Option<MutationActor>>;

/// What a subscription needs to push `coordinator.changed` and `coordinator.update`: the changes to
/// threads its viewer owns, and no others.
#[derive(Clone)]
pub struct CoordinatorChangeSource {
    hub: Rc<CoordinatorChangeHub>,
    viewer: CoordinatorViewer,
}

impl CoordinatorChangeSource {
    pub fn on_change(&self, listener: impl Fn(&CoordinatorChange) + 'static) -> Subscription {
        let viewer = self.viewer.clone();
        self.hub.listeners.subscribe(move |(change, owner)| {
            // Only the change leaves, and only to its owner.
            if viewer().is_some_and(|viewer| viewer.principal_id == *owner) {
                listener(change);
            }
        })
    }
}

/// Where changes are published and heard, each with the thread owner it may reach. The stub and the
/// service (#1881) publish into one hub, so a subscriber hears both through `changes_for`.
#[derive(Default)]
pub struct CoordinatorChangeHub {
    listeners: Listeners<(CoordinatorChange, String)>,
}

impl CoordinatorChangeHub {
    pub fn publish(&self, change: CoordinatorChange, owner: &str) {
        self.listeners.emit(&(change, owner.to_owned()));
    }

    /// The changes to threads `viewer` (read as each change lands) owns, and no others.
    pub fn source(self: &Rc<Self>, viewer: CoordinatorViewer) -> CoordinatorChangeSource {
        CoordinatorChangeSource {
            hub: self.clone(),
            viewer,
        }
    }
}

#[async_trait(?Send)]
pub trait CoordinatorModel {
    async fn list(
        &self,
        params: CoordinatorThreadsListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorThreadsListResult>;
    async fn get(
        &self,
        params: CoordinatorThreadsGetParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorThreadResult>;
    async fn open(
        &self,
        params: CoordinatorThreadsOpenParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorThreadResult>;
    async fn close(
        &self,
        params: CoordinatorThreadsCloseParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorThreadResult>;
    async fn send(&self, params: CoordinatorSendParams, actor: Option<&MutationActor>)
    -> Result<CoordinatorSendResult>;
    async fn cancel_turn(
        &self,
        params: CoordinatorCancelTurnParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorCancelTurnResult>;
    async fn stop(&self, actor: Option<&MutationActor>) -> Result<CoordinatorStopResult>;
    async fn tools_list(
        &self,
        params: CoordinatorToolsListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorToolsListResult>;
    async fn tools_call(
        &self,
        params: CoordinatorToolsCallParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorToolsCallResult>;
    /// The daemons the caller's coordinator can reach (#1898, 2.89): this one and its linked daemons.
    /// Only the service answers it; the stub, which reaches nothing, leaves the method out (`None`).
    fn daemons(&self) -> Option<&dyn CoordinatorDaemons> {
        None
    }
    /// The caller's actions, with their exact arguments (#1885).
    async fn actions_list(
        &self,
        params: CoordinatorActionsListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorActionsListResult>;
    /// Approve or deny one of the caller's proposed actions; an approval's call is made as the caller
    /// (#1885).
    async fn actions_decide(
        &self,
        params: CoordinatorActionsDecideParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorActionsDecideResult>;
    /// The caller's mandates, every state or the ones asked for (#1894, 2.88).
    async fn mandates_list(
        &self,
        params: CoordinatorMandatesListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorMandatesListResult>;
    /// End one of the caller's mandates; it covers nothing from the next call on (#1894, 2.88).
    async fn mandates_revoke(
        &self,
        params: CoordinatorMandatesRevokeParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorMandatesRevokeResult>;
    /// End one of the caller's thread's watches (#1895, 2.91): the owner's cancel from the thread
    /// view, never the agent's. Durable before it answers; idempotent.
    async fn watches_cancel(
        &self,
        params: CoordinatorWatchesCancelParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorWatchesCancelResult>;
    /// The change seam for one subscriber: only changes to threads `viewer` (read as each change
    /// lands) owns. Another principal's thread is not heard of at all, not even that it moved.
    fn changes_for(&self, viewer: CoordinatorViewer) -> CoordinatorChangeSource;
}

/// `coordinator.daemons.list`, on a model that reaches other daemons.
#[async_trait(?Send)]
pub trait CoordinatorDaemons {
    async fn daemons_list(
        &self,
        params: CoordinatorDaemonsListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorDaemonsListResult>;
}

/// No bound actor is no call: the guard always binds one, so this is an embedder's mistake.
pub(crate) fn required(actor: Option<&MutationActor>) -> Result<&MutationActor> {
    actor.ok_or_else(|| OrreryError::new(ErrorCode::NotSupported, "the coordinator needs an authenticated caller"))
}

pub(crate) fn not_found(thread_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::CoordinatorInvalid,
        format!("no coordinator thread {thread_id}"),
    )
    .with_details(json!({ "threadId": thread_id, "reason": COORDINATOR_THREAD_NOT_FOUND }))
}

pub(crate) fn closed_error(thread_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::CoordinatorInvalid,
        format!("coordinator thread {thread_id} is closed"),
    )
    .with_details(json!({ "threadId": thread_id, "reason": "closed" }))
}

fn person(actor: &MutationActor) -> CoordinatorOriginPerson {
    CoordinatorOriginPerson {
        principal: actor.principal_id.clone(),
    }
}

/// A thread's place in `threads.list`: its `updatedAt` as an instant (epoch milliseconds), then its
/// id. Journal times may carry any offset, and two strings for one instant (or a later instant with a
/// smaller offset) do not sort by text, so the order never compares the raw strings.
#[derive(Clone)]
struct ListPosition {
    at: i64,
    id: String,
}

impl ListPosition {
    fn of(thread: &CoordinatorThreadSummaryView) -> Self {
        ListPosition {
            // Every time in a journal is one its schema read.
            at: date::parse(&thread.updated_at).unwrap_or_default(),
            id: thread.id.clone(),
        }
    }

    /// The one list order, newest first: the later instant first, then the larger id (by code unit,
    /// never by locale). The sort and the cursor both use it, so a page continues exactly where the
    /// previous one stopped.
    fn newest_first(&self, other: &Self) -> Ordering {
        other
            .at
            .cmp(&self.at)
            .then_with(|| string::compare(&other.id, &self.id))
    }

    /// The position as a cursor: the instant in UTC and the id of the last thread a page returned.
    fn cursor(&self) -> String {
        format!("{}~{}", date::to_iso_string(self.at), self.id)
    }

    fn decode(cursor: &str) -> Result<Self> {
        cursor
            .rsplit_once('~')
            .and_then(|(at, id)| {
                Some(ListPosition {
                    at: date::parse(at)?,
                    id: id.to_owned(),
                })
            })
            .ok_or_else(|| {
                OrreryError::new(ErrorCode::CoordinatorInvalid, "not a coordinator thread list cursor")
                    .with_details(json!({ "reason": "cursor" }))
            })
    }
}

/// Where `mandate` stands at `now`: ended by its record or the thread's close, or past its expiry, or
/// used up, else active. An expired or used-up mandate is shown so whether or not that was recorded.
pub fn mandate_state(mandate: &CoordinatorMandate, now: &str) -> CoordinatorMandateState {
    if mandate.status == CoordinatorActiveStatus::Ended {
        return match mandate.end_reason {
            None => CoordinatorMandateState::Revoked,
            Some(CoordinatorEnd::ThreadClosed) => CoordinatorMandateState::ThreadClosed,
            Some(CoordinatorEnd::Reason(reason)) => match reason {
                CoordinatorMandateEndReason::Revoked => CoordinatorMandateState::Revoked,
                CoordinatorMandateEndReason::Expired => CoordinatorMandateState::Expired,
                CoordinatorMandateEndReason::Exhausted => CoordinatorMandateState::Exhausted,
                CoordinatorMandateEndReason::Stopped => CoordinatorMandateState::Stopped,
            },
        };
    }
    if coordinator_deadline_passed(&mandate.expires_at, now) {
        CoordinatorMandateState::Expired
    } else if mandate.actions.len() as i64 >= mandate.max_actions {
        CoordinatorMandateState::Exhausted
    } else {
        CoordinatorMandateState::Active
    }
}

/// A mandate as its owner reads it. The credential it was granted with stays in the journal.
pub fn mandate_view(mandate: &CoordinatorMandate, now: &str) -> CoordinatorMandateView {
    let state = mandate_state(mandate, now);
    let used = mandate.actions.len() as i64;
    let left = if state == CoordinatorMandateState::Active {
        (mandate.max_actions - used).max(0)
    } else {
        0
    };
    CoordinatorMandateView {
        id: mandate.id.clone(),
        action_id: mandate.action_id.clone(),
        approver: mandate.approver.clone(),
        summary: mandate.summary.clone(),
        scope: mandate.scope.clone(),
        started_runs: mandate.started_runs.clone(),
        max_actions: mandate.max_actions,
        used,
        remaining: left,
        granted_at: mandate.granted_at.clone(),
        expires_at: mandate.expires_at.clone(),
        state,
        ended_at: mandate.ended_at.clone(),
        actions: mandate.actions.clone(),
    }
}

/// The mandate of `thread_id` as its owner reads it.
pub(crate) fn mandate_detail_view(
    thread_id: &str,
    mandate: &CoordinatorMandate,
    now: &str,
) -> CoordinatorMandateDetailView {
    let CoordinatorMandateView {
        id,
        action_id,
        approver,
        summary,
        scope,
        started_runs,
        max_actions,
        used,
        remaining,
        granted_at,
        expires_at,
        state,
        ended_at,
        actions,
    } = mandate_view(mandate, now);
    CoordinatorMandateDetailView {
        id,
        action_id,
        approver,
        summary,
        scope,
        started_runs,
        max_actions,
        used,
        remaining,
        granted_at,
        expires_at,
        state,
        ended_at,
        actions,
        thread_id: thread_id.to_owned(),
    }
}

/// Where `watch` stands at `now` (2.91), in the wire's one word: an active watch past its expiry is
/// `expired` whether or not the sweep has recorded it, and one that ended on its own is `fired` only
/// when it did fire.
pub fn watch_state(watch: &CoordinatorWatch, now: &str) -> CoordinatorWatchState {
    use CoordinatorWatchEndReason as Reason;
    if watch.status == CoordinatorActiveStatus::Active {
        return if coordinator_deadline_passed(&watch.expires_at, now) {
            CoordinatorWatchState::Expired
        } else {
            CoordinatorWatchState::Armed
        };
    }
    let Some(CoordinatorEnd::Reason(reason)) = watch.end_reason else {
        return CoordinatorWatchState::Cancelled;
    };
    match reason {
        Reason::Expired => CoordinatorWatchState::Expired,
        // On a linked daemon (#1900), a link that no longer held as it was set, or an app relay that
        // ended: what it found is kept from the agent, as for a credential that no longer held.
        Reason::Authority | Reason::Unreadable | Reason::LinkChanged | Reason::RelayEnded => {
            CoordinatorWatchState::Withheld
        }
        // Its linked daemon (#1900) was not reached for long enough: ended, never that the run
        // finished.
        Reason::Unreachable => CoordinatorWatchState::Ended,
        Reason::RunFinished | Reason::Exhausted => {
            if watch.fires.is_empty() {
                CoordinatorWatchState::Ended
            } else {
                CoordinatorWatchState::Fired
            }
        }
        // Turned off by the agent, cancelled by the owner (a linked daemon's watch too), stopped, or
        // (above) ended by the thread's close.
        Reason::Off | Reason::Stopped | Reason::Cancelled => CoordinatorWatchState::Cancelled,
    }
}

/// Where one fire of `watch` stands: told, withheld, still waiting for a turn, or dropped with its
/// watch.
fn fire_state(watch: &CoordinatorWatch, fire: &CoordinatorWatchFire) -> CoordinatorFireState {
    if fire.withheld.is_some() {
        CoordinatorFireState::Withheld
    } else if fire.untold {
        CoordinatorFireState::Dropped
    } else if fire.turn_id.is_some() {
        CoordinatorFireState::Told
    } else if coordinator_watch_wakes(watch) {
        CoordinatorFireState::Waiting
    } else {
        CoordinatorFireState::Dropped
    }
}

/// The last `count` of `items`.
fn latest<T>(items: &[T], count: i64) -> &[T] {
    &items[items.len().saturating_sub(count as usize)..]
}

/// A watch as its owner reads it (2.91): the run, the conditions, where it stands and its latest
/// fires as the daemon classified them. The credential it was set under, its cursor and the call that
/// set it stay in the journal.
pub fn watch_view(watch: &CoordinatorWatch, now: &str) -> CoordinatorWatchView {
    let fires = latest(&watch.fires, COORDINATOR_WATCH_FIRES_SHOWN).iter();
    // A watch on a linked daemon (#1900): the daemon's label, and whether its polls last reached it.
    let unreachable = watch
        .link
        .as_ref()
        .filter(|link| watch.daemon.is_some() && link.state == CoordinatorEventWatchLinkState::Unreachable);
    CoordinatorWatchView {
        id: watch.id.clone(),
        run_id: watch.run_id.clone(),
        until: watch.until.clone(),
        set_at: watch.set_at.clone(),
        expires_at: watch.expires_at.clone(),
        state: watch_state(watch, now),
        ended_at: watch.ended_at.clone(),
        end_reason: watch.end_reason.map(|reason| match reason {
            CoordinatorEnd::Reason(reason) => reason.into(),
            CoordinatorEnd::ThreadClosed => CoordinatorWatchViewEndReason::ThreadClosed,
        }),
        max_fires: watch.max_fires,
        fire_count: watch.fires.len() as i64,
        fires: fires
            .map(|fire| CoordinatorWatchFireView {
                id: fire.id.clone(),
                at: fire.at.clone(),
                condition: fire.condition,
                event: fire.event.clone(),
                step_run_id: fire.step_run_id.clone(),
                detail: fire.detail.clone(),
                state: fire_state(watch, fire),
                withheld: fire.withheld,
            })
            .collect(),
        daemon: watch.daemon.clone(),
        link: unreachable.map(|link| CoordinatorWatchViewLink {
            since: link.since.clone(),
            last_heard_at: link.last_heard_at.clone(),
        }),
    }
}

/// The watches a thread view carries: every armed one, then the latest ended, newest set first.
fn watch_views(thread: &CoordinatorThread, now: &str) -> Vec<CoordinatorWatchView> {
    let views = thread.watches.values().map(|watch| watch_view(watch, now));
    let (mut armed, mut rest): (Vec<_>, Vec<_>) = views.partition(|view| view.state == CoordinatorWatchState::Armed);
    let newest = |a: &CoordinatorWatchView, b: &CoordinatorWatchView| {
        coordinator_instant(&b.set_at)
            .cmp(&coordinator_instant(&a.set_at))
            .then_with(|| string::compare(&b.id, &a.id))
    };
    armed.sort_by(newest);
    rest.sort_by(newest);
    let most = armed.len().max(COORDINATOR_THREAD_WATCHES_MAX as usize);
    armed.append(&mut rest);
    armed.truncate(most);
    armed
}

/// A notification as its owner reads it: the agent's words, inert, and the id-only link.
fn notification_view(notification: &CoordinatorNotification) -> CoordinatorNotificationView {
    CoordinatorNotificationView {
        seq: notification.seq,
        at: notification.at.clone(),
        turn_id: notification.turn_id.clone(),
        title: notification.title.clone(),
        body: notification.body.clone(),
        link: notification.link.clone(),
    }
}

fn some_of<T>(items: Vec<T>) -> Option<Vec<T>> {
    (!items.is_empty()).then_some(items)
}

fn summary(thread: &CoordinatorThread, next_seq: i64, now: &str) -> CoordinatorThreadSummaryView {
    let mandates = thread.mandates.values().map(|mandate| mandate_view(mandate, now));
    let watching = thread
        .watches
        .values()
        .filter(|watch| watch_state(watch, now) == CoordinatorWatchState::Armed);
    let watching = watching.count() as i64;
    let pending = thread
        .actions
        .values()
        .filter(|action| action.status == CoordinatorActionStatus::Proposed);
    CoordinatorThreadSummaryView {
        id: thread.id.clone(),
        owner: thread.owner.clone(),
        title: thread.title.clone(),
        status: match thread.status {
            CoordinatorThreadStatus::Open => CoordinatorThreadSummaryViewStatus::Open,
            CoordinatorThreadStatus::Closed => CoordinatorThreadSummaryViewStatus::Closed,
        },
        opened_at: thread.opened_at.clone(),
        updated_at: thread.updated_at.clone(),
        closed_at: thread.closed_at.clone(),
        purged_at: thread.purged_at.clone(),
        message_count: thread.messages.len() as i64,
        running_turn: thread.running_turn.clone(),
        pending_actions: pending.count() as i64,
        mandates: some_of(
            mandates
                .filter(|view| view.state == CoordinatorMandateState::Active)
                .collect(),
        ),
        watching: (watching > 0).then_some(watching),
        last_notification: thread
            .notifications
            .last()
            .map(|last| CoordinatorThreadSummaryViewLastNotification {
                seq: last.seq,
                at: last.at.clone(),
            }),
        last_seq: (next_seq - 1).max(0),
    }
}

/// The view of `thread` with none of its paged items. What it holds of its watches and notifications
/// (2.91) is whole on every page, never paged: bounded by their own limits, and absent when it has
/// none.
fn empty_view(thread: &CoordinatorThread, next_seq: i64, now: &str) -> CoordinatorThreadView {
    let CoordinatorThreadSummaryView {
        id,
        owner,
        title,
        status,
        opened_at,
        updated_at,
        closed_at,
        purged_at,
        message_count,
        running_turn,
        pending_actions,
        mandates,
        watching,
        last_notification,
        last_seq,
    } = summary(thread, next_seq, now);
    let notifications = latest(&thread.notifications, COORDINATOR_THREAD_NOTIFICATIONS_MAX).iter();
    CoordinatorThreadView {
        id,
        owner,
        title,
        status,
        opened_at,
        updated_at,
        closed_at,
        purged_at,
        message_count,
        running_turn,
        pending_actions,
        mandates,
        watching,
        last_notification,
        last_seq,
        messages: Vec::new(),
        turns: Vec::new(),
        tool_calls: Vec::new(),
        actions: Vec::new(),
        watches: some_of(watch_views(thread, now)),
        notifications: some_of(notifications.map(notification_view).collect()),
        host: None,
    }
}

/// One thing a page holds.
enum ItemView {
    Message(CoordinatorMessageView),
    Turn(CoordinatorTurnView),
    ToolCall(CoordinatorToolCallView),
    Action(CoordinatorActionView),
}

impl ItemView {
    /// The order in which a group of one `changedSeq` lists the four collections.
    fn rank(&self) -> i64 {
        match self {
            ItemView::Message(_) => 0,
            ItemView::Turn(_) => 1,
            ItemView::ToolCall(_) => 2,
            ItemView::Action(_) => 3,
        }
    }

    /// Its size in the page as JSON, with the comma after it.
    fn bytes(&self) -> usize {
        let view = match self {
            ItemView::Message(view) => js::to_value(view),
            ItemView::Turn(view) => js::to_value(view),
            ItemView::ToolCall(view) => js::to_value(view),
            ItemView::Action(view) => js::to_value(view),
        };
        string::byte_len(&js::stringify(&view)) + 1
    }
}

struct Item {
    seq: i64,
    id: String,
    view: ItemView,
}

/// A page position: after every item ordered at or before (`seq`, rank, id); no item = after all of
/// `seq`.
struct Cursor {
    seq: i64,
    item: Option<(i64, String)>,
}

impl Cursor {
    fn after(seq: i64) -> Self {
        Cursor { seq, item: None }
    }

    fn encode(&self) -> String {
        match &self.item {
            None => self.seq.to_string(),
            Some((rank, id)) => format!("{}.{rank}.{id}", self.seq),
        }
    }

    /// What the params' schema let through: digits, and a rank and an id after them.
    fn decode(raw: &str) -> Self {
        let number = |text: &str| text.parse().unwrap_or_default();
        let mut parts = raw.splitn(3, '.');
        let seq = number(parts.next().unwrap_or_default());
        let item = parts
            .next()
            .map(|rank| (number(rank), parts.next().unwrap_or_default().to_owned()));
        Cursor { seq, item }
    }

    /// Whether `item` is ordered after this.
    fn is_before(&self, item: &Item) -> bool {
        if item.seq != self.seq {
            return item.seq > self.seq;
        }
        let Some((rank, id)) = &self.item else { return false };
        match item.view.rank().cmp(rank) {
            Ordering::Equal => string::compare(&item.id, id).is_gt(),
            other => other.is_gt(),
        }
    }
}

/// Every item of the journal with the `seq` of the last event that changed it. Recomputed from the
/// events so the reducer's thread needs no positions of its own.
fn items_of(events: &[CoordinatorEvent], thread: &CoordinatorThread) -> Vec<Item> {
    use CoordinatorEventPayload as P;
    let mut turns = HashMap::<&str, i64>::new();
    let mut calls = HashMap::<&str, i64>::new();
    for event in events {
        match &event.payload {
            P::TurnStarted(turn) => turns.insert(&turn.turn_id, event.seq),
            P::TurnFinished(turn) => turns.insert(&turn.turn_id, event.seq),
            P::TurnInterrupted(turn) => turns.insert(&turn.turn_id, event.seq),
            P::ToolCalled(call) => calls.insert(&call.call_id, event.seq),
            P::ToolResult(call) => calls.insert(&call.call_id, event.seq),
            P::ToolDelivered(call) => calls.insert(&call.call_id, event.seq),
            _ => None,
        };
    }
    let actions = action_changed_seqs(events, thread);
    let at = |changed: &HashMap<&str, i64>, id: &str| changed.get(id).copied().unwrap_or_default();

    let messages = thread.messages.iter().map(|message| Item {
        seq: message.seq,
        id: message.seq.to_string(),
        view: ItemView::Message(CoordinatorMessageView {
            seq: message.seq,
            at: message.at.clone(),
            role: match message.role {
                CoordinatorMessageRole::User => CoordinatorMessageViewRole::User,
                CoordinatorMessageRole::Agent => CoordinatorMessageViewRole::Agent,
            },
            text: message.text.clone(),
            turn_id: message.turn_id.clone(),
        }),
    });
    // The agent session a turn ran in is the journal's binding, not part of the wire view.
    let turns = thread.turns.values().map(|turn| {
        let seq = at(&turns, &turn.id);
        Item {
            seq,
            id: turn.id.clone(),
            view: ItemView::Turn(CoordinatorTurnView {
                id: turn.id.clone(),
                changed_seq: seq,
                cause: turn.cause,
                status: turn.status,
                started_at: turn.started_at.clone(),
                ended_at: turn.ended_at.clone(),
                code: turn.code.clone(),
            }),
        }
    });
    // Whether a result reached the agent is the journal's record of the service, not part of the wire
    // view.
    let calls = thread.tool_calls.values().map(|call| {
        let seq = at(&calls, &call.id);
        Item {
            seq,
            id: call.id.clone(),
            view: ItemView::ToolCall(CoordinatorToolCallView {
                id: call.id.clone(),
                changed_seq: seq,
                turn_id: call.turn_id.clone(),
                tool: call.tool.clone(),
                args_digest: call.args_digest.clone(),
                refs: call.refs.clone(),
                called_at: call.called_at.clone(),
                result: call.result.as_ref().map(|result| CoordinatorToolCallViewResult {
                    outcome: result.outcome,
                    result_digest: result.result_digest.clone(),
                    refs: result.refs.clone(),
                    code: result.code.clone(),
                    at: result.at.clone(),
                }),
            }),
        }
    });
    // An action's arguments are read through `coordinator.actions.list`, not in every thread page.
    let actions = thread.actions.values().map(|action| {
        let seq = at(&actions, &action.id);
        Item {
            seq,
            id: action.id.clone(),
            view: ItemView::Action(action_view(action, seq)),
        }
    });
    let mut items: Vec<_> = messages.chain(turns).chain(calls).chain(actions).collect();
    items.sort_by(|a, b| {
        (a.seq, a.view.rank())
            .cmp(&(b.seq, b.view.rank()))
            .then_with(|| string::compare(&a.id, &b.id))
    });
    items
}

/// The `seq` of the last event that changed each action of `thread`.
pub fn action_changed_seqs<'a>(events: &'a [CoordinatorEvent], thread: &'a CoordinatorThread) -> HashMap<&'a str, i64> {
    use CoordinatorEventPayload as P;
    let mut changed = HashMap::new();
    for event in events {
        let id = match &event.payload {
            P::ActionProposed(action) => &action.action_id,
            P::ActionDecided(action) => &action.action_id,
            P::ActionStarted(action) => &action.action_id,
            P::ActionExecuted(action) => &action.action_id,
            // A close withdraws what was still waiting: those actions changed here.
            P::ThreadClosed(_) => {
                let withdrawn = thread
                    .actions
                    .values()
                    .filter(|action| action.status == CoordinatorActionStatus::Withdrawn);
                changed.extend(withdrawn.map(|action| (action.id.as_str(), event.seq)));
                continue;
            }
            _ => continue,
        };
        changed.insert(id.as_str(), event.seq);
    }
    changed
}

/// The page `coordinator.threads.get` answers from `cursor`: the items of `state`'s thread changed
/// after it, at most `limit` of them and at most `COORDINATOR_THREAD_PAGE_BYTES` as JSON (always at
/// least one when any is left).
fn page(
    events: &[CoordinatorEvent],
    thread: &CoordinatorThread,
    next_seq: i64,
    cursor: &Cursor,
    limit: i64,
    now: String,
) -> CoordinatorThreadResult {
    let mut view = empty_view(thread, next_seq, &now);
    let pending = items_of(events, thread)
        .into_iter()
        .filter(|item| cursor.is_before(item));
    let (mut bytes, mut taken) = (0, 0);
    let mut last = None;
    let mut complete = true;
    for Item { seq, id, view: item } in pending {
        let size = item.bytes();
        if taken >= limit || (taken > 0 && bytes + size > COORDINATOR_THREAD_PAGE_BYTES as usize) {
            complete = false;
            break;
        }
        bytes += size;
        taken += 1;
        last = Some(Cursor {
            seq,
            item: Some((item.rank(), id)),
        });
        match item {
            ItemView::Message(message) => view.messages.push(message),
            ItemView::Turn(turn) => view.turns.push(turn),
            ItemView::ToolCall(call) => view.tool_calls.push(call),
            ItemView::Action(action) => view.actions.push(action),
        }
    }
    let next = match last {
        // Mid-journal: after the last item returned, even inside one event's group.
        Some(last) if !complete => last,
        // Everything up to the journal's end: a follower reads on from there.
        _ => Cursor::after((next_seq - 1).max(0)),
    };
    CoordinatorThreadResult {
        thread: view,
        next_cursor: next.encode(),
        complete,
        as_of: now,
    }
}

/// An action as a thread page shows it: without its arguments.
fn action_view(action: &CoordinatorAction, changed_seq: i64) -> CoordinatorActionView {
    let action = action.clone();
    CoordinatorActionView {
        // A mandate request's card is a mandate card (#1894).
        kind: (action.tool == COORDINATOR_REQUEST_MANDATE_TOOL).then_some(CoordinatorActionViewKind::Mandate),
        id: action.id,
        changed_seq,
        call_id: action.call_id,
        tool: action.tool,
        effect: action.effect,
        args_digest: action.args_digest,
        daemon: action.daemon,
        expires_at: action.expires_at,
        status: action.status,
        proposed_at: action.proposed_at,
        decided_at: action.decided_at,
        execute_by: action.execute_by,
        lapsed_at: action.lapsed_at,
        started_at: action.started_at,
        idempotency_key: action.idempotency_key,
        decided_by: action.decided_by,
        mandate_id: action.mandate_id,
        note: action.note,
        executed_at: action.executed_at,
        outcome: action.outcome,
        receipt: action.receipt,
        code: action.code,
        attempted: action.attempted,
    }
}

/// An action as the person deciding it reads it: the view, its thread, and its exact arguments.
pub fn action_detail_view(
    thread_id: &str,
    action: &CoordinatorAction,
    changed_seq: i64,
) -> CoordinatorActionDetailView {
    let CoordinatorActionView {
        id,
        changed_seq,
        call_id,
        tool,
        kind,
        effect,
        args_digest,
        daemon,
        expires_at,
        status,
        proposed_at,
        decided_at,
        execute_by,
        lapsed_at,
        started_at,
        idempotency_key,
        decided_by,
        mandate_id,
        note,
        executed_at,
        outcome,
        receipt,
        code,
        attempted,
    } = action_view(action, changed_seq);
    CoordinatorActionDetailView {
        id,
        changed_seq,
        call_id,
        tool,
        kind,
        effect,
        args_digest,
        daemon,
        expires_at,
        status,
        proposed_at,
        decided_at,
        execute_by,
        lapsed_at,
        started_at,
        idempotency_key,
        decided_by,
        mandate_id,
        note,
        executed_at,
        outcome,
        receipt,
        code,
        attempted,
        thread_id: thread_id.to_owned(),
        args: action.args.clone().map(|args| args.into_iter().collect()),
    }
}

/// The caller's thread, or not found: a journal of another thread (a copied file lends no owner) and
/// another principal's thread answer as one that does not exist.
fn owned_thread(thread_id: &str, who: &MutationActor, thread: Option<CoordinatorThread>) -> Result<CoordinatorThread> {
    thread
        .filter(|thread| thread.id == thread_id && thread.owner == who.principal_id)
        .ok_or_else(|| not_found(thread_id))
}

/// A journal that cannot be read answers as a thread that does not exist.
fn or_not_found<T>(thread_id: &str, read: Result<T>) -> Result<T> {
    read.map_err(|error| {
        if error.is(ErrorCode::CoordinatorInvalid) {
            not_found(thread_id)
        } else {
            error
        }
    })
}

/// The caller's thread as its journal holds it, or not found.
async fn read_owned(
    journal: &dyn CoordinatorJournal,
    who: &MutationActor,
    thread_id: &str,
) -> Result<CoordinatorThread> {
    let state = or_not_found(thread_id, journal.state(thread_id).await)?;
    owned_thread(thread_id, who, state.thread)
}

/// What a list over every thread does with one the caller may not see: it leaves it out.
fn or_skipped<T>(named: bool, read: Result<T>) -> Result<Option<T>> {
    match read {
        Ok(value) => Ok(Some(value)),
        Err(error) if !named && error.is(ErrorCode::CoordinatorInvalid) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The threads a list looks in: the one it names, or every one.
async fn listed(journal: &dyn CoordinatorJournal, thread_id: Option<&String>) -> Result<Vec<String>> {
    match thread_id {
        Some(id) => Ok(vec![id.clone()]),
        None => journal.list().await,
    }
}

/// `coordinator.mandates.list` over `journal`: the caller's mandates (one thread's, or every thread
/// the caller owns), most recently granted first. Another principal's thread is not found.
pub async fn list_coordinator_mandates(
    journal: &dyn CoordinatorJournal,
    who: &MutationActor,
    params: &CoordinatorMandatesListParams,
    as_of: String,
) -> Result<CoordinatorMandatesListResult> {
    let mut found = Vec::new();
    for id in listed(journal, params.thread_id.as_ref()).await? {
        let read = read_owned(journal, who, &id).await;
        let Some(thread) = or_skipped(params.thread_id.is_some(), read)? else {
            continue;
        };
        let views = thread
            .mandates
            .values()
            .map(|mandate| mandate_detail_view(&id, mandate, &as_of));
        found.extend(views.filter(|view| params.state.as_ref().is_none_or(|states| states.contains(&view.state))));
    }
    found.sort_by(|a, b| {
        Reverse(coordinator_instant(&a.granted_at))
            .cmp(&Reverse(coordinator_instant(&b.granted_at)))
            .then_with(|| string::compare(&a.id, &b.id))
    });
    let total = found.len() as i64;
    found.truncate(params.limit as usize);
    Ok(CoordinatorMandatesListResult {
        mandates: found,
        total,
        as_of,
    })
}

/// Revoke `mandate_id` in the caller's thread: a durable `mandate.ended` (`revoked`) by the owner
/// when it is still active, else the mandate as it is. Whoever calls this holds the thread's action
/// lock where there is one, so a revocation lands between calls, never inside one.
pub async fn revoke_coordinator_mandate(
    journal: &dyn CoordinatorJournal,
    who: &MutationActor,
    params: &CoordinatorMandatesRevokeParams,
    now: &dyn Fn() -> String,
    announce: &dyn Fn(&CoordinatorEvent),
) -> Result<CoordinatorMandatesRevokeResult> {
    let CoordinatorMandatesRevokeParams { thread_id, mandate_id } = params;
    let read = async || {
        let mut thread = read_owned(journal, who, thread_id).await?;
        thread.mandates.swap_remove(mandate_id).ok_or_else(|| {
            OrreryError::new(
                ErrorCode::CoordinatorInvalid,
                format!("no mandate {mandate_id} in this thread"),
            )
            .with_details(json!({
                "threadId": thread_id,
                "mandateId": mandate_id,
                "reason": COORDINATOR_THREAD_NOT_FOUND,
            }))
        })
    };
    let mandate = read().await?;
    let mut revoked = false;
    // An expired or used-up mandate is ended too: nothing it could cover is left either way, and the
    // owner's record says they ended it.
    if mandate.status == CoordinatorActiveStatus::Active {
        let ended = CoordinatorEventMandateEnded {
            mandate_id: mandate.id,
            reason: CoordinatorMandateEndReason::Revoked,
        };
        let written = journal
            .append_durable(thread_id, CoordinatorEventInput::new(person(who), ended))
            .await?;
        revoked = written.fresh;
        if written.fresh {
            announce(&written.event);
        }
    }
    let as_of = now();
    Ok(CoordinatorMandatesRevokeResult {
        mandate: mandate_detail_view(thread_id, &read().await?, &as_of),
        revoked,
        as_of,
    })
}

/// Cancel `watch_id` in the caller's thread (2.91): a durable `watch.ended` (`cancelled`) by the
/// owner when it is still armed, else the watch as it is (one already ended, or past its expiry, is
/// not cancelled). `end` writes the record; whoever calls this holds the thread's action lock where
/// there is one, so a cancel lands between a fire and the next.
pub async fn cancel_coordinator_watch(
    journal: &dyn CoordinatorJournal,
    who: &MutationActor,
    params: &CoordinatorWatchesCancelParams,
    now: &dyn Fn() -> String,
    end: impl AsyncFnOnce(&CoordinatorThread, &CoordinatorWatch) -> Result<bool>,
) -> Result<CoordinatorWatchesCancelResult> {
    let CoordinatorWatchesCancelParams { thread_id, watch_id } = params;
    let read = async || {
        let thread = read_owned(journal, who, thread_id).await?;
        let watch = thread.watches.get(watch_id).cloned().ok_or_else(|| {
            OrreryError::new(
                ErrorCode::CoordinatorInvalid,
                format!("no watch {watch_id} in this thread"),
            )
            .with_details(json!({
                "threadId": thread_id,
                "watchId": watch_id,
                "reason": COORDINATOR_THREAD_NOT_FOUND,
            }))
        })?;
        Ok::<_, OrreryError>((thread, watch))
    };
    let (thread, watch) = read().await?;
    let cancelled = watch_state(&watch, &now()) == CoordinatorWatchState::Armed && end(&thread, &watch).await?;
    let as_of = now();
    Ok(CoordinatorWatchesCancelResult {
        watch: watch_view(&read().await?.1, &as_of),
        cancelled,
        as_of,
    })
}

/// `coordinator.actions.list` over `journal`: the caller's actions (one thread's, or every thread the
/// caller owns), most recently proposed first. Another principal's thread is not found, as for a read.
pub async fn list_coordinator_actions(
    journal: &dyn CoordinatorJournal,
    who: &MutationActor,
    params: &CoordinatorActionsListParams,
    as_of: String,
) -> Result<CoordinatorActionsListResult> {
    let mut found = Vec::new();
    for id in listed(journal, params.thread_id.as_ref()).await? {
        let read = async {
            let events = journal.read(&id).await?;
            Ok((owned_thread(&id, who, replay(&events)?.thread)?, events))
        };
        let read = or_not_found(&id, read.await);
        let Some((thread, events)) = or_skipped(params.thread_id.is_some(), read)? else {
            continue;
        };
        let seqs = action_changed_seqs(&events, &thread);
        let asked = |action: &&CoordinatorAction| {
            let status = params.status.as_ref();
            status.is_none_or(|statuses| statuses.contains(&action.status))
        };
        let actions = thread.actions.values().filter(asked);
        found.extend(actions.map(|action| {
            let seq = seqs.get(action.id.as_str()).copied().unwrap_or_default();
            action_detail_view(&id, action, seq)
        }));
    }
    found.sort_by(|a, b| {
        Reverse(coordinator_instant(&a.proposed_at))
            .cmp(&Reverse(coordinator_instant(&b.proposed_at)))
            .then_with(|| string::compare(&a.id, &b.id))
    });
    let total = found.len() as i64;
    found.truncate(params.limit as usize);
    Ok(CoordinatorActionsListResult {
        actions: found,
        total,
        as_of,
    })
}

fn replay(events: &[CoordinatorEvent]) -> Result<CoordinatorThreadState> {
    reduce_coordinator_thread(events, CoordinatorThreadState::default())
}

/// The caller's thread and the journal it was read from.
struct Owned {
    next_seq: i64,
    thread: CoordinatorThread,
    events: Vec<CoordinatorEvent>,
}

/// The coordinator over its journal, with no agent: see the module's comment.
pub struct StubCoordinatorModel {
    journal: Rc<dyn CoordinatorJournal>,
    clock: Rc<dyn Clock>,
    hub: Rc<CoordinatorChangeHub>,
}

impl StubCoordinatorModel {
    /// Over `journal` (`JsonlCoordinatorJournal` under the store, #1879), publishing into `changes`: a
    /// hub of its own when absent.
    pub fn new(
        journal: Rc<dyn CoordinatorJournal>,
        clock: Option<Rc<dyn Clock>>,
        changes: Option<Rc<CoordinatorChangeHub>>,
    ) -> Self {
        StubCoordinatorModel {
            journal,
            clock: clock.unwrap_or_else(system_clock),
            hub: changes.unwrap_or_default(),
        }
    }

    fn now(&self) -> String {
        self.clock.iso_now()
    }

    fn announce(&self, owner: &str, thread_id: &str, event: &CoordinatorEvent, status: CoordinatorThreadStatus) {
        let change = CoordinatorChange::Changed {
            thread_id: thread_id.to_owned(),
            seq: event.seq,
            status,
            at: event.at.clone(),
        };
        self.hub.publish(change, owner);
    }

    /// The caller's thread, or not found: an unknown id and another principal's answer alike.
    async fn owned(&self, thread_id: &str, actor: &MutationActor) -> Result<Owned> {
        let events = self.journal.read(thread_id).await?;
        let state = replay(&events)?;
        Ok(Owned {
            next_seq: state.next_seq,
            thread: owned_thread(thread_id, actor, state.thread)?,
            events,
        })
    }

    /// A bounded page of the caller's thread from `cursor`.
    async fn result(
        &self,
        thread_id: &str,
        actor: &MutationActor,
        cursor: Cursor,
        limit: i64,
    ) -> Result<CoordinatorThreadResult> {
        let owned = self.owned(thread_id, actor).await?;
        Ok(page(
            &owned.events,
            &owned.thread,
            owned.next_seq,
            &cursor,
            limit,
            self.now(),
        ))
    }

    /// The first page of the caller's thread.
    async fn first_page(&self, thread_id: &str, actor: &MutationActor) -> Result<CoordinatorThreadResult> {
        self.result(thread_id, actor, Cursor::after(-1), COORDINATOR_THREAD_PAGE_DEFAULT)
            .await
    }

    /// Append `input` to the caller's thread. When the journal refuses it because the thread moved
    /// under this call (another writer closed it), answer as the thread now is: `None` for a closed one.
    async fn append_unless_closed(
        &self,
        thread_id: &str,
        actor: &MutationActor,
        input: CoordinatorEventInput,
    ) -> Result<Option<CoordinatorEvent>> {
        match self.journal.append(thread_id, input).await {
            Ok(event) => Ok(Some(event)),
            Err(error) if error.is(ErrorCode::CoordinatorInvalid) => {
                let owned = self.owned(thread_id, actor).await?;
                if owned.thread.status == CoordinatorThreadStatus::Closed {
                    Ok(None)
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }
}

#[async_trait(?Send)]
impl CoordinatorModel for StubCoordinatorModel {
    async fn list(
        &self,
        params: CoordinatorThreadsListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorThreadsListResult> {
        let who = required(actor)?;
        // The cursor is checked before any journal is read.
        let after = params.cursor.as_deref().map(ListPosition::decode).transpose()?;
        let status = params.status.map(|status| match status {
            CoordinatorThreadsListParamsStatus::Open => CoordinatorThreadStatus::Open,
            CoordinatorThreadsListParamsStatus::Closed => CoordinatorThreadStatus::Closed,
        });
        let mut placed = Vec::new();
        for id in self.journal.list().await? {
            // One unreadable journal (not an event, or another thread's copy) hides only itself.
            let Some(state) = or_skipped(false, self.journal.state(&id).await)? else {
                continue;
            };
            let Some(thread) = state.thread else { continue };
            if thread.owner == who.principal_id && status.is_none_or(|status| thread.status == status) {
                let view = summary(&thread, state.next_seq, &self.now());
                placed.push((ListPosition::of(&view), view));
            }
        }
        placed.sort_by(|(a, _), (b, _)| a.newest_first(b));
        let total = placed.len() as i64;
        if let Some(after) = after {
            placed.retain(|(position, _)| after.newest_first(position).is_lt());
        }
        let limit = params.limit.min(COORDINATOR_THREADS_LIST_MAX) as usize;
        let more = placed.len() > limit;
        placed.truncate(limit);
        let next_cursor = placed.last().filter(|_| more).map(|(position, _)| position.cursor());
        Ok(CoordinatorThreadsListResult {
            threads: placed.into_iter().map(|(_, view)| view).collect(),
            total,
            next_cursor,
            host: None,
            as_of: self.now(),
        })
    }

    async fn get(
        &self,
        params: CoordinatorThreadsGetParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorThreadResult> {
        let who = required(actor)?;
        let cursor = match (params.after_seq, &params.cursor) {
            (Some(_), Some(_)) => {
                let details = json!({ "threadId": params.thread_id, "reason": "cursor" });
                return Err(
                    OrreryError::new(ErrorCode::CoordinatorInvalid, "name afterSeq or cursor, not both")
                        .with_details(details),
                );
            }
            (after, None) => Cursor::after(after.unwrap_or(-1)),
            (None, Some(cursor)) => Cursor::decode(cursor),
        };
        self.result(&params.thread_id, who, cursor, params.limit).await
    }

    async fn open(
        &self,
        params: CoordinatorThreadsOpenParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorThreadResult> {
        let who = required(actor)?;
        let thread_id = new_id_at(
            IdPrefix::CoordinatorThread,
            u64::try_from(self.clock.now()).unwrap_or_default(),
        );
        let opened = CoordinatorEventThreadOpened {
            thread_id: thread_id.clone(),
            owner: who.principal_id.clone(),
            title: params.title,
        };
        let event = self
            .journal
            .append(&thread_id, CoordinatorEventInput::new(person(who), opened))
            .await?;
        self.announce(&who.principal_id, &thread_id, &event, CoordinatorThreadStatus::Open);
        self.first_page(&thread_id, who).await
    }

    async fn close(
        &self,
        params: CoordinatorThreadsCloseParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorThreadResult> {
        let who = required(actor)?;
        let thread_id = &params.thread_id;
        if self.owned(thread_id, who).await?.thread.status == CoordinatorThreadStatus::Open {
            let closed = CoordinatorEventThreadClosed { reason: params.reason };
            let input = CoordinatorEventInput::new(person(who), closed);
            // A close that loses to another close is still a close: idempotent either way.
            if let Some(event) = self.append_unless_closed(thread_id, who, input).await? {
                self.announce(&who.principal_id, thread_id, &event, CoordinatorThreadStatus::Closed);
            }
        }
        self.first_page(thread_id, who).await
    }

    async fn send(
        &self,
        params: CoordinatorSendParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorSendResult> {
        let who = required(actor)?;
        let CoordinatorSendParams { thread_id, text } = params;
        if self.owned(&thread_id, who).await?.thread.status == CoordinatorThreadStatus::Closed {
            return Err(closed_error(&thread_id));
        }
        let input = CoordinatorEventInput::new(person(who), CoordinatorEventMessageUser { text });
        let event = self
            .append_unless_closed(&thread_id, who, input)
            .await?
            .ok_or_else(|| closed_error(&thread_id))?;
        self.announce(&who.principal_id, &thread_id, &event, CoordinatorThreadStatus::Open);
        // No agent behind the stub: the message is recorded and no turn starts.
        Ok(CoordinatorSendResult {
            thread_id,
            seq: event.seq,
            turn_id: None,
            as_of: self.now(),
        })
    }

    async fn cancel_turn(
        &self,
        params: CoordinatorCancelTurnParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorCancelTurnResult> {
        let who = required(actor)?;
        let CoordinatorCancelTurnParams { thread_id, turn_id } = params;
        let thread = self.owned(&thread_id, who).await?.thread;
        // Only the named turn, and only while it is the running one: a turn that ended, or another that
        // started since, is never touched. The stub starts no turn itself, but ends one its journal
        // holds as running (a journal written by an earlier service) the way the service will.
        if thread.running_turn.as_ref() == Some(&turn_id) {
            let finished = CoordinatorEventTurnFinished::new(turn_id.clone(), CoordinatorTurnEnd::Cancelled);
            let input = CoordinatorEventInput::new(CoordinatorOriginDaemon {}, finished);
            let event = self.journal.append(&thread_id, input).await?;
            self.announce(&who.principal_id, &thread_id, &event, CoordinatorThreadStatus::Open);
            return Ok(CoordinatorCancelTurnResult {
                thread_id,
                turn_id,
                cancelled: true,
                reason: None,
                turn_status: Some(CoordinatorTurnStatus::Cancelled),
                as_of: self.now(),
            });
        }
        let turn = thread.turns.get(&turn_id);
        Ok(CoordinatorCancelTurnResult {
            thread_id,
            cancelled: false,
            reason: Some(match turn {
                Some(_) => CoordinatorCancelRefusal::Ended,
                None => CoordinatorCancelRefusal::Unknown,
            }),
            turn_status: turn.map(|turn| turn.status),
            turn_id,
            as_of: self.now(),
        })
    }

    async fn stop(&self, actor: Option<&MutationActor>) -> Result<CoordinatorStopResult> {
        // Only the caller's own sessions, turns and mandates are ever stopped; the stub has none.
        required(actor)?;
        Ok(CoordinatorStopResult {
            sessions_closed: 0,
            turns_cancelled: 0,
            mandates_ended: 0,
            as_of: self.now(),
        })
    }

    async fn tools_list(
        &self,
        params: CoordinatorToolsListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorToolsListResult> {
        self.owned(&params.thread_id, required(actor)?).await?;
        Ok(CoordinatorToolsListResult {
            tools: Vec::new(),
            as_of: self.now(),
        })
    }

    async fn tools_call(
        &self,
        params: CoordinatorToolsCallParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorToolsCallResult> {
        let CoordinatorToolsCallParams { thread_id, turn_id, .. } = params;
        let thread = self.owned(&thread_id, required(actor)?).await?.thread;
        // Calls are made inside a running turn, and the stub runs none.
        if thread.running_turn.as_ref() != Some(&turn_id) {
            return Err(OrreryError::new(
                ErrorCode::CoordinatorInvalid,
                format!("turn {turn_id} is not the running turn"),
            )
            .with_details(json!({ "threadId": thread_id, "turnId": turn_id, "reason": "turn-not-running" })));
        }
        Err(OrreryError::new(
            ErrorCode::NotSupported,
            "this daemon's coordinator offers no tools yet",
        ))
    }

    async fn actions_list(
        &self,
        params: CoordinatorActionsListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorActionsListResult> {
        list_coordinator_actions(&*self.journal, required(actor)?, &params, self.now()).await
    }

    async fn actions_decide(
        &self,
        params: CoordinatorActionsDecideParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorActionsDecideResult> {
        let thread_id = match params {
            CoordinatorActionsDecideParams::Approve(params) => params.thread_id,
            CoordinatorActionsDecideParams::Deny(params) => params.thread_id,
        };
        self.owned(&thread_id, required(actor)?).await?;
        // No gateway behind the stub: nothing could make the call, so nothing is decided.
        Err(
            OrreryError::new(ErrorCode::NotSupported, "this daemon's coordinator makes no calls")
                .with_details(json!({ "threadId": thread_id, "reason": "not-executable" })),
        )
    }

    async fn mandates_list(
        &self,
        params: CoordinatorMandatesListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorMandatesListResult> {
        list_coordinator_mandates(&*self.journal, required(actor)?, &params, self.now()).await
    }

    async fn mandates_revoke(
        &self,
        params: CoordinatorMandatesRevokeParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorMandatesRevokeResult> {
        let who = required(actor)?;
        let announce = |event: &CoordinatorEvent| {
            self.announce(
                &who.principal_id,
                &params.thread_id,
                event,
                CoordinatorThreadStatus::Open,
            );
        };
        revoke_coordinator_mandate(&*self.journal, who, &params, &|| self.now(), &announce).await
    }

    async fn watches_cancel(
        &self,
        params: CoordinatorWatchesCancelParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorWatchesCancelResult> {
        let who = required(actor)?;
        let end = async |thread: &CoordinatorThread, watch: &CoordinatorWatch| {
            let ended = CoordinatorEventWatchEnded {
                watch_id: watch.id.clone(),
                reason: CoordinatorWatchEndReason::Cancelled,
            };
            let input = CoordinatorEventInput::new(person(who), ended);
            let written = self.journal.append_durable(&thread.id, input).await?;
            if written.fresh {
                self.announce(
                    &who.principal_id,
                    &thread.id,
                    &written.event,
                    CoordinatorThreadStatus::Open,
                );
            }
            Ok(written.fresh)
        };
        cancel_coordinator_watch(&*self.journal, who, &params, &|| self.now(), end).await
    }

    fn changes_for(&self, viewer: CoordinatorViewer) -> CoordinatorChangeSource {
        self.hub.source(viewer)
    }
}
