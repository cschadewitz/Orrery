//! `hello`, the first exchange on every connection: refinements of its schemas, and what a daemon
//! leaves out for an older reader.

use orrery_js::json::Value;
use orrery_schema::Function;

use crate::generated::version::ProtocolVersion;
use crate::version::reads;

pub use crate::generated::handshake::*;

/// Refines `HelloParamsSchema`: a fallback is the previous major and nothing else. A same-major or
/// skipped-major pair is a malformed offer, refused as such before any version is matched.
pub fn fallback_is_previous_major(params: &Value) -> bool {
    let major = |key: &str| params.get(key)?.get("major")?.as_f64();
    params.get("fallback").is_none() || major("fallback") == major("protocol").map(|major| major - 1.0)
}

/// Refines `ServerPathSchema`.
pub fn has_no_parent_segment(path: &Value) -> bool {
    path.as_str()
        .is_none_or(|path| !path.split('/').any(|segment| segment == ".."))
}

/// `z.preprocess` of `hello.capabilities` as a client reads it: a name this build does not know is
/// dropped, not refused, so a newer daemon's list never fails the handshake.
pub fn known_capabilities(names: Value) -> Value {
    let Value::Array(names) = names else { return names };
    let known = |name: &Value| name.as_str().is_none_or(|name| DaemonCapability::parse(name).is_some());
    Value::Array(names.into_iter().filter(known).collect())
}

/// Names in `DAEMON_CAPABILITIES` that released clients do not know, so a daemon never sends them
/// (#2376): their methods are in `hello.methods`.
const UNANNOUNCED_CAPABILITIES: &[DaemonCapability] = &[DaemonCapability::OperatorCommandStatus];

/// CAPABILITIES without the names a released client's handshake would fail on.
pub fn announced_capabilities(capabilities: impl IntoIterator<Item = DaemonCapability>) -> Vec<DaemonCapability> {
    capabilities
        .into_iter()
        .filter(|name| !UNANNOUNCED_CAPABILITIES.contains(name))
        .collect()
}

/// `deployment` as a client answered in `reader` may be sent it: a container deployment is left out
/// for a client older than `CONTAINER_DEPLOYMENT_SINCE`, which then sees a daemon that says nothing
/// about its installation, as before. A managed deployment is returned as it is.
pub fn deployment_for_reader(deployment: &Deployment, reader: &ProtocolVersion) -> Option<Deployment> {
    let since = CONTAINER_DEPLOYMENT_SINCE;
    let readable = match deployment {
        Deployment::Managed(_) => true,
        Deployment::Container(_) => reads(reader, since.major, since.minor),
    };
    readable.then(|| deployment.clone())
}

pub static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/handshake.ts#HelloParamsSchema",
        "a2bb1f536a203d60",
        fallback_is_previous_major,
    ),
    Function::transform(
        "protocol/src/handshake.ts#ReadCapabilitiesSchema",
        "073ecbe471a5d6c7",
        |names, _| known_capabilities(names),
    ),
    Function::is(
        "protocol/src/handshake.ts#ServerPathSchema",
        "9d324d5722d8607f",
        has_no_parent_segment,
    ),
];
