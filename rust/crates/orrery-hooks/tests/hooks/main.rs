//! The hooks core (docs/hooks.md, experimental flag `hooks`): the tests of
//! packages/engine/test/hooks-*.test.ts.

// Some of these tests are for Linux or for Unix alone, and what only they use is then not used elsewhere.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

mod acceptance_canary;
mod acceptance_gates;
mod acceptance_kill;
mod completion_gates;
mod direct_run;
mod dispatcher;
mod envelope;
#[path = "../lifecycle/fixtures.rs"]
#[allow(dead_code, reason = "shared with the lifecycle tests")]
mod fixtures;
mod gates;
mod harness;
mod http_hooks;
#[path = "../hook_runner/support.rs"]
#[allow(dead_code, reason = "shared with the command runner's tests")]
mod processes;
mod ran;
mod run_scope;
#[path = "../sink/mod.rs"]
#[allow(dead_code, reason = "shared with the http runner's tests")]
mod sink;
mod support;
mod test_run;
mod tool_gate;
mod tool_gate_remote;
mod tool_hooks;
mod vectors;
