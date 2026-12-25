//! The coordinator's tests, in one program: packages/daemon/test/coordinator-*.test.ts.

mod action_gate;
mod held_messages;
mod idle;
mod memory;
mod rig;
mod scoped_reads;
#[allow(dead_code, reason = "each test program uses its own part of it")]
mod scripted;
mod summary_retention;
#[allow(dead_code, reason = "each test program uses its own part of it")]
mod support;
