//! The protocol compatibility window (#880), on the daemon's side of `hello`.
//!
//! The window this build ships and the negotiation are in `tests/wire.rs`, against the TypeScript's
//! recorded answers. What goes through `hello` itself is in
//! `crates/orrery-server/tests/it/protocol_window.rs`.

use orrery_protocol::version::ProtocolVersion;
use orrery_protocol::{ProtocolRelation, daemon_relation, window_of};

#[test]
fn tells_a_client_which_of_its_two_protocols_a_daemon_answered_in() {
    let v = |major, minor| ProtocolVersion { major, minor };
    let window = window_of(v(3, 2), Some(v(2, 4))).unwrap();
    assert_eq!(daemon_relation(&v(3, 2), &window), Some(ProtocolRelation::Current));
    assert_eq!(daemon_relation(&v(2, 4), &window), Some(ProtocolRelation::Previous));
    assert_eq!(daemon_relation(&v(2, 3), &window), None);
    assert_eq!(daemon_relation(&v(1, 10), &window), None);
}
