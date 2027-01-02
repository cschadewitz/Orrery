//! Generated from packages/protocol/src/coordinator.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::model_coordinator::{
    CoordinatorActionEffect, CoordinatorActionOutcome, CoordinatorActionStatus, CoordinatorFireWithheldReason,
    CoordinatorMandateScope, CoordinatorNotifyLink, CoordinatorToolOutcome, CoordinatorTurnCause,
    CoordinatorTurnStatus, CoordinatorWatchCondition, CoordinatorWatchEndReason,
};

pub const COORDINATOR_THREADS_LIST_METHOD: &str = "coordinator.threads.list";

pub const COORDINATOR_THREADS_GET_METHOD: &str = "coordinator.threads.get";

pub const COORDINATOR_THREADS_OPEN_METHOD: &str = "coordinator.threads.open";

pub const COORDINATOR_THREADS_CLOSE_METHOD: &str = "coordinator.threads.close";

pub const COORDINATOR_SEND_METHOD: &str = "coordinator.send";

pub const COORDINATOR_CANCEL_TURN_METHOD: &str = "coordinator.cancelTurn";

pub const COORDINATOR_STOP_METHOD: &str = "coordinator.stop";

pub const COORDINATOR_TOOLS_LIST_METHOD: &str = "coordinator.tools.list";

pub const COORDINATOR_TOOLS_CALL_METHOD: &str = "coordinator.tools.call";

pub const COORDINATOR_ACTIONS_LIST_METHOD: &str = "coordinator.actions.list";

pub const COORDINATOR_ACTIONS_DECIDE_METHOD: &str = "coordinator.actions.decide";

pub const COORDINATOR_MANDATES_LIST_METHOD: &str = "coordinator.mandates.list";

pub const COORDINATOR_MANDATES_REVOKE_METHOD: &str = "coordinator.mandates.revoke";

pub const COORDINATOR_WATCHES_CANCEL_METHOD: &str = "coordinator.watches.cancel";

/// What a read-only daemon still answers.
pub const COORDINATOR_READ_METHODS: &[&str] = &[
    "coordinator.threads.list",
    "coordinator.threads.get",
    "coordinator.tools.list",
    "coordinator.actions.list",
    "coordinator.mandates.list",
];

/// What writes a journal or acts: never on a `--read-only` daemon.
pub const COORDINATOR_WRITE_METHODS: &[&str] = &[
    "coordinator.threads.open",
    "coordinator.threads.close",
    "coordinator.send",
    "coordinator.cancelTurn",
    "coordinator.stop",
    "coordinator.tools.call",
    "coordinator.actions.decide",
    "coordinator.mandates.revoke",
    "coordinator.watches.cancel",
];

pub const COORDINATOR_METHODS: &[&str] = &[
    "coordinator.threads.list",
    "coordinator.threads.get",
    "coordinator.tools.list",
    "coordinator.actions.list",
    "coordinator.mandates.list",
    "coordinator.threads.open",
    "coordinator.threads.close",
    "coordinator.send",
    "coordinator.cancelTurn",
    "coordinator.stop",
    "coordinator.tools.call",
    "coordinator.actions.decide",
    "coordinator.mandates.revoke",
    "coordinator.watches.cancel",
];

pub const COORDINATOR_CHANGED: &str = "coordinator.changed";

pub const COORDINATOR_UPDATE: &str = "coordinator.update";

/// `details.reason` of the refusal for a thread the caller cannot see, or that does not exist.
pub const COORDINATOR_THREAD_NOT_FOUND: &str = "not-found";

/// The longest agent id or model name a daemon reports in a `CoordinatorHostView`.
pub const COORDINATOR_HOST_NAME_MAX: i64 = 200;

/// The most watches a thread view carries: every armed one first, then the latest ended ones.
pub const COORDINATOR_THREAD_WATCHES_MAX: i64 = 24;

/// The most fires a watch view carries: its latest; `fireCount` says how many there were.
pub const COORDINATOR_WATCH_FIRES_SHOWN: i64 = 10;

/// The most notifications a thread view carries: the latest, oldest first.
pub const COORDINATOR_THREAD_NOTIFICATIONS_MAX: i64 = 50;

pub const COORDINATOR_THREADS_LIST_MAX: i64 = 200;

/// The most items (messages, turns, tool calls and actions together) one page returns.
pub const COORDINATOR_THREAD_PAGE_MAX: i64 = 500;

pub const COORDINATOR_THREAD_PAGE_DEFAULT: i64 = 200;

/// The most bytes of items one page returns, as JSON. Larger than the largest single item (a
/// `COORDINATOR_MESSAGE_MAX` message, every character escaped), so a page always makes progress.
pub const COORDINATOR_THREAD_PAGE_BYTES: i64 = 524_288;

/// The most actions one `coordinator.actions.list` answers.
pub const COORDINATOR_ACTIONS_LIST_MAX: i64 = 200;

/// The most new templates one publish card shows (#1892): every argument row of a publish card is
/// drawn, so a starter bringing more is published in the workflow editor instead.
pub const COORDINATOR_PUBLISH_TEMPLATES_MAX: i64 = 16;

/// The key of a publish action's arguments that holds the daemon's review of the draft (#1892).
pub const COORDINATOR_REVIEWED_KEY: &str = "reviewed";

/// The key of a `propose_ui_view` action's arguments that holds the daemon's reading of the proposal (#1974, 2.164).
pub const COORDINATOR_PROPOSED_VIEW_KEY: &str = "proposed";

/// The most mandates one `coordinator.mandates.list` answers.
pub const COORDINATOR_MANDATES_LIST_MAX: i64 = 200;

orrery_schema::string_enum! {
    /// Where a mandate stands (2.88, #1894): `active` covers calls; `expired` and `exhausted` cover none
    /// (whether or not the daemon has recorded it yet); `revoked`, `stopped` and `thread-closed` were ended
    /// by the owner or the thread's close.
    pub enum CoordinatorMandateState {
        Active = "active",
        Expired = "expired",
        Exhausted = "exhausted",
        Revoked = "revoked",
        Stopped = "stopped",
        ThreadClosed = "thread-closed",
    }
}

/// A mandate as its owner reads it: what it covers, and what is left of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorMandateView {
    pub id: String,
    /// The `request_mandate` action it was granted on.
    pub action_id: String,
    /// The principal whose approval it is: the thread's owner.
    pub approver: String,
    /// The agent's words for the series. Agent text: shown inert.
    pub summary: String,
    pub scope: CoordinatorMandateScope,
    /// The runs its covered admissions started, which its run tools may also act on.
    pub started_runs: Vec<String>,
    pub max_actions: i64,
    /// Actions it decided so far.
    pub used: i64,
    /// Actions it may still decide: 0 once it is not `active`.
    pub remaining: i64,
    pub granted_at: String,
    pub expires_at: String,
    pub state: CoordinatorMandateState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    /// The actions it decided, in order.
    pub actions: Vec<String>,
}

impl CoordinatorMandateView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        action_id: String,
        approver: String,
        summary: String,
        scope: CoordinatorMandateScope,
        started_runs: Vec<String>,
        max_actions: i64,
        used: i64,
        remaining: i64,
        granted_at: String,
        expires_at: String,
        state: CoordinatorMandateState,
        actions: Vec<String>,
    ) -> Self {
        Self {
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
            ended_at: None,
            actions,
        }
    }
}

