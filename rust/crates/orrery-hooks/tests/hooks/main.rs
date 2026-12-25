//! The hooks core (docs/hooks.md, experimental flag `hooks`): the tests of
//! packages/engine/test/hooks-*.test.ts.

mod dispatcher;
mod envelope;
#[path = "../lifecycle/fixtures.rs"]
#[allow(dead_code, reason = "shared with the lifecycle tests")]
mod fixtures;
mod support;
mod vectors;
