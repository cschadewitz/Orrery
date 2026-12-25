//! Generated from packages/core/src/model/coordinator.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// The most characters one message keeps, as the operator bounds a command (64 KiB).
pub const COORDINATOR_MESSAGE_MAX: i64 = 65_536;

/// The most characters one thread summary keeps (`thread.summarized`): small enough to prime a fresh
/// session with room to spare, large enough to carry the earlier turns' facts.
pub const COORDINATOR_SUMMARY_MAX: i64 = 16_384;

/// The most identifiers one tool call or result names (a page of rows).
pub const COORDINATOR_REFS_MAX: i64 = 100;

/// The most entries one brief record names. A brief is bounded by tokens, far below this.
pub const COORDINATOR_BRIEF_ENTRIES_MAX: i64 = 500;

/// Why a recorded brief was left out of the prompt it was composed for (`memory.withheld`).
pub const COORDINATOR_BRIEF_WITHHELD_REASONS: &[&str] = &["authority", "scope", "turn-ended"];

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
pub const COORDINATOR_ACTION_ARGS_MAX: i64 = 65_536;

/// Mandates (#1894, protocol 2.88): one approved card that covers a bounded, named series of
/// actions. A mandate lists the tools it covers and the targets they may name (workflows by id, runs
/// by id, and the runs its own covered calls started), a maximum number of actions and an expiry, all
/// within `coordinator.mandates`. It is the approving person's standing approval for exactly that and
/// nothing else; it is never a permission grant and never answers anything.
///
/// Only these tools can ever be covered, and only for targets the mandate names. Everything else, and
/// in particular publishing a workflow, answering or revising an input (every answer is the person's
/// own choice; a permission ask is never answered by the coordinator at all), a workflow draft (which
/// has its own one approval), another mandate request, a linked daemon, and every `ask-always` tool,
/// is never covered: such a call is always an ordinary card.
pub const COORDINATOR_MANDATE_WORKFLOW_TOOLS: &[&str] = &["start_workflow", "submit_request"];

pub const COORDINATOR_MANDATE_RUN_TOOLS: &[&str] =
    &["cancel_run", "resume_run", "message_agent", "set_session_control"];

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

/// The one list of tools a mandate never covers (#1892, #1894): every `ask-always` tool
/// (`COORDINATOR_ASK_ALWAYS_TOOLS`, pinned to the registry) and the mandate request itself. Both
/// `coordinatorMandateCovers` and the reducer's refusal of a mandate's approval read this list; the
/// coverable allowlist above never names any of it.
pub const COORDINATOR_MANDATE_NEVER_COVERS: &[&str] = &[
    "respond_to_approval",
    "revise_input",
    "continue_run",
    "publish_workflow_draft",
    "request_mandate",
];

/// The most actions one mandate may ever cover, whatever `coordinator.mandates.maxActions` says.
pub const COORDINATOR_MANDATE_ACTIONS_MAX: i64 = 200;

/// The longest a mandate may ever run, whatever `coordinator.mandates.maxHours` says: 7 days.
pub const COORDINATOR_MANDATE_MINUTES_MAX: i64 = 10_080;

/// The most mandates one thread may hold active at once: what the thread header shows.
pub const COORDINATOR_MANDATES_ACTIVE_MAX: i64 = 8;

/// The most workflows and runs one mandate names.
pub const COORDINATOR_MANDATE_WORKFLOWS_MAX: i64 = 20;

pub const COORDINATOR_MANDATE_RUNS_MAX: i64 = 50;

/// Watches (#1895, C3.5): the coordinator asks the daemon to wake it when a run it can read finishes,
/// needs attention or changes step, and tells its owner with `notify_user`. A watch is a daemon-side
/// subscription on the run's log, never model polling. It belongs to the thread's owner and the
/// credential that owner's turn ran under: each time it fires, that credential is checked as it
/// stands then (in force, still the owner's, holding `coordinator.use` and able to read the run),
/// and a watch whose check fails ends (`authority`, `unreadable`) instead of firing. It is bounded:
/// at most `COORDINATOR_WATCHES_ACTIVE_MAX` per thread, `COORDINATOR_WATCH_FIRES_MAX` fires and
/// `COORDINATOR_WATCH_MINUTES_MAX` minutes each, and it ends with its run, with `coordinator.stop`
/// and with the thread.
///
/// A turn a watch starts (`turn.started` with `cause: "watch"`) is started by the daemon from the
/// fires it answers, never by anything a run, a peer or a tool wrote. What a fire carries is the
/// daemon's own classification of a run-log event (its condition, its event type, a step id and an
/// outcome or input kind word), never text from the log. Such a turn may only read and call
/// `notify_user` (and turn a watch off), unless a mandate the owner granted earlier covers the call:
/// a person never approves a card that a watch turn opened (the reducer refuses it), and a call no
/// mandate covers is withdrawn rather than left as a card (`action.withdrawn`).
pub const COORDINATOR_WATCH_TOOL: &str = "watch_run";

/// The coordinator-only tool that notifies the thread's owner (#1895). Never a card, never an approval.
pub const COORDINATOR_NOTIFY_TOOL: &str = "notify_user";

pub const COORDINATOR_WATCH_CONDITIONS: &[&str] = &["finished", "needs-attention", "step-change"];

/// The most watches one thread holds active at once.
pub const COORDINATOR_WATCHES_ACTIVE_MAX: i64 = 8;

/// The longest a watch lasts, and how long it lasts when the agent names no time: 24 hours.
pub const COORDINATOR_WATCH_MINUTES_MAX: i64 = 1_440;

/// The most times one watch fires before it ends (`exhausted`).
pub const COORDINATOR_WATCH_FIRES_MAX: i64 = 50;

/// The window the rate limits below count in.
pub const COORDINATOR_RATE_WINDOW_MS: i64 = 3_600_000;

/// The most turns watches may start in one thread in any `COORDINATOR_RATE_WINDOW_MS`.
pub const COORDINATOR_WAKEUPS_PER_HOUR: i64 = 12;

/// The most `notify_user` notifications one thread may send in any `COORDINATOR_RATE_WINDOW_MS`.
pub const COORDINATOR_NOTIFICATIONS_PER_HOUR: i64 = 10;

pub const COORDINATOR_NOTIFY_TITLE_MAX: i64 = 120;

pub const COORDINATOR_NOTIFY_BODY_MAX: i64 = 2_000;

/// The end reasons after which a watch's fires still wake the coordinator: it ended on its own, after
/// its last fire. Every other end (turned off, expired, its authority gone, stopped, the thread
/// closed) drops the fires that have not woken it yet: fail closed.
pub const COORDINATOR_WATCH_WAKING_ENDS: &[&str] = &["run-finished", "exhausted"];

/// How long a watch on a linked daemon (#1900) stays set while the daemon cannot be reached, from when
/// it was recorded unreachable; then it ends `unreachable`. Its own expiry still applies.
pub const COORDINATOR_LINKED_WATCH_UNREACHABLE_MINUTES: i64 = 360;

