//! Generated from packages/protocol/src/version.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

/// 2.200 (#1819) lets a Windows or macOS daemon report its CPU and memory in the
/// `operator.hostResources` snapshot: the sources `node-os-cpus` and `node-os-memory`, and a
/// `freeBytes` of null where the system reports available memory only (Windows). The snapshot is a
/// closed shape, so they are sent only to a client that asks with the new optional
/// `operator.hostResources` parameter `protocol` at 2.200 or later; anyone else is told, as before,
/// that the platform is unsupported. `dashboard.overview` takes the same parameter for a hub's read
/// of a member. A daemon without the parameter refuses it, so a daemon that takes it lists the two
/// methods in the new optional `hostReadingMethods` of `hello` and `operator.discover`, and a client
/// sends it only then, never on the strength of a minor. 2.184-2.199 are assigned to other changes, so
/// a daemon at 2.200 does not by that alone have them. An addition.
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion { major: 2, minor: 200 };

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
