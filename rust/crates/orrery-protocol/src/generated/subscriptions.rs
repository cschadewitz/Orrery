//! Generated from packages/protocol/src/subscriptions.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use serde::Deserialize;
use serde::Serialize;

use super::agents::AgentView;
use super::config::{ConfigDocument, ConfigGenerationStatus};
use super::inputs::{InputAgent, InputKind};
use super::live_input::LiveDecisionTarget;
use super::status::DisplayStatus;
use super::version::ProtocolVersion;
use super::views::ViewError;
use orrery_model::generated::events_events::{AgentUpdateSummary, OrreryEvent};
use orrery_model::generated::model_run::{GateOption, RunOutcome};

pub const SUBSCRIBE_METHOD: &str = "subscribe";

pub const UNSUBSCRIBE_METHOD: &str = "unsubscribe";

/// The path a daemon upgrades a WebSocket on. Part of the wire contract rather than the
/// daemon's own business: a client has to know where to connect, and `packages/app` may not
/// import `@orrery/daemon` (ADR 0008). `/rpc` and `/health` stay ordinary HTTP on the same port.
pub const SOCKET_PATH: &str = "/socket";

pub const NOTIFICATION_METHODS: &[&str] = &[
    "run.changed",
    "step.changed",
    "agent.update",
    "input.opened",
    "input.answered",
    "input.invalidated",
    "event.appended",
    "agent.changed",
    "workflows.changed",
    "config.changed",
    "plan.changed",
    "memory.changed",
    "peers.changed",
    "coordinator.changed",
    "coordinator.update",
    "triggers.changed",
    "hooks.changed",
    "dashboard.invalidated",
    "dashboard.signin.changed",
    "coordinator.relay.call",
    "ui.changed",
    "evals.changed",
];

pub const RUN_CHANGED: &str = "run.changed";

pub const STEP_CHANGED: &str = "step.changed";

pub const AGENT_UPDATE: &str = "agent.update";

pub const INPUT_OPENED: &str = "input.opened";

pub const INPUT_ANSWERED: &str = "input.answered";

pub const INPUT_INVALIDATED: &str = "input.invalidated";

pub const EVENT_APPENDED: &str = "event.appended";

pub const AGENT_CHANGED: &str = "agent.changed";

pub const WORKFLOWS_CHANGED: &str = "workflows.changed";

pub const CONFIG_CHANGED: &str = "config.changed";

pub const PLAN_CHANGED: &str = "plan.changed";

pub const MEMORY_CHANGED: &str = "memory.changed";

pub const TRIGGERS_CHANGED: &str = "triggers.changed";

pub const UI_CHANGED: &str = "ui.changed";

pub const EVALS_CHANGED: &str = "evals.changed";

/// What a `plan.changed` frame says has moved. Coarse on purpose: one kind per *area* of the
/// plan surface, so a schedule table repaints because the schedule changed and not because a
/// journal line was written.
pub const PLAN_CHANGE_KINDS: &[&str] = &["items", "dependencies", "risks", "decisions", "schedule", "journal"];

orrery_schema::string_enum! {
    pub enum NotificationMethod {
        RunChanged = "run.changed",
        StepChanged = "step.changed",
        AgentUpdate = "agent.update",
        InputOpened = "input.opened",
        InputAnswered = "input.answered",
        InputInvalidated = "input.invalidated",
        EventAppended = "event.appended",
        AgentChanged = "agent.changed",
        WorkflowsChanged = "workflows.changed",
        ConfigChanged = "config.changed",
        PlanChanged = "plan.changed",
        MemoryChanged = "memory.changed",
        PeersChanged = "peers.changed",
        CoordinatorChanged = "coordinator.changed",
        CoordinatorUpdate = "coordinator.update",
        TriggersChanged = "triggers.changed",
        HooksChanged = "hooks.changed",
        DashboardInvalidated = "dashboard.invalidated",
        DashboardSigninChanged = "dashboard.signin.changed",
        CoordinatorRelayCall = "coordinator.relay.call",
        UiChanged = "ui.changed",
        EvalsChanged = "evals.changed",
    }
}

/// `run.changed` - a run entered a new state. One per `run.*` event, so a list row can be
/// repainted without re-reading the run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunChangedParams {
    pub subscription_id: String,
    pub run_id: String,
    /// The cursor: sequence number, within `runId`, of the event behind this notification.
    pub seq: i64,
    /// The event's own timestamp, not the moment the frame was sent.
    pub at: String,
    pub status: DisplayStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunOutcome>,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ViewError>,
}