/// The route a call took when the daemon made it for a coordinator action (#1885): the thread and the
/// action. Carried, optionally, on the verified actor of the events, views and audit records the call
/// produced, beside the approver who is the actor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorVia {
    pub coordinator: String,
    pub action: String,
    /// Protocol 2.88 (#1894): the mandate that decided the action, when a mandate did rather than a
    /// person's card. The approver is still the actor: a mandate is that person's earlier approval.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mandate: Option<String>,
}

impl CoordinatorVia {
    /// The fields without a default. The others have theirs.
    pub fn new(coordinator: String, action: String) -> Self {
        Self {
            coordinator,
            action,
            mandate: None,
        }
    }
}

/// Who wrote an event: a `person` (by principal), the coordinator's `agent` session, or the
/// `daemon` itself (the service, its gateway, recovery after a restart, a purge). An agent's
/// `sessionId` is the session its turn was started for (`turn.started`); the reducer refuses an
/// agent event from any other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorOrigin {
    Person(CoordinatorOriginPerson),
    Agent(CoordinatorOriginAgent),
    Daemon(CoordinatorOriginDaemon),
}

impl<'de> Deserialize<'de> for CoordinatorOrigin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("person") => types::read(value).map(Self::Person),
            Some("agent") => types::read(value).map(Self::Agent),
            Some("daemon") => types::read(value).map(Self::Daemon),
            _ => Err(types::unknown_tag("CoordinatorOrigin", "kind", &value)),
        }
    }
}

impl CoordinatorOrigin {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Person(_) => "person",
            Self::Agent(_) => "agent",
            Self::Daemon(_) => "daemon",
        }
    }
}

impl From<CoordinatorOriginPerson> for CoordinatorOrigin {
    fn from(value: CoordinatorOriginPerson) -> Self {
        Self::Person(value)
    }
}

impl From<CoordinatorOriginAgent> for CoordinatorOrigin {
    fn from(value: CoordinatorOriginAgent) -> Self {
        Self::Agent(value)
    }
}

impl From<CoordinatorOriginDaemon> for CoordinatorOrigin {
    fn from(value: CoordinatorOriginDaemon) -> Self {
        Self::Daemon(value)
    }
}

orrery_schema::string_enum! {
    /// Why a turn started: a person's message, or a watch that fired (#1895).
    pub enum CoordinatorTurnCause {
        Message = "message",
        Watch = "watch",
    }
}

orrery_schema::string_enum! {
    /// How a turn ended. `waiting`: a tool call is waiting on a person for longer than the turn can hold.
    /// `interrupted` is written by recovery, not by the turn itself (`turn.interrupted`).
    pub enum CoordinatorTurnEnd {
        Completed = "completed",
        Cancelled = "cancelled",
        Waiting = "waiting",
        Failed = "failed",
    }
}

orrery_schema::string_enum! {
    pub enum CoordinatorTurnStatus {
        Running = "running",
        Completed = "completed",
        Cancelled = "cancelled",
        Waiting = "waiting",
        Failed = "failed",
        Interrupted = "interrupted",
    }
}

orrery_schema::string_enum! {
    /// What a tool call came to: an answer, an error, a refusal, or "waiting for approval" (an action).
    pub enum CoordinatorToolOutcome {
        Ok = "ok",
        Error = "error",
        Denied = "denied",
        Waiting = "waiting",
    }
}

orrery_schema::string_enum! {
    /// Whether the daemon handed a call's answer back (`tool.delivered`): `delivered`, the last check
    /// passed and the body was returned to the session's tool adapter; `withheld`, the last check found
    /// the turn, the session or the owner's credential ended and it was not; `unknown`, recovery found no
    /// record (the daemon went away in between). `delivered` is not proof that the provider or the model
    /// received or read the body: it records the daemon's side of the hand-off only.
    pub enum CoordinatorToolDelivery {
        Delivered = "delivered",
        Withheld = "withheld",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    /// The side-effect class of a gated tool (the shared operator tool registry's `effect`, minus `read`).
    pub enum CoordinatorActionEffect {
        Message = "message",
        Mutate = "mutate",
        Run = "run",
    }
}

orrery_schema::string_enum! {
    pub enum CoordinatorActionDecision {
        Approved = "approved",
        Denied = "denied",
        Expired = "expired",
    }
}

orrery_schema::string_enum! {
    pub enum CoordinatorActionStatus {
        Proposed = "proposed",
        Approved = "approved",
        Denied = "denied",
        Expired = "expired",
        Withdrawn = "withdrawn",
        Executed = "executed",
    }
}

orrery_schema::string_enum! {
    /// `unknown`: the call was made and its outcome is unconfirmed (its answer was lost to a restart, or
    /// did not fit the tool's contract); it is reconciled by its receipt, never repeated.
    pub enum CoordinatorActionOutcome {
        Ok = "ok",
        Failed = "failed",
        Unknown = "unknown",
    }
}

/// The tools and targets a mandate covers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorMandateScope {
    pub tools: Vec<CoordinatorMandateScopeTools>,
    pub workflows: Vec<String>,
    pub runs: Vec<String>,
}

impl CoordinatorMandateScope {
    /// The fields without a default. The others have theirs.
    pub fn new(tools: Vec<CoordinatorMandateScopeTools>) -> Self {
        Self {
            tools,
            workflows: Vec::new(),
            runs: Vec::new(),
        }
    }
}

/// `request_mandate`'s arguments, as the agent gives them: what the person reads on the card and what
/// a grant may narrow but never widen. `expiresInMinutes` counts from the grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorMandateRequest {
    /// One or two sentences: the series the mandate is for. Agent text: shown inert.
    pub summary: String,
    pub tools: Vec<CoordinatorMandateScopeTools>,
    pub workflows: Vec<String>,
    pub runs: Vec<String>,
    pub max_actions: i64,
    pub expires_in_minutes: i64,
}

impl CoordinatorMandateRequest {
    /// The fields without a default. The others have theirs.
    pub fn new(
        summary: String,
        tools: Vec<CoordinatorMandateScopeTools>,
        max_actions: i64,
        expires_in_minutes: i64,
    ) -> Self {
        Self {
            summary,
            tools,
            workflows: Vec::new(),
            runs: Vec::new(),
            max_actions,
            expires_in_minutes,
        }
    }
}

orrery_schema::string_enum! {
    /// Why a mandate ended before it would have by itself.
    pub enum CoordinatorMandateEndReason {
        Revoked = "revoked",
        Stopped = "stopped",
        Expired = "expired",
        Exhausted = "exhausted",
    }
}

orrery_schema::string_enum! {
    pub enum CoordinatorWatchCondition {
        Finished = "finished",
        NeedsAttention = "needs-attention",
        StepChange = "step-change",
    }
}

/// `watch_run`'s arguments, as the agent gives them: set a watch on a run, or turn it off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorWatchRunArgs {
    pub run_id: String,
    /// What wakes the coordinator: the run finished, it needs a person, or a step started or ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<Vec<CoordinatorWatchCondition>>,
    /// Turn this thread's watch on the run off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// How long the watch lasts; `COORDINATOR_WATCH_MINUTES_MAX` when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_in_minutes: Option<i64>,
}

impl CoordinatorWatchRunArgs {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self {
            run_id,
            until: None,
            off: false,
            expires_in_minutes: None,
        }
    }
}

