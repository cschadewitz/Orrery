//! Coordinator threads (incubating flag `coordinator`; ADR 0014), from
//! packages/core/src/model/coordinator.ts: the thread a journal folds into, the limits, and the
//! rules more than one reader applies. The event schemas are generated.
//!
//! One append-only journal per thread is the source of truth. `reduce_coordinator_thread` in
//! orrery-core folds it into the thread a reader sees. What a person and the agent said is kept as
//! text. What a tool was asked and answered is kept as a digest and the identifiers it named, never
//! the body: the body is already in the run log or record it was read from, under that record's own
//! redaction.

use indexmap::IndexMap;
use orrery_js::{date, regexp};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use crate::coordinator_types::*;

/// A journal time as epoch milliseconds, or `None` (JavaScript's NaN) for anything that is not an
/// instant with an offset. The one comparator every deadline check uses (the reducer, the service's
/// expiry sweep and its execution check), so a deadline means the same instant everywhere and never
/// compares as text.
pub fn coordinator_instant(value: &str) -> Option<i64> {
    // `z.string().datetime({ offset: true })`.
    let time = regexp!(
        r"^(?:(?:\d\d[2468][048]|\d\d[13579][26]|\d\d0[48]|[02468][048]00|[13579][26]00)-02-29|\d{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12]\d|3[01])|(?:0[469]|11)-(?:0[1-9]|[12]\d|30)|(?:02)-(?:0[1-9]|1\d|2[0-8])))T(?:(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d+)?(?:Z|([+-](?:[01]\d|2[0-3]):[0-5]\d)))$"
    );
    if time.test(value) { date::parse(value) } else { None }
}

/// Whether `now` is at or after `deadline` (both journal times). A time that does not parse counts
/// as past: a deadline nobody can read never keeps an action open (fail closed).
pub fn coordinator_deadline_passed(deadline: &str, now: &str) -> bool {
    match (coordinator_instant(deadline), coordinator_instant(now)) {
        (Some(deadline), Some(now)) => now >= deadline,
        _ => true,
    }
}

/// The most characters one message keeps, as the operator bounds a command (64 KiB).
pub const COORDINATOR_MESSAGE_MAX: usize = 65_536;
/// The most characters one thread summary keeps (`thread.summarized`): small enough to prime a
/// fresh session with room to spare, large enough to carry the earlier turns' facts.
pub const COORDINATOR_SUMMARY_MAX: usize = 16_384;
/// The most identifiers one tool call or result names (a page of rows).
pub const COORDINATOR_REFS_MAX: usize = 100;
/// The most entries one brief record names. A brief is bounded by tokens, far below this.
pub const COORDINATOR_BRIEF_ENTRIES_MAX: usize = 500;

/// The tools a mandate never covers (ADR 0014; the registry's `ask-always` tools, #1892): an answer
/// is always the person's own choice, and publishing a workflow changes stored configuration for
/// every later run, so each is decided by a person, every time. The reducer refuses a mandate's
/// approval of any of them, whatever the daemon's mandate code says.
pub const COORDINATOR_ASK_ALWAYS_TOOLS: &[&str] = &[
    "respond_to_approval",
    "revise_input",
    "continue_run",
    "publish_workflow_draft",
];

/// The most bytes of arguments one action keeps, as the gateway bounds a call (64 KiB).
pub const COORDINATOR_ACTION_ARGS_MAX: usize = 64 * 1024;

// ------------------------------------------------------------------------------------- mandates

/// Mandates (#1894, protocol 2.88): one approved card that covers a bounded, named series of
/// actions. Only these tools can ever be covered, and only for targets the mandate names.
/// Everything else, and in particular publishing a workflow, answering or revising an input, a
/// workflow draft, another mandate request, a linked daemon, and every `ask-always` tool, is never
/// covered: such a call is always an ordinary card.
pub const COORDINATOR_MANDATE_WORKFLOW_TOOLS: &[&str] = &["start_workflow", "submit_request"];
pub const COORDINATOR_MANDATE_RUN_TOOLS: &[&str] = &["cancel_run", "resume_run", "message_agent", "set_session_control"];
/// Every tool a mandate can cover. `propose_ui_view` (#1974) is left out on purpose: a view is
/// designed only when a person asked, and its first proposal is always that person's card (later
/// revisions of the same view are covered by that card's approval in its thread, never by a mandate).
pub const COORDINATOR_MANDATE_TOOLS: &[&str] = &[
    "start_workflow",
    "submit_request",
    "cancel_run",
    "resume_run",
    "message_agent",
    "set_session_control",
];

