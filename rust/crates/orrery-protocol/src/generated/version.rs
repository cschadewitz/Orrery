//! Generated from packages/protocol/src/version.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

/// 2.183 (#2380) adds the optional `reads` to `hello`'s params: the protocol whose replies the client
/// can parse, which is its own build's `PROTOCOL_VERSION`. `protocol` cannot say it, because clients
/// offer the oldest daemon they work with (`CLIENT_PROTOCOL`, 2.0), so a container deployment (2.160)
/// was withheld from every one of them. `reads` never takes part in the negotiation, and an older
/// daemon ignores it. Numbered while 2.172-2.178 and 2.180-2.182 were assigned to other work. An addition.
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion { major: 2, minor: 183 };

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
