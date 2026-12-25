//! Tests of the coordinator over a daemon, in one program: the coordinator suites of
//! packages/daemon/test that call it over the wire, each in the module of its name, with
//! peers-principal-1890.test.ts, and the daemon's half of mcp-ui-tools-1973.test.ts and
//! mcp-ui-security-1975.test.ts of packages/integrations (`views_tools`). `daemon` is the daemon they all
//! talk to, `fixture` the store it reads (packages/daemon/test/fixture.ts), and `coordinated` the
//! coordinator service on it.

mod coordinated;
mod daemon;
mod fixture;
mod linked_daemons;
mod memory;
mod memory_tools;
mod methods;
mod peers_principal;
mod preset;
mod publish;
mod reads;
mod relay;
mod run_tools;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/scripted.rs"]
mod scripted;
mod service;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/support.rs"]
mod support;
mod views;
mod views_tools;
mod workflow_drafts;
