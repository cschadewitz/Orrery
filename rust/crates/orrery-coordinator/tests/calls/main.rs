//! Tests of the calls the gateway makes on this daemon, in one program: packages/daemon/test/coordinator-
//! {answers,injection,publish,run-tools,workflow-drafts}-*.test.ts.

#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/scripted.rs"]
mod scripted;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/support.rs"]
mod support;