/// The coordinator-only tool that asks a person for a mandate. Always a card.
pub const COORDINATOR_REQUEST_MANDATE_TOOL: &str = "request_mandate";

/// The one list of tools a mandate never covers (#1892, #1894): every `ask-always` tool and the
/// mandate request itself. Both `coordinator_mandate_covers` and the reducer's refusal of a
/// mandate's approval read this list; the coverable allowlist above never names any of it.
pub const COORDINATOR_MANDATE_NEVER_COVERS: &[&str] = &[
    "respond_to_approval",
    "revise_input",
    "continue_run",
    "publish_workflow_draft",
    COORDINATOR_REQUEST_MANDATE_TOOL,
];

/// The most actions one mandate may ever cover, whatever `coordinator.mandates.maxActions` says.
pub const COORDINATOR_MANDATE_ACTIONS_MAX: i64 = 200;
/// The longest a mandate may ever run, whatever `coordinator.mandates.maxHours` says: 7 days.
pub const COORDINATOR_MANDATE_MINUTES_MAX: i64 = 7 * 24 * 60;
/// The most mandates one thread may hold active at once: what the thread header shows.
pub const COORDINATOR_MANDATES_ACTIVE_MAX: usize = 8;
/// The most workflows and runs one mandate names.
pub const COORDINATOR_MANDATE_WORKFLOWS_MAX: usize = 20;
pub const COORDINATOR_MANDATE_RUNS_MAX: usize = 50;

// -------------------------------------------------------------------------------------- watches

/// Watches (#1895): the coordinator asks the daemon to wake it when a run it can read finishes,
/// needs attention or changes step, and tells its owner with `notify_user`. A watch is a
/// daemon-side subscription on the run's log, never model polling.
pub const COORDINATOR_WATCH_TOOL: &str = "watch_run";
/// The coordinator-only tool that notifies the thread's owner (#1895). Never a card, never an approval.
pub const COORDINATOR_NOTIFY_TOOL: &str = "notify_user";

/// The most watches one thread holds active at once.
pub const COORDINATOR_WATCHES_ACTIVE_MAX: usize = 8;
/// The longest a watch lasts, and how long it lasts when the agent names no time: 24 hours.
pub const COORDINATOR_WATCH_MINUTES_MAX: i64 = 24 * 60;
/// The most times one watch fires before it ends (`exhausted`).
pub const COORDINATOR_WATCH_FIRES_MAX: i64 = 50;
/// The window the rate limits below count in.
pub const COORDINATOR_RATE_WINDOW_MS: i64 = 60 * 60_000;
/// The most turns watches may start in one thread in any `COORDINATOR_RATE_WINDOW_MS`.
pub const COORDINATOR_WAKEUPS_PER_HOUR: usize = 12;
/// The most `notify_user` notifications one thread may send in any `COORDINATOR_RATE_WINDOW_MS`.
pub const COORDINATOR_NOTIFICATIONS_PER_HOUR: usize = 10;
pub const COORDINATOR_NOTIFY_TITLE_MAX: usize = 120;
pub const COORDINATOR_NOTIFY_BODY_MAX: usize = 2_000;

/// How long a watch on a linked daemon (#1900) stays set while the daemon cannot be reached, from
/// when it was recorded unreachable; then it ends `unreachable`. Its own expiry still applies.
pub const COORDINATOR_LINKED_WATCH_UNREACHABLE_MINUTES: i64 = 6 * 60;

// --------------------------------------------------------------------------------------- thread

/// Why a mandate or a watch ended: a reason an event names, or the thread's close, which no event
/// writes for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoordinatorEnd<T> {
    Reason(T),
    ThreadClosed,
}

const THREAD_CLOSED: &str = "thread-closed";

macro_rules! end_reason {
    ($($reason:ty),*) => { $(
        impl CoordinatorEnd<$reason> {
            pub fn as_str(self) -> &'static str {
                match self {
                    CoordinatorEnd::Reason(reason) => reason.as_str(),
                    CoordinatorEnd::ThreadClosed => THREAD_CLOSED,
                }
            }
        }
        impl Serialize for CoordinatorEnd<$reason> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }
        impl<'de> Deserialize<'de> for CoordinatorEnd<$reason> {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                if text == THREAD_CLOSED {
                    return Ok(CoordinatorEnd::ThreadClosed);
                }
                text.parse()
                    .map(CoordinatorEnd::Reason)
                    .map_err(|()| serde::de::Error::custom("not an end reason"))
            }
        }
    )* };
}
end_reason!(CoordinatorMandateEndReason, CoordinatorWatchEndReason);

