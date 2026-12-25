//! What the engine reads a session's tool-call telemetry through (#1000), from
//! packages/agents/src/hook-telemetry.ts: a spool's `attach`, `drain` and `finish`. An in-process
//! hook (the Claude Agent SDK route, #1123) has no spool file and hands its lines over through the
//! same three calls.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{LocalBoxFuture, Result};

use super::model::HookTelemetryLine;

/// What one drain found, besides the lines it handed on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookTelemetryDrainReport {
    /// Lines that passed validation and were handed to the consumer.
    pub accepted: i64,
    /// Lines dropped as invalid: too long, not JSON, not a v1 line.
    pub rejected: i64,
    /// Valid lines dropped: past the session's line limit, or the consumer failed to keep them.
    pub dropped: i64,
    /// The spool is no longer the file Orrery made, or is not a regular file: it is not read again.
    pub refused: Option<String>,
}

/// Receives each drain's valid lines, in spool order. Its failure drops them; it is never retried.
pub type HookTelemetryConsumer = Rc<dyn Fn(Vec<HookTelemetryLine>) -> LocalBoxFuture<'static, Result<()>>>;

#[async_trait(?Send)]
pub trait HookTelemetrySource {
    /// Set who receives validated lines. Lines drained before a consumer is attached are dropped.
    fn attach(&self, consumer: HookTelemetryConsumer);
    /// Read what the hook appended since the last drain. Serialized; never fails.
    async fn drain(&self) -> HookTelemetryDrainReport;
    /// The session is over: one last drain (a partial last line counts as rejected), then the spool
    /// is removed if it is still the file Orrery made. Idempotent; never fails.
    async fn finish(&self) -> HookTelemetryDrainReport;
}
