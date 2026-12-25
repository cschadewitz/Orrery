//! Tests of the coordinator over a daemon, in one program: packages/daemon/test/coordinator-
//! methods-1880.test.ts, and the first cases of coordinator-service-1881.test.ts. `daemon` is the daemon
//! they and the suites to come talk to, `fixture` the store it reads (packages/daemon/test/fixture.ts),
//! and `coordinated` the coordinator service on it.

mod coordinated;
mod daemon;
mod fixture;
mod methods;
mod reads;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/scripted.rs"]
mod scripted;
mod service;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/support.rs"]
mod support;
