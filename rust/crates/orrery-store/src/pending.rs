//! Stand-ins for types that other pieces write or generate. Each goes as soon as the real one lands;
//! the names are the same.

use indexmap::IndexMap;
use orrery_base::{Json, OrreryError, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// `Schema.parse(raw)`, but for the schema's own checks: SCHEMA's validator is still to come.
pub(crate) fn parse<T: DeserializeOwned>(raw: Json) -> Result<T> {
    orrery_js::json::from_value(raw).map_err(OrreryError::foreign)
}

macro_rules! stand_ins {
    ($($name:ident)*) => {
        $(
            #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
            #[serde(transparent)]
            pub struct $name(pub Json);
        )*
    };
}

// orrery-core
stand_ins! { MemoryState PeerEventDraft PeerLimits PeerScopeState }

// What follows is generated from this crate's own schemas, once the generator covers them.

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkItemClaim {
    pub work_item_id: String,
    /// The run whose fan-out owns the item (the dispatching parent, not the child run).
    pub run_id: String,
    /// The branch key within that run's fan-out; a second branch for the same item is not the owner.
    pub branch: String,
    /// The step run that took the claim. Informational: a later attempt of the same node still owns it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    pub at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lease {
    /// What is held. The engine uses `run:<runId>`; the namespace is the caller's to choose.
    pub resource: String,
    /// Opaque id of the *attachment* that holds it - one per Orchestrator instance, not per
    /// process: re-acquiring with the same holder id refreshes rather than conflicts, so a
    /// resumed or re-entered run does not fight itself.
    pub holder: String,
    /// Where the holder runs. `pid` is only meaningful together with `host`.
    pub pid: i64,
    pub host: String,
    pub acquired_at: String,
    /// Last heartbeat. The lease has lapsed once this is older than `ttlMs`.
    pub renewed_at: String,
    pub ttl_ms: i64,
    /// New writers use this TTL; the disk ttlMs is a legacy-visible no-takeover fence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guarded_ttl_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guarded_host: Option<String>,
    /// Attachment incarnation, retained by a live same-holder refresh only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guarded_id: Option<String>,
    /// Free-form, for operators staring at `orrery leases`: the command, the run's workflow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionSensitivity {
    pub sensitive_names: Vec<String>,
    pub secrets: Vec<Json>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionInputs {
    pub sensitive_names: Vec<String>,
    pub secrets: Vec<Json>,
    pub run_id: String,
    pub workflow_id: String,
    pub workflow_version: String,
    pub vars: IndexMap<String, Json>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitivity_refs: Option<Vec<String>>,
}
