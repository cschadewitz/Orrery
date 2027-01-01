//! Generated from packages/protocol/src/version.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

/// 2.201 (#2073; experimental flag `hooks`) says how a command hook on Windows ended. `hooks.test` may
/// answer `containment: "job-object"`, and its answer, a delivery in `hooks.deliveries.list` and the
/// `hook.ran` event may carry `assurance: "job"` beside `completion: "observed"`: the hook's Job Object
/// was shown empty, which is not the `verified` of a pid namespace but which Orrery accepts. The two
/// answers' schemas are strict, so both values are sent only to a client that asks with the new
/// optional parameter `assurance: true`; anyone else, and `hooks.deliveries.retry`, gets the bare
/// `observed`. An older reader of `hook.ran` drops the field and sees the same. A daemon without the
/// parameter refuses it, so the daemon names it in the new optional `hello.hookFields` and a client
/// sends it only then, never on the strength of a minor. 2.172-2.178, 2.180-2.182 and 2.184-2.199 are
/// assigned to other work, so a daemon at 2.201 does not by that alone have them. An addition.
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
