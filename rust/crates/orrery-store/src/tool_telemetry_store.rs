//! Tool-call telemetry records (#1000), kept per run and session beside the run's other data.

use async_trait::async_trait;
use orrery_base::Result;

use crate::pending::DiagnosticsRecord;

/// What to read or remove: one run, or one session of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolTelemetryScope {
    pub run_id: String,
    pub session_id: Option<String>,
}

/// Times are `Date.getTime()`: milliseconds since the epoch.
#[async_trait(?Send)]
pub trait ToolTelemetryStore {
    /// Append records. Every record must belong to the same run and session. Returns how many were
    /// kept: 0 when that run or session was deleted.
    async fn append(&self, records: Vec<DiagnosticsRecord>) -> Result<usize>;
    /// The unexpired records of a run (or one session of it), in session then ingestion order.
    /// `now` is the system clock's when absent.
    async fn list(&self, scope: &ToolTelemetryScope, now: Option<i64>) -> Result<Vec<DiagnosticsRecord>>;
    /// The runs that have any unexpired records.
    async fn runs(&self, now: Option<i64>) -> Result<Vec<String>>;
    /// Remove a run's records (or one session's), and refuse any that arrive for it later. Returns
    /// how many were removed.
    async fn delete(&self, scope: &ToolTelemetryScope) -> Result<usize>;
    /// Remove every record whose `expiresAt` is at or before `now`. Returns how many.
    async fn prune(&self, now: i64) -> Result<usize>;
}
