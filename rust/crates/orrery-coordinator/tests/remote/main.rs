//! Tests of the daemons a thread is routed to, dialled links and app relays, in one program:
//! packages/daemon/test/coordinator-{linked-daemons,linked-watches,relay,relay-start,routing}-*.test.ts.

mod app;
mod daemon;
mod link;
mod linked_daemons;
mod linked_watches;
mod relay;
mod relay_start;
mod routing;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/scripted.rs"]
mod scripted;
mod service;
mod stand;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/support.rs"]
mod support;

use orrery_model::features::{OnlyFeatures, only_features};

/// The coordinator on, with its remote use, for as long as the answer is held.
fn remote_on() -> OnlyFeatures {
    only_features(&["coordinator", "coordinator-remote"])
}
