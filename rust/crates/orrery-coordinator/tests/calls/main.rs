//! Tests of the calls the gateway makes on this daemon, in one program: packages/daemon/test/coordinator-
//! {answers,injection,preset,publish,run-tools,views-recorded,workflow-drafts}-*.test.ts, and one-off.ts against recorded answers. What needs the
//! operator reads of a daemon is not here.

mod answers;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../remote/daemon.rs"]
mod daemon;
mod gate;
mod injected;
mod injection;
mod one_off;
mod preset;
mod publish;
mod run_tools;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/scripted.rs"]
mod scripted;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/support.rs"]
mod support;
mod views;
mod workflow_drafts;