/// Where a notification points: a run, a step of a run, or a workflow. Identifiers only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorNotifyLink {
    pub kind: CoordinatorNotifyLinkKind,
    pub id: String,
    /// The run a step belongs to; required for a step and named for nothing else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

impl CoordinatorNotifyLink {
    /// The fields without a default. The others have theirs.
    pub fn new(kind: CoordinatorNotifyLinkKind, id: String) -> Self {
        Self { kind, id, run_id: None }
    }
}

/// `notify_user`'s arguments: a one-line title, an optional body and an optional link. Agent text,
/// shown inert. It carries no action, no choice and no answer: a notification is never an approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorNotifyUserArgs {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<CoordinatorNotifyLink>,
}

impl CoordinatorNotifyUserArgs {
    /// The fields without a default. The others have theirs.
    pub fn new(title: String) -> Self {
        Self {
            title,
            body: None,
            link: None,
        }
    }
}

orrery_schema::string_enum! {
    /// Why a watch ended. `thread-closed` is the reducer's, written by no event.
    pub enum CoordinatorWatchEndReason {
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
    }
}

orrery_schema::string_enum! {
    /// Why a fire was kept out of every prompt (#1895): the owner's credential no longer held, or its
    /// grant changed after the run was last read (`authority`), or the run was no longer theirs to read
    /// (`unreadable`), or, for a watch on a linked daemon (#1900), the link it fired through no longer
    /// holds as it did (`link-changed`). Checked when a turn is to start for the fire, and again at dispatch.
    pub enum CoordinatorFireWithheldReason {
        Authority = "authority",
        Unreadable = "unreadable",
        LinkChanged = "link-changed",
    }
}

/// The store a watch on a linked daemon (#1900) was set against: ids only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorWatchTarget {
    pub workspace_id: String,
    pub instance_id: String,
}

orrery_schema::string_enum! {
    pub enum CoordinatorEventType {
        ThreadOpened = "thread.opened",
        ThreadRenamed = "thread.renamed",
        ThreadClosed = "thread.closed",
        MessageUser = "message.user",
        MessageAgent = "message.agent",
        TurnStarted = "turn.started",
        TurnFinished = "turn.finished",
        TurnInterrupted = "turn.interrupted",
        ToolCalled = "tool.called",
        ToolResult = "tool.result",
        ToolDelivered = "tool.delivered",
        MemoryBriefed = "memory.briefed",
        MemoryWithheld = "memory.withheld",
        ActionProposed = "action.proposed",
        ActionDecided = "action.decided",
        ActionStarted = "action.started",
        ActionExecuted = "action.executed",
        ActionDelivery = "action.delivery",
        ActionNotified = "action.notified",
        MandateGranted = "mandate.granted",
        MandateUsed = "mandate.used",
        MandateEnded = "mandate.ended",
        WatchSet = "watch.set",
        WatchFired = "watch.fired",
        WatchLink = "watch.link",
        WatchEnded = "watch.ended",
        WatchWithheld = "watch.withheld",
        ActionWithdrawn = "action.withdrawn",
        UserNotified = "user.notified",
        ThreadSummarized = "thread.summarized",
        ThreadRedacted = "thread.redacted",
    }
}

/// What one kind of [`CoordinatorEvent`] holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorEventPayload {
    ThreadOpened(CoordinatorEventThreadOpened),
    ThreadRenamed(CoordinatorEventThreadRenamed),
    ThreadClosed(CoordinatorEventThreadClosed),
    MessageUser(CoordinatorEventMessageUser),
    MessageAgent(CoordinatorEventMessageAgent),
    TurnStarted(CoordinatorEventTurnStarted),
    TurnFinished(CoordinatorEventTurnFinished),
    TurnInterrupted(CoordinatorEventTurnInterrupted),
    ToolCalled(CoordinatorEventToolCalled),
    ToolResult(CoordinatorEventToolResult),
    ToolDelivered(CoordinatorEventToolDelivered),
    MemoryBriefed(CoordinatorEventMemoryBriefed),
    MemoryWithheld(CoordinatorEventMemoryWithheld),
    ActionProposed(CoordinatorEventActionProposed),
    ActionDecided(CoordinatorEventActionDecided),
    ActionStarted(CoordinatorEventActionStarted),
    ActionExecuted(CoordinatorEventActionExecuted),
    ActionDelivery(CoordinatorEventActionDelivery),
    ActionNotified(CoordinatorEventActionNotified),
    MandateGranted(CoordinatorEventMandateGranted),
    MandateUsed(CoordinatorEventMandateUsed),
    MandateEnded(CoordinatorEventMandateEnded),
    WatchSet(CoordinatorEventWatchSet),
    WatchFired(CoordinatorEventWatchFired),
    WatchLink(CoordinatorEventWatchLink),
    WatchEnded(CoordinatorEventWatchEnded),
    WatchWithheld(CoordinatorEventWatchWithheld),
    ActionWithdrawn(CoordinatorEventActionWithdrawn),
    UserNotified(CoordinatorEventUserNotified),
    ThreadSummarized(CoordinatorEventThreadSummarized),
    ThreadRedacted(CoordinatorEventThreadRedacted),
}

impl CoordinatorEventPayload {
    pub fn event_type(&self) -> CoordinatorEventType {
        match self {
            Self::ThreadOpened(_) => CoordinatorEventType::ThreadOpened,
            Self::ThreadRenamed(_) => CoordinatorEventType::ThreadRenamed,
            Self::ThreadClosed(_) => CoordinatorEventType::ThreadClosed,
            Self::MessageUser(_) => CoordinatorEventType::MessageUser,
            Self::MessageAgent(_) => CoordinatorEventType::MessageAgent,
            Self::TurnStarted(_) => CoordinatorEventType::TurnStarted,
            Self::TurnFinished(_) => CoordinatorEventType::TurnFinished,
            Self::TurnInterrupted(_) => CoordinatorEventType::TurnInterrupted,
            Self::ToolCalled(_) => CoordinatorEventType::ToolCalled,
            Self::ToolResult(_) => CoordinatorEventType::ToolResult,
            Self::ToolDelivered(_) => CoordinatorEventType::ToolDelivered,
            Self::MemoryBriefed(_) => CoordinatorEventType::MemoryBriefed,
            Self::MemoryWithheld(_) => CoordinatorEventType::MemoryWithheld,
            Self::ActionProposed(_) => CoordinatorEventType::ActionProposed,
            Self::ActionDecided(_) => CoordinatorEventType::ActionDecided,
            Self::ActionStarted(_) => CoordinatorEventType::ActionStarted,
            Self::ActionExecuted(_) => CoordinatorEventType::ActionExecuted,
            Self::ActionDelivery(_) => CoordinatorEventType::ActionDelivery,
            Self::ActionNotified(_) => CoordinatorEventType::ActionNotified,
            Self::MandateGranted(_) => CoordinatorEventType::MandateGranted,
            Self::MandateUsed(_) => CoordinatorEventType::MandateUsed,
            Self::MandateEnded(_) => CoordinatorEventType::MandateEnded,
            Self::WatchSet(_) => CoordinatorEventType::WatchSet,
            Self::WatchFired(_) => CoordinatorEventType::WatchFired,
            Self::WatchLink(_) => CoordinatorEventType::WatchLink,
            Self::WatchEnded(_) => CoordinatorEventType::WatchEnded,
            Self::WatchWithheld(_) => CoordinatorEventType::WatchWithheld,
            Self::ActionWithdrawn(_) => CoordinatorEventType::ActionWithdrawn,
            Self::UserNotified(_) => CoordinatorEventType::UserNotified,
            Self::ThreadSummarized(_) => CoordinatorEventType::ThreadSummarized,
            Self::ThreadRedacted(_) => CoordinatorEventType::ThreadRedacted,
        }
    }

