//! Tests of the coordinator over a daemon, in one program: the coordinator suites of
//! packages/daemon/test that call it over the wire, each in the module of its name. Of
//! packages/integrations, the daemon's half: mcp-ui-tools-1973.test.ts and mcp-ui-security-1975.test.ts in
//! `views_tools`, mcp-operator-daemon.test.ts and mcp-operator-coordinator-daemon-1882.test.ts in
//! `operator_tools`. `daemon` is the daemon they all talk to, `fixture` the store it reads
//! (packages/daemon/test/fixture.ts), and `coordinated` the coordinator service on it.

// Some of these tests are for Linux or for Unix alone, and what only they use is then not used elsewhere.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

mod actions;
mod answers;
mod coordinated;
mod daemon;
mod fixture;
mod injection;
mod linked_daemons;
// No credential is issued by an enrollment on Windows: `durable_enrollment`.
#[cfg(unix)]
mod linked_watches;
mod mandates;
mod memory;
mod memory_tools;
mod methods;
mod one_off;
mod operator_tools;
mod peers_principal;
mod preset;
mod publish;
mod reads;
mod relay;
#[cfg(unix)]
mod routing;
mod run_tools;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/scripted.rs"]
mod scripted;
mod service;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/support.rs"]
mod support;
mod transports;
mod views;
mod views_tools;
mod watches;
mod workflow_drafts;
