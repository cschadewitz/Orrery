//! Generated from packages/core/src/peers/tools.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use serde::Deserialize;
use serde::Serialize;

use super::peers_envelope::{PeerMessageKind, PeerPriority};

pub const PEER_TOOL_NAMES: &[&str] = &["peers_list", "peer_send", "inbox_read", "inbox_wait", "inbox_ack"];

orrery_schema::string_enum! {
    pub enum PeerToolName {
        PeersList = "peers_list",
        PeerSend = "peer_send",
        InboxRead = "inbox_read",
        InboxWait = "inbox_wait",
        InboxAck = "inbox_ack",
    }
}

/// `peers_list`: the members of the caller's groups, one page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeersListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

/// `peer_send`: one message to named participants. A reply names `in_reply_to`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerSendArgs {
    pub to: Vec<String>,
    /// Characters, bounded at the byte ceiling (a character is at least one byte); the service checks bytes.
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<PeerMessageKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<PeerPriority>,
    /// Ask for delivery into the recipient's running turn where it opted in (#1854).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steer: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_refs: Option<Vec<String>>,
    /// Absent: derived from participant, generation, turn and tool-call id, so a repeated call cannot double-send.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

impl PeerSendArgs {
    /// The fields without a default. The others have theirs.
    pub fn new(to: Vec<String>, body: String) -> Self {
        Self {
            to,
            body,
            kind: None,
            in_reply_to: None,
            thread_id: None,
            priority: None,
            steer: None,
            artifact_refs: None,
            idempotency_key: None,
        }
    }
}

/// `inbox_read`: claim and hand over waiting messages, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxReadArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
}

/// `inbox_wait`: block until a message waits or the time passes. A timeout is an answer, not an error.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxWaitArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<i64>,
}

/// `inbox_ack`: acknowledge received messages. Receipt of an acknowledgment, not agreement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxAckArgs {
    pub message_ids: Vec<String>,
    /// The `receipt` of the `inbox_read` answer that handed these messages over: proof that this
    /// answer, not an earlier one, reached the agent. With it the whole batch counts as received.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
}

impl InboxAckArgs {
    /// The fields without a default. The others have theirs.
    pub fn new(message_ids: Vec<String>) -> Self {
        Self {
            message_ids,
            receipt: None,
        }
    }
}

/// `PeerToolNameSchema`
pub static PEER_TOOL_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 2245);
/// `PeersListArgsSchema`
pub static PEERS_LIST_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2248);
/// `PeerSendArgsSchema`
pub static PEER_SEND_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2254);
/// `InboxReadArgsSchema`
pub static INBOX_READ_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2255);
/// `InboxWaitArgsSchema`
pub static INBOX_WAIT_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2256);
/// `InboxAckArgsSchema`
pub static INBOX_ACK_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2258);
/// `PEER_TOOL_ARGS`
pub static PEER_TOOL_ARGS: SchemaTable = SchemaTable::new(&[
    ("peers_list", &super::GRAPH, 2248),
    ("peer_send", &super::GRAPH, 2254),
    ("inbox_read", &super::GRAPH, 2255),
    ("inbox_wait", &super::GRAPH, 2256),
    ("inbox_ack", &super::GRAPH, 2258),
]);
orrery_schema::parsed!(PeersListArgs, PEERS_LIST_ARGS_SCHEMA);
orrery_schema::parsed!(PeerSendArgs, PEER_SEND_ARGS_SCHEMA);
orrery_schema::parsed!(InboxReadArgs, INBOX_READ_ARGS_SCHEMA);
orrery_schema::parsed!(InboxWaitArgs, INBOX_WAIT_ARGS_SCHEMA);
orrery_schema::parsed!(InboxAckArgs, INBOX_ACK_ARGS_SCHEMA);