    /// The payload of an event of this type.
    pub fn read(event_type: CoordinatorEventType, value: Value) -> Result<Self, serde_json::Error> {
        match event_type {
            CoordinatorEventType::ThreadOpened => types::read(value).map(Self::ThreadOpened),
            CoordinatorEventType::ThreadRenamed => types::read(value).map(Self::ThreadRenamed),
            CoordinatorEventType::ThreadClosed => types::read(value).map(Self::ThreadClosed),
            CoordinatorEventType::MessageUser => types::read(value).map(Self::MessageUser),
            CoordinatorEventType::MessageAgent => types::read(value).map(Self::MessageAgent),
            CoordinatorEventType::TurnStarted => types::read(value).map(Self::TurnStarted),
            CoordinatorEventType::TurnFinished => types::read(value).map(Self::TurnFinished),
            CoordinatorEventType::TurnInterrupted => types::read(value).map(Self::TurnInterrupted),
            CoordinatorEventType::ToolCalled => types::read(value).map(Self::ToolCalled),
            CoordinatorEventType::ToolResult => types::read(value).map(Self::ToolResult),
            CoordinatorEventType::ToolDelivered => types::read(value).map(Self::ToolDelivered),
            CoordinatorEventType::MemoryBriefed => types::read(value).map(Self::MemoryBriefed),
            CoordinatorEventType::MemoryWithheld => types::read(value).map(Self::MemoryWithheld),
            CoordinatorEventType::ActionProposed => types::read(value).map(Self::ActionProposed),
            CoordinatorEventType::ActionDecided => types::read(value).map(Self::ActionDecided),
            CoordinatorEventType::ActionStarted => types::read(value).map(Self::ActionStarted),
            CoordinatorEventType::ActionExecuted => types::read(value).map(Self::ActionExecuted),
            CoordinatorEventType::ActionDelivery => types::read(value).map(Self::ActionDelivery),
            CoordinatorEventType::ActionNotified => types::read(value).map(Self::ActionNotified),
            CoordinatorEventType::MandateGranted => types::read(value).map(Self::MandateGranted),
            CoordinatorEventType::MandateUsed => types::read(value).map(Self::MandateUsed),
            CoordinatorEventType::MandateEnded => types::read(value).map(Self::MandateEnded),
            CoordinatorEventType::WatchSet => types::read(value).map(Self::WatchSet),
            CoordinatorEventType::WatchFired => types::read(value).map(Self::WatchFired),
            CoordinatorEventType::WatchLink => types::read(value).map(Self::WatchLink),
            CoordinatorEventType::WatchEnded => types::read(value).map(Self::WatchEnded),
            CoordinatorEventType::WatchWithheld => types::read(value).map(Self::WatchWithheld),
            CoordinatorEventType::ActionWithdrawn => types::read(value).map(Self::ActionWithdrawn),
            CoordinatorEventType::UserNotified => types::read(value).map(Self::UserNotified),
            CoordinatorEventType::ThreadSummarized => types::read(value).map(Self::ThreadSummarized),
            CoordinatorEventType::ThreadRedacted => types::read(value).map(Self::ThreadRedacted),
        }
    }
}

impl From<CoordinatorEventThreadOpened> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventThreadOpened) -> Self {
        Self::ThreadOpened(value)
    }
}

impl From<CoordinatorEventThreadRenamed> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventThreadRenamed) -> Self {
        Self::ThreadRenamed(value)
    }
}

impl From<CoordinatorEventThreadClosed> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventThreadClosed) -> Self {
        Self::ThreadClosed(value)
    }
}

impl From<CoordinatorEventMessageUser> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventMessageUser) -> Self {
        Self::MessageUser(value)
    }
}

impl From<CoordinatorEventMessageAgent> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventMessageAgent) -> Self {
        Self::MessageAgent(value)
    }
}

impl From<CoordinatorEventTurnStarted> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventTurnStarted) -> Self {
        Self::TurnStarted(value)
    }
}

impl From<CoordinatorEventTurnFinished> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventTurnFinished) -> Self {
        Self::TurnFinished(value)
    }
}

impl From<CoordinatorEventTurnInterrupted> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventTurnInterrupted) -> Self {
        Self::TurnInterrupted(value)
    }
}

impl From<CoordinatorEventToolCalled> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventToolCalled) -> Self {
        Self::ToolCalled(value)
    }
}

impl From<CoordinatorEventToolResult> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventToolResult) -> Self {
        Self::ToolResult(value)
    }
}

impl From<CoordinatorEventToolDelivered> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventToolDelivered) -> Self {
        Self::ToolDelivered(value)
    }
}

impl From<CoordinatorEventMemoryBriefed> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventMemoryBriefed) -> Self {
        Self::MemoryBriefed(value)
    }
}

impl From<CoordinatorEventMemoryWithheld> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventMemoryWithheld) -> Self {
        Self::MemoryWithheld(value)
    }
}

impl From<CoordinatorEventActionProposed> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventActionProposed) -> Self {
        Self::ActionProposed(value)
    }
}

impl From<CoordinatorEventActionDecided> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventActionDecided) -> Self {
        Self::ActionDecided(value)
    }
}

impl From<CoordinatorEventActionStarted> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventActionStarted) -> Self {
        Self::ActionStarted(value)
    }
}

impl From<CoordinatorEventActionExecuted> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventActionExecuted) -> Self {
        Self::ActionExecuted(value)
    }
}

impl From<CoordinatorEventActionDelivery> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventActionDelivery) -> Self {
        Self::ActionDelivery(value)
    }
}

impl From<CoordinatorEventActionNotified> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventActionNotified) -> Self {
        Self::ActionNotified(value)
    }
}

impl From<CoordinatorEventMandateGranted> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventMandateGranted) -> Self {
        Self::MandateGranted(value)
    }
}

impl From<CoordinatorEventMandateUsed> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventMandateUsed) -> Self {
        Self::MandateUsed(value)
    }
}

impl From<CoordinatorEventMandateEnded> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventMandateEnded) -> Self {
        Self::MandateEnded(value)
    }
}

impl From<CoordinatorEventWatchSet> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventWatchSet) -> Self {
        Self::WatchSet(value)
    }
}

impl From<CoordinatorEventWatchFired> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventWatchFired) -> Self {
        Self::WatchFired(value)
    }
}

impl From<CoordinatorEventWatchLink> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventWatchLink) -> Self {
        Self::WatchLink(value)
    }
}

impl From<CoordinatorEventWatchEnded> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventWatchEnded) -> Self {
        Self::WatchEnded(value)
    }
}

