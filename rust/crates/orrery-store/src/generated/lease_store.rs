//! Generated from packages/store/src/lease-store.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lease {
    /// What is held. The engine uses `run:\<runId>`; the namespace is the caller's to choose.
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

impl Lease {
    /// The fields without a default. The others have theirs.
    pub fn new(
        resource: String,
        holder: String,
        pid: i64,
        host: String,
        acquired_at: String,
        renewed_at: String,
        ttl_ms: i64,
    ) -> Self {
        Self {
            resource,
            holder,
            pid,
            host,
            acquired_at,
            renewed_at,
            ttl_ms,
            guarded_ttl_ms: None,
            guarded_host: None,
            guarded_id: None,
            note: None,
        }
    }
}

/// `LeaseSchema`
pub static LEASE_SCHEMA: Schema = Schema::at(&super::GRAPH, 40);
orrery_schema::parsed!(Lease, LEASE_SCHEMA);
