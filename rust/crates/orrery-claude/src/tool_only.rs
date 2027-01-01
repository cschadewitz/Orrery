//! Tool-only sessions on the Claude Agent SDK route (#1904, C5.1; first used by the coordinator's
//! host session, #1881). This is the first route whose agent can be left with no tools of its own:
//! Claude Code takes the set of built-in tools it starts with as an option. A session opened with
//! `tool_only` reports `own_tools_none` only because each of the following holds:
//!
//! 1. **Launch.** Claude Code starts with `tools: []` (no built-in tools at all), every built-in
//!    tool name in `disallowedTools` as well (a deny rule that also covers calls made inside
//!    Claude Code without a name lookup), no settings files (`settingSources: []`, whatever the
//!    agent's `claudeCode.settingSources` says, so no user or project hooks, commands, skills,
//!    plugins or MCP servers are read), no `plugins`, every plugin Claude Code ships built in
//!    switched off in Orrery's `--settings` layer ([`claude_sdk_tool_only_settings`]: those load
//!    whatever the settings sources say), no subagents (`agents`), and only the
//!    session's own servers as MCP (`mcpServers` with `strictMcpConfig`). Everything that would
//!    add a tool is refused before anything starts ([`claude_sdk_tool_only_problem`]): Orrery's read
//!    and step tools (#1142), the agent's MCP servers (#1125), role subagents (#1141), a typed
//!    result (#1137, which adds Claude Code's answer tool), file checkpoints, a fork, another
//!    machine (#1130) and a prewarmed spare (#1143, started before the session's tools exist).
//! 2. **Inventory, before any call and each turn.** Claude Code's `system/init` message lists the
//!    tools, MCP servers and plugins the turn runs with. The session's servers answer nothing until
//!    this Claude Code process has reported one that shows exactly its own: every tool among the
//!    session's, every MCP server its own and each of its own present, and an empty plugin list
//!    ([`claude_sdk_tool_only_breach`]; a list that is missing or not a list counts against it).
//!    That evidence belongs to the one process: a replaced or restarted Claude Code starts
//!    unverified. A tool, server or plugin beyond the session's own, a malformed report, or a turn
//!    that runs with no report first fails the turn and stops Claude Code.
//! 3. **Each call.** The permission bridge denies every tool but the session's own before
//!    anything else decides it (`tool_only` in `permission_bridge`), in the `PreToolUse` hook
//!    and in `canUseTool`, so a native tool request (`Bash`, `Edit`, `Read`) is refused even if
//!    one reached the model.
//!
//! The session's own tools are `LocalMcpServer`s (#1398) Orrery answers in this process, served to
//! Claude as in-process SDK MCP servers ([`claude_sdk_local_server`]): nothing about them, a
//! credential least of all, is in Claude Code's environment or on its command line. A call is
//! answered only in a live turn, and its signal ends with the request.
//!
//! A prompt that starts with `/` is sent after a short lead-in, so Claude Code never reads a
//! person's message as one of its slash commands.

use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, ErrorCode, OrreryError, json};
use orrery_contracts::acp::RequestError;
use orrery_contracts::agents::{LocalMcpCallContext, LocalMcpServer};
use orrery_js::json::{quote, to_value};
use orrery_js::{regexp, string};
use serde_json::{Map, Value};

use crate::adapter::{McpError, SdkMcpServer, SdkMcpTools};
use crate::js::{js_string, text_of};
use crate::mcp_servers::check_claude_sdk_mcp_servers;

/// What a tool-only session is given: its own tools, and nothing else.
#[derive(Clone)]
pub struct ClaudeSdkToolOnly {
    /// The only tools the session has, answered in Orrery's process.
    pub servers: Vec<Rc<dyn LocalMcpServer>>,
}