macro_rules! folded {
    ($(#[$meta:meta])* $name:ident { $($(#[$fmeta:meta])* $field:ident: $ty:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $name { $($(#[$fmeta])* pub $field: $ty),* }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoordinatorMessageRole {
    User,
    Agent,
}

folded! {
    /// One message of a thread, in journal order.
    CoordinatorMessage {
        seq: i64,
        at: String,
        role: CoordinatorMessageRole,
        text: String,
        /// The turn an agent message was written in.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
    }
}

folded! {
    CoordinatorTurn {
        id: String,
        cause: CoordinatorTurnCause,
        /// The agent session the turn was started for.
        session_id: String,
        status: CoordinatorTurnStatus,
        started_at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_at: Option<String>,
        /// The failure code, or why it was interrupted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        /// A watch's turn (#1895): the fires it answers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fires: Option<Vec<String>>,
    }
}

folded! {
    CoordinatorToolCallResult {
        outcome: CoordinatorToolOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result_digest: Option<String>,
        refs: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        /// The executed action whose approval covered the call (#1891).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        covered_by: Option<String>,
        at: String,
    }
}

folded! {
    CoordinatorToolCallDelivery {
        outcome: CoordinatorToolDelivery,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        at: String,
    }
}

folded! {
    CoordinatorToolCall {
        id: String,
        turn_id: String,
        tool: String,
        args_digest: String,
        refs: Vec<String>,
        called_at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<CoordinatorToolCallResult>,
        /// Whether that result reached the agent (`tool.delivered`); absent until it is recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<CoordinatorToolCallDelivery>,
    }
}

folded! {
    CoordinatorAction {
        id: String,
        call_id: String,
        tool: String,
        effect: CoordinatorActionEffect,
        args_digest: String,
        /// The arguments the digest hashes (`action.proposed`); journal-only, never on a thread view.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<Map<String, Value>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        daemon: Option<String>,
        /// The decision deadline.
        expires_at: String,
        status: CoordinatorActionStatus,
        proposed_at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decided_at: Option<String>,
        /// The execution deadline an approval set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execute_by: Option<String>,
        /// When an approved action that was never executed expired at its `executeBy`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lapsed_at: Option<String>,
        /// When the approved call was started (`action.started`); set while it runs, and after.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at: Option<String>,
        /// The key the call was made under (`action.started`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idempotency_key: Option<String>,
        /// The principal who decided it; absent for an expiry or a withdrawal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decided_by: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mandate_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        executed_at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<CoordinatorActionOutcome>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        receipt: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        /// `false`: the call was refused before dispatch and no effect was attempted (`action.executed`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempted: Option<bool>,
        /// `message_agent` (#1888): its words waited for the step's next prompt (`action.executed`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        held: Option<CoordinatorActionHeld>,
        /// How those words came out (`action.delivery`), once the daemon read it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<CoordinatorActionDeliveryOutcome>,
        /// The agent was told `delivery` (`action.notified`): the prompt that carried it was answered.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        notified: bool,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoordinatorActiveStatus {
    Active,
    Ended,
}

impl CoordinatorActiveStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CoordinatorActiveStatus::Active => "active",
            CoordinatorActiveStatus::Ended => "ended",
        }
    }
}

folded! {
    /// A mandate as the journal folds it (#1894).
    CoordinatorMandate {
        id: String,
        /// The `request_mandate` action it carries out.
        action_id: String,
        /// The principal whose approval it is: the thread's owner.
        approver: String,
        /// The credential the approval was given with; journal-only, never on a view.
        credential_id: String,
        summary: String,
        scope: CoordinatorMandateScope,
        max_actions: i64,
        granted_at: String,
        expires_at: String,
        /// `ended` once a `mandate.ended` (or the thread's close) ended it.
        status: CoordinatorActiveStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_at: Option<String>,
        /// Why it ended; `thread-closed` when the thread's close did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_reason: Option<CoordinatorEnd<CoordinatorMandateEndReason>>,
        /// The actions it decided, in order: their count is the uses.
        actions: Vec<String>,
        /// The runs its covered admissions started (`mandate.used`), which its run tools may act on.
        started_runs: Vec<String>,
        /// The actions whose use was recorded (`mandate.used`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recorded: Option<Vec<String>>,
    }
}

folded! {
    /// One fire of a watch (#1895): the daemon's classification of one run-log event, never its text.
    CoordinatorWatchFire {
        id: String,
        /// The journal sequence number of the `watch.fired` event.
        seq: i64,
        at: String,
        event_seq: i64,
        condition: CoordinatorWatchCondition,
        event: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step_run_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        /// The watch turn that answered it, once one did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        /// Why it was kept out of every prompt (`watch.withheld`), if it was.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        withheld: Option<CoordinatorFireWithheldReason>,
    }
}