/// A thread as a list shows it: no messages, only counts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorThreadSummaryView {
    pub id: String,
    /// The principal that opened it; always the caller.
    pub owner: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub status: CoordinatorThreadSummaryViewStatus,
    pub opened_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
    /// Set once a purge removed the thread's content: only its id, owner and times are left.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purged_at: Option<String>,
    pub message_count: i64,
    /// The turn running now, if any: a thread runs one at a time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_turn: Option<String>,
    /// Actions proposed and waiting on a person.
    pub pending_actions: i64,
    /// The thread's mandates that still cover calls, with what is left of each (2.88, #1894): what the
    /// thread header shows. At most `COORDINATOR_MANDATES_ACTIVE_MAX`. Every mandate, ended ones too, is
    /// read through `coordinator.mandates.list`. Absent from a daemon before 2.88.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mandates: Option<Vec<CoordinatorMandateView>>,
    /// How many of the thread's watches are armed now (2.91, #1895). Absent when none is, and from a
    /// daemon before 2.91.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watching: Option<i64>,
    /// The thread's latest `notify_user` notification (2.91, #1895): its journal sequence number and
    /// when it came, so a client can tell a new one without reading every thread. The notification
    /// itself is on the thread view. Absent when there is none, and from a daemon before 2.91.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_notification: Option<CoordinatorThreadSummaryViewLastNotification>,
    /// The journal's last sequence number: what `coordinator.changed` and `afterSeq` count in.
    pub last_seq: i64,
}

impl CoordinatorThreadSummaryView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        owner: String,
        status: CoordinatorThreadSummaryViewStatus,
        opened_at: String,
        updated_at: String,
        message_count: i64,
        pending_actions: i64,
        last_seq: i64,
    ) -> Self {
        Self {
            id,
            owner,
            title: None,
            status,
            opened_at,
            updated_at,
            closed_at: None,
            purged_at: None,
            message_count,
            running_turn: None,
            pending_actions,
            mandates: None,
            watching: None,
            last_notification: None,
            last_seq,
        }
    }
}

/// The agent that answers in a thread, and its model (2.189, #2255). No `agentId`: the daemon has no
/// `coordinator.agent`, so nothing answers. No `model`: no session of the thread has reported one
/// since the daemon started. The agent is the one the configuration names now; the model is what the
/// thread's session last reported, never the configured one repeated.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorHostView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorMessageView {
    pub seq: i64,
    pub at: String,
    pub role: CoordinatorMessageViewRole,
    /// As written. Agent text is data, never markup or instructions: a client renders it inert.
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

impl CoordinatorMessageView {
    /// The fields without a default. The others have theirs.
    pub fn new(seq: i64, at: String, role: CoordinatorMessageViewRole, text: String) -> Self {
        Self {
            seq,
            at,
            role,
            text,
            turn_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorTurnView {
    pub id: String,
    pub changed_seq: i64,
    pub cause: CoordinatorTurnCause,
    pub status: CoordinatorTurnStatus,
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl CoordinatorTurnView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        changed_seq: i64,
        cause: CoordinatorTurnCause,
        status: CoordinatorTurnStatus,
        started_at: String,
    ) -> Self {
        Self {
            id,
            changed_seq,
            cause,
            status,
            started_at,
            ended_at: None,
            code: None,
        }
    }
}

/// A tool call as the journal keeps it: a digest and the identifiers it named, never the body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorToolCallView {
    pub id: String,
    pub changed_seq: i64,
    pub turn_id: String,
    pub tool: String,
    pub args_digest: String,
    pub refs: Vec<String>,
    pub called_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<CoordinatorToolCallViewResult>,
}

impl CoordinatorToolCallView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        changed_seq: i64,
        turn_id: String,
        tool: String,
        args_digest: String,
        refs: Vec<String>,
        called_at: String,
    ) -> Self {
        Self {
            id,
            changed_seq,
            turn_id,
            tool,
            args_digest,
            refs,
            called_at,
            result: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorActionView {
    pub id: String,
    pub changed_seq: i64,
    pub call_id: String,
    pub tool: String,
    /// 2.88 (#1894): `mandate` for a `request_mandate` action, whose card asks for a mandate (its
    /// arguments are the series, the most actions and the expiry asked for); absent for any other call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<CoordinatorActionViewKind>,
    pub effect: CoordinatorActionEffect,
    pub args_digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon: Option<String>,
    /// The decision deadline.
    pub expires_at: String,
    pub status: CoordinatorActionStatus,
    pub proposed_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
    /// The execution deadline an approval set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execute_by: Option<String>,
    /// When an approval nobody acted on lapsed at `executeBy`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lapsed_at: Option<String>,
    /// When the approved call was started (journaled before it was made).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// The idempotency key the call was made under, derived from the action id (2.85).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// Who decided it: for an action a mandate decided, that mandate's approver.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    /// The mandate that decided it, without a card (2.88, #1894).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mandate_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<CoordinatorActionOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// `false`: the approved call was refused before dispatch, so no effect was attempted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempted: Option<bool>,
}

impl CoordinatorActionView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        changed_seq: i64,
        call_id: String,
        tool: String,
        effect: CoordinatorActionEffect,
        args_digest: String,
        expires_at: String,
        status: CoordinatorActionStatus,
        proposed_at: String,
    ) -> Self {
        Self {
            id,
            changed_seq,
            call_id,
            tool,
            kind: None,
            effect,
            args_digest,
            daemon: None,
            expires_at,
            status,
            proposed_at,
            decided_at: None,
            execute_by: None,
            lapsed_at: None,
            started_at: None,
            idempotency_key: None,
            decided_by: None,
            mandate_id: None,
            note: None,
            executed_at: None,
            outcome: None,
            receipt: None,
            code: None,
            attempted: None,
        }
    }
}

orrery_schema::string_enum! {
    /// Where a watch stands (2.91, #1895), in one word a screen can say: `armed` (it may still fire),
    /// `fired` (it ended on its own after firing: its run finished, or it fired its most times),
    /// `withheld` (it ended because its owner's credential no longer held or could no longer read the
    /// run, or, on a linked daemon (#1900), the link it was set through no longer held or its app relay
    /// ended, so what it found was kept from the agent), `expired` (its time passed, whether or not the
    /// daemon has recorded that yet), `cancelled` (turned off by the agent, cancelled by its owner, ended
    /// by `coordinator.stop` or the thread's close) or `ended` (its run finished without meeting its
    /// conditions, or its linked daemon could not be reached for long enough: `unreachable`, never that
    /// the run finished). `endReason` says exactly which.
    pub enum CoordinatorWatchState {
        Armed = "armed",
        Fired = "fired",
        Withheld = "withheld",
        Expired = "expired",
        Cancelled = "cancelled",
        Ended = "ended",
    }
}

orrery_schema::string_enum! {
    /// Where a fire stands: `waiting` for a turn of the coordinator to be told of it, `told` (a turn
    /// answered it), `withheld` (kept from every prompt: `withheld` says why) or `dropped` (its watch
    /// ended in a way that wakes no turn before one was told: fail closed; or every turn started for it
    /// failed, and it gets no other, #2676).
    pub enum CoordinatorFireState {
        Waiting = "waiting",
        Told = "told",
        Withheld = "withheld",
        Dropped = "dropped",
    }
}

/// One fire: the daemon's classification of one run-log event, never the log's text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorWatchFireView {
    /// Never drawn: a client names fires by their run, condition and time.
    pub id: String,
    pub at: String,
    pub condition: CoordinatorWatchCondition,
    /// The run-log event type (`run.completed`, `step.started`, …).
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    /// One word: the run's outcome, or the kind of input it asks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub state: CoordinatorFireState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withheld: Option<CoordinatorFireWithheldReason>,
}

impl CoordinatorWatchFireView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        at: String,
        condition: CoordinatorWatchCondition,
        event: String,
        state: CoordinatorFireState,
    ) -> Self {
        Self {
            id,
            at,
            condition,
            event,
            step_run_id: None,
            detail: None,
            state,
            withheld: None,
        }
    }
}