impl RunChangedParams {
    /// The fields without a default. The others have theirs.
    pub fn new(
        subscription_id: String,
        run_id: String,
        seq: i64,
        at: String,
        status: DisplayStatus,
        event: String,
    ) -> Self {
        Self {
            subscription_id,
            run_id,
            seq,
            at,
            status,
            outcome: None,
            event,
            reason: None,
            error: None,
        }
    }
}

/// `step.changed` - one step run entered a new state. `step.scheduled` is the first a client
/// hears of a step, so that one carries enough (`nodeId`, `nodeType`, `attempt`) to draw a
/// new row; the rest only carry what changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepChangedParams {
    pub subscription_id: String,
    pub run_id: String,
    /// The cursor: sequence number, within `runId`, of the event behind this notification.
    pub seq: i64,
    /// The event's own timestamp, not the moment the frame was sent.
    pub at: String,
    pub step_run_id: String,
    pub status: DisplayStatus,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iteration: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub will_retry: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ViewError>,
}

impl StepChangedParams {
    /// The fields without a default. The others have theirs.
    pub fn new(
        subscription_id: String,
        run_id: String,
        seq: i64,
        at: String,
        step_run_id: String,
        status: DisplayStatus,
        event: String,
    ) -> Self {
        Self {
            subscription_id,
            run_id,
            seq,
            at,
            step_run_id,
            status,
            event,
            node_id: None,
            node_type: None,
            attempt: None,
            iteration: None,
            waiting_on: None,
            will_retry: None,
            error: None,
        }
    }
}

/// `agent.update` - the coalesced output of one step's agent. `seq` is the last event in the
/// batch and `fromSeq` the first, so a client that appends `updates` in order ends up with
/// exactly the log, and a client resuming from `seq` loses nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUpdateParams {
    pub subscription_id: String,
    pub run_id: String,
    /// The cursor: sequence number, within `runId`, of the event behind this notification.
    pub seq: i64,
    /// The event's own timestamp, not the moment the frame was sent.
    pub at: String,
    pub step_run_id: String,
    pub session_id: String,
    pub from_seq: i64,
    pub updates: Vec<AgentUpdateSummary>,
}

/// `input.opened` - a step is asking a person something; the attention surface's push.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputOpenedParams {
    pub subscription_id: String,
    pub run_id: String,
    /// The cursor: sequence number, within `runId`, of the event behind this notification.
    pub seq: i64,
    /// The event's own timestamp, not the moment the frame was sent.
    pub at: String,
    pub step_run_id: String,
    pub request_id: String,
    pub kind: InputKind,
    pub question: String,
    pub options: Vec<GateOption>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<InputAgent>,
}

impl InputOpenedParams {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        subscription_id: String,
        run_id: String,
        seq: i64,
        at: String,
        step_run_id: String,
        request_id: String,
        kind: InputKind,
        question: String,
        options: Vec<GateOption>,
    ) -> Self {
        Self {
            subscription_id,
            run_id,
            seq,
            at,
            step_run_id,
            request_id,
            kind,
            question,
            options,
            agent: None,
        }
    }
}

/// `input.answered` - that ask was settled, by this client or another one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputAnsweredParams {
    pub subscription_id: String,
    pub run_id: String,
    /// The cursor: sequence number, within `runId`, of the event behind this notification.
    pub seq: i64,
    /// The event's own timestamp, not the moment the frame was sent.
    pub at: String,
    pub step_run_id: String,
    pub request_id: String,
    pub answer: String,
}

/// An owner-local permission callback expired without an answer. No log event, seq or
/// cursor: lease loss cannot authorize an append. Reconnect uses inputs.list. Only this
/// exact identity is invalidated; replacement turns and durable gates are unaffected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputInvalidatedParams {
    pub subscription_id: String,
    pub run_id: String,
    pub target: LiveDecisionTarget,
    pub at: String,
}

/// `event.appended` - the raw log entry, for a timeline that renders events rather than
/// state. Every event type except `agent.update`, which arrives coalesced as its own
/// notification instead of once per line (see the file header).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventAppendedParams {
    pub subscription_id: String,
    pub run_id: String,
    /// The cursor: sequence number, within `runId`, of the event behind this notification.
    pub seq: i64,
    /// The event's own timestamp, not the moment the frame was sent.
    pub at: String,
    pub event: OrreryEvent,
}

