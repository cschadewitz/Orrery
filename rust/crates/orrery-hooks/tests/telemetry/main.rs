//! Diagnostics of a session's tool calls: what its native pre-tool hook says (#1000), and what its
//! agent reports itself (#1182, #1145). The tests of packages/engine/test/hook-telemetry-1000.test.ts,
//! and those of agent-reports-1182.test.ts and claude-audit-trail-1145.test.ts that need no
//! orchestrator.

mod agent_reports;
mod fakes;
#[cfg(unix)]
mod spool;
mod tool_calls;
