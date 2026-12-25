//! Which protocol first carries each event type that was added after 2.0 (#357 review).
//!
//! `runs.events` pages and `event.appended` frames hold events, and a client parses them with the
//! event schema it was built with: a closed union, so a type it has never seen fails the whole page
//! or frame. A client therefore says which protocol it reads events in, and a daemon withholds the
//! types that came later. Absent means 2.0, the oldest client of this major. A withheld event keeps
//! its place in the sequence.

use crate::generated::version::ProtocolVersion;
use crate::version::reads;

pub use crate::generated::event_support::*;

/// Event types newer than the 2.0 schema, and the version that introduced each: type, major, minor.
pub const EVENT_TYPES_SINCE: &[(&str, i64, i64)] = &[
    // An operator's side-effect review of a step attempt (#357).
    ("step.effect.reviewed", 2, 5),
    // Claude's edits in an interrupted step: observed, and restored on request (#1139).
    ("agent.file.observed", 2, 63),
    ("step.files.restore.started", 2, 63),
    ("step.files.restored", 2, 63),
    // A person's live control of a running agent session (#1144, #1181).
    ("agent.session.controlled", 2, 70),
    // A mark an agent left on the record (#1401; experimental flag `project-memory`).
    ("agent.memory.marked", 2, 16),
    // Peer messages handed to an agent (#376, #377; experimental flag `peer-collaboration`): ids,
    // counts and mode, never bodies.
    ("agent.peer.delivered", 2, 100),
    // One hook's run, or skip, for an event in the run (#1938; experimental flag `hooks`).
    ("hook.ran", 2, 131),
];

/// Whether a client reading events in `reader` (2.0 when absent) can parse an event of `event_type`.
pub fn event_type_readable(event_type: &str, reader: Option<&ProtocolVersion>) -> bool {
    let Some((_, major, minor)) = EVENT_TYPES_SINCE.iter().find(|(name, ..)| *name == event_type) else {
        return true;
    };
    reads(
        reader.unwrap_or(&ProtocolVersion { major: 2, minor: 0 }),
        *major,
        *minor,
    )
}