/// `agent.changed` - an agent's handshake health moved. It is a member of
/// `NOTIFICATION_METHODS` and of `DaemonNotification`, and it is the only one that carries
/// neither `runId` nor `seq`.
///
/// **This reverses the decision recorded here in protocol 1.4 (#241).** That version kept
/// `agent.changed` out of the union on the argument that every member of it is a run event
/// with a resume cursor, and that admitting one without a cursor would mean either
/// fabricating a `seq` or teaching every cursor fold to special-case it. The reasoning was
/// sound and the conclusion was wrong, for three reasons that only showed up once a client
/// tried to receive one:
///
/// - **The exclusion did not remove the special case, it hid it.** The app's fold guarded on
/// `notification.params.runId === this.opts.params.runId`, which on a store-wide
/// subscription compares `undefined` with `undefined` and is therefore already true. Had
/// `agent.changed` reached it, `undefined` would have been folded into the cursor. The fold
/// had to learn `typeof params.seq === "number"` either way; being in the union is what
/// makes the type system say so at the one site that matters instead of leaving it to a
/// client to notice.
/// - **A second parser is a second channel.** `parseAgentChanged` meant every consumer needed
/// two entry points, two routes and two unsubscribes for one socket. The renderer's
/// `createNotificationStream` routes by method over one subscription; a push outside the
/// union could only be reached by a parallel path beside it, which is the duplication the
/// stream exists to prevent.
/// - **"Not in the union" reads as "not a notification".** `parseNotification` dropped it, so
/// in practice the frame reached no client at all: the daemon sent something nothing could
/// receive. A method a client is expected to handle belongs where a client looks for methods.
///
/// What the old rationale got right survives as a property of this schema rather than as an
/// exclusion: there is still no cursor, still nothing to replay, and still no run. A client
/// reconnecting re-reads `agents.list` - the current answer is one call away - and `since`
/// still refuses to travel without a `runId`.
///
/// The daemon's half is unchanged: it sends this only to subscriptions that did **not** scope
/// themselves to a run, because an agent is a property of the process and a run screen would
/// only be woken by work it is not showing. It is pushed from a **listener** on the health
/// tracker rather than a poll, and it fires on the two things that change what a card says: a
/// handshake that succeeded and one that failed, whoever caused them. It does **not** fire on
/// `lastSeenAt` moving - that advances with every batch of agent output, and a frame per batch
/// is the firehose the `agent.update` coalescing exists to prevent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentChangedParams {
    pub subscription_id: String,
    /// When the health was recorded, by the daemon's clock. Not a cursor.
    pub at: String,
    /// The agent as `agents.list` would now report it.
    pub agent: AgentView,
}

/// `workflows.changed` - a workflow definition on disk is not what it was. Like
/// `agent.changed` it is about the process rather than about a run, so it carries neither
/// `runId` nor `seq` and there is nothing to resume from: a client re-reads `workflows.get`.
///
/// **Nothing emits this yet, and that is deliberate (#174).** Orrery loads workflows once, at
/// bootstrap, from the glob in `orrery.config.yaml`; there is no file watcher and no reload
/// path, so a daemon has no cheap moment at which it could honestly say a workflow changed.
/// Inventing a watcher to fill this in would be a runtime feature smuggled in behind a
/// notification, and polling every workflow file to find out would be the firehose the agent
/// batching exists to prevent.
///
/// It is defined now so the viewer (#177) can subscribe to it from the version it ships in,
/// and so the editor (#181, v0.6.0) - which *does* have the moment, because publishing a
/// draft is a write the daemon performs - has the frame to send rather than a protocol bump
/// in the middle of a feature. A client that subscribes today simply never hears one, which
/// is indistinguishable from a workflow nobody edited.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowsChangedParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed: Option<bool>,
    pub subscription_id: String,
    /// The workflow id, or a nested graph's `parent::node`.
    pub id: String,
    /// The version the definition carries *after* the change.
    pub version: String,
    /// When the daemon saw the change, by its own clock. Not a cursor.
    pub at: String,
}

impl WorkflowsChangedParams {
    /// The fields without a default. The others have theirs.
    pub fn new(subscription_id: String, id: String, version: String, at: String) -> Self {
        Self {
            removed: None,
            subscription_id,
            id,
            version,
            at,
        }
    }
}

