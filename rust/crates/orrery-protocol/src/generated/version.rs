//! Generated from packages/protocol/src/version.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

/// 2.179 (#2440, one-off workflows; incubating flag `one-off-workflows`) adds optional `oneOff` (the
/// task and the graph's digest) and `turnLimit` (`{ max }` agent turns over the run and those below
/// it) to `RunSummaryView`, both from the root run's `run.created`. The shapes of the coordinator's
/// `check_one_off_workflow` and `run_one_off_workflow` tools are in `one-off.ts`; no method is new.
/// 2.172-2.178 are assigned to other changes, so a daemon at 2.179 does not by that alone have
/// them. An addition.
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion { major: 2, minor: 179 };

/// The oldest daemon this build's clients work with on the current major, which is what they
/// offer in `hello` instead of `PROTOCOL_VERSION`. The minor rule refuses a daemon older in
/// minor than the client's offer, so offering this build's own minor would strand every daemon
/// on an earlier minor of the same major the moment a desktop updates.
///
/// Raise its minor only when the app starts to depend *unconditionally* on something that
/// minor added. A feature behind a capability or `hello.methods` does not need it: an older
/// daemon simply does not advertise it. 2.1 adds only the daemon's reading of `fallback`,
/// which a client never needs, so a 2.1 app still offers 2.0 and reaches shipped 2.0 daemons.
pub const CLIENT_PROTOCOL: ProtocolVersion = ProtocolVersion { major: 2, minor: 0 };

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolVersion {
    pub major: i64,
    pub minor: i64,
}

/// `ProtocolVersionSchema`
pub static PROTOCOL_VERSION_SCHEMA: Schema = Schema::at(&super::GRAPH, 14);
orrery_schema::parsed!(ProtocolVersion, PROTOCOL_VERSION_SCHEMA);
