//! One tool call as Orrery's policy sees it (#1119), whichever route it arrived by.
//!
//! The policy (`explain_permission`), the judged lane, the protected-path check and the "always"
//! recorder decide only this shape. ACP asks, the Claude Agent SDK's `canUseTool` and hook inputs, and
//! the Codex app-server's asks (#1155) are all mapped into it, with what a route knows beyond it kept
//! in `context`, so the security-critical code exists once.
//!
//! The mapping from ACP keeps exactly what the policy reads: the agent's title (empty when it sent
//! none), its kind (`other` when it sent none), its raw input, its locations in order, and the MCP
//! tool its metadata claims. The rest (`tool_name`, `caller`, `reason`) is context a route may know.
//! The policy does not decide by it.

use orrery_contracts::acp::{RequestPermissionRequest, ToolCallUpdate};
use orrery_model::command_words::{McpToolClaim, mcp_tool_claim_of};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PolicyCall {
    /// The agent's own display title: matched by title rules, never trusted as a fact.
    pub title: String,
    /// The tool kind the agent reported (an ACP `ToolKind`), or `other`: advice, not a checked fact.
    pub kind: String,
    /// The tool's own input as the agent sent it, when it did: a command is read from
    /// `input.command`. An explicit `null` is `Some(Value::Null)`.
    pub input: Option<Value>,
    /// The paths the call says it touches, as written: relative ones read against the call's cwd.
    pub locations: Vec<String>,
    /// An MCP tool the call's metadata claims to run and Orrery cannot verify (#1021).
    pub mcp_claim: Option<McpToolClaim>,
    /// Other forms of the title the same call takes on another route (the hook's own, #1119
    /// review): a deny or an ask title rule that matches any of them holds. No allow is matched
    /// by one.
    pub title_forms: Vec<String>,
    /// Orrery cannot reproduce how an ACP ask would describe this call (its title, or the locations
    /// it would name), so a rule written against that ask may or may not hold for it (#1119
    /// review). It is decided at least as strictly as the ask would be: no allow rule decides it,
    /// a deny or ask title rule whose other conditions hold decides it, and a fallthrough `allow`
    /// asks instead (`unverified-identity`).
    pub approximate: bool,
    /// The agent's own name for the tool (`Bash`, `mcp__github__create_issue`), when the route has one.
    pub tool_name: Option<String>,
    /// Who made the call: `None` for the root agent, or the parent tool call that started the subagent.
    pub caller: Option<PolicyCaller>,
    /// Why the agent says it asks, when it says: shown to people, never decided by.
    pub reason: Option<String>,
    /// What the route was told about the call beyond what the policy reads (#1155): the directory
    /// a command runs in, how the agent itself reads the command, the network access or the MCP
    /// tool it names, a grant it asks for. Shown to people and kept with the call, never decided
    /// by: every field is the agent's own account, which Orrery has not checked unless the field
    /// says so.
    pub context: Option<PolicyCallContext>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyCaller {
    pub parent_tool_call_id: String,
}

/// A route's account of a call beyond what the policy reads (`PolicyCall.context`, #1155).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyCallContext {
    /// The directory the agent says the call runs in.
    pub cwd: Option<String>,
    /// The agent's own reading of a command, one entry per action it sees in it (Codex's parsed
    /// `commandActions`). Best-effort display: a command rule matches the command's own words,
    /// never this.
    pub command_actions: Option<Vec<PolicyCommandAction>>,
    /// Network access the call asks for, as the agent names it.
    pub network: Option<PolicyCallNetwork>,
    /// The MCP tool the call is for, as the route names it. The tool's name is the agent's claim, as
    /// are any title and description; only `server_configured` is Orrery's own check, that the server
    /// is one Orrery configured for the session (#1021, #1163).
    pub mcp: Option<PolicyCallMcp>,
    /// The call types into a command that is already running; what it types is not shown.
    pub stdin: bool,
    /// A standing grant the agent asks for (for the rest of the turn), not one call.
    pub turn_grant: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyCallNetwork {
    pub host: String,
    pub protocol: String,
}

/// Always written with `verified: false`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyCallMcp {
    pub server: String,
    pub tool: String,
    pub description: Option<String>,
    pub server_configured: bool,
}