/// Every built-in tool Claude Code names, denied by rule in a tool-only session: the SDK's
/// `BUILTIN_TOOL_NAMES`, which the adapter also reports as it starts (compared in tests).
pub const CLAUDE_SDK_BUILTIN_TOOLS: [&str; 54] = [
    "Agent",
    "Artifact",
    "AskUserQuestion",
    "Bash",
    "ClaudeDesign",
    "CronCreate",
    "CronDelete",
    "CronList",
    "Edit",
    "EndConversation",
    "EnterPlanMode",
    "EnterWorktree",
    "ExitPlanMode",
    "ExitWorktree",
    "Glob",
    "Grep",
    "ListAgents",
    "ListMcpResourcesTool",
    "LSP",
    "Monitor",
    "NotebookEdit",
    "OfferChromeSetup",
    "PowerShell",
    "Projects",
    "propose_skills",
    "PushNotification",
    "Read",
    "ReadMcpResourceDirTool",
    "ReadMcpResourceTool",
    "ReadNotifications",
    "RemoteTrigger",
    "ReportFindings",
    "ScheduleWakeup",
    "SendFeedback",
    "SendMessage",
    "SendUserFile",
    "SendUserMessage",
    "SetGoal",
    "ShareOnboardingGuide",
    "ShowOnboardingRolePicker",
    "Skill",
    "SubagentHandback",
    "TaskCreate",
    "TaskGet",
    "TaskList",
    "TaskStop",
    "TaskUpdate",
    "TodoWrite",
    "ToolSearch",
    "WaitForMcpServers",
    "WebFetch",
    "WebSearch",
    "Workflow",
    "Write",
];

/// Claude's name for tool `tool` of in-process server `server`.
pub fn claude_sdk_mcp_tool_name(server: &str, tool: &str) -> String {
    format!("mcp__{server}__{tool}")
}

/// Claude's names for every tool of `servers`: the only tools a tool-only session may use.
pub fn claude_sdk_tool_only_names(servers: &[Rc<dyn LocalMcpServer>]) -> HashSet<String> {
    servers
        .iter()
        .flat_map(|server| {
            server
                .tools()
                .iter()
                .map(|tool| claude_sdk_mcp_tool_name(server.name(), &tool.name))
        })
        .collect()
}

/// What a tool-only session was asked for that would give Claude a tool of its own, if anything.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClaudeSdkToolOnlyAsked {
    pub orrery_read: bool,
    /// The agent's relayed MCP servers.
    pub mcp_servers: usize,
    pub subagents: usize,
    pub output_schema: bool,
    pub file_checkpoints: bool,
    pub fork: bool,
    pub remote: bool,
}

/// Why a tool-only session cannot be opened as asked, or `None`. Checked before anything starts.
pub fn claude_sdk_tool_only_problem(
    agent_id: &str,
    tool_only: &ClaudeSdkToolOnly,
    asked: ClaudeSdkToolOnlyAsked,
) -> Option<OrreryError> {
    let refuse = |what: &str| {
        Some(
            OrreryError::new(
                ErrorCode::NotSupported,
                format!(
                    "agent {agent_id} cannot open a session with no tools of its own on the Claude Agent SDK route: \
                     {what}"
                ),
            )
            .with_details(json!({ "agentId": agent_id, "reason": "tool-only-unavailable" })),
        )
    };
    if asked.remote {
        return refuse("its Claude Code runs on another machine");
    }
    if asked.orrery_read {
        return refuse("claudeCode.read: orrery gives Claude Orrery's read tool");
    }
    if asked.mcp_servers > 0 {
        return refuse("the agent's own MCP servers would be Claude's tools");
    }
    if asked.subagents > 0 {
        return refuse("role subagents run tools of their own");
    }
    if asked.output_schema {
        return refuse("a typed result adds Claude Code's answer tool");
    }
    if asked.file_checkpoints {
        return refuse("file checkpoints are for Claude Code's edit tools");
    }
    if asked.fork {
        return refuse("a fork continues a session that had tools of its own");
    }
    if let Err(error) = check_claude_sdk_mcp_servers(agent_id, tool_only.servers.iter().map(|s| s.name())) {
        return Some(error);
    }
    for server in &tool_only.servers {
        for tool in server.tools() {
            if !regexp!("^[A-Za-z0-9_-]{1,64}$").test(&tool.name) {
                return refuse(&format!("server {} has a tool named \"{}\"", server.name(), tool.name));
            }
        }
    }
    None
}

