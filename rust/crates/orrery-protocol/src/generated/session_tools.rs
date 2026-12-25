//! Generated from packages/protocol/src/session-tools.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

/// The daemon path session tokens are taken on, and the only one.
pub const SESSION_RPC_PATH: &str = "/session-rpc";

/// The environment variable that hands a session token's secret to the stdio server.
pub const SESSION_TOKEN_ENV: &str = "ORRERY_SESSION_TOKEN";

/// Instead of `SESSION_TOKEN_ENV`: an inherited file descriptor to read the secret from, once.
pub const SESSION_TOKEN_FD_ENV: &str = "ORRERY_SESSION_TOKEN_FD";

/// The daemon endpoint the stdio server calls (loopback only).
pub const SESSION_DAEMON_URL_ENV: &str = "ORRERY_DAEMON_URL";

/// Every session token's secret starts with this, so it is never mistaken for a principal credential.
pub const SESSION_TOKEN_PREFIX: &str = "orsess1";

/// `session.tools.list`: the toolset's tools, as the token's subject may use them now.
pub const SESSION_TOOLS_LIST_METHOD: &str = "session.tools.list";

pub const SESSION_TOOLSET_NAMES: &[&str] = &["peers"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: IndexMap<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionToolsListParams {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionToolsListResult {
    pub tools: Vec<SessionToolDefinition>,
}

/// A toolset's call: one tool, its arguments and the stdio server's id for the call. Each
/// toolset's own params schema may narrow it (`PeersToolCallParamsSchema`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionToolCallParams {
    pub tool: String,
    pub call_id: String,
    pub arguments: IndexMap<String, Value>,
}

/// The tool result as text (JSON, or a fixed refusal), and whether it is a tool error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionToolCallResult {
    pub text: String,
    pub is_error: bool,
}

/// `SessionToolDefinitionSchema`
pub static SESSION_TOOL_DEFINITION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2106);
/// `SessionToolsListParamsSchema`
pub static SESSION_TOOLS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2107);
/// `SessionToolsListResultSchema`
pub static SESSION_TOOLS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2109);
/// `SessionToolCallParamsSchema`
pub static SESSION_TOOL_CALL_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2110);
/// `SessionToolCallResultSchema`
pub static SESSION_TOOL_CALL_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2111);
orrery_schema::parsed!(SessionToolDefinition, SESSION_TOOL_DEFINITION_SCHEMA);
orrery_schema::parsed!(SessionToolsListParams, SESSION_TOOLS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(SessionToolsListResult, SESSION_TOOLS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(SessionToolCallParams, SESSION_TOOL_CALL_PARAMS_SCHEMA);
orrery_schema::parsed!(SessionToolCallResult, SESSION_TOOL_CALL_RESULT_SCHEMA);
