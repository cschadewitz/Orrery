//! Stand-ins for the types SCHEMA generates from packages/core/src/model/coordinator.ts: same names,
//! same fields. Removed when the generated ones land. What is hand-written for good is in
//! `coordinator`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $text:literal),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name { $($(#[$vmeta])* #[serde(rename = $text)] $variant),* }
        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];
            pub fn as_str(self) -> &'static str { match self { $(Self::$variant => $text),* } }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) }
        }
        impl std::str::FromStr for $name {
            type Err = ();
            fn from_str(s: &str) -> Result<Self, ()> { match s { $($text => Ok(Self::$variant),)* _ => Err(()) } }
        }
    };
}

string_enum!(CoordinatorTurnCause { Message = "message", Watch = "watch" });
string_enum!(CoordinatorTurnEnd {
    Completed = "completed",
    Cancelled = "cancelled",
    Waiting = "waiting",
    Failed = "failed",
});
string_enum!(CoordinatorTurnStatus {
    Running = "running",
    Completed = "completed",
    Cancelled = "cancelled",
    Waiting = "waiting",
    Failed = "failed",
    Interrupted = "interrupted",
});
string_enum!(CoordinatorToolOutcome { Ok = "ok", Error = "error", Denied = "denied", Waiting = "waiting" });
string_enum!(CoordinatorToolDelivery {
    Delivered = "delivered",
    Withheld = "withheld",
    Unknown = "unknown",
});
string_enum!(CoordinatorActionEffect { Message = "message", Mutate = "mutate", Run = "run" });
string_enum!(CoordinatorActionDecision { Approved = "approved", Denied = "denied", Expired = "expired" });
string_enum!(CoordinatorActionStatus {
    Proposed = "proposed",
    Approved = "approved",
    Denied = "denied",
    Expired = "expired",
    Withdrawn = "withdrawn",
    Executed = "executed",
});
string_enum!(CoordinatorActionOutcome { Ok = "ok", Failed = "failed", Unknown = "unknown" });
string_enum!(CoordinatorBriefWithheldReason { Authority = "authority", Scope = "scope", TurnEnded = "turn-ended" });
string_enum!(CoordinatorMandateTool {
    StartWorkflow = "start_workflow",
    SubmitRequest = "submit_request",
    CancelRun = "cancel_run",
    ResumeRun = "resume_run",
    MessageAgent = "message_agent",
    SetSessionControl = "set_session_control",
});
string_enum!(CoordinatorMandateEndReason {
    Revoked = "revoked",
    Stopped = "stopped",
    Expired = "expired",
    Exhausted = "exhausted",
});
string_enum!(CoordinatorWatchCondition {
    Finished = "finished",
    NeedsAttention = "needs-attention",
    StepChange = "step-change",
});
string_enum!(CoordinatorWatchEndReason {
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
});
string_enum!(CoordinatorFireWithheldReason {
    Authority = "authority",
    Unreadable = "unreadable",
    LinkChanged = "link-changed",
});
string_enum!(CoordinatorActionDeliveryOutcome {
    Sent = "sent",
    Dropped = "dropped",
    Unconfirmed = "unconfirmed",
});
string_enum!(CoordinatorActionHeld { NextPrompt = "next-prompt" });
string_enum!(CoordinatorWatchLinkState { Unreachable = "unreachable", Reachable = "reachable" });
string_enum!(CoordinatorNotifyLinkKind { Run = "run", Step = "step", Workflow = "workflow" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorVia {
    pub coordinator: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mandate: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum CoordinatorOrigin {
    Person {
        principal: String,
    },
    #[serde(rename_all = "camelCase")]
    Agent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    Daemon,
}

impl CoordinatorOrigin {
    pub fn kind(&self) -> &'static str {
        match self {
            CoordinatorOrigin::Person { .. } => "person",
            CoordinatorOrigin::Agent { .. } => "agent",
            CoordinatorOrigin::Daemon => "daemon",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoordinatorMandateScope {
    pub tools: Vec<CoordinatorMandateTool>,
    #[serde(default)]
    pub workflows: Vec<String>,
    #[serde(default)]
    pub runs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CoordinatorMandateRequest {
    pub summary: String,
    pub tools: Vec<CoordinatorMandateTool>,
    #[serde(default)]
    pub workflows: Vec<String>,
    #[serde(default)]
    pub runs: Vec<String>,
    pub max_actions: i64,
    pub expires_in_minutes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CoordinatorWatchRunArgs {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Vec<CoordinatorWatchCondition>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_minutes: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CoordinatorNotifyLink {
    pub kind: CoordinatorNotifyLinkKind,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoordinatorNotifyUserArgs {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<CoordinatorNotifyLink>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CoordinatorWatchTarget {
    pub workspace_id: String,
    pub instance_id: String,
}

/// One event of a thread's journal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoordinatorEvent {
    pub id: String,
    pub seq: i64,
    pub at: String,
    pub origin: CoordinatorOrigin,
    #[serde(flatten)]
    pub body: CoordinatorEventBody,
}

/// An event before the store assigns id, seq and at. A purge's redacted event is never one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoordinatorEventInput {
    pub origin: CoordinatorOrigin,
    #[serde(flatten)]
    pub body: CoordinatorEventBody,
}

macro_rules! events {
    ($($variant:ident($payload:ident) = $text:literal),* $(,)?) => {
        /// An event's `type` and `payload`.
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "type", content = "payload")]
        pub enum CoordinatorEventBody { $(#[serde(rename = $text)] $variant($payload)),* }
        impl CoordinatorEventBody {
            pub fn r#type(&self) -> &'static str { match self { $(Self::$variant(_) => $text),* } }
        }
        $(impl From<$payload> for CoordinatorEventBody {
            fn from(payload: $payload) -> Self { Self::$variant(payload) }
        })*
    };
}

events! {
    ThreadOpened(CoordinatorThreadOpenedPayload) = "thread.opened",
    ThreadRenamed(CoordinatorThreadRenamedPayload) = "thread.renamed",
    ThreadClosed(CoordinatorThreadClosedPayload) = "thread.closed",
    MessageUser(CoordinatorMessageUserPayload) = "message.user",
    MessageAgent(CoordinatorMessageAgentPayload) = "message.agent",
    TurnStarted(CoordinatorTurnStartedPayload) = "turn.started",
    TurnFinished(CoordinatorTurnFinishedPayload) = "turn.finished",
    TurnInterrupted(CoordinatorTurnInterruptedPayload) = "turn.interrupted",
    ToolCalled(CoordinatorToolCalledPayload) = "tool.called",
    ToolResult(CoordinatorToolResultPayload) = "tool.result",
    ToolDelivered(CoordinatorToolDeliveredPayload) = "tool.delivered",
    MemoryBriefed(CoordinatorMemoryBriefedPayload) = "memory.briefed",
    MemoryWithheld(CoordinatorMemoryWithheldPayload) = "memory.withheld",
    ActionProposed(CoordinatorActionProposedPayload) = "action.proposed",
    ActionDecided(CoordinatorActionDecidedPayload) = "action.decided",
    ActionStarted(CoordinatorActionStartedPayload) = "action.started",
    ActionExecuted(CoordinatorActionExecutedPayload) = "action.executed",
    ActionDelivery(CoordinatorActionDeliveryPayload) = "action.delivery",
    ActionNotified(CoordinatorActionNotifiedPayload) = "action.notified",
    MandateGranted(CoordinatorMandateGrantedPayload) = "mandate.granted",
    MandateUsed(CoordinatorMandateUsedPayload) = "mandate.used",
    MandateEnded(CoordinatorMandateEndedPayload) = "mandate.ended",
    WatchSet(CoordinatorWatchSetPayload) = "watch.set",
    WatchFired(CoordinatorWatchFiredPayload) = "watch.fired",
    WatchLink(CoordinatorWatchLinkPayload) = "watch.link",
    WatchEnded(CoordinatorWatchEndedPayload) = "watch.ended",
    WatchWithheld(CoordinatorWatchWithheldPayload) = "watch.withheld",
    ActionWithdrawn(CoordinatorActionWithdrawnPayload) = "action.withdrawn",
    UserNotified(CoordinatorUserNotifiedPayload) = "user.notified",
    ThreadSummarized(CoordinatorThreadSummarizedPayload) = "thread.summarized",
    ThreadRedacted(CoordinatorThreadRedactedPayload) = "thread.redacted",
}

macro_rules! payload {
    ($(#[$meta:meta])* $name:ident { $($(#[$fmeta:meta])* $field:ident: $ty:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $name { $($(#[$fmeta])* pub $field: $ty),* }
    };
}

payload!(CoordinatorThreadOpenedPayload {
    thread_id: String,
    owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
});
payload!(CoordinatorThreadRenamedPayload { title: String });
payload!(#[derive(Default)] CoordinatorThreadClosedPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
});
payload!(CoordinatorMessageUserPayload { text: String });
payload!(CoordinatorMessageAgentPayload {
    turn_id: String,
    text: String
});
payload!(CoordinatorTurnStartedPayload {
    turn_id: String,
    cause: CoordinatorTurnCause,
    session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fires: Option<Vec<String>>,
});
payload!(CoordinatorTurnFinishedPayload {
    turn_id: String,
    outcome: CoordinatorTurnEnd,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
});
payload!(CoordinatorTurnInterruptedPayload {
    turn_id: String,
    reason: String
});
payload!(CoordinatorToolCalledPayload {
    turn_id: String,
    call_id: String,
    tool: String,
    args_digest: String,
    #[serde(default)]
    refs: Vec<String>,
});
payload!(CoordinatorToolResultPayload {
    call_id: String,
    outcome: CoordinatorToolOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result_digest: Option<String>,
    #[serde(default)]
    refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    covered_by: Option<String>,
});
payload!(CoordinatorToolDeliveredPayload {
    call_id: String,
    delivery: CoordinatorToolDelivery,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
});
payload!(
    #[derive(Eq)]
    CoordinatorBriefEntry {
        id: String,
        revision: String
    }
);
payload!(CoordinatorMemoryBriefedPayload {
    turn_id: String,
    session_id: String,
    hash: String,
    #[serde(default)]
    entries: Vec<CoordinatorBriefEntry>,
    bytes: i64,
});
payload!(CoordinatorMemoryWithheldPayload {
    turn_id: String,
    session_id: String,
    hash: String,
    reason: CoordinatorBriefWithheldReason,
});
payload!(CoordinatorActionProposedPayload {
    action_id: String,
    call_id: String,
    tool: String,
    effect: CoordinatorActionEffect,
    args_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    call_args_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    args: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    daemon: Option<String>,
    expires_at: String,
});
payload!(CoordinatorActionDecidedPayload {
    action_id: String,
    decision: CoordinatorActionDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mandate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    execute_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    args_digest: Option<String>,
});
payload!(CoordinatorActionStartedPayload {
    action_id: String,
    idempotency_key: String
});
payload!(CoordinatorActionExecutedPayload {
    action_id: String,
    started_at: String,
    outcome: CoordinatorActionOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attempted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    held: Option<CoordinatorActionHeld>,
});
payload!(CoordinatorActionDeliveryPayload {
    action_id: String,
    outcome: CoordinatorActionDeliveryOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    event_seq: Option<i64>,
});
payload!(CoordinatorActionNotifiedPayload {
    action_id: String,
    turn_id: String
});
payload!(CoordinatorMandateGrantedPayload {
    mandate_id: String,
    action_id: String,
    approver: String,
    credential_id: String,
    summary: String,
    scope: CoordinatorMandateScope,
    max_actions: i64,
    expires_at: String,
});
payload!(CoordinatorMandateUsedPayload {
    mandate_id: String,
    action_id: String,
    #[serde(default)]
    runs: Vec<String>,
});
payload!(CoordinatorMandateEndedPayload {
    mandate_id: String,
    reason: CoordinatorMandateEndReason
});
payload!(CoordinatorWatchSetPayload {
    watch_id: String,
    call_id: String,
    turn_id: String,
    run_id: String,
    until: Vec<CoordinatorWatchCondition>,
    credential_id: String,
    after: i64,
    max_fires: i64,
    expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    daemon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<CoordinatorWatchTarget>,
});
payload!(CoordinatorWatchFiredPayload {
    watch_id: String,
    fire_id: String,
    event_seq: i64,
    condition: CoordinatorWatchCondition,
    event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    step_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
});
payload!(CoordinatorWatchLinkPayload {
    watch_id: String,
    state: CoordinatorWatchLinkState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_heard_at: Option<String>,
});
payload!(CoordinatorWatchEndedPayload {
    watch_id: String,
    reason: CoordinatorWatchEndReason
});
payload!(CoordinatorWatchWithheldPayload {
    watch_id: String,
    fire_id: String,
    reason: CoordinatorFireWithheldReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn_id: Option<String>,
});
/// `reason` is always `watch-turn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename = "watch-turn", rename_all = "camelCase")]
pub struct CoordinatorActionWithdrawnPayload {
    pub action_id: String,
}
payload!(CoordinatorUserNotifiedPayload {
    call_id: String,
    turn_id: String,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link: Option<CoordinatorNotifyLink>,
});
/// `writtenBy` is always `model`: every reader carries that label forward.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "writtenBy", rename = "model", rename_all = "camelCase")]
pub struct CoordinatorThreadSummarizedPayload {
    pub through_seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorThreadRedactedPayload {
    #[serde(rename_all = "camelCase")]
    ThreadOpened {
        /// Always `thread.opened`.
        was: CoordinatorRedactedOpening,
        thread_id: String,
        owner: String,
        purged_at: String,
    },
    #[serde(rename_all = "camelCase")]
    Other { was: String, purged_at: String },
}

string_enum!(CoordinatorRedactedOpening { ThreadOpened = "thread.opened" });

impl CoordinatorThreadRedactedPayload {
    /// The type the event was before the purge.
    pub fn was(&self) -> &str {
        match self {
            Self::ThreadOpened { was, .. } => was.as_str(),
            Self::Other { was, .. } => was,
        }
    }

    pub fn purged_at(&self) -> &str {
        match self {
            Self::ThreadOpened { purged_at, .. } | Self::Other { purged_at, .. } => purged_at,
        }
    }
}

impl<'de> Deserialize<'de> for CoordinatorThreadRedactedPayload {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            was: String,
            thread_id: Option<String>,
            owner: Option<String>,
            purged_at: String,
        }
        let raw = Raw::deserialize(deserializer)?;
        if raw.was != "thread.opened" {
            return Ok(Self::Other {
                was: raw.was,
                purged_at: raw.purged_at,
            });
        }
        let missing = serde::de::Error::missing_field;
        Ok(Self::ThreadOpened {
            was: CoordinatorRedactedOpening::ThreadOpened,
            thread_id: raw.thread_id.ok_or_else(|| missing("threadId"))?,
            owner: raw.owner.ok_or_else(|| missing("owner"))?,
            purged_at: raw.purged_at,
        })
    }
}

// ------------------------------------------------------------------------------------- schemas

/// Until the generated schemas parse these, their checks by hand. `read` is `safeParse`: `None` is
/// any refusal.
mod checks {
    use orrery_js::{regexp, string};
    use serde_json::{Map, Value};

    use super::*;

    fn target(id: &str) -> bool {
        (1..=256).contains(&string::code_point_len(id)) && regexp!(r"^[^\s*?]+$").test(id)
    }

    fn distinct<T: PartialEq>(items: &[T]) -> bool {
        items.iter().enumerate().all(|(i, x)| !items[..i].contains(x))
    }

    fn targets(ids: &[String], max: usize) -> bool {
        ids.len() <= max && ids.iter().all(|id| target(id)) && distinct(ids)
    }

    /// JavaScript's one number type: `3.0` is an integer.
    fn whole(args: &Map<String, Value>) -> Value {
        let mut args = args.clone();
        for value in args.values_mut() {
            if let Some(number) = value.as_f64()
                && number.fract() == 0.0
                && number.abs() < 9e15
            {
                *value = Value::from(number as i64);
            }
        }
        Value::Object(args)
    }

    /// Whether a scope's targets fit its tools: each tool has something to act on, and nothing is
    /// named for no tool.
    fn scope_fits(tools: &[CoordinatorMandateTool], workflows: &[String], runs: &[String]) -> bool {
        use CoordinatorMandateTool::{StartWorkflow, SubmitRequest};
        let admits = |t: &CoordinatorMandateTool| matches!(t, StartWorkflow | SubmitRequest);
        let workflow_tools = tools.iter().any(admits);
        let run_tools = !tools.iter().all(admits);
        // A run tool may act on the runs the mandate's own admissions start, so naming none is
        // allowed then.
        (1..=6).contains(&tools.len())
            && distinct(tools)
            && targets(workflows, 20)
            && targets(runs, 50)
            && workflow_tools != workflows.is_empty()
            && !(run_tools && runs.is_empty() && !workflow_tools)
            && (run_tools || runs.is_empty())
    }

    impl CoordinatorMandateRequest {
        pub fn read(args: &Map<String, Value>) -> Option<Self> {
            let mut read: Self = serde_json::from_value(whole(args)).ok()?;
            read.summary = string::trim(&read.summary).to_owned();
            ((1..=500).contains(&string::code_point_len(&read.summary))
                && scope_fits(&read.tools, &read.workflows, &read.runs)
                && (1..=200).contains(&read.max_actions)
                && (1..=10_080).contains(&read.expires_in_minutes))
            .then_some(read)
        }
    }

    impl CoordinatorWatchRunArgs {
        pub fn read(args: &Map<String, Value>) -> Option<Self> {
            let read: Self = serde_json::from_value(whole(args)).ok()?;
            let conditions = |until: &Vec<_>| (1..=3).contains(&until.len()) && distinct(until);
            let off = read.off == Some(true);
            (target(&read.run_id)
                && read.until.as_ref().is_none_or(conditions)
                && read.off != Some(false)
                && read.expires_in_minutes.is_none_or(|m| (1..=1440).contains(&m))
                && off != read.until.is_some()
                && !(off && read.expires_in_minutes.is_some()))
            .then_some(read)
        }
    }

    impl CoordinatorNotifyUserArgs {
        pub fn read(args: &Map<String, Value>) -> Option<Self> {
            let mut read: Self = serde_json::from_value(Value::Object(args.clone())).ok()?;
            read.title = string::trim(&read.title).to_owned();
            read.body = read.body.map(|body| string::trim(&body).to_owned());
            let link = |link: &CoordinatorNotifyLink| {
                target(&link.id)
                    && link.run_id.as_deref().is_none_or(target)
                    && (link.kind == CoordinatorNotifyLinkKind::Step) == link.run_id.is_some()
            };
            ((1..=120).contains(&string::code_point_len(&read.title))
                && !read.title.contains(['\r', '\n'])
                && read
                    .body
                    .as_ref()
                    .is_none_or(|body| (1..=2_000).contains(&string::code_point_len(body)))
                && read.link.as_ref().is_none_or(link))
            .then_some(read)
        }
    }
}