/// The plugins Claude Code ships built in (`<name>@builtin`, as `claude plugin list` names them).
/// They load with no settings file at all (`settingSources: []`, `--bare` and `--safe-mode` leave
/// them on too): Claude Code 2.1.337 and 2.1.340 report `cc-plugin-agents-md`, `-telemetry`,
/// `-privacy`, `-plugin-authoring` and `-verbs` on every start, 2.1.352 and later add `-flag` and
/// `-flag-gate` (#2401; 2.1.357 and 2.1.358 report the same ones), and the rest are ones those releases carry
/// for other conditions (an organization's managed settings, a mode). The only
/// switch Claude Code offers is per plugin, `enabledPlugins` with the full id set to `false`; an id
/// a release does not carry is ignored. A built-in plugin not named here still shows in the turn's
/// `system/init`, and [`claude_sdk_tool_only_breach`] refuses it.
const BUILTIN_PLUGINS: [&str; 25] = [
    "agents-md",
    "btw",
    "buddy",
    "claude-test",
    "diff",
    "easel",
    "example-prompts",
    "flag",
    "flag-gate",
    "hipaa-default",
    "keep-awake",
    "mermaid",
    "mods-guide",
    "plan",
    "plugin-authoring",
    "privacy",
    "promos",
    "responsive-mode",
    "sec-default",
    "telemetry",
    "terminal-progress",
    "tips",
    "title-mark",
    "verbs",
    "you-should-know",
];

/// `CLAUDE_SDK_BUILTIN_PLUGINS`: the full ids of the plugins above.
pub fn claude_sdk_builtin_plugins() -> impl Iterator<Item = String> {
    BUILTIN_PLUGINS.iter().map(|name| format!("cc-plugin-{name}@builtin"))
}

/// What a tool-only session adds to Orrery's `--settings` layer: every built-in plugin off. Spread
/// last, so nothing set before it can turn one back on.
pub fn claude_sdk_tool_only_settings() -> Map<String, Value> {
    let off: Map<String, Value> = claude_sdk_builtin_plugins()
        .map(|id| (id, Value::Bool(false)))
        .collect();
    Map::from_iter([("enabledPlugins".to_owned(), off.into())])
}

/// The Claude Code options that leave it with only `servers` as tools. Spread last over everything
/// else the session sets, so nothing it sets earlier can add a tool back.
pub fn claude_sdk_tool_only_options(plain: &mut Map<String, Value>) {
    for (name, value) in [
        ("tools", json!([])),
        ("disallowedTools", json!(CLAUDE_SDK_BUILTIN_TOOLS.as_slice())),
        ("settingSources", json!([])),
        ("plugins", json!([])),
        ("strictMcpConfig", json!(true)),
    ] {
        plain.insert(name.to_owned(), value);
    }
}

/// What in a turn's `system/init` fails to show Claude with only `allowed` tools: each tool not
/// among them, each MCP server not among `servers`, each of `servers` it does not report, each
/// plugin, and each of the three lists that is missing or not a list. Empty only on positive
/// evidence that the turn is tool-only.
pub fn claude_sdk_tool_only_breach(init: &Value, allowed: &HashSet<String>, servers: &[&str]) -> Vec<String> {
    let list = |key: &str| init.get(key).and_then(Value::as_array);
    let mut found = Vec::new();
    match list("tools") {
        None => found.push("its tools were not reported".to_owned()),
        Some(tools) => found.extend(
            tools
                .iter()
                .filter(|tool| !tool.as_str().is_some_and(|name| allowed.contains(name)))
                .map(|tool| format!("tool {}", js_string(Some(tool)))),
        ),
    }
    match list("mcp_servers") {
        None => found.push("its MCP servers were not reported".to_owned()),
        Some(reported) => {
            let mut own = HashSet::new();
            for server in reported {
                let name = server.get("name");
                match text_of(name).filter(|name| servers.contains(name)) {
                    Some(name) => {
                        own.insert(name);
                    }
                    None => found.push(format!("MCP server {}", js_string(name))),
                }
            }
            for name in servers {
                if !own.contains(name) {
                    found.push(format!("its MCP server {name} was not reported"));
                }
            }
        }
    }
    match list("plugins") {
        None => found.push("its plugins were not reported".to_owned()),
        Some(plugins) => found.extend(
            plugins
                .iter()
                .map(|plugin| format!("plugin {}", js_string(plugin.get("name")))),
        ),
    }
    found.truncate(8);
    found
}