/// A watch as its owner reads it (2.91, #1895): what run, until what, where it stands and when. The
/// credential it was set under and its run-log cursor stay in the journal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorWatchView {
    /// Never drawn: what `coordinator.watches.cancel` names. A screen shows a watch by its run.
    pub id: String,
    pub run_id: String,
    pub until: Vec<CoordinatorWatchCondition>,
    pub set_at: String,
    pub expires_at: String,
    pub state: CoordinatorWatchState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    /// Why it ended; `thread-closed` when the thread's close ended it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<CoordinatorWatchViewEndReason>,
    pub max_fires: i64,
    /// Every fire it had, of which `fires` carries the latest.
    pub fire_count: i64,
    /// At most `COORDINATOR_WATCH_FIRES_SHOWN`, oldest first.
    pub fires: Vec<CoordinatorWatchFireView>,
    /// A watch on a linked daemon (#1900): that daemon's id as the thread names it (a row of
    /// `coordinator.daemons.list`). Its `runId` is a run there, not on this daemon. Absent for a run of
    /// this daemon, and from a daemon without linked watches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon: Option<String>,
    /// A watch on a linked daemon (#1900) whose polls last found it unreachable: since when, and when it
    /// was last heard (absent: not since this daemon started or the link changed). Absent while it
    /// answers. Never that the run finished: nothing is known of the run since it was last heard.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<CoordinatorWatchViewLink>,
}

impl CoordinatorWatchView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        run_id: String,
        until: Vec<CoordinatorWatchCondition>,
        set_at: String,
        expires_at: String,
        state: CoordinatorWatchState,
        max_fires: i64,
        fire_count: i64,
        fires: Vec<CoordinatorWatchFireView>,
    ) -> Self {
        Self {
            id,
            run_id,
            until,
            set_at,
            expires_at,
            state,
            ended_at: None,
            end_reason: None,
            max_fires,
            fire_count,
            fires,
            daemon: None,
            link: None,
        }
    }
}

/// A `notify_user` notification (2.91, #1895), for the thread's owner alone. `title` and `body` are
/// the agent's words: data, shown inert, never markup or instructions, and never an approval or a
/// choice. `link` names a run, a step or a workflow by id only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorNotificationView {
    /// The journal sequence number it was written at: a notification's identity in its thread.
    pub seq: i64,
    pub at: String,
    /// The turn whose `notify_user` call sent it.
    pub turn_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<CoordinatorNotifyLink>,
}

impl CoordinatorNotificationView {
    /// The fields without a default. The others have theirs.
    pub fn new(seq: i64, at: String, turn_id: String, title: String) -> Self {
        Self {
            seq,
            at,
            turn_id,
            title,
            body: None,
            link: None,
        }
    }
}

/// A thread: the summary, and one page of what changed after the read's cursor (see "Paging a
/// thread"), each collection in `changedSeq` order. Not the whole thread unless the page is
/// `complete` and the read started from the beginning.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorThreadView {
    pub id: String,
    /// The principal that opened it; always the caller.
    pub owner: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub status: CoordinatorThreadSummaryViewStatus,
    pub opened_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
    /// Set once a purge removed the thread's content: only its id, owner and times are left.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purged_at: Option<String>,
    pub message_count: i64,
    /// The turn running now, if any: a thread runs one at a time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_turn: Option<String>,
    /// Actions proposed and waiting on a person.
    pub pending_actions: i64,
    /// The thread's mandates that still cover calls, with what is left of each (2.88, #1894): what the
    /// thread header shows. At most `COORDINATOR_MANDATES_ACTIVE_MAX`. Every mandate, ended ones too, is
    /// read through `coordinator.mandates.list`. Absent from a daemon before 2.88.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mandates: Option<Vec<CoordinatorMandateView>>,
    /// How many of the thread's watches are armed now (2.91, #1895). Absent when none is, and from a
    /// daemon before 2.91.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watching: Option<i64>,
    /// The thread's latest `notify_user` notification (2.91, #1895): its journal sequence number and
    /// when it came, so a client can tell a new one without reading every thread. The notification
    /// itself is on the thread view. Absent when there is none, and from a daemon before 2.91.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_notification: Option<CoordinatorThreadSummaryViewLastNotification>,
    /// The journal's last sequence number: what `coordinator.changed` and `afterSeq` count in.
    pub last_seq: i64,
    pub messages: Vec<CoordinatorMessageView>,
    pub turns: Vec<CoordinatorTurnView>,
    pub tool_calls: Vec<CoordinatorToolCallView>,
    pub actions: Vec<CoordinatorActionView>,
    /// The thread's watches (2.91, #1895), whole on every page, not paged: every armed one, then the
    /// most recently ended, at most `COORDINATOR_THREAD_WATCHES_MAX`, armed first and then by when each
    /// was set, newest first. Absent when the thread has none, and from a daemon before 2.91.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watches: Option<Vec<CoordinatorWatchView>>,
    /// The thread's latest `notify_user` notifications (2.91, #1895), whole on every page, oldest
    /// first, at most `COORDINATOR_THREAD_NOTIFICATIONS_MAX`. Absent when there is none, and from a
    /// daemon before 2.91.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notifications: Option<Vec<CoordinatorNotificationView>>,
    /// What answers in this thread now (2.189, #2255), whole on every page. Absent on a closed thread,
    /// and from a daemon before 2.189, which says nothing about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<CoordinatorHostView>,
}

