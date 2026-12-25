//! The hooks core (docs/hooks.md, experimental flag `hooks`): the tests of
//! packages/engine/test/hooks-*.test.ts.

mod completion_gates;
mod dispatcher;
mod envelope;
#[path = "../lifecycle/fixtures.rs"]
#[allow(dead_code, reason = "shared with the lifecycle tests")]
mod fixtures;
mod gates;
mod support;
mod tool_gate;
mod tool_gate_remote;
mod vectors;