/// `config.changed` - one of the two configuration documents was written. Another method
/// with neither `runId` nor `seq`, and it follows `agent.changed` above in every respect:
/// it is in `NOTIFICATION_METHODS` and in `DaemonNotification` so one parser and one
/// subscription reach it, there is nothing to replay, and a client reconnecting re-reads
/// `config.get` rather than resuming from a cursor.
///
/// It fires on a successful `config.set` **and** when Orrery writes the sidecar itself - an
/// `inputs.answer` with `always` appends a standing grant (ADR 0009), and a config screen
/// that only heard about its own writes would show a stale policy the moment a run answered
/// a prompt. Both writers announce, which is what makes "the sidecar is machine-written" a
/// thing a person can watch happen rather than discover.
///
/// It deliberately carries no `text`: a document can be large, the frame is pushed to every
/// store-wide subscriber, and `revision` is enough to know that what is held is stale. A
/// client that cares re-reads `config.get`; a client that finds `revision` equal to the one
/// it already has - its own write, echoed back - does nothing at all.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigChangedParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<ConfigChangedParamsKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<ConfigGenerationStatus>,
    pub subscription_id: String,
    /// Which document moved.
    pub document: ConfigDocument,
    /// That document's new `revision`; `""` if it was deleted. Compare, then re-read.
    pub revision: String,
    /// Absolute path of the file that was written.
    pub path: String,
    /// When the daemon wrote it, by the daemon's clock. Not a cursor.
    pub at: String,
}

impl ConfigChangedParams {
    /// The fields without a default. The others have theirs.
    pub fn new(subscription_id: String, document: ConfigDocument, revision: String, path: String, at: String) -> Self {
        Self {
            kind: None,
            generation: None,
            subscription_id,
            document,
            revision,
            path,
            at,
        }
    }
}

orrery_schema::string_enum! {
    pub enum PlanChangeKind {
        Items = "items",
        Dependencies = "dependencies",
        Risks = "risks",
        Decisions = "decisions",
        Schedule = "schedule",
        Journal = "journal",
    }
}

/// `plan.changed` - something in a plan moved. Another notification with no `runId`, and
/// for the same reason as `agent.changed`: a plan outlives every run in it, so there is no
/// run to scope it to and no run cursor to resume from.
///
/// It is folded from the **plan journal** (`PlanEventListener`, `packages/store/src/plan-store.ts`),
/// which every mutation in `PlanService` appends to, so a change made by a CLI beside the
/// daemon is *not* announced - a journal listener hears this process's writes. That is the
/// same boundary the run stream already has (#196), and it is why a client treats this as
/// "repaint what I hold" rather than as the only way it learns anything.
///
/// Three properties it keeps deliberately:
///
/// - **It never reads the store.** `kinds` is derived from the journal entry's `type` alone,
/// the same way `notificationsFor` derives a run notification from an event. A push that
/// had to project a schedule would make every plan write pay for every subscriber.
/// - **`seq` is the journal's, not a run's.** It is per plan, monotonic and gap-free, so a
/// client can tell a frame it has already folded from a new one. `subscribe({ since })`
/// still refuses to travel without a `runId`: there is no plan replay, and the current
/// answer is one `schedule.get` away.
/// - **Several kinds may arrive at once.** One journal entry can be both a decision and the
/// schedule that now differs because of it, and folding that into two frames would make a
/// client repaint twice for one act.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanChangedParams {
    pub subscription_id: String,
    pub plan_id: String,
    /// Never empty. Which areas a client holding this plan should consider stale.
    pub kinds: Vec<PlanChangeKind>,
    /// The plan journal's sequence number for the entry behind this frame. Not a run cursor.
    pub seq: i64,
    /// The journal entry's own timestamp, not the moment the frame was sent.
    pub at: String,
}

/// `memory.changed` - project memory changed (#1397, protocol 2.15; experimental flag
/// `project-memory`). Store-wide subscriptions only, sent only to a subscriber holding
/// `memory.read`, and only by a daemon with the flag on. It names no entry, and is sent only for
/// a change that can alter what that subscriber sees: one touching a shared entry or their own
/// person's. Another person's own entries are not even heard of. A client re-reads `memory.list`. Like `plan.changed` it hears
/// this process's writes. A 2.14 client drops it as a method it does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryChangedParams {
    pub subscription_id: String,
    /// When the change was made, by the daemon's clock. Not a cursor.
    pub at: String,
}