impl CoordinatorThreadView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        owner: String,
        status: CoordinatorThreadSummaryViewStatus,
        opened_at: String,
        updated_at: String,
        message_count: i64,
        pending_actions: i64,
        last_seq: i64,
        messages: Vec<CoordinatorMessageView>,
        turns: Vec<CoordinatorTurnView>,
        tool_calls: Vec<CoordinatorToolCallView>,
        actions: Vec<CoordinatorActionView>,
    ) -> Self {
        Self {
            id,
            owner,
            title: None,
            status,
            opened_at,
            updated_at,
            closed_at: None,
            purged_at: None,
            message_count,
            running_turn: None,
            pending_actions,
            mandates: None,
            watching: None,
            last_notification: None,
            last_seq,
            messages,
            turns,
            tool_calls,
            actions,
            watches: None,
            notifications: None,
            host: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorThreadsListParams {
    /// Only threads in this state. Absent: both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<CoordinatorThreadsListParamsStatus>,
    /// The most threads to return, most recently updated first.
    pub limit: i64,
    /// Continue after a page's `nextCursor`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

impl Default for CoordinatorThreadsListParams {
    fn default() -> Self {
        Self {
            status: None,
            limit: 50,
            cursor: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorThreadsListResult {
    pub threads: Vec<CoordinatorThreadSummaryView>,
    /// How many of the caller's threads matched, wherever the page started.
    pub total: i64,
    /// Present when more matched after this page: pass it back as `cursor`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// The agent a new thread here would have (2.189, #2255), without a model. Absent before 2.189.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<CoordinatorHostView>,
    pub as_of: String,
}

impl CoordinatorThreadsListResult {
    /// The fields without a default. The others have theirs.
    pub fn new(threads: Vec<CoordinatorThreadSummaryView>, total: i64, as_of: String) -> Self {
        Self {
            threads,
            total,
            next_cursor: None,
            host: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorThreadsGetParams {
    pub thread_id: String,
    /// Start after this journal sequence number: what changed since a client last heard `seq`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<i64>,
    /// Continue from a page's `nextCursor`. Not with `afterSeq`. Neither: from the beginning.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// The most items the page returns, across all four collections.
    pub limit: i64,
}

impl CoordinatorThreadsGetParams {
    /// The fields without a default. The others have theirs.
    pub fn new(thread_id: String) -> Self {
        Self {
            thread_id,
            after_seq: None,
            cursor: None,
            limit: 200,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorThreadResult {
    pub thread: CoordinatorThreadView,
    /// Pass back as `cursor` to read on. On a complete page, the place to follow the thread from.
    pub next_cursor: String,
    /// True when this page reached `thread.lastSeq`: nothing changed after `nextCursor` as of `asOf`.
    pub complete: bool,
    pub as_of: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorThreadsOpenParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorThreadsCloseParams {
    pub thread_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl CoordinatorThreadsCloseParams {
    /// The fields without a default. The others have theirs.
    pub fn new(thread_id: String) -> Self {
        Self {
            thread_id,
            reason: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorSendParams {
    pub thread_id: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorSendResult {
    pub thread_id: String,
    /// The journal sequence number the message was written at.
    pub seq: i64,
    /// The turn the message started. Absent when none started: the daemon has no coordinator agent to
    /// answer yet, and the message is recorded for when it has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub as_of: String,
}

impl CoordinatorSendResult {
    /// The fields without a default. The others have theirs.
    pub fn new(thread_id: String, seq: i64, as_of: String) -> Self {
        Self {
            thread_id,
            seq,
            turn_id: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorCancelTurnParams {
    pub thread_id: String,
    /// The turn to cancel (a `coordinator.send` answer's `turnId`). No other turn is ever touched.
    pub turn_id: String,
}

orrery_schema::string_enum! {
    /// Why a cancel cancelled nothing: the named turn already `ended` (another may be running now), or
    /// the thread has no such turn (`unknown`).
    pub enum CoordinatorCancelRefusal {
        Ended = "ended",
        Unknown = "unknown",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorCancelTurnResult {
    pub thread_id: String,
    /// The turn the caller named.
    pub turn_id: String,
    /// True only when that turn was running and is now ended as cancelled.
    pub cancelled: bool,
    /// When `cancelled` is false: why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<CoordinatorCancelRefusal>,
    /// The named turn's status after the call, when the thread has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_status: Option<CoordinatorTurnStatus>,
    pub as_of: String,
}

impl CoordinatorCancelTurnResult {
    /// The fields without a default. The others have theirs.
    pub fn new(thread_id: String, turn_id: String, cancelled: bool, as_of: String) -> Self {
        Self {
            thread_id,
            turn_id,
            cancelled,
            reason: None,
            turn_status: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorStopParams {}

/// Counts of the caller's own work only: another principal's is neither stopped nor counted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorStopResult {
    /// Live agent sessions of the caller's threads closed.
    pub sessions_closed: i64,
    /// The caller's running turns ended as cancelled.
    pub turns_cancelled: i64,
    /// Mandates the caller granted, ended.
    pub mandates_ended: i64,
    pub as_of: String,
}

orrery_schema::string_enum! {
    /// The side-effect class of a tool: `read` runs freely; the rest wait on the action gate.
    pub enum CoordinatorToolEffect {
        Read = "read",
        Message = "message",
        Mutate = "mutate",
        Run = "run",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorToolView {
    pub name: String,
    pub description: String,
    pub effect: CoordinatorToolEffect,
    /// The tool's argument schema, as JSON Schema.
    pub input_schema: IndexMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorToolsListParams {
    pub thread_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorToolsListResult {
    pub tools: Vec<CoordinatorToolView>,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorToolsCallParams {
    pub thread_id: String,
    /// The turn to cancel (a `coordinator.send` answer's `turnId`). No other turn is ever touched.
    pub turn_id: String,
    /// The caller's id for this call: a call is answered once, and a repeat is refused.
    pub call_id: String,
    pub tool: String,
    pub arguments: IndexMap<String, Value>,
}

impl CoordinatorToolsCallParams {
    /// The fields without a default. The others have theirs.
    pub fn new(thread_id: String, turn_id: String, call_id: String, tool: String) -> Self {
        Self {
            thread_id,
            turn_id,
            call_id,
            tool,
            arguments: IndexMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorToolsCallResult {
    pub call_id: String,
    pub outcome: CoordinatorToolOutcome,
    /// The tool's answer, for `ok`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_schema::types::present"
    )]
    pub result: Option<Value>,
    /// For `waiting`: the action a person decides; for a call a mandate covered, its action.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    /// The mandate that decided the call and had it made at once (2.88, #1894).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mandate_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub as_of: String,
}

impl CoordinatorToolsCallResult {
    /// The fields without a default. The others have theirs.
    pub fn new(call_id: String, outcome: CoordinatorToolOutcome, as_of: String) -> Self {
        Self {
            call_id,
            outcome,
            result: None,
            action_id: None,
            mandate_id: None,
            code: None,
            message: None,
            as_of,
        }
    }
}

/// An action as the person deciding it reads it (2.85, #1885): the thread view's action, the thread
/// it belongs to, and the exact arguments the agent asked for, which an approval binds by
/// `argsDigest`. Arguments are data written by the agent: a client shows them inert.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorActionDetailView {
    pub id: String,
    pub changed_seq: i64,
    pub call_id: String,
    pub tool: String,
    /// 2.88 (#1894): `mandate` for a `request_mandate` action, whose card asks for a mandate (its
    /// arguments are the series, the most actions and the expiry asked for); absent for any other call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<CoordinatorActionViewKind>,
    pub effect: CoordinatorActionEffect,
    pub args_digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon: Option<String>,
    /// The decision deadline.
    pub expires_at: String,
    pub status: CoordinatorActionStatus,
    pub proposed_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
    /// The execution deadline an approval set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execute_by: Option<String>,
    /// When an approval nobody acted on lapsed at `executeBy`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lapsed_at: Option<String>,
    /// When the approved call was started (journaled before it was made).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// The idempotency key the call was made under, derived from the action id (2.85).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// Who decided it: for an action a mandate decided, that mandate's approver.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    /// The mandate that decided it, without a card (2.88, #1894).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mandate_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<CoordinatorActionOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// `false`: the approved call was refused before dispatch, so no effect was attempted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempted: Option<bool>,
    pub thread_id: String,
    /// The arguments `argsDigest` hashes. Absent for an action proposed without them, which cannot run.
    /// An answer's (`respond_to_approval`, `revise_input`) also hold, under `pending`, the input it
    /// answers as the daemon read it: the question, options or form, live turn or revision boundary,
    /// its Attention link (`orrery://gate/\<inputId>`), the agent's answer as `suggested`, and a
    /// fingerprint the call is checked against (#1889). Not part of the call the daemon makes.
    /// A publish's (`publish_workflow_draft`) hold, under `reviewed`, the review the daemon made of
    /// the draft when the action was proposed (`CoordinatorReviewedPublishSchema`, #1892): the diff
    /// the card shows and the approval binds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<IndexMap<String, Value>>,
}

impl CoordinatorActionDetailView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        changed_seq: i64,
        call_id: String,
        tool: String,
        effect: CoordinatorActionEffect,
        args_digest: String,
        expires_at: String,
        status: CoordinatorActionStatus,
        proposed_at: String,
        thread_id: String,
    ) -> Self {
        Self {
            id,
            changed_seq,
            call_id,
            tool,
            kind: None,
            effect,
            args_digest,
            daemon: None,
            expires_at,
            status,
            proposed_at,
            decided_at: None,
            execute_by: None,
            lapsed_at: None,
            started_at: None,
            idempotency_key: None,
            decided_by: None,
            mandate_id: None,
            note: None,
            executed_at: None,
            outcome: None,
            receipt: None,
            code: None,
            attempted: None,
            thread_id,
            args: None,
        }
    }
}

/// The review a `publish_workflow_draft` action stores beside the agent's arguments (#1892): the
/// daemon's own review of the person's draft at the revision and token the agent named, read as the
/// person when the action was proposed. The card draws the diff from `baseText` to `text` (exactly
/// the bytes publish writes); the approval binds all of it by `argsDigest`; the call is refused
/// unless publish, inside the draft's lock, finds this same draft (`draftCreatedAt`) with this same
/// review (`reviewToken`, which binds the revision, the workflow file, the written bytes, the
/// templates and the layout) and the same write set (`writes`). Data the daemon read, never the
/// agent's words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorReviewedPublish {
    pub workflow_id: String,
    pub revision: i64,
    /// Which draft it is: the person's draft made at this time (a discarded and re-made one differs).
    pub draft_created_at: String,
    pub base_version: String,
    pub next_version: String,
    /// The published file now; empty for a workflow publish will create.
    pub base_text: String,
    /// Exactly the bytes publish will write.
    pub text: String,
    pub review_token: String,
    /// Every other file publish writes, which the card shows too and the approval binds: where the
    /// workflow file is, a starter's new templates with exactly their bytes, and the layout sidecar as
    /// it is now (`null`: none) and as publish writes it. Publish is refused unless, at its effect
    /// boundary, it would write exactly these. A draft with more new templates than a card draws is
    /// published in the workflow editor instead.
    pub writes: CoordinatorReviewedPublishWrites,
}

/// What a `propose_ui_view` action proposes, as the daemon read it from the agent's arguments when
/// the action was proposed (#1974, protocol 2.164; flags `coordinator` and `agent-ui`): the card a
/// person decides draws this, never the spec's raw rows. Stored beside the agent's arguments under
/// `COORDINATOR_PROPOSED_VIEW_KEY`, so the approval's `argsDigest` binds it with the spec it was
/// read from. Data the daemon derived, never the agent's words about the view.
///
/// - `kind`: `new` (a draft view) or `revision` (a new revision of `viewId`, written only at
/// `expectedRevision`).
/// - `title`: the spec's title, exactly; untrusted text the agent wrote.
/// - `sources`: every data source the spec binds, once each, in the order first bound, with the
/// permission its read needs. The view reads them as the person looking at it, never as the agent.
/// - `notes`: how many `note` components carry the agent's own prose. `components`: every node.
/// - `addresses`: how many open comments the revision says it addresses.
/// - `specBytes`: the spec as canonical JSON, in UTF-8 bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorProposedView {
    pub kind: CoordinatorProposedViewKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<i64>,
    pub title: String,
    pub sources: Vec<CoordinatorProposedViewSources>,
    pub notes: i64,
    pub components: i64,
    pub addresses: i64,
    pub spec_bytes: i64,
}

impl CoordinatorProposedView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        kind: CoordinatorProposedViewKind,
        title: String,
        sources: Vec<CoordinatorProposedViewSources>,
        notes: i64,
        components: i64,
        addresses: i64,
        spec_bytes: i64,
    ) -> Self {
        Self {
            kind,
            view_id: None,
            expected_revision: None,
            title,
            sources,
            notes,
            components,
            addresses,
            spec_bytes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorActionsListParams {
    /// One of the caller's threads. Absent: every thread the caller owns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    /// Only actions in these states. Absent: every state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<CoordinatorActionStatus>>,
    pub limit: i64,
}

impl Default for CoordinatorActionsListParams {
    fn default() -> Self {
        Self {
            thread_id: None,
            status: None,
            limit: 50,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorActionsListResult {
    /// Most recently proposed first.
    pub actions: Vec<CoordinatorActionDetailView>,
    /// How many matched, past `limit` too.
    pub total: i64,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorActionsDecideParams {
    Approve(CoordinatorActionsDecideParamsApprove),
    Deny(CoordinatorActionsDecideParamsDeny),
}

impl<'de> Deserialize<'de> for CoordinatorActionsDecideParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("decision").and_then(Value::as_str) {
            Some("approve") => types::read(value).map(Self::Approve),
            Some("deny") => types::read(value).map(Self::Deny),
            _ => Err(types::unknown_tag("CoordinatorActionsDecideParams", "decision", &value)),
        }
    }
}

impl CoordinatorActionsDecideParams {
    pub fn decision(&self) -> &'static str {
        match self {
            Self::Approve(_) => "approve",
            Self::Deny(_) => "deny",
        }
    }

    pub fn thread_id(&self) -> &str {
        match self {
            Self::Approve(inner) => &inner.thread_id,
            Self::Deny(inner) => &inner.thread_id,
        }
    }

    pub fn action_id(&self) -> &str {
        match self {
            Self::Approve(inner) => &inner.action_id,
            Self::Deny(inner) => &inner.action_id,
        }
    }

    pub fn note(&self) -> Option<&str> {
        match self {
            Self::Approve(inner) => inner.note.as_deref(),
            Self::Deny(inner) => inner.note.as_deref(),
        }
    }
}

impl From<CoordinatorActionsDecideParamsApprove> for CoordinatorActionsDecideParams {
    fn from(value: CoordinatorActionsDecideParamsApprove) -> Self {
        Self::Approve(value)
    }
}

impl From<CoordinatorActionsDecideParamsDeny> for CoordinatorActionsDecideParams {
    fn from(value: CoordinatorActionsDecideParamsDeny) -> Self {
        Self::Deny(value)
    }
}

orrery_schema::string_enum! {
    /// `details.reason` of a refused decision: the action is no longer `proposed` (`not-pending`), its
    /// decision deadline passed (`expired`, now recorded so), the approval named another digest
    /// (`args-changed`), or the action cannot run (`not-executable`: proposed without its arguments, or
    /// an answer to a permission ask). `narrow` on anything but a mandate request, or wider than the
    /// request or the configured limits, is `not-narrower` (2.88). A caller without the underlying
    /// method's permission is refused `AUTH_FORBIDDEN` and nothing is recorded.
    pub enum CoordinatorDecideRefusal {
        NotPending = "not-pending",
        Expired = "expired",
        ArgsChanged = "args-changed",
        NotExecutable = "not-executable",
        NotNarrower = "not-narrower",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorActionsDecideResult {
    /// The action after the decision, and after its call when it was approved and made.
    pub action: CoordinatorActionDetailView,
    pub as_of: String,
}

/// A mandate with the thread it belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorMandateDetailView {
    pub id: String,
    /// The `request_mandate` action it was granted on.
    pub action_id: String,
    /// The principal whose approval it is: the thread's owner.
    pub approver: String,
    /// The agent's words for the series. Agent text: shown inert.
    pub summary: String,
    pub scope: CoordinatorMandateScope,
    /// The runs its covered admissions started, which its run tools may also act on.
    pub started_runs: Vec<String>,
    pub max_actions: i64,
    /// Actions it decided so far.
    pub used: i64,
    /// Actions it may still decide: 0 once it is not `active`.
    pub remaining: i64,
    pub granted_at: String,
    pub expires_at: String,
    pub state: CoordinatorMandateState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    /// The actions it decided, in order.
    pub actions: Vec<String>,
    pub thread_id: String,
}

impl CoordinatorMandateDetailView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        action_id: String,
        approver: String,
        summary: String,
        scope: CoordinatorMandateScope,
        started_runs: Vec<String>,
        max_actions: i64,
        used: i64,
        remaining: i64,
        granted_at: String,
        expires_at: String,
        state: CoordinatorMandateState,
        actions: Vec<String>,
        thread_id: String,
    ) -> Self {
        Self {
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
            ended_at: None,
            actions,
            thread_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorMandatesListParams {
    /// One of the caller's threads. Absent: every thread the caller owns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    /// Only mandates in these states. Absent: every state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<Vec<CoordinatorMandateState>>,
    pub limit: i64,
}

impl Default for CoordinatorMandatesListParams {
    fn default() -> Self {
        Self {
            thread_id: None,
            state: None,
            limit: 50,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorMandatesListResult {
    /// Most recently granted first.
    pub mandates: Vec<CoordinatorMandateDetailView>,
    pub total: i64,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorMandatesRevokeParams {
    pub thread_id: String,
    pub mandate_id: String,
}

/// The mandate after the call. `revoked` is true only when this call ended it; revoking one that
/// already ended (or stopped covering by itself) answers it as it is. An unknown mandate is
/// `COORDINATOR_INVALID` with `details.reason: "not-found"`, as another principal's thread is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorMandatesRevokeResult {
    pub mandate: CoordinatorMandateDetailView,
    pub revoked: bool,
    pub as_of: String,
}

/// `coordinator.watches.cancel` (2.91, #1895): the thread's owner ends one of the thread's watches.
/// A person's call, under `coordinator.use`; the agent has no such tool (it turns its own watch off
/// with `watch_run`). Absent on `--read-only`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorWatchesCancelParams {
    pub thread_id: String,
    pub watch_id: String,
}

/// The watch after the call. `cancelled` is true only when this call ended it (durably, before the
/// answer); cancelling one that already ended answers it as it is, so a cancel is idempotent. Fires
/// it found that no turn was told of are dropped with it. An unknown watch is `COORDINATOR_INVALID`
/// with `details.reason: "not-found"`, as another principal's thread is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorWatchesCancelResult {
    pub watch: CoordinatorWatchView,
    pub cancelled: bool,
    pub as_of: String,
}

/// `coordinator.changed` - a thread's journal moved (#1880, protocol 2.83; incubating flag
/// `coordinator`). Store-wide subscriptions only, sent only to a subscriber holding
/// `coordinator.use`, and only about that subscriber's own threads. A client re-reads
/// `coordinator.threads.get` (with `afterSeq`) or the list. Like `memory.changed` it hears this
/// process's writes. An older client (2.77 or earlier) drops it as a method it does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorChangedParams {
    pub subscription_id: String,
    pub thread_id: String,
    /// The journal sequence number of the event behind this frame. Not a run cursor.
    pub seq: i64,
    pub status: CoordinatorChangedParamsStatus,
    pub at: String,
}

/// One piece of a running turn's output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorUpdateItem {
    Text(CoordinatorUpdateItemText),
    Tool(CoordinatorUpdateItemTool),
}

impl<'de> Deserialize<'de> for CoordinatorUpdateItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("text") => types::read(value).map(Self::Text),
            Some("tool") => types::read(value).map(Self::Tool),
            _ => Err(types::unknown_tag("CoordinatorUpdateItem", "kind", &value)),
        }
    }
}

impl CoordinatorUpdateItem {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Tool(_) => "tool",
        }
    }
}

impl From<CoordinatorUpdateItemText> for CoordinatorUpdateItem {
    fn from(value: CoordinatorUpdateItemText) -> Self {
        Self::Text(value)
    }
}

impl From<CoordinatorUpdateItemTool> for CoordinatorUpdateItem {
    fn from(value: CoordinatorUpdateItemTool) -> Self {
        Self::Tool(value)
    }
}

/// `coordinator.update` - a running turn's output (#1880, protocol 2.83; incubating flag
/// `coordinator`), coalesced like `agent.update`: one frame per turn per interval, many items
/// inside. To the thread's owner only, as `coordinator.changed`. Nothing is replayed: what a turn
/// said is in the journal (`coordinator.threads.get`) once it is said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorUpdateParams {
    pub subscription_id: String,
    pub thread_id: String,
    pub turn_id: String,
    /// Oldest first. Never empty.
    pub updates: Vec<CoordinatorUpdateItem>,
    pub at: String,
}

orrery_schema::string_enum! {
    pub enum CoordinatorThreadSummaryViewStatus {
        Open = "open",
        Closed = "closed",
    }
}

/// The thread's latest `notify_user` notification (2.91, #1895): its journal sequence number and
/// when it came, so a client can tell a new one without reading every thread. The notification
/// itself is on the thread view. Absent when there is none, and from a daemon before 2.91.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorThreadSummaryViewLastNotification {
    pub seq: i64,
    pub at: String,
}

orrery_schema::string_enum! {
    pub enum CoordinatorMessageViewRole {
        User = "user",
        Agent = "agent",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorToolCallViewResult {
    pub outcome: CoordinatorToolOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_digest: Option<String>,
    pub refs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub at: String,
}

impl CoordinatorToolCallViewResult {
    /// The fields without a default. The others have theirs.
    pub fn new(outcome: CoordinatorToolOutcome, refs: Vec<String>, at: String) -> Self {
        Self {
            outcome,
            result_digest: None,
            refs,
            code: None,
            at,
        }
    }
}

orrery_schema::string_enum! {
    /// 2.88 (#1894): `mandate` for a `request_mandate` action, whose card asks for a mandate (its
    /// arguments are the series, the most actions and the expiry asked for); absent for any other call.
    pub enum CoordinatorActionViewKind {
        Mandate = "mandate",
    }
}

orrery_schema::string_enum! {
    /// Why it ended; `thread-closed` when the thread's close ended it.
    pub enum CoordinatorWatchViewEndReason {
        Off = "off",
        RunFinished = "run-finished",
        Expired = "expired",
        Exhausted = "exhausted",
        Authority = "authority",
        Unreadable = "unreadable",
        Stopped = "stopped",
        Unreachable = "unreachable",
        LinkChanged = "link-changed",
        RelayEnded = "relay-ended",
        Cancelled = "cancelled",
        ThreadClosed = "thread-closed",
    }
}

impl From<CoordinatorWatchEndReason> for CoordinatorWatchViewEndReason {
    fn from(value: CoordinatorWatchEndReason) -> Self {
        match value {
            CoordinatorWatchEndReason::Off => Self::Off,
            CoordinatorWatchEndReason::RunFinished => Self::RunFinished,
            CoordinatorWatchEndReason::Expired => Self::Expired,
            CoordinatorWatchEndReason::Exhausted => Self::Exhausted,
            CoordinatorWatchEndReason::Authority => Self::Authority,
            CoordinatorWatchEndReason::Unreadable => Self::Unreadable,
            CoordinatorWatchEndReason::Stopped => Self::Stopped,
            CoordinatorWatchEndReason::Unreachable => Self::Unreachable,
            CoordinatorWatchEndReason::LinkChanged => Self::LinkChanged,
            CoordinatorWatchEndReason::RelayEnded => Self::RelayEnded,
            CoordinatorWatchEndReason::Cancelled => Self::Cancelled,
        }
    }
}

/// A watch on a linked daemon (#1900) whose polls last found it unreachable: since when, and when it
/// was last heard (absent: not since this daemon started or the link changed). Absent while it
/// answers. Never that the run finished: nothing is known of the run since it was last heard.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorWatchViewLink {
    pub since: String,
    pub last_heard_at: Option<String>,
}

impl Serialize for CoordinatorWatchViewLink {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unreachable")?;
        map.serialize_entry("since", &self.since)?;
        if let Some(value) = &self.last_heard_at {
            map.serialize_entry("lastHeardAt", value)?;
        }
        map.end()
    }
}

impl CoordinatorWatchViewLink {
    pub const STATE: &'static str = "unreachable";
}

impl CoordinatorWatchViewLink {
    /// The fields without a default. The others have theirs.
    pub fn new(since: String) -> Self {
        Self {
            since,
            last_heard_at: None,
        }
    }
}

/// A list position: the `updatedAt` of the last thread a page returned, as an instant in UTC, and
/// its id. Threads are ordered by that instant, never by the text of `updatedAt` (which may carry
/// any offset), then by id, and a cursor continues in exactly that order. A thread updated while a
/// client pages moves to the front; `total` says how many matched.
pub type CoordinatorThreadsListCursor = String;

orrery_schema::string_enum! {
    /// Only threads in this state. Absent: both.
    pub enum CoordinatorThreadsListParamsStatus {
        Open = "open",
        Closed = "closed",
    }
}

/// A page position: opaque to a client, which passes back a `nextCursor` as it was given.
pub type CoordinatorThreadCursor = String;

/// Every other file publish writes, which the card shows too and the approval binds: where the
/// workflow file is, a starter's new templates with exactly their bytes, and the layout sidecar as
/// it is now (`null`: none) and as publish writes it. Publish is refused unless, at its effect
/// boundary, it would write exactly these. A draft with more new templates than a card draws is
/// published in the workflow editor instead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorReviewedPublishWrites {
    pub path: String,
    pub templates: Vec<CoordinatorReviewedPublishWritesTemplates>,
    pub layout: CoordinatorReviewedPublishWritesLayout,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorReviewedPublishWritesTemplates {
    pub id: String,
    pub path: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorReviewedPublishWritesLayout {
    pub path: String,
    pub before: Option<String>,
    pub after: String,
}

impl CoordinatorReviewedPublishWritesLayout {
    /// The fields without a default. The others have theirs.
    pub fn new(path: String, after: String) -> Self {
        Self {
            path,
            before: None,
            after,
        }
    }
}

orrery_schema::string_enum! {
    pub enum CoordinatorProposedViewKind {
        New = "new",
        Revision = "revision",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorProposedViewSources {
    pub source: String,
    pub permission: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorActionsDecideParamsApprove {
    pub thread_id: String,
    pub action_id: String,
    /// The `argsDigest` the caller read and approves: refused unless it is the action's.
    pub args_digest: String,
    pub note: Option<String>,
    /// A mandate request only (2.88, #1894): grant less than was asked. Each value must be at most
    /// the request's (`not-narrower` otherwise); the series itself is approved as read.
    pub narrow: Option<CoordinatorActionsDecideParamsApproveNarrow>,
}

impl Serialize for CoordinatorActionsDecideParamsApprove {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("threadId", &self.thread_id)?;
        map.serialize_entry("actionId", &self.action_id)?;
        map.serialize_entry("decision", "approve")?;
        map.serialize_entry("argsDigest", &self.args_digest)?;
        if let Some(value) = &self.note {
            map.serialize_entry("note", value)?;
        }
        if let Some(value) = &self.narrow {
            map.serialize_entry("narrow", value)?;
        }
        map.end()
    }
}

impl CoordinatorActionsDecideParamsApprove {
    pub const DECISION: &'static str = "approve";
}

impl CoordinatorActionsDecideParamsApprove {
    /// The fields without a default. The others have theirs.
    pub fn new(thread_id: String, action_id: String, args_digest: String) -> Self {
        Self {
            thread_id,
            action_id,
            args_digest,
            note: None,
            narrow: None,
        }
    }
}

/// A mandate request only (2.88, #1894): grant less than was asked. Each value must be at most
/// the request's (`not-narrower` otherwise); the series itself is approved as read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorActionsDecideParamsApproveNarrow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_actions: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_in_minutes: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorActionsDecideParamsDeny {
    pub thread_id: String,
    pub action_id: String,
    /// Returned to the agent with the denial.
    pub note: Option<String>,
}

impl Serialize for CoordinatorActionsDecideParamsDeny {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("threadId", &self.thread_id)?;
        map.serialize_entry("actionId", &self.action_id)?;
        map.serialize_entry("decision", "deny")?;
        if let Some(value) = &self.note {
            map.serialize_entry("note", value)?;
        }
        map.end()
    }
}

impl CoordinatorActionsDecideParamsDeny {
    pub const DECISION: &'static str = "deny";
}

impl CoordinatorActionsDecideParamsDeny {
    /// The fields without a default. The others have theirs.
    pub fn new(thread_id: String, action_id: String) -> Self {
        Self {
            thread_id,
            action_id,
            note: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum CoordinatorChangedParamsStatus {
        Open = "open",
        Closed = "closed",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoordinatorUpdateItemText {
    pub text: String,
}

impl Serialize for CoordinatorUpdateItemText {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "text")?;
        map.serialize_entry("text", &self.text)?;
        map.end()
    }
}

impl CoordinatorUpdateItemText {
    pub const KIND: &'static str = "text";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorUpdateItemTool {
    pub call_id: String,
    pub tool: String,
}

impl Serialize for CoordinatorUpdateItemTool {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "tool")?;
        map.serialize_entry("callId", &self.call_id)?;
        map.serialize_entry("tool", &self.tool)?;
        map.end()
    }
}

impl CoordinatorUpdateItemTool {
    pub const KIND: &'static str = "tool";
}

/// `ThreadId`
pub static THREAD_ID_SCHEMA: Schema = Schema::at(&orrery_model::generated::GRAPH, 440);
/// `Title`
pub static TITLE_SCHEMA: Schema = Schema::at(&super::GRAPH, 493);
/// `Code`
pub static CODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 494);
/// `RefId`
pub static REF_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 495);
/// `CoordinatorMandateStateSchema`
pub static COORDINATOR_MANDATE_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 496);
/// `CoordinatorMandateViewSchema`
pub static COORDINATOR_MANDATE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 497);
/// `CoordinatorThreadSummaryViewSchema`
pub static COORDINATOR_THREAD_SUMMARY_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 503);
/// `CoordinatorHostViewSchema`
pub static COORDINATOR_HOST_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 504);
/// `CoordinatorMessageViewSchema`
pub static COORDINATOR_MESSAGE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 506);
/// `ChangedSeq`
pub static CHANGED_SEQ_SCHEMA: Schema = Schema::at(&super::GRAPH, 507);
/// `CoordinatorTurnViewSchema`
pub static COORDINATOR_TURN_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 508);
/// `CoordinatorToolCallViewSchema`
pub static COORDINATOR_TOOL_CALL_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 511);
/// `CoordinatorActionViewSchema`
pub static COORDINATOR_ACTION_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 515);
/// `CoordinatorWatchStateSchema`
pub static COORDINATOR_WATCH_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 516);
/// `CoordinatorFireStateSchema`
pub static COORDINATOR_FIRE_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 517);
/// `CoordinatorWatchFireViewSchema`
pub static COORDINATOR_WATCH_FIRE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 519);
/// `CoordinatorWatchViewSchema`
pub static COORDINATOR_WATCH_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 528);
/// `CoordinatorNotificationViewSchema`
pub static COORDINATOR_NOTIFICATION_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 530);
/// `CoordinatorThreadViewSchema`
pub static COORDINATOR_THREAD_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 540);
/// `CoordinatorThreadsListCursorSchema`
pub static COORDINATOR_THREADS_LIST_CURSOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 541);
/// `CoordinatorThreadsListParamsSchema`
pub static COORDINATOR_THREADS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 546);
/// `CoordinatorThreadsListResultSchema`
pub static COORDINATOR_THREADS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 548);
/// `CoordinatorThreadCursorSchema`
pub static COORDINATOR_THREAD_CURSOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 549);
/// `CoordinatorThreadsGetParamsSchema`
pub static COORDINATOR_THREADS_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 555);
/// `CoordinatorThreadResultSchema`
pub static COORDINATOR_THREAD_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 556);
/// `CoordinatorThreadsOpenParamsSchema`
pub static COORDINATOR_THREADS_OPEN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 558);
/// `CoordinatorThreadsCloseParamsSchema`
pub static COORDINATOR_THREADS_CLOSE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 560);
/// `CoordinatorSendParamsSchema`
pub static COORDINATOR_SEND_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 562);
/// `CoordinatorSendResultSchema`
pub static COORDINATOR_SEND_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 563);
/// `CoordinatorCancelTurnParamsSchema`
pub static COORDINATOR_CANCEL_TURN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 564);
/// `CoordinatorCancelRefusalSchema`
pub static COORDINATOR_CANCEL_REFUSAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 565);
/// `CoordinatorCancelTurnResultSchema`
pub static COORDINATOR_CANCEL_TURN_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 568);
/// `CoordinatorStopParamsSchema`
pub static COORDINATOR_STOP_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 569);
/// `CoordinatorStopResultSchema`
pub static COORDINATOR_STOP_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 570);
/// `CoordinatorToolEffectSchema`
pub static COORDINATOR_TOOL_EFFECT_SCHEMA: Schema = Schema::at(&super::GRAPH, 571);
/// `CoordinatorToolViewSchema`
pub static COORDINATOR_TOOL_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 574);
/// `CoordinatorToolsListParamsSchema`
pub static COORDINATOR_TOOLS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 575);
/// `CoordinatorToolsListResultSchema`
pub static COORDINATOR_TOOLS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 577);
/// `CoordinatorToolsCallParamsSchema`
pub static COORDINATOR_TOOLS_CALL_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 578);
/// `CoordinatorToolsCallResultSchema`
pub static COORDINATOR_TOOLS_CALL_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 579);
/// `CoordinatorActionDetailViewSchema`
pub static COORDINATOR_ACTION_DETAIL_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 580);
/// `CoordinatorReviewedPublishSchema`
pub static COORDINATOR_REVIEWED_PUBLISH_SCHEMA: Schema = Schema::at(&super::GRAPH, 585);
/// `CoordinatorProposedViewSchema`
pub static COORDINATOR_PROPOSED_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 592);
/// `CoordinatorActionsListParamsSchema`
pub static COORDINATOR_ACTIONS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 596);
/// `CoordinatorActionsListResultSchema`
pub static COORDINATOR_ACTIONS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 598);
/// `Digest`
pub static DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 599);
/// `CoordinatorActionsDecideParamsSchema`
pub static COORDINATOR_ACTIONS_DECIDE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 610);
/// `CoordinatorDecideRefusalSchema`
pub static COORDINATOR_DECIDE_REFUSAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 611);
/// `CoordinatorActionsDecideResultSchema`
pub static COORDINATOR_ACTIONS_DECIDE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 612);
/// `CoordinatorMandateDetailViewSchema`
pub static COORDINATOR_MANDATE_DETAIL_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 613);
/// `CoordinatorMandatesListParamsSchema`
pub static COORDINATOR_MANDATES_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 616);
/// `CoordinatorMandatesListResultSchema`
pub static COORDINATOR_MANDATES_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 618);
/// `CoordinatorMandatesRevokeParamsSchema`
pub static COORDINATOR_MANDATES_REVOKE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 619);
/// `CoordinatorMandatesRevokeResultSchema`
pub static COORDINATOR_MANDATES_REVOKE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 620);
/// `CoordinatorWatchesCancelParamsSchema`
pub static COORDINATOR_WATCHES_CANCEL_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 621);
/// `CoordinatorWatchesCancelResultSchema`
pub static COORDINATOR_WATCHES_CANCEL_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 622);
/// `CoordinatorChangedParamsSchema`
pub static COORDINATOR_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 623);
/// `CoordinatorUpdateItemSchema`
pub static COORDINATOR_UPDATE_ITEM_SCHEMA: Schema = Schema::at(&super::GRAPH, 628);
/// `CoordinatorUpdateParamsSchema`
pub static COORDINATOR_UPDATE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 630);
orrery_schema::parsed!(CoordinatorMandateView, COORDINATOR_MANDATE_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorThreadSummaryView, COORDINATOR_THREAD_SUMMARY_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorHostView, COORDINATOR_HOST_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorMessageView, COORDINATOR_MESSAGE_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorTurnView, COORDINATOR_TURN_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorToolCallView, COORDINATOR_TOOL_CALL_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorActionView, COORDINATOR_ACTION_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorWatchFireView, COORDINATOR_WATCH_FIRE_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorWatchView, COORDINATOR_WATCH_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorNotificationView, COORDINATOR_NOTIFICATION_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorThreadView, COORDINATOR_THREAD_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorThreadsListParams, COORDINATOR_THREADS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorThreadsListResult, COORDINATOR_THREADS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(CoordinatorThreadsGetParams, COORDINATOR_THREADS_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorThreadResult, COORDINATOR_THREAD_RESULT_SCHEMA);
orrery_schema::parsed!(CoordinatorThreadsOpenParams, COORDINATOR_THREADS_OPEN_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorThreadsCloseParams, COORDINATOR_THREADS_CLOSE_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorSendParams, COORDINATOR_SEND_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorSendResult, COORDINATOR_SEND_RESULT_SCHEMA);
orrery_schema::parsed!(CoordinatorCancelTurnParams, COORDINATOR_CANCEL_TURN_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorCancelTurnResult, COORDINATOR_CANCEL_TURN_RESULT_SCHEMA);
orrery_schema::parsed!(CoordinatorStopParams, COORDINATOR_STOP_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorStopResult, COORDINATOR_STOP_RESULT_SCHEMA);
orrery_schema::parsed!(CoordinatorToolView, COORDINATOR_TOOL_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorToolsListParams, COORDINATOR_TOOLS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorToolsListResult, COORDINATOR_TOOLS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(CoordinatorToolsCallParams, COORDINATOR_TOOLS_CALL_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorToolsCallResult, COORDINATOR_TOOLS_CALL_RESULT_SCHEMA);
orrery_schema::parsed!(CoordinatorActionDetailView, COORDINATOR_ACTION_DETAIL_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorReviewedPublish, COORDINATOR_REVIEWED_PUBLISH_SCHEMA);
orrery_schema::parsed!(CoordinatorProposedView, COORDINATOR_PROPOSED_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorActionsListParams, COORDINATOR_ACTIONS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorActionsListResult, COORDINATOR_ACTIONS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(CoordinatorActionsDecideParams, COORDINATOR_ACTIONS_DECIDE_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorActionsDecideResult, COORDINATOR_ACTIONS_DECIDE_RESULT_SCHEMA);
orrery_schema::parsed!(CoordinatorMandateDetailView, COORDINATOR_MANDATE_DETAIL_VIEW_SCHEMA);
orrery_schema::parsed!(CoordinatorMandatesListParams, COORDINATOR_MANDATES_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorMandatesListResult, COORDINATOR_MANDATES_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(
    CoordinatorMandatesRevokeParams,
    COORDINATOR_MANDATES_REVOKE_PARAMS_SCHEMA
);
orrery_schema::parsed!(
    CoordinatorMandatesRevokeResult,
    COORDINATOR_MANDATES_REVOKE_RESULT_SCHEMA
);
orrery_schema::parsed!(CoordinatorWatchesCancelParams, COORDINATOR_WATCHES_CANCEL_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorWatchesCancelResult, COORDINATOR_WATCHES_CANCEL_RESULT_SCHEMA);
orrery_schema::parsed!(CoordinatorChangedParams, COORDINATOR_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorUpdateItem, COORDINATOR_UPDATE_ITEM_SCHEMA);
orrery_schema::parsed!(CoordinatorUpdateParams, COORDINATOR_UPDATE_PARAMS_SCHEMA);