impl From<CoordinatorEventWatchWithheld> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventWatchWithheld) -> Self {
        Self::WatchWithheld(value)
    }
}

impl From<CoordinatorEventActionWithdrawn> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventActionWithdrawn) -> Self {
        Self::ActionWithdrawn(value)
    }
}

impl From<CoordinatorEventUserNotified> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventUserNotified) -> Self {
        Self::UserNotified(value)
    }
}

impl From<CoordinatorEventThreadSummarized> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventThreadSummarized) -> Self {
        Self::ThreadSummarized(value)
    }
}

impl From<CoordinatorEventThreadRedacted> for CoordinatorEventPayload {
    fn from(value: CoordinatorEventThreadRedacted) -> Self {
        Self::ThreadRedacted(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorEvent {
    /// `cev_…`.
    pub id: String,
    /// Per-thread sequence number, gap-free from 0, assigned by the journal.
    pub seq: i64,
    pub at: String,
    pub origin: CoordinatorOrigin,
    pub payload: CoordinatorEventPayload,
}

impl Serialize for CoordinatorEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", self.payload.event_type().as_str())?;
        map.serialize_entry("origin", &self.origin)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for CoordinatorEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut parts = types::Parts::new("CoordinatorEvent", deserializer)?;
        Ok(Self {
            id: parts.required("id")?,
            seq: parts.required("seq")?,
            at: parts.required("at")?,
            origin: parts.required("origin")?,
            payload: CoordinatorEventPayload::read(parts.required("type")?, parts.value("payload"))
                .map_err(serde::de::Error::custom)?,
        })
    }
}

impl CoordinatorEvent {
    pub fn event_type(&self) -> CoordinatorEventType {
        self.payload.event_type()
    }
}

/// A [`CoordinatorEvent`] before the store gives it `id`, `seq` and `at`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorEventInput {
    pub origin: CoordinatorOrigin,
    pub payload: CoordinatorEventPayload,
}

impl Serialize for CoordinatorEventInput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", self.payload.event_type().as_str())?;
        map.serialize_entry("origin", &self.origin)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for CoordinatorEventInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut parts = types::Parts::new("CoordinatorEventInput", deserializer)?;
        Ok(Self {
            origin: parts.required("origin")?,
            payload: CoordinatorEventPayload::read(parts.required("type")?, parts.value("payload"))
                .map_err(serde::de::Error::custom)?,
        })
    }
}

impl CoordinatorEventInput {
    pub fn event_type(&self) -> CoordinatorEventType {
        self.payload.event_type()
    }
}

impl CoordinatorEventInput {
    pub fn into_event(self, id: impl Into<String>, seq: i64, at: impl Into<String>) -> CoordinatorEvent {
        CoordinatorEvent {
            id: id.into(),
            seq,
            at: at.into(),
            origin: self.origin,
            payload: self.payload,
        }
    }
}

impl CoordinatorEventInput {
    pub fn new(origin: impl Into<CoordinatorOrigin>, payload: impl Into<CoordinatorEventPayload>) -> Self {
        Self {
            origin: origin.into(),
            payload: payload.into(),
        }
    }
}

/// `thr_` and a ULID: also the journal's file name, so upper-case Crockford base32 only.
pub type CoordinatorThreadId = String;

/// A time in the journal: an ISO 8601 instant with an offset (`Z` or `±hh:mm`), so the reducer's
/// deadline checks compare instants, never free text.
pub type CoordinatorTime = String;

/// `sha256:` and 64 lower-case hex digits: what a tool call's arguments or result hashed to.
pub type CoordinatorDigest = String;

/// An action's arguments as the agent gave them (the daemon fills in the target and the idempotency
/// key at execution): what the person approves, so they are kept, bounded, until a purge.
pub type CoordinatorActionArgs = IndexMap<String, Value>;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoordinatorOriginPerson {
    pub principal: String,
}

impl Serialize for CoordinatorOriginPerson {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "person")?;
        map.serialize_entry("principal", &self.principal)?;
        map.end()
    }
}

impl CoordinatorOriginPerson {
    pub const KIND: &'static str = "person";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorOriginAgent {
    /// The configured agent (`coordinator.agent`).
    pub agent_id: Option<String>,
    pub session_id: Option<String>,
}

impl Serialize for CoordinatorOriginAgent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "agent")?;
        if let Some(value) = &self.agent_id {
            map.serialize_entry("agentId", value)?;
        }
        if let Some(value) = &self.session_id {
            map.serialize_entry("sessionId", value)?;
        }
        map.end()
    }
}

impl CoordinatorOriginAgent {
    pub const KIND: &'static str = "agent";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct CoordinatorOriginDaemon {}

impl Serialize for CoordinatorOriginDaemon {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "daemon")?;
        map.end()
    }
}

impl CoordinatorOriginDaemon {
    pub const KIND: &'static str = "daemon";
}

orrery_schema::string_enum! {
    pub enum CoordinatorMandateScopeTools {
        StartWorkflow = "start_workflow",
        SubmitRequest = "submit_request",
        CancelRun = "cancel_run",
        ResumeRun = "resume_run",
        MessageAgent = "message_agent",
        SetSessionControl = "set_session_control",
    }
}

