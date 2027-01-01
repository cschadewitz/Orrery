//! Playbook for the scripted agent: what to write for each artifact kind it is asked to deliver.
//! Entries are consumed in order per kind across prompts (the last one repeats), which lets a test
//! model "reviewer asks for changes, then approves" without any LLM.

use std::collections::HashMap;

use indexmap::IndexMap;
use orrery_base::{Json, JsonObject};
use orrery_model::PeerPresence;
use serde::{Deserialize, Serialize};

/// One MCP tool call the agent makes over MCP over ACP (#1853, #376): to a server Orrery declared
/// for the session (`{ type: "acp" }` in `session/new`), by name. The agent advertises MCP over ACP
/// only when the playbook says `mcpOverAcp` (or `ORRERY_MCP_OVER_ACP=1`). Each call is appended to
/// the prompt log as `{ sessionId, turn, mcpCall }`. By default only safe metadata is logged (server,
/// tool, argument names, the outcome and the answer's size); the arguments and the answer's text,
/// JSON or error are logged only with `mcpTrace: "full"`, for tests whose values are all synthetic.
///
/// Placeholders in string arguments:
/// - `{peer:<label>}`: the id of the peer with that label in the last `peers_list` answer;
/// - `"{received}"` as a whole array item or value: the message ids of the last `inbox_read` answer;
/// - `"{receipt}"` as a whole value: the last `inbox_read` answer's receipt, for `inbox_ack`;
/// - `{var:NAME}`: the playbook's own `vars.NAME`: synthetic test values, never the process's
///   environment, so a fixture beside credential-bearing sessions cannot read or log them.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpCall {
    /// The declared server's name. Default: Orrery's peer server.
    #[serde(default = "peers_server")]
    pub server: String,
    pub tool: String,
    #[serde(default)]
    pub arguments: JsonObject,
    /// When this call fails: in a deliverable's `mcpCalls`, stop the calls and the deliverable; in
    /// `turnCalls`, stop the calls and end the turn before any deliverable is written.
    #[serde(default)]
    pub stop_on_error: bool,
    /// For `peers_list`: repeat the call (every 100 ms, for up to 30 s) until a peer with this label
    /// is in its answer, so a test does not depend on which of two parallel sessions registered
    /// first. The last answer is the one logged.
    pub until_peer: Option<String>,
    /// With `untilPeer`: repeat until that peer also has this presence. A message sent before a peer's
    /// turn began goes with its prompt, by design, and its `inbox_wait` then finds nothing: a test whose
    /// peer must take the message through its tools waits for `listening` before it sends.
    pub until_presence: Option<PeerPresence>,
}

fn peers_server() -> String {
    "orrery-peers".to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Elicit {
    pub message: String,
    pub mode: Option<String>,
    pub url: Option<String>,
    pub requested_schema: Option<Json>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetConfig {
    pub config_id: String,
    pub value: Json,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct PlaybookEntry {
    /// Front-matter data; merged into the artifact's YAML header.
    pub data: Option<JsonObject>,
    /// Markdown body. Supports {kind}, {path}, {n} (1-based occurrence), {prompt} and {extract}
    /// placeholders, and {env:NAME}: the agent process's environment variable (empty when unset).
    pub body: Option<String>,
    /// Full raw content (overrides data/body).
    pub content: Option<String>,
    /// Hand in the bytes of this file as they are: a deliverable that is not text (#2535). Overrides
    /// `content`.
    pub file: Option<String>,
    /// Do not write the file (simulates a missing deliverable).
    pub skip: bool,
    /// Text the agent "says" before writing; the same placeholders as `body`.
    pub say: Option<String>,
    /// A regular expression run on the prompt; `{extract}` is its first capture group (empty when
    /// it does not match). Lets a test have the agent repeat one part of its task on its own.
    pub extract: Option<String>,
    /// Ask the client for permission before writing (exercises the permission path).
    pub ask_permission: bool,
    /// Stable source path to ask about independently of the attempt-specific report path.
    pub permission_path: Option<String>,
    /// Ask the client a question before writing (#1133, #1169): an ACP `elicitation/create` with
    /// this message and schema (mode `form` unless given). What came back, as JSON, is the
    /// `{answer}` placeholder; a refused request is `error:<code>`.
    pub elicit: Option<Elicit>,
    /// Return this stop reason instead of `end_turn`.
    pub stop_reason: Option<StopReason>,
    pub delay_ms: Option<u64>,
    /// Never finish the turn and ignore `session/cancel` (simulates a wedged agent).
    pub hang: bool,
    /// Change one of the session's own config options during the turn and announce it with an
    /// unsolicited `config_option_update` (simulates an agent switching model by itself).
    pub set_config: Option<SetConfig>,
    /// Tool calls over MCP over ACP made before this deliverable is written. A cancel during them
    /// leaves the entry unconsumed, like a cancel during `delayMs`.
    ///
    /// With a state file, deliverables are written under that file's lock, and these calls run
    /// inside it. Every agent sharing the state file waits for them, so a blocking call
    /// (`inbox_wait`) or one that depends on another agent's call deadlocks. Put such calls in
    /// `turnCalls`, which run outside the lock.
    pub mcp_calls: Vec<McpCall>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum McpTrace {
    /// The prompt log keeps each call's server, tool, argument names, outcome and answer size.
    #[default]
    Metadata,
    /// Also its arguments and its answer's text, JSON or error, for tests whose values are all
    /// synthetic.
    Full,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Playbook {
    pub kinds: HashMap<String, Vec<PlaybookEntry>>,
    pub default: PlaybookEntry,
    /// Text emitted at the start of every turn.
    pub greeting: String,
    /// Sleep between updates to mimic streaming.
    pub delay_ms: u64,
    /// Session config options advertised in `session/new` (a model list, a mode, …). Each session
    /// gets its own copy; `session/set_config_option` updates that copy's `currentValue`.
    pub config_options: Option<Vec<Json>>,
    /// Advertise MCP over ACP (`mcpCapabilities.acp`) at `initialize`, so Orrery may hand the session
    /// its own servers (the peer tools, project memory) over the ACP connection (#704, #1398, #376).
    pub mcp_over_acp: bool,
    /// Start the stdio MCP servers `session/new` declares (a `command`, its `args` and `env`), as an
    /// agent without MCP over ACP does (#1855: `orrery mcp --toolset peers`): each is started while
    /// `session/new` is answered, initialized and asked for its tools, and `turnCalls` and `mcpCalls`
    /// reach it by name when no server of that name was declared over ACP. Each is stopped when the
    /// agent exits. Off by default, so a test that declares a server it never means to run is
    /// unaffected.
    pub stdio_mcp: bool,
    /// Tool calls made at the start of each turn of a session, before any deliverable: the first
    /// list in the first turn, the second in the second, and none after the last (an inbox turn, a
    /// follow-up). Runs whether or not the prompt has a deliverables block.
    pub turn_calls: Vec<Vec<McpCall>>,
    /// Synthetic values for `{var:NAME}` placeholders in MCP call arguments.
    pub vars: IndexMap<String, String>,
    pub mcp_trace: McpTrace,
}

impl Default for Playbook {
    fn default() -> Self {
        Playbook {
            kinds: HashMap::new(),
            default: PlaybookEntry::default(),
            greeting: "Scripted agent: reading deliverables.".to_owned(),
            delay_ms: 0,
            config_options: None,
            mcp_over_acp: false,
            stdio_mcp: false,
            turn_calls: Vec::new(),
            vars: IndexMap::new(),
            mcp_trace: McpTrace::Metadata,
        }
    }
}
