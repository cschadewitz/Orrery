//! Generated from packages/core/src/events/hook-ran.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

/// Every decision any hook event takes (`HOOK_DECISION_VALUES`). There is no `allow`.
pub const HOOK_RAN_DECISIONS: &[&str] = &["continue", "ask", "deny", "block", "retry", "fail", "hold"];

/// How one hook run ended, as the run log shows it (docs/hooks.md "Observability").
pub const HOOK_RAN_OUTCOMES: &[&str] = &["ok", "blocked", "failed", "timeout", "skipped"];

/// The most hooks that run at one gate (`HOOK_LIMITS.hooksPerGate`).
pub const HOOK_RAN_HOOKS_PER_GATE: i64 = 8;

orrery_schema::string_enum! {
    /// What the end of a command hook still assures when it was only `observed` (#2073). `job`: Windows
    /// showed the hook's Job Object with no process left and its pipes closed. That covers every process
    /// in the job, not one the hook was written to start under a process outside it, so it is not the
    /// `verified` of a Linux pid namespace.
    pub enum HookAssurance {
        Job = "job",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookRanPayload {
    /// The hook's reference, which names it uniquely.
    pub hook_ref: String,
    /// Its id as declared.
    pub hook_id: String,
    /// The lifecycle event it ran for.
    pub event: String,
    /// The delivery's id (`hd_` and 26 base32 digits): the same on every attempt and redelivery.
    pub delivery_id: String,
    /// The step the event was about, when it was about one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    /// The hook's handler kind; absent when the hook could no longer be found (removed, no context).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handler: Option<HookRanPayloadHandler>,
    pub outcome: HookRanPayloadOutcome,
    /// What the hook's answer counted as, at a gate. Absent for an observe event, which takes only `continue`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookRanPayloadDecision>,
    /// Why it failed or was skipped, by fixed code (the hook journal's, or a gate's `HOOK_GATE_*`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    /// Attempts started; 0 when it was skipped before one.
    pub attempts: i64,
    /// Whether the hook may have seen this delivery before (an attempt after the first).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub redelivery: bool,
    /// What was shown of the end of everything the hook started (the runner's `completion`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion: Option<HookRanPayloadCompletion>,
    /// What an `observed` end still assures (protocol 2.201). A reader without it sees `observed` alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assurance: Option<HookAssurance>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub exit_code: Option<Option<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
}

impl HookRanPayload {
    /// The fields without a default. The others have theirs.
    pub fn new(
        hook_ref: String,
        hook_id: String,
        event: String,
        delivery_id: String,
        outcome: HookRanPayloadOutcome,
        attempts: i64,
    ) -> Self {
        Self {
            hook_ref,
            hook_id,
            event,
            delivery_id,
            step_run_id: None,
            handler: None,
            outcome,
            decision: None,
            reason_code: None,
            attempts,
            redelivery: false,
            completion: None,
            assurance: None,
            exit_code: None,
            duration_ms: None,
        }
    }
}

/// A hook that made a permission decision stricter (`agent.permission.rule.hooks`): which hook,
/// and what it said. Only `ask` and `deny`: a hook never loosens a decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookStricterEntry {
    pub hook_ref: String,
    pub hook_id: String,
    pub decision: HookStricterEntryDecision,
}

/// A hook's reference: `daemon/\<id>`, `workflow/\<workflowId>/\<id>` or
/// `node/\<workflowId>/\<nodeId>/\<id>` (`hookRef` in `../hooks/ref.ts`). Unique in a daemon.
pub type HookRef = String;

/// A hook's own id, unique only within its scope's list (`HookIdSchema`).
pub type HookRanId = String;

/// A lifecycle event's name (`HOOK_EVENTS`).
pub type HookRanEventName = String;

/// A fixed reason code: Orrery's own, never text a hook or an error wrote.
pub type HookReasonCode = String;

orrery_schema::string_enum! {
    /// The hook's handler kind; absent when the hook could no longer be found (removed, no context).
    pub enum HookRanPayloadHandler {
        Command = "command",
        Http = "http",
        Mcp = "mcp",
        Orrery = "orrery",
    }
}

orrery_schema::string_enum! {
    pub enum HookRanPayloadOutcome {
        Ok = "ok",
        Blocked = "blocked",
        Failed = "failed",
        Timeout = "timeout",
        Skipped = "skipped",
    }
}

orrery_schema::string_enum! {
    /// What the hook's answer counted as, at a gate. Absent for an observe event, which takes only `continue`.
    pub enum HookRanPayloadDecision {
        Continue = "continue",
        Ask = "ask",
        Deny = "deny",
        Block = "block",
        Retry = "retry",
        Fail = "fail",
        Hold = "hold",
    }
}

orrery_schema::string_enum! {
    /// What was shown of the end of everything the hook started (the runner's `completion`).
    pub enum HookRanPayloadCompletion {
        Verified = "verified",
        Observed = "observed",
        Unknown = "unknown",
        NotStarted = "not-started",
    }
}

orrery_schema::string_enum! {
    pub enum HookStricterEntryDecision {
        Ask = "ask",
        Deny = "deny",
    }
}

/// `HookRefSchema`
pub static HOOK_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 383);
/// `HookRanIdSchema`
pub static HOOK_RAN_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 384);
/// `HookRanEventNameSchema`
pub static HOOK_RAN_EVENT_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 385);
/// `HookReasonCodeSchema`
pub static HOOK_REASON_CODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 386);
/// `HookAssuranceSchema`
pub static HOOK_ASSURANCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 387);
/// `HookRanPayloadSchema`
pub static HOOK_RAN_PAYLOAD_SCHEMA: Schema = Schema::at(&super::GRAPH, 403);
/// `HookStricterEntrySchema`
pub static HOOK_STRICTER_ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 405);
orrery_schema::parsed!(HookRanPayload, HOOK_RAN_PAYLOAD_SCHEMA);
orrery_schema::parsed!(HookStricterEntry, HOOK_STRICTER_ENTRY_SCHEMA);
