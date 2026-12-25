//! Tests of the daemons a thread is routed to, dialled links and app relays, in one program:
//! packages/daemon/test/coordinator-{linked-daemons,linked-watches,relay,relay-start,routing}-*.test.ts.

#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/scripted.rs"]
mod scripted;
#[allow(dead_code, reason = "each test program uses its own part of it")]
#[path = "../coordinator/support.rs"]
mod support;