orrery_schema::string_enum! {
    pub enum CoordinatorNotifyLinkKind {
        Run = "run",
        Step = "step",
        Workflow = "workflow",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventThreadOpened {
    pub thread_id: String,
    pub owner: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

impl CoordinatorEventThreadOpened {
    /// The fields without a default. The others have theirs.
    pub fn new(thread_id: String, owner: String) -> Self {
        Self {
            thread_id,
            owner,
            title: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorEventThreadRenamed {
    pub title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorEventThreadClosed {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorEventMessageUser {
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventMessageAgent {
    pub turn_id: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventTurnStarted {
    pub turn_id: String,
    pub cause: CoordinatorTurnCause,
    pub session_id: String,
    /// A watch's turn alone (#1895): the fires (`watch.fired`) it answers, which none answered
    /// before. The daemon starts such a turn from its own journal; nothing else can.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fires: Option<Vec<String>>,
}

impl CoordinatorEventTurnStarted {
    /// The fields without a default. The others have theirs.
    pub fn new(turn_id: String, cause: CoordinatorTurnCause, session_id: String) -> Self {
        Self {
            turn_id,
            cause,
            session_id,
            fires: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventTurnFinished {
    pub turn_id: String,
    pub outcome: CoordinatorTurnEnd,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl CoordinatorEventTurnFinished {
    /// The fields without a default. The others have theirs.
    pub fn new(turn_id: String, outcome: CoordinatorTurnEnd) -> Self {
        Self {
            turn_id,
            outcome,
            code: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventTurnInterrupted {
    pub turn_id: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventToolCalled {
    pub turn_id: String,
    pub call_id: String,
    pub tool: String,
    pub args_digest: String,
    pub refs: Vec<String>,
}

impl CoordinatorEventToolCalled {
    /// The fields without a default. The others have theirs.
    pub fn new(turn_id: String, call_id: String, tool: String, args_digest: String) -> Self {
        Self {
            turn_id,
            call_id,
            tool,
            args_digest,
            refs: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventToolResult {
    pub call_id: String,
    pub outcome: CoordinatorToolOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_digest: Option<String>,
    pub refs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The executed action whose approval covered this call (#1891: a workflow draft's one
    /// approval), when the call was made as the person without an action of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub covered_by: Option<String>,
}

impl CoordinatorEventToolResult {
    /// The fields without a default. The others have theirs.
    pub fn new(call_id: String, outcome: CoordinatorToolOutcome) -> Self {
        Self {
            call_id,
            outcome,
            result_digest: None,
            refs: Vec::new(),
            code: None,
            covered_by: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventToolDelivered {
    pub call_id: String,
    pub delivery: CoordinatorToolDelivery,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl CoordinatorEventToolDelivered {
    /// The fields without a default. The others have theirs.
    pub fn new(call_id: String, delivery: CoordinatorToolDelivery) -> Self {
        Self {
            call_id,
            delivery,
            code: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventMemoryBriefed {
    pub turn_id: String,
    pub session_id: String,
    pub hash: String,
    pub entries: Vec<CoordinatorEventMemoryBriefedEntries>,
    pub bytes: i64,
}

impl CoordinatorEventMemoryBriefed {
    /// The fields without a default. The others have theirs.
    pub fn new(turn_id: String, session_id: String, hash: String, bytes: i64) -> Self {
        Self {
            turn_id,
            session_id,
            hash,
            entries: Vec::new(),
            bytes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorEventMemoryBriefedEntries {
    pub id: String,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventMemoryWithheld {
    pub turn_id: String,
    pub session_id: String,
    pub hash: String,
    pub reason: CoordinatorEventMemoryWithheldReason,
}

orrery_schema::string_enum! {
    pub enum CoordinatorEventMemoryWithheldReason {
        Authority = "authority",
        Scope = "scope",
        TurnEnded = "turn-ended",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventActionProposed {
    /// The `request_mandate` action this carries out.
    pub action_id: String,
    pub call_id: String,
    pub tool: String,
    pub effect: CoordinatorActionEffect,
    pub args_digest: String,
    /// When the daemon stored more than the agent's call (an answer carries the input it answers
    /// under `pending`, #1889): the digest of the call as the agent made it, which is the call's
    /// `argsDigest`. `argsDigest` then hashes the whole of `args`. Absent: they are the same.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_args_digest: Option<String>,
    /// The arguments `argsDigest` hashes, as the agent gave them: what the person sees and approves,
    /// and what the daemon calls with. Absent only in a journal written before the gate executed
    /// anything; such an action can be denied or expire, never run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<IndexMap<String, Value>>,
    /// The daemon it would run on, when not this one (a linked daemon's id).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon: Option<String>,
    /// The decision deadline: an approval must be decided (by event time) strictly before it, and
    /// the daemon expires the action at or after it. Must be after the proposal.
    pub expires_at: String,
}

impl CoordinatorEventActionProposed {
    /// The fields without a default. The others have theirs.
    pub fn new(
        action_id: String,
        call_id: String,
        tool: String,
        effect: CoordinatorActionEffect,
        args_digest: String,
        expires_at: String,
    ) -> Self {
        Self {
            action_id,
            call_id,
            tool,
            effect,
            args_digest,
            call_args_digest: None,
            args: None,
            daemon: None,
            expires_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventActionDecided {
    /// The `request_mandate` action this carries out.
    pub action_id: String,
    pub decision: CoordinatorActionDecision,
    /// The mandate that decided it, for a call one covered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mandate_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Approvals only, and required there: the call must be started strictly before this time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execute_by: Option<String>,
    /// Approvals only: the argument digest the person approved, which must be the action's. An
    /// approval binds the exact call; a changed call is a new action.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args_digest: Option<String>,
}

impl CoordinatorEventActionDecided {
    /// The fields without a default. The others have theirs.
    pub fn new(action_id: String, decision: CoordinatorActionDecision) -> Self {
        Self {
            action_id,
            decision,
            mandate_id: None,
            note: None,
            execute_by: None,
            args_digest: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventActionStarted {
    /// The `request_mandate` action this carries out.
    pub action_id: String,
    /// The key the call is made under, derived from the action id: the receipt to reconcile by.
    pub idempotency_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventActionExecuted {
    /// The `request_mandate` action this carries out.
    pub action_id: String,
    /// When the daemon made the call: at or after the approval, strictly before `executeBy`, not after this event.
    pub started_at: String,
    pub outcome: CoordinatorActionOutcome,
    /// The receipt or idempotency key the call was made under, to reconcile an `unknown`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Whether the call reached the method. `false`: the daemon refused it before dispatch (the
    /// approval lapsed at `executeBy`, the approver's authority no longer held, the arguments no
    /// longer fit), so no effect was attempted; only with `failed`. Absent when nothing can tell,
    /// as after a restart.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempted: Option<bool>,
    /// `message_agent` (#1888): the step did not take the words in its running turn; they wait for
    /// its next prompt. Only with `ok`. An `action.delivery` later says how they came out, and the
    /// agent is told at the start of a turn after that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<CoordinatorEventActionExecutedHeld>,
}

impl CoordinatorEventActionExecuted {
    /// The fields without a default. The others have theirs.
    pub fn new(action_id: String, started_at: String, outcome: CoordinatorActionOutcome) -> Self {
        Self {
            action_id,
            started_at,
            outcome,
            receipt: None,
            code: None,
            attempted: None,
            held: None,
        }
    }
}

orrery_schema::string_enum! {
    /// `message_agent` (#1888): the step did not take the words in its running turn; they wait for
    /// its next prompt. Only with `ok`. An `action.delivery` later says how they came out, and the
    /// agent is told at the start of a turn after that.
    pub enum CoordinatorEventActionExecutedHeld {
        NextPrompt = "next-prompt",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventActionDelivery {
    /// The `request_mandate` action this carries out.
    pub action_id: String,
    pub outcome: CoordinatorEventActionDeliveryOutcome,
    /// The run-log event it was read from, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_seq: Option<i64>,
}

impl CoordinatorEventActionDelivery {
    /// The fields without a default. The others have theirs.
    pub fn new(action_id: String, outcome: CoordinatorEventActionDeliveryOutcome) -> Self {
        Self {
            action_id,
            outcome,
            event_seq: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum CoordinatorEventActionDeliveryOutcome {
        Sent = "sent",
        Dropped = "dropped",
        Unconfirmed = "unconfirmed",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventActionNotified {
    /// The `request_mandate` action this carries out.
    pub action_id: String,
    pub turn_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventMandateGranted {
    pub mandate_id: String,
    /// The `request_mandate` action this carries out.
    pub action_id: String,
    pub approver: String,
    pub credential_id: String,
    pub summary: String,
    pub scope: CoordinatorMandateScope,
    pub max_actions: i64,
    /// The decision deadline: an approval must be decided (by event time) strictly before it, and
    /// the daemon expires the action at or after it. Must be after the proposal.
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventMandateUsed {
    pub mandate_id: String,
    /// The `request_mandate` action this carries out.
    pub action_id: String,
    /// The runs the covered call admitted (`start_workflow`, `submit_request`).
    pub runs: Vec<String>,
}

impl CoordinatorEventMandateUsed {
    /// The fields without a default. The others have theirs.
    pub fn new(mandate_id: String, action_id: String) -> Self {
        Self {
            mandate_id,
            action_id,
            runs: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventMandateEnded {
    pub mandate_id: String,
    pub reason: CoordinatorMandateEndReason,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventWatchSet {
    pub watch_id: String,
    pub call_id: String,
    pub turn_id: String,
    pub run_id: String,
    pub until: Vec<CoordinatorWatchCondition>,
    pub credential_id: String,
    pub after: i64,
    pub max_fires: i64,
    /// The decision deadline: an approval must be decided (by event time) strictly before it, and
    /// the daemon expires the action at or after it. Must be after the proposal.
    pub expires_at: String,
    /// A watch on a linked daemon (#1900): its id in this thread (approved in it, `daemon` on a
    /// first-use action) and the store that daemon's discovery named when the watch was set, on the
    /// connection that read the run. Absent: a run of this daemon. Both or neither.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<CoordinatorWatchTarget>,
}

impl CoordinatorEventWatchSet {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        watch_id: String,
        call_id: String,
        turn_id: String,
        run_id: String,
        until: Vec<CoordinatorWatchCondition>,
        credential_id: String,
        after: i64,
        max_fires: i64,
        expires_at: String,
    ) -> Self {
        Self {
            watch_id,
            call_id,
            turn_id,
            run_id,
            until,
            credential_id,
            after,
            max_fires,
            expires_at,
            daemon: None,
            target: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventWatchFired {
    pub watch_id: String,
    pub fire_id: String,
    /// The run-log event's sequence number.
    pub event_seq: i64,
    pub condition: CoordinatorWatchCondition,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl CoordinatorEventWatchFired {
    /// The fields without a default. The others have theirs.
    pub fn new(
        watch_id: String,
        fire_id: String,
        event_seq: i64,
        condition: CoordinatorWatchCondition,
        event: String,
    ) -> Self {
        Self {
            watch_id,
            fire_id,
            event_seq,
            condition,
            event,
            step_run_id: None,
            detail: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventWatchLink {
    pub watch_id: String,
    pub state: CoordinatorEventWatchLinkState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_heard_at: Option<String>,
}

impl CoordinatorEventWatchLink {
    /// The fields without a default. The others have theirs.
    pub fn new(watch_id: String, state: CoordinatorEventWatchLinkState) -> Self {
        Self {
            watch_id,
            state,
            last_heard_at: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum CoordinatorEventWatchLinkState {
        Unreachable = "unreachable",
        Reachable = "reachable",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventWatchEnded {
    pub watch_id: String,
    pub reason: CoordinatorWatchEndReason,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventWatchWithheld {
    pub watch_id: String,
    pub fire_id: String,
    pub reason: CoordinatorFireWithheldReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

impl CoordinatorEventWatchWithheld {
    /// The fields without a default. The others have theirs.
    pub fn new(watch_id: String, fire_id: String, reason: CoordinatorFireWithheldReason) -> Self {
        Self {
            watch_id,
            fire_id,
            reason,
            turn_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventActionWithdrawn {
    /// The `request_mandate` action this carries out.
    pub action_id: String,
}

impl Serialize for CoordinatorEventActionWithdrawn {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("actionId", &self.action_id)?;
        map.serialize_entry("reason", "watch-turn")?;
        map.end()
    }
}

impl CoordinatorEventActionWithdrawn {
    pub const REASON: &'static str = "watch-turn";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventUserNotified {
    pub call_id: String,
    pub turn_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<CoordinatorNotifyLink>,
}

impl CoordinatorEventUserNotified {
    /// The fields without a default. The others have theirs.
    pub fn new(call_id: String, turn_id: String, title: String) -> Self {
        Self {
            call_id,
            turn_id,
            title,
            body: None,
            link: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventThreadSummarized {
    /// The last journal event the summary covers: before this event, never before an earlier summary's.
    pub through_seq: i64,
    /// The configured agent whose model wrote it (`coordinator.agent`).
    pub agent_id: Option<String>,
    /// The turn whose session wrote it.
    pub turn_id: Option<String>,
    pub text: String,
}

impl Serialize for CoordinatorEventThreadSummarized {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("throughSeq", &self.through_seq)?;
        map.serialize_entry("writtenBy", "model")?;
        if let Some(value) = &self.agent_id {
            map.serialize_entry("agentId", value)?;
        }
        if let Some(value) = &self.turn_id {
            map.serialize_entry("turnId", value)?;
        }
        map.serialize_entry("text", &self.text)?;
        map.end()
    }
}

impl CoordinatorEventThreadSummarized {
    pub const WRITTEN_BY: &'static str = "model";
}

impl CoordinatorEventThreadSummarized {
    /// The fields without a default. The others have theirs.
    pub fn new(through_seq: i64, text: String) -> Self {
        Self {
            through_seq,
            agent_id: None,
            turn_id: None,
            text,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorEventThreadRedacted {
    ThreadOpened(CoordinatorEventThreadRedactedThreadOpened),
    Other(CoordinatorEventThreadRedactedOther),
}

impl<'de> Deserialize<'de> for CoordinatorEventThreadRedacted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("was").and_then(Value::as_str) {
            Some("thread.opened") => types::read(value).map(Self::ThreadOpened),
            Some("thread.renamed")
            | Some("thread.closed")
            | Some("message.user")
            | Some("message.agent")
            | Some("turn.started")
            | Some("turn.finished")
            | Some("turn.interrupted")
            | Some("tool.called")
            | Some("tool.result")
            | Some("tool.delivered")
            | Some("memory.briefed")
            | Some("memory.withheld")
            | Some("action.proposed")
            | Some("action.decided")
            | Some("action.started")
            | Some("action.executed")
            | Some("action.delivery")
            | Some("action.notified")
            | Some("mandate.granted")
            | Some("mandate.used")
            | Some("mandate.ended")
            | Some("watch.set")
            | Some("watch.fired")
            | Some("watch.ended")
            | Some("watch.withheld")
            | Some("watch.link")
            | Some("action.withdrawn")
            | Some("user.notified")
            | Some("thread.summarized") => types::read(value).map(Self::Other),
            _ => Err(types::unknown_tag("CoordinatorEventThreadRedacted", "was", &value)),
        }
    }
}

impl CoordinatorEventThreadRedacted {
    pub fn was(&self) -> &'static str {
        match self {
            Self::ThreadOpened(_) => "thread.opened",
            Self::Other(inner) => inner.was.as_str(),
        }
    }

    pub fn purged_at(&self) -> &str {
        match self {
            Self::ThreadOpened(inner) => &inner.purged_at,
            Self::Other(inner) => &inner.purged_at,
        }
    }
}

impl From<CoordinatorEventThreadRedactedThreadOpened> for CoordinatorEventThreadRedacted {
    fn from(value: CoordinatorEventThreadRedactedThreadOpened) -> Self {
        Self::ThreadOpened(value)
    }
}

impl From<CoordinatorEventThreadRedactedOther> for CoordinatorEventThreadRedacted {
    fn from(value: CoordinatorEventThreadRedactedOther) -> Self {
        Self::Other(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventThreadRedactedThreadOpened {
    pub thread_id: String,
    pub owner: String,
    pub purged_at: String,
}

impl Serialize for CoordinatorEventThreadRedactedThreadOpened {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("was", "thread.opened")?;
        map.serialize_entry("threadId", &self.thread_id)?;
        map.serialize_entry("owner", &self.owner)?;
        map.serialize_entry("purgedAt", &self.purged_at)?;
        map.end()
    }
}

impl CoordinatorEventThreadRedactedThreadOpened {
    pub const WAS: &'static str = "thread.opened";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorEventThreadRedactedOther {
    pub was: CoordinatorEventThreadRedactedOtherWas,
    pub purged_at: String,
}

orrery_schema::string_enum! {
    pub enum CoordinatorEventThreadRedactedOtherWas {
        ThreadRenamed = "thread.renamed",
        ThreadClosed = "thread.closed",
        MessageUser = "message.user",
        MessageAgent = "message.agent",
        TurnStarted = "turn.started",
        TurnFinished = "turn.finished",
        TurnInterrupted = "turn.interrupted",
        ToolCalled = "tool.called",
        ToolResult = "tool.result",
        ToolDelivered = "tool.delivered",
        MemoryBriefed = "memory.briefed",
        MemoryWithheld = "memory.withheld",
        ActionProposed = "action.proposed",
        ActionDecided = "action.decided",
        ActionStarted = "action.started",
        ActionExecuted = "action.executed",
        ActionDelivery = "action.delivery",
        ActionNotified = "action.notified",
        MandateGranted = "mandate.granted",
        MandateUsed = "mandate.used",
        MandateEnded = "mandate.ended",
        WatchSet = "watch.set",
        WatchFired = "watch.fired",
        WatchEnded = "watch.ended",
        WatchWithheld = "watch.withheld",
        WatchLink = "watch.link",
        ActionWithdrawn = "action.withdrawn",
        UserNotified = "user.notified",
        ThreadSummarized = "thread.summarized",
    }
}

/// `CoordinatorThreadIdSchema`
pub static COORDINATOR_THREAD_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 428);
/// `RefId`
pub static REF_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 429);
/// `CoordinatorTimeSchema`
pub static COORDINATOR_TIME_SCHEMA: Schema = Schema::at(&super::GRAPH, 430);
/// `CoordinatorDigestSchema`
pub static COORDINATOR_DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 431);
/// `CoordinatorActionArgsSchema`
pub static COORDINATOR_ACTION_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 432);
/// `CoordinatorViaSchema`
pub static COORDINATOR_VIA_SCHEMA: Schema = Schema::at(&super::GRAPH, 435);
/// `Refs`
pub static REFS_SCHEMA: Schema = Schema::at(&super::GRAPH, 437);
/// `CoordinatorOriginSchema`
pub static COORDINATOR_ORIGIN_SCHEMA: Schema = Schema::at(&super::GRAPH, 445);
/// `CoordinatorTurnCauseSchema`
pub static COORDINATOR_TURN_CAUSE_SCHEMA: Schema = Schema::at(&super::GRAPH, 446);
/// `CoordinatorTurnEndSchema`
pub static COORDINATOR_TURN_END_SCHEMA: Schema = Schema::at(&super::GRAPH, 447);
/// `CoordinatorTurnStatusSchema`
pub static COORDINATOR_TURN_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 448);
/// `CoordinatorToolOutcomeSchema`
pub static COORDINATOR_TOOL_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 449);
/// `CoordinatorToolDeliverySchema`
pub static COORDINATOR_TOOL_DELIVERY_SCHEMA: Schema = Schema::at(&super::GRAPH, 450);
/// `CoordinatorActionEffectSchema`
pub static COORDINATOR_ACTION_EFFECT_SCHEMA: Schema = Schema::at(&super::GRAPH, 451);
/// `CoordinatorActionDecisionSchema`
pub static COORDINATOR_ACTION_DECISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 452);
/// `CoordinatorActionStatusSchema`
pub static COORDINATOR_ACTION_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 453);
/// `CoordinatorActionOutcomeSchema`
pub static COORDINATOR_ACTION_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 454);
/// `MandateTarget`
pub static MANDATE_TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 455);
/// `CoordinatorMandateScopeSchema`
pub static COORDINATOR_MANDATE_SCOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 462);
/// `CoordinatorMandateRequestSchema`
pub static COORDINATOR_MANDATE_REQUEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 466);
/// `CoordinatorMandateEndReasonSchema`
pub static COORDINATOR_MANDATE_END_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 467);
/// `CoordinatorWatchConditionSchema`
pub static COORDINATOR_WATCH_CONDITION_SCHEMA: Schema = Schema::at(&super::GRAPH, 468);
/// `WatchTarget`
pub static WATCH_TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 469);
/// `CoordinatorWatchRunArgsSchema`
pub static COORDINATOR_WATCH_RUN_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 474);
/// `CoordinatorNotifyLinkSchema`
pub static COORDINATOR_NOTIFY_LINK_SCHEMA: Schema = Schema::at(&super::GRAPH, 477);
/// `CoordinatorNotifyUserArgsSchema`
pub static COORDINATOR_NOTIFY_USER_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 482);
/// `CoordinatorWatchEndReasonSchema`
pub static COORDINATOR_WATCH_END_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 483);
/// `CoordinatorFireWithheldReasonSchema`
pub static COORDINATOR_FIRE_WITHHELD_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 484);
/// `CoordinatorWatchTargetSchema`
pub static COORDINATOR_WATCH_TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 486);
/// `FireDetail`
pub static FIRE_DETAIL_SCHEMA: Schema = Schema::at(&super::GRAPH, 487);
/// `FireEvent`
pub static FIRE_EVENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 488);
/// `Title`
pub static TITLE_SCHEMA: Schema = Schema::at(&super::GRAPH, 489);
/// `Code`
pub static CODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 490);
/// `Note`
pub static NOTE_SCHEMA: Schema = Schema::at(&super::GRAPH, 491);
/// `CoordinatorEventSchema`
pub static COORDINATOR_EVENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 620);
orrery_schema::parsed!(CoordinatorVia, COORDINATOR_VIA_SCHEMA);
orrery_schema::parsed!(CoordinatorOrigin, COORDINATOR_ORIGIN_SCHEMA);
orrery_schema::parsed!(CoordinatorMandateScope, COORDINATOR_MANDATE_SCOPE_SCHEMA);
orrery_schema::parsed!(CoordinatorMandateRequest, COORDINATOR_MANDATE_REQUEST_SCHEMA);
orrery_schema::parsed!(CoordinatorWatchRunArgs, COORDINATOR_WATCH_RUN_ARGS_SCHEMA);
orrery_schema::parsed!(CoordinatorNotifyLink, COORDINATOR_NOTIFY_LINK_SCHEMA);
orrery_schema::parsed!(CoordinatorNotifyUserArgs, COORDINATOR_NOTIFY_USER_ARGS_SCHEMA);
orrery_schema::parsed!(CoordinatorWatchTarget, COORDINATOR_WATCH_TARGET_SCHEMA);
orrery_schema::parsed!(CoordinatorEvent, COORDINATOR_EVENT_SCHEMA);