/// One action the agent reads in a command (`PolicyCallContext.command_actions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyCommandAction {
    pub r#type: PolicyCommandActionType,
    /// The part of the command the action is.
    pub command: String,
    pub path: Option<String>,
    pub query: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyCommandActionType {
    Read,
    ListFiles,
    Search,
    Unknown,
}

impl PolicyCommandActionType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::ListFiles => "listFiles",
            Self::Search => "search",
            Self::Unknown => "unknown",
        }
    }
}

impl PolicyCallContext {
    /// The context as it is stored with the call: the fields that are set, in this order.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        if let Some(cwd) = &self.cwd {
            out.insert("cwd".into(), json!(cwd));
        }
        if let Some(actions) = &self.command_actions {
            let actions = actions.iter().map(|action| {
                let mut out = Map::new();
                out.insert("type".into(), json!(action.r#type.as_str()));
                out.insert("command".into(), json!(action.command));
                if let Some(path) = &action.path {
                    out.insert("path".into(), json!(path));
                }
                if let Some(query) = &action.query {
                    out.insert("query".into(), json!(query));
                }
                Value::Object(out)
            });
            out.insert("commandActions".into(), Value::Array(actions.collect()));
        }
        if let Some(network) = &self.network {
            out.insert(
                "network".into(),
                json!({ "host": network.host, "protocol": network.protocol }),
            );
        }
        if let Some(mcp) = &self.mcp {
            let mut tool = Map::new();
            tool.insert("server".into(), json!(mcp.server));
            tool.insert("tool".into(), json!(mcp.tool));
            if let Some(description) = &mcp.description {
                tool.insert("description".into(), json!(description));
            }
            tool.insert("verified".into(), json!(false));
            tool.insert("serverConfigured".into(), json!(mcp.server_configured));
            out.insert("mcp".into(), Value::Object(tool));
        }
        if self.stdin {
            out.insert("stdin".into(), json!(true));
        }
        if self.turn_grant {
            out.insert("grant".into(), json!({ "scope": "turn" }));
        }
        Value::Object(out)
    }
}

/// `request` as the policy reads it: the call ACP describes.
///
/// The TypeScript policy functions take a `PolicyCall` or an ACP request and map the second with
/// `asPolicyCall`. Here they take a `&PolicyCall`, and an ACP route maps first.
pub fn policy_call_from_acp(request: &RequestPermissionRequest) -> PolicyCall {
    policy_call_from_acp_tool_call(&request.tool_call)
}

/// One ACP tool call (an ask's, or one built in ACP shape) as the policy reads it.
pub fn policy_call_from_acp_tool_call(call: &ToolCallUpdate) -> PolicyCall {
    PolicyCall {
        title: call.title().unwrap_or_default().to_owned(),
        kind: call.kind().unwrap_or("other").to_owned(),
        input: call.raw_input().cloned(),
        locations: call.location_paths().into_iter().map(str::to_owned).collect(),
        mcp_claim: mcp_tool_claim_of(call.0.get("_meta")),
        ..PolicyCall::default()
    }
}

impl From<&RequestPermissionRequest> for PolicyCall {
    fn from(request: &RequestPermissionRequest) -> Self {
        policy_call_from_acp(request)
    }
}

impl From<&ToolCallUpdate> for PolicyCall {
    fn from(call: &ToolCallUpdate) -> Self {
        policy_call_from_acp_tool_call(call)
    }
}

impl PolicyCall {
    /// `commandTextOf(commandSource(call))`: the text a command rule reads.
    pub fn command_text(&self) -> Option<String> {
        orrery_model::command_words::command_text_of(Some(&self.title), self.input.as_ref())
    }

    /// `input.command`, when the input is an object that has one.
    pub fn raw_command(&self) -> Option<&Value> {
        self.input.as_ref()?.as_object()?.get("command")
    }
}