/// `triggers.changed` - a feedback trigger changed (#1852, protocol 2.79; experimental flag
/// `feedback-triggers`). Store-wide subscriptions only, sent only to a subscriber holding
/// `triggers.read`, and only by a daemon with the flag on and the trigger stores wired. `kind` says
/// what changed: the binding itself, its source's health, one pull request's lane, or one effect.
/// The frame carries ids only, never reviewer text; a client re-reads `triggers.get`. A coordinator
/// follows a batch to its published commit by `batchId` and `effectId`. Like `plan.changed` it hears
/// this process's writes. A 2.78 client drops it as a method it does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggersChangedParams {
    pub subscription_id: String,
    pub binding_id: String,
    pub kind: TriggersChangedParamsKind,
    /// `lane` and `effect`: the pull request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_number: Option<i64>,
    /// `lane` and `effect`: the batch, when the change concerns one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    /// `effect`: the effect.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect_id: Option<String>,
    /// When the change was made, by the daemon's clock. Not a cursor.
    pub at: String,
}

impl TriggersChangedParams {
    /// The fields without a default. The others have theirs.
    pub fn new(subscription_id: String, binding_id: String, kind: TriggersChangedParamsKind, at: String) -> Self {
        Self {
            subscription_id,
            binding_id,
            kind,
            pr_number: None,
            batch_id: None,
            effect_id: None,
            at,
        }
    }
}

/// `ui.changed` - one of the subscriber's own agent-designed views changed (2.141, #1967; behind
/// the incubating `agent-ui` flag, so only a daemon with the flag on sends it).
///
/// Store-wide subscriptions only, and only to a subscriber holding `ui.read`, for a view that
/// subscriber owns: a change to another principal's view is not told to them at all. It names the
/// view and the last sequence number of its journal (`seq` on the view's summary) and carries no
/// title, spec or note. There is nothing to replay: a client re-reads `ui.views.list`, where a
/// deleted view is simply absent. Like `plan.changed` it hears this process's writes. A 2.140
/// client drops it as a method it does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiChangedParams {
    pub subscription_id: String,
    pub view_id: String,
    /// The view journal's last sequence number after the change. Not a resume cursor.
    pub seq: i64,
    /// When the change was made, by the daemon's clock.
    pub at: String,
}

/// `evals.changed` - an experiment changed: a trial started, finished or was graded, or the
/// experiment started, ended, or was held or picked up again (2.176, #2474; behind the incubating
/// `evals` flag, so only a daemon with the flag on sends it).
///
/// Store-wide subscriptions only, and only to a subscriber holding `runs.read` who may see the
/// experiment. It carries its id and nothing of what changed; a client re-reads
/// `evals.experiments.get`. Several changes close together come as one frame. It hears this daemon's
/// writes, not another process's. A 2.175 client drops it as a method it does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsChangedParams {
    pub subscription_id: String,
    pub experiment_id: String,
    /// When the change was made, by the daemon's clock. Not a cursor.
    pub at: String,
}

