//! `agent.memory.marked` (#1401) is new in 2.16: a client reading events in an older protocol never
//! receives it, so its closed event union does not fail on it.

use orrery_protocol::event_support::EVENT_TYPES_SINCE;
use orrery_protocol::version::ProtocolVersion;
use orrery_protocol::{PROTOCOL_VERSION, event_type_readable};

#[test]
fn agent_memory_marked_is_withheld_from_a_2_15_reader_and_readable_from_2_16() {
    const MARKED: &str = "agent.memory.marked";
    let since: Vec<_> = EVENT_TYPES_SINCE.iter().filter(|(name, ..)| *name == MARKED).collect();
    assert_eq!(since, [&(MARKED, 2, 16)]);
    assert!(!event_type_readable(
        MARKED,
        Some(&ProtocolVersion { major: 2, minor: 15 })
    ));
    assert!(!event_type_readable(MARKED, None));
    assert!(event_type_readable(MARKED, Some(&PROTOCOL_VERSION)));
}