/// A prompt's text as a tool-only session sends it: never read as one of Claude Code's slash
/// commands.
pub fn claude_sdk_tool_only_text(text: &str) -> String {
    if string::trim_start(text).starts_with('/') {
        format!("The person's message:\n{text}")
    } else {
        text.to_owned()
    }
}

/// The id of the turn under way, if there is one.
pub type LiveTurn = Rc<dyn Fn() -> Option<String>>;

/// Claude's view of one `LocalMcpServer`: an in-process SDK server answered in Orrery's process,
/// and only once `verified` says this Claude Code's inventory was shown to be the session's own.
pub fn claude_sdk_local_server(
    server: Rc<dyn LocalMcpServer>,
    live_turn: LiveTurn,
    verified: Rc<dyn Fn() -> bool>,
) -> SdkMcpServer {
    let info = server.server_info();
    SdkMcpServer {
        name: info.name.clone(),
        version: info.version.clone(),
        instructions: server.instructions().filter(|text| !text.is_empty()).map(str::to_owned),
        tools: Rc::new(LocalTools {
            server: server.clone(),
            live_turn,
            verified,
        }),
    }
}

/// Claude's view of `servers`, by the name it knows each under.
pub fn claude_sdk_local_servers(
    servers: &[Rc<dyn LocalMcpServer>],
    live_turn: &LiveTurn,
    verified: &Rc<dyn Fn() -> bool>,
) -> IndexMap<String, SdkMcpServer> {
    servers
        .iter()
        .map(|server| {
            let view = claude_sdk_local_server(server.clone(), live_turn.clone(), verified.clone());
            (server.name().to_owned(), view)
        })
        .collect()
}

struct LocalTools {
    server: Rc<dyn LocalMcpServer>,
    live_turn: LiveTurn,
    verified: Rc<dyn Fn() -> bool>,
}

/// A tool's answer that says it failed, as Claude reads it.
pub(crate) fn tool_failure(message: &str) -> Value {
    json!({ "isError": true, "content": [{ "type": "text", "text": message }] })
}

/// How the MCP server answers what a handler threw: an error that carries a numeric code keeps it.
pub(crate) fn thrown_in_tool(error: &OrreryError) -> McpError {
    match error.downcast_ref::<RequestError>() {
        Some(error) => McpError {
            code: error.code,
            message: error.message.clone(),
            data: error.data.clone(),
        },
        None => McpError {
            code: -32603,
            message: error.message().to_owned(),
            data: None,
        },
    }
}

#[async_trait(?Send)]
impl SdkMcpTools for LocalTools {
    async fn list(&self, _params: Option<Value>, _signal: AbortSignal) -> Result<Value, McpError> {
        Ok(json!({ "tools": to_value(self.server.tools()) }))
    }

    async fn call(&self, params: Value, signal: AbortSignal) -> Result<Value, McpError> {
        let name = text_of(params.get("name")).unwrap_or_default();
        if !self.server.tools().iter().any(|tool| tool.name == name) {
            return Ok(tool_failure(&format!(
                "no tool {}",
                string::slice(&quote(name), 0, Some(140))
            )));
        }
        if !(self.verified)() {
            return Ok(tool_failure(
                "Orrery has not verified that this Claude Code session has only these tools; this call was refused.",
            ));
        }
        let Some(turn_id) = (self.live_turn)() else {
            return Ok(tool_failure(
                "Orrery answers these tools only during a live turn; this call was refused.",
            ));
        };
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
        let context = LocalMcpCallContext {
            turn_id: Some(turn_id),
            ..LocalMcpCallContext::default()
        };
        match self.server.call(name, args, signal, context).await {
            Ok(answer) => {
                let mut result = Map::from_iter([("content".to_owned(), to_value(&answer.content))]);
                if answer.is_error == Some(true) {
                    result.insert("isError".to_owned(), true.into());
                }
                Ok(result.into())
            }
            Err(error) => Err(thrown_in_tool(&error)),
        }
    }
}
