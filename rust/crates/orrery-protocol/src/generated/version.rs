//! Generated from packages/protocol/src/version.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

/// 2.190 (#1407, project memory; experimental flag `project-memory`) adds `memory.history`
/// (`memory.read`): the moves one note the caller may see has made, read from the memory journal.
/// Landed after 2.201, so a daemon at 2.190 or above may not have it: a client reads
/// `hello.methods` and never the minor. An addition.
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion { major: 2, minor: 201 };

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
