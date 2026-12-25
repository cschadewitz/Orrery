//! Generated from packages/core/src/hooks/tool-effect.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use super::hooks_events::HookEventName;

/// The kind of an `mcp` hook's effect.
pub const HOOK_MCP_EFFECT_KIND: &str = "hook.mcp";

/// Why an `mcp` or `orrery` hook failed, by fixed code:
/// - `refused`: it could not be called as given (a timeout outside its bounds, an envelope that is not
/// this delivery's).
/// - `template-field-missing`: its template takes an envelope field this delivery's envelope lacks.
/// - `server-not-granted`: the trusting principal holds no current grant of the MCP server.
/// - `tool-not-allowed`: the operator tool is not a read tool, `cancel_run` or `pause`.
/// - `run-not-allowed`: the call would act on a run other than the one that triggered the hook, or
/// the delivery has no run for a run tool to act on.
/// - `intent-unrecorded`: the durable intent could not be written, so nothing was called.
/// - `untrusted`: the hook's trust record, read again as the last thing before the call, is not the
/// grant its trust check saw (revoked, re-trusted, or gone), so nothing was called.
/// - `connect`: the server could not be reached; nothing was called.
/// - `forbidden`: Orrery refused the operator call for the trusting principal (its credential or
/// permission as it is now).
/// - `tool-error`: the tool answered with an error.
/// - `timeout`, `cancelled`: no answer in time, or the daemon stopping.
/// - `connection-lost`: the call may have reached the server and no answer came back.
/// - `response-over-bound`: the answer was over 64 KiB.
pub const HOOK_TOOL_FAILURES: &[&str] = &[
    "refused",
    "template-field-missing",
    "server-not-granted",
    "tool-not-allowed",
    "run-not-allowed",
    "intent-unrecorded",
    "untrusted",
    "connect",
    "forbidden",
    "tool-error",
    "timeout",
    "cancelled",
    "connection-lost",
    "response-over-bound",
];

/// The intent: which delivery, attempt, hook and event; the catalog server's id and the tool's name
/// (both the definition's, which the trust hash covers); the arguments' digest and size.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookMcpEffectIntent {
    pub effect_id: String,
    pub delivery_id: String,
    pub attempt: i64,
    pub hook_ref: String,
    pub event: HookEventName,
    pub server: String,
    pub tool: String,
    /// `sha256:` of the canonical JSON of the arguments sent.
    pub input_digest: String,
    pub input_bytes: i64,
    pub created_at: String,
}

impl Serialize for HookMcpEffectIntent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("effectId", &self.effect_id)?;
        map.serialize_entry("kind", "hook.mcp")?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("attempt", &self.attempt)?;
        map.serialize_entry("hookRef", &self.hook_ref)?;
        map.serialize_entry("event", &self.event)?;
        map.serialize_entry("server", &self.server)?;
        map.serialize_entry("tool", &self.tool)?;
        map.serialize_entry("inputDigest", &self.input_digest)?;
        map.serialize_entry("inputBytes", &self.input_bytes)?;
        map.serialize_entry("createdAt", &self.created_at)?;
        map.end()
    }
}

impl HookMcpEffectIntent {
    pub const V: i64 = 1;
    pub const KIND: &'static str = "hook.mcp";
}

/// The outcome of one attempt: `success` (the tool answered without an error), `failed` (it answered
/// with one, or nothing was called after all), `uncertain` (the call may have reached the server and
/// no answer came back, or the daemon stopped between the intent and its outcome: `interrupted`).
/// `held` is kept for the outbox's shape; hooks never write it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookMcpEffectOutcome {
    pub effect_id: String,
    pub outcome: HookMcpEffectOutcomeOutcome,
    pub reason: Option<HookMcpEffectOutcomeReason>,
    /// The answer's size in bytes (its canonical JSON), when one came; never the answer.
    pub response_bytes: Option<i64>,
    pub at: String,
}

impl Serialize for HookMcpEffectOutcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("effectId", &self.effect_id)?;
        map.serialize_entry("kind", "hook.mcp")?;
        map.serialize_entry("outcome", &self.outcome)?;
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        if let Some(value) = &self.response_bytes {
            map.serialize_entry("responseBytes", value)?;
        }
        map.serialize_entry("at", &self.at)?;
        map.end()
    }
}

impl HookMcpEffectOutcome {
    pub const V: i64 = 1;
    pub const KIND: &'static str = "hook.mcp";
}

impl HookMcpEffectOutcome {
    /// The fields without a default. The others have theirs.
    pub fn new(effect_id: String, outcome: HookMcpEffectOutcomeOutcome, at: String) -> Self {
        Self {
            effect_id,
            outcome,
            reason: None,
            response_bytes: None,
            at,
        }
    }
}

orrery_schema::string_enum! {
    pub enum HookMcpEffectOutcomeOutcome {
        Success = "success",
        Failed = "failed",
        Uncertain = "uncertain",
        Held = "held",
    }
}

orrery_schema::string_enum! {
    pub enum HookMcpEffectOutcomeReason {
        Refused = "refused",
        TemplateFieldMissing = "template-field-missing",
        ServerNotGranted = "server-not-granted",
        ToolNotAllowed = "tool-not-allowed",
        RunNotAllowed = "run-not-allowed",
        IntentUnrecorded = "intent-unrecorded",
        Untrusted = "untrusted",
        Connect = "connect",
        Forbidden = "forbidden",
        ToolError = "tool-error",
        Timeout = "timeout",
        Cancelled = "cancelled",
        ConnectionLost = "connection-lost",
        ResponseOverBound = "response-over-bound",
        Interrupted = "interrupted",
    }
}

/// `DeliveryId`
pub static DELIVERY_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1999);
/// `Attempt`
pub static ATTEMPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2000);
/// `Iso`
pub static ISO_SCHEMA: Schema = Schema::at(&super::GRAPH, 2001);
/// `EffectId`
pub static EFFECT_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2002);
/// `HookMcpEffectIntentSchema`
pub static HOOK_MCP_EFFECT_INTENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2004);
/// `HookMcpEffectOutcomeSchema`
pub static HOOK_MCP_EFFECT_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 2007);
orrery_schema::parsed!(HookMcpEffectIntent, HOOK_MCP_EFFECT_INTENT_SCHEMA);
orrery_schema::parsed!(HookMcpEffectOutcome, HOOK_MCP_EFFECT_OUTCOME_SCHEMA);
