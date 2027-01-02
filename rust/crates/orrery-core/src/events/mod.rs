//! The event log is Orrery's source of truth. Every state change in a run is an appended, immutable
//! event; run state is a projection (`reduce`). This makes runs resumable after a crash, auditable
//! ("which artifact did the reviewer actually see?"), and streamable to UIs or upstream ACP clients.
//!
//! The events themselves are generated types: `orrery_model::OrreryEvent`.

mod actors;
mod event_payload;
mod reduce;
mod run_usage;
mod tool_body;

pub use actors::{public_actor, public_actors, public_event};
pub use event_payload::EventPayload;
pub use reduce::{
    RUN_SUMMARY_EVENT_TYPES, apply_event, artifacts_by_name, is_terminal, is_terminal_status, latest_step_for_node,
    pending_human_inputs, reduce_run, reduce_run_summary, run_summary,
};
pub use run_usage::{RunSpend, RunTokens, RunUsageFold, SessionSpend, SessionTokens, USAGE_EVENT_TYPES};
pub use tool_body::{tool_body_truncated, tool_call_body, tool_call_body_up_to};