folded! {
    /// Whether a linked daemon's watch reaches it (#1900), since `since`, and, while unreachable,
    /// when the daemon was last heard (absent: not since this daemon started or the link changed).
    CoordinatorWatchLink {
        state: CoordinatorWatchLinkState,
        since: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_heard_at: Option<String>,
    }
}

folded! {
    /// A watch as the journal folds it (#1895).
    CoordinatorWatch {
        id: String,
        /// The `watch_run` call and turn that set it.
        call_id: String,
        turn_id: String,
        run_id: String,
        until: Vec<CoordinatorWatchCondition>,
        /// The principal it belongs to: the thread's owner.
        owner: String,
        /// The credential it was set under; checked as it stands at every fire. Journal-only.
        credential_id: String,
        /// Run-log events at or before this sequence number never fire it.
        after: i64,
        max_fires: i64,
        set_at: String,
        expires_at: String,
        status: CoordinatorActiveStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_reason: Option<CoordinatorEnd<CoordinatorWatchEndReason>>,
        fires: Vec<CoordinatorWatchFire>,
        /// The run-log sequence number it last fired for, or `after`: it fires only for later events.
        cursor: i64,
        /// The linked daemon its run is on (#1900), as the thread names it; absent for a run of this
        /// daemon. A thread view may label the watch with it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        daemon: Option<String>,
        /// The store that daemon named when the watch was set (#1900). Journal-only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<CoordinatorWatchTarget>,
        /// Absent until a poll first finds the linked daemon unreachable.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<CoordinatorWatchLink>,
    }
}

folded! {
    /// A `notify_user` notification (#1895), for the thread's owner alone. Agent text, shown inert.
    CoordinatorNotification {
        seq: i64,
        at: String,
        call_id: String,
        turn_id: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<CoordinatorNotifyLink>,
    }
}

/// The latest summary of a thread (`thread.summarized`): model-written, never a record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorThreadSummary {
    /// The journal sequence number of the `thread.summarized` event.
    pub seq: i64,
    pub at: String,
    /// The last event it covers.
    pub through_seq: i64,
    pub written_by: CoordinatorSummaryWriter,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub text: String,
}

/// The label every reader of a summary carries forward: it is the model's account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoordinatorSummaryWriter {
    #[default]
    Model,
}

folded! {
    CoordinatorBriefWithheld {
        reason: CoordinatorBriefWithheldReason,
        at: String,
    }
}

folded! {
    /// One `memory.briefed` record: which turn's session was given which brief, by digest.
    CoordinatorBrief {
        turn_id: String,
        session_id: String,
        hash: String,
        entries: Vec<CoordinatorBriefEntry>,
        bytes: i64,
        at: String,
        /// Set by `memory.withheld`: the brief was recorded, then left out of the prompt.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        withheld: Option<CoordinatorBriefWithheld>,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoordinatorThreadStatus {
    Open,
    Closed,
}

impl CoordinatorThreadStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CoordinatorThreadStatus::Open => "open",
            CoordinatorThreadStatus::Closed => "closed",
        }
    }
}

folded! {
    /// A thread as its journal folds: the conversation, its turns, tool calls and actions.
    CoordinatorThread {
        id: String,
        /// The principal who opened it. A thread has one owner.
        owner: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        status: CoordinatorThreadStatus,
        opened_at: String,
        updated_at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        closed_at: Option<String>,
        /// Set once a purge removed the thread's content: only its id, owner and times are left.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        purged_at: Option<String>,
        messages: Vec<CoordinatorMessage>,
        /// Turns by id, and the one running, if any (a thread runs one turn at a time).
        turns: IndexMap<String, CoordinatorTurn>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        running_turn: Option<String>,
        tool_calls: IndexMap<String, CoordinatorToolCall>,
        actions: IndexMap<String, CoordinatorAction>,
        /// Mandates by id (#1894), active and ended.
        mandates: IndexMap<String, CoordinatorMandate>,
        /// Watches by id (#1895), active and ended. The thread view carries them from 2.91.
        watches: IndexMap<String, CoordinatorWatch>,
        /// `notify_user` notifications (#1895), in journal order. The thread view carries them from 2.91.
        notifications: Vec<CoordinatorNotification>,
        /// The latest model-written summary, if one was made. Never part of a purged thread.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<CoordinatorThreadSummary>,
        /// The memory briefs fresh sessions were primed with (#1905), in journal order: digests and
        /// entry revisions only. The journal's record, not part of the wire view.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        briefs: Option<Vec<CoordinatorBrief>>,
    }
}