/// `subscribe` - start a push stream on this connection. HTTP has nowhere to push to, so this
/// method only exists over the WebSocket endpoint; the daemon refuses it on `/rpc`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeParams {
    /// Only this run. Absent: every run in the store, children included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Only these notification methods. Absent or empty: all of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub methods: Option<Vec<NotificationMethod>>,
    /// Resume: replay from `since + 1` before the live stream takes over. A sequence number is
    /// per-run, so this needs a `runId` - a store-wide subscription has no single cursor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// Protocol 2.5: the protocol this client reads events in. `event.appended` frames for
    /// event types added after it are not sent (`EVENT_TYPES_SINCE`); absent means 2.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProtocolVersion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeResult {
    /// Pass to `unsubscribe`; every notification of this stream carries it.
    pub subscription_id: String,
    /// How many notifications the replay sent before the live stream took over.
    pub replayed: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsubscribeParams {
    pub subscription_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsubscribeResult {
    /// False when the id was not a live subscription - unsubscribing twice is not an error.
    pub stopped: bool,
}

orrery_schema::string_enum! {
    pub enum ConfigChangedParamsKind {
        Saved = "saved",
        Activated = "activated",
    }
}

orrery_schema::string_enum! {
    pub enum TriggersChangedParamsKind {
        Binding = "binding",
        Source = "source",
        Lane = "lane",
        Effect = "effect",
    }
}

/// `NotificationMethodSchema`
pub static NOTIFICATION_METHOD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1316);
/// `RunChangedParamsSchema`
pub static RUN_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1317);
/// `StepChangedParamsSchema`
pub static STEP_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1318);
/// `AgentUpdateParamsSchema`
pub static AGENT_UPDATE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1320);
/// `InputOpenedParamsSchema`
pub static INPUT_OPENED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1321);
/// `InputAnsweredParamsSchema`
pub static INPUT_ANSWERED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1322);
/// `InputInvalidatedParamsSchema`
pub static INPUT_INVALIDATED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1323);
/// `EventAppendedParamsSchema`
pub static EVENT_APPENDED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1324);
/// `AgentChangedParamsSchema`
pub static AGENT_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1325);
/// `WorkflowsChangedParamsSchema`
pub static WORKFLOWS_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1326);
/// `ConfigChangedParamsSchema`
pub static CONFIG_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1329);
/// `PlanChangeKindSchema`
pub static PLAN_CHANGE_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 1330);
/// `PlanChangedParamsSchema`
pub static PLAN_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1332);
/// `MemoryChangedParamsSchema`
pub static MEMORY_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1333);
/// `TriggersChangedParamsSchema`
pub static TRIGGERS_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1335);
/// `UiChangedParamsSchema`
pub static UI_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1336);
/// `EvalsChangedParamsSchema`
pub static EVALS_CHANGED_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1337);
/// `SubscribeParamsSchema`
pub static SUBSCRIBE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1340);
/// `SubscribeResultSchema`
pub static SUBSCRIBE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1341);
/// `UnsubscribeParamsSchema`
pub static UNSUBSCRIBE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1342);
/// `UnsubscribeResultSchema`
pub static UNSUBSCRIBE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1343);
/// `NOTIFICATION_PARAMS`
pub static NOTIFICATION_PARAMS: SchemaTable = SchemaTable::new(&[
    ("run.changed", &super::GRAPH, 1317),
    ("step.changed", &super::GRAPH, 1318),
    ("agent.update", &super::GRAPH, 1320),
    ("input.opened", &super::GRAPH, 1321),
    ("input.answered", &super::GRAPH, 1322),
    ("input.invalidated", &super::GRAPH, 1323),
    ("event.appended", &super::GRAPH, 1324),
    ("agent.changed", &super::GRAPH, 1325),
    ("workflows.changed", &super::GRAPH, 1326),
    ("config.changed", &super::GRAPH, 1329),
    ("plan.changed", &super::GRAPH, 1332),
    ("memory.changed", &super::GRAPH, 1333),
    ("peers.changed", &super::GRAPH, 1242),
    ("coordinator.changed", &super::GRAPH, 623),
    ("coordinator.update", &super::GRAPH, 630),
    ("triggers.changed", &super::GRAPH, 1335),
    ("hooks.changed", &super::GRAPH, 1269),
    ("dashboard.invalidated", &super::GRAPH, 1093),
    ("dashboard.signin.changed", &super::GRAPH, 1124),
    ("coordinator.relay.call", &super::GRAPH, 814),
    ("ui.changed", &super::GRAPH, 1336),
    ("evals.changed", &super::GRAPH, 1337),
]);
orrery_schema::parsed!(RunChangedParams, RUN_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(StepChangedParams, STEP_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(AgentUpdateParams, AGENT_UPDATE_PARAMS_SCHEMA);
orrery_schema::parsed!(InputOpenedParams, INPUT_OPENED_PARAMS_SCHEMA);
orrery_schema::parsed!(InputAnsweredParams, INPUT_ANSWERED_PARAMS_SCHEMA);
orrery_schema::parsed!(InputInvalidatedParams, INPUT_INVALIDATED_PARAMS_SCHEMA);
orrery_schema::parsed!(EventAppendedParams, EVENT_APPENDED_PARAMS_SCHEMA);
orrery_schema::parsed!(AgentChangedParams, AGENT_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(WorkflowsChangedParams, WORKFLOWS_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(ConfigChangedParams, CONFIG_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(PlanChangedParams, PLAN_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(MemoryChangedParams, MEMORY_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(TriggersChangedParams, TRIGGERS_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(UiChangedParams, UI_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(EvalsChangedParams, EVALS_CHANGED_PARAMS_SCHEMA);
orrery_schema::parsed!(SubscribeParams, SUBSCRIBE_PARAMS_SCHEMA);
orrery_schema::parsed!(SubscribeResult, SUBSCRIBE_RESULT_SCHEMA);
orrery_schema::parsed!(UnsubscribeParams, UNSUBSCRIBE_PARAMS_SCHEMA);
orrery_schema::parsed!(UnsubscribeResult, UNSUBSCRIBE_RESULT_SCHEMA);
