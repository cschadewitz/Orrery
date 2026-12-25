//! Generated from packages/protocol/src/errors.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

pub const PROTOCOL_ERROR_CODES: &[&str] = &["PROTOCOL_VERSION", "PROTOCOL_METHOD", "PROTOCOL_MESSAGE"];

/// The refusals the control methods have and the engine has not. Each one is a client
/// mistake the daemon can name precisely, and naming it precisely is the point: the app has
/// to tell "somebody else answered this gate a second before you did" from "that option does
/// not exist" from "another process is driving this run", and the engine says `RUN_STATE` to
/// all three because a CLI reads the message and a screen cannot.
///
/// They live here rather than in `core`'s `OrreryErrorCode` because they are only ever raised
/// between processes. A code a client branches on is the wire's business.
pub const CONTROL_ERROR_CODES: &[&str] = &[
    "INPUT_ANSWERED",
    "RUN_NOT_WAITING",
    "INPUT_STALE",
    "INPUT_OPTION_UNKNOWN",
    "RUN_LEASED_ELSEWHERE",
    "CONFIG_STALE",
];

/// Reserved for daemon authentication/authorization (#328); declaring codes enables no access.
pub const AUTH_ERROR_CODES: &[&str] = &["AUTH_REQUIRED", "AUTH_INVALID", "AUTH_FORBIDDEN"];

/// The daemon dashboard's own refusal (#2005, experimental flag `daemon-dashboard`).
/// `RATE_LIMITED`: the caller made more `dashboard.*` reads than one credential or browser session
/// may in a minute. Retryable: `details` has `retryable: true` and `retryAfterMs` (dashboard.ts).
/// `WATCH_LIMITED` (#2007): the caller asked to hear invalidations while as many callers as the
/// daemon allows already do. Retryable once one of them stops: `details` names which limit.
pub const DASHBOARD_ERROR_CODES: &[&str] = &["RATE_LIMITED", "WATCH_LIMITED"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolError {
    /// An engine, protocol, control or auth code; kept as a string so a newer daemon's codes still parse.
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<IndexMap<String, Value>>,
}

impl ProtocolError {
    /// The fields without a default. The others have theirs.
    pub fn new(code: String, message: String) -> Self {
        Self {
            code,
            message,
            details: None,
        }
    }
}

/// `ProtocolErrorSchema`
pub static PROTOCOL_ERROR_SCHEMA: Schema = Schema::at(&super::GRAPH, 617);
orrery_schema::parsed!(ProtocolError, PROTOCOL_ERROR_SCHEMA);