/// Whether `watch` is one whose fires may still wake the coordinator: active, or ended on its own
/// after its last fire. Every other end (turned off, expired, its authority gone, stopped, the
/// thread closed) drops the fires that have not woken it yet: fail closed.
pub fn coordinator_watch_wakes(watch: &CoordinatorWatch) -> bool {
    use CoordinatorWatchEndReason::{Exhausted, RunFinished};
    watch.status == CoordinatorActiveStatus::Active
        || matches!(
            watch.end_reason,
            Some(CoordinatorEnd::Reason(RunFinished | Exhausted))
        )
}

/// One fire that waits for a turn, with its watch.
#[derive(Debug, Clone, PartialEq)]
pub struct CoordinatorPendingFire {
    pub watch: CoordinatorWatch,
    pub fire: CoordinatorWatchFire,
}

/// The fires of `thread` no turn has answered yet, none withheld, whose watch may still wake it,
/// oldest first.
pub fn coordinator_pending_fires(thread: &CoordinatorThread) -> Vec<CoordinatorPendingFire> {
    let mut pending: Vec<_> = thread
        .watches
        .values()
        .filter(|watch| coordinator_watch_wakes(watch))
        .flat_map(|watch| {
            watch
                .fires
                .iter()
                .filter(|fire| fire.turn_id.is_none() && fire.withheld.is_none())
                .map(|fire| CoordinatorPendingFire {
                    watch: watch.clone(),
                    fire: fire.clone(),
                })
        })
        .collect();
    pending.sort_by_key(|p| p.fire.seq);
    pending
}

/// Why a mandate does not cover an action; `None` from `coordinator_mandate_covers` when it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordinatorMandateMiss {
    Ended,
    Expired,
    Exhausted,
    Tool,
    Daemon,
    Target,
    Unreadable,
}

impl CoordinatorMandateMiss {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ended => "ended",
            Self::Expired => "expired",
            Self::Exhausted => "exhausted",
            Self::Tool => "tool",
            Self::Daemon => "daemon",
            Self::Target => "target",
            Self::Unreadable => "unreadable",
        }
    }
}

impl std::fmt::Display for CoordinatorMandateMiss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Whether `mandate` covers a call of `tool` with `args` on `daemon` at `now` (journal times): the
/// one rule the reducer, the daemon's decision and its execution all apply, so they cannot
/// disagree. Covered only when the mandate is active, `now` is before its expiry, it has a use left,
/// the tool is one a mandate can cover and one this mandate lists, the action runs on this daemon (a
/// mandate names no linked daemon), and the target the arguments name is one the mandate names (a
/// workflow for `start_workflow` and `submit_request`, a run, or a run its own admissions started,
/// for the run tools). Anything that cannot be read is not covered.
pub fn coordinator_mandate_covers(
    mandate: &CoordinatorMandate,
    tool: &str,
    args: Option<&Map<String, Value>>,
    daemon: Option<&str>,
    now: &str,
) -> Option<CoordinatorMandateMiss> {
    use CoordinatorMandateMiss as Miss;
    if mandate.status != CoordinatorActiveStatus::Active {
        return Some(Miss::Ended);
    }
    if coordinator_deadline_passed(&mandate.expires_at, now) {
        return Some(Miss::Expired);
    }
    if mandate.actions.len() as i64 >= mandate.max_actions {
        return Some(Miss::Exhausted);
    }
    if daemon.is_some() {
        return Some(Miss::Daemon);
    }
    if !COORDINATOR_MANDATE_TOOLS.contains(&tool)
        || COORDINATOR_MANDATE_NEVER_COVERS.contains(&tool)
        || !mandate.scope.tools.iter().any(|t| t.as_str() == tool)
    {
        return Some(Miss::Tool);
    }
    let Some(args) = args else {
        return Some(Miss::Unreadable);
    };
    if COORDINATOR_MANDATE_WORKFLOW_TOOLS.contains(&tool) {
        let workflow = args.get("command").and_then(|c| c.as_object()?.get("workflowId")?.as_str());
        let Some(workflow) = workflow else {
            return Some(Miss::Unreadable);
        };
        return (!mandate.scope.workflows.iter().any(|w| w == workflow)).then_some(Miss::Target);
    }
    let Some(run) = args.get("runId").and_then(Value::as_str) else {
        return Some(Miss::Unreadable);
    };
    let named = mandate.scope.runs.iter().chain(&mandate.started_runs).any(|r| r == run);
    (!named).then_some(Miss::Target)
}
