//! The MCP servers Orrery configures for a Codex app-server thread (#1163), and what Orrery reads
//! back about them.
//!
//! - Only the agent's own `mcp_servers` run, handed to Codex in `thread/start` and
//!   `thread/resume` (`config.mcp_servers`), never on the command line: their environment can
//!   carry secrets. Codex keeps that config in memory; nothing of it is written to its home.
//! - Each runs with `default_tools_approval_mode = "prompt"`, so every call asks, a tool its
//!   server annotates read-only included: Codex's own approval of those is off, and the ask
//!   goes through Orrery's policy as `<server>: <tool>` (`codex_ask_request`).
//! - A config file that adds a server is refused before the thread starts (#1160), and so is one
//!   that names a server Orrery configures, even disabled: its settings would merge into Orrery's.
//!   Once the thread runs, `mcpServerStatus/list` and Codex's startup reports must name Orrery's
//!   servers only; any other (a plugin's) refuses or breaks the session.
//! - A server that fails to start is reported, never silent: logged with Codex's reason and
//!   given to the session's `on_mcp_server_status`. The session goes on, as on the ACP route, and
//!   that server's calls fail.

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::{EnvValue, McpServerConfig};
use serde_json::{Map, Value};

/// A name Codex accepts for an MCP server, and that Orrery repeats in an error.
fn is_server_name(name: &str) -> bool {
    matches!(name.len(), 1..=64)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Codex's approval mode for every MCP server Orrery configures: each call asks.
pub const CODEX_MCP_APPROVAL_MODE: &str = "prompt";

/// The `config.mcp_servers` a thread of Orrery's servers starts with, or `None` for no servers.
pub fn codex_mcp_servers_config(agent_id: &str, servers: &[McpServerConfig]) -> Result<Option<Map<String, Value>>> {
    let mut config = Map::new();
    for server in servers {
        if !is_server_name(&server.name) {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                format!(
                    "agent {agent_id} has an MCP server whose name Codex does not accept; use letters, digits, \"_\" \
                     and \"-\" only"
                ),
            )
            .with_details(json!({ "agentId": agent_id })));
        }
        if config.contains_key(&server.name) {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                format!("agent {agent_id} has two MCP servers named {}", server.name),
            )
            .with_details(json!({ "agentId": agent_id, "server": server.name })));
        }
        let env: Map<String, Value> = server
            .env
            .iter()
            .filter_map(|(name, value)| match value {
                EnvValue::String(value) => Some((name.clone(), json!(value))),
                EnvValue::SecretRef(_) => None,
            })
            .collect();
        let mut entry = Map::new();
        entry.insert("command".to_owned(), json!(server.command));
        entry.insert("args".to_owned(), json!(server.args));
        if !env.is_empty() {
            entry.insert("env".to_owned(), Value::Object(env));
        }
        entry.insert("enabled".to_owned(), json!(true));
        entry.insert("default_tools_approval_mode".to_owned(), json!(CODEX_MCP_APPROVAL_MODE));
        config.insert(server.name.clone(), Value::Object(entry));
    }
    Ok((!config.is_empty()).then_some(config))
}

/// How far a server's start got, as Codex reported it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexMcpStartup {
    Starting,
    Ready,
    Failed,
    Cancelled,
}

impl CodexMcpStartup {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Self::Starting, Self::Ready, Self::Failed, Self::Cancelled]
            .into_iter()
            .find(|state| state.as_str() == text)
    }
}

/// A server's startup as Codex reported it. Codex's reason is redacted of the session's secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexMcpServerStatus {
    pub server: String,
    pub status: CodexMcpStartup,
    /// Codex's reason, for a failed start.
    pub error: Option<String>,
}

/// An `mcpServer/startupStatus/updated` payload, or what is wrong with it
/// (`codexMcpStartupProblem`). Codex's reason is as it gave it.
pub fn codex_mcp_startup(params: &Map<String, Value>) -> std::result::Result<CodexMcpServerStatus, &'static str> {
    let server = match params.get("name") {
        Some(Value::String(name)) if !name.is_empty() => name.clone(),
        _ => return Err("an MCP server status without its server"),
    };
    let status = params
        .get("status")
        .and_then(Value::as_str)
        .and_then(CodexMcpStartup::parse)
        .ok_or("an MCP server status Orrery does not know")?;
    let error = match params.get("error") {
        None | Some(Value::Null) => None,
        Some(Value::String(error)) => Some(error.clone()),
        Some(_) => return Err("an MCP server status with a malformed error"),
    };
    Ok(CodexMcpServerStatus { server, status, error })
}

/// The server Codex starts for its connectors ("apps") when the `apps` feature is on, which a
/// ChatGPT sign-in turns on by default (#2328).
pub const CODEX_APPS_SERVER: &str = "codex_apps";

/// The session flag that turns Codex's `apps` feature off. Orrery refuses any MCP server it did not
/// configure, `codex_apps` included, so with the feature on a ChatGPT-signed-in Codex could never
/// hold an Orrery session; off, the server is never started (#2328). A layer above the session's
/// flags (a managed config) can still turn it on, and the refusal below then names it.
pub const CODEX_APPS_OFF_FLAGS: [&str; 2] = ["-c", "features.apps=false"];

/// The refusal for MCP servers running in the thread that Orrery did not configure.
pub fn codex_foreign_mcp_server(agent_id: &str, names: &[String]) -> OrreryError {
    let shown: Vec<&str> = names
        .iter()
        .map(|name| {
            if is_server_name(name) {
                name.as_str()
            } else {
                "(a server whose name Orrery does not repeat)"
            }
        })
        .collect();
    let (plural, them) = if shown.len() > 1 { ("s", "them") } else { ("", "it") };
    let apps = if names.iter().any(|name| name == CODEX_APPS_SERVER) {
        format!(
            " {CODEX_APPS_SERVER} is Codex's connector server: Orrery starts Codex with the apps feature off, so a \
             managed config turns it on; set apps = false under [features] there."
        )
    } else {
        String::new()
    };
    OrreryError::new(
        ErrorCode::NotSupported,
        format!(
            "agent {agent_id}: Codex runs the MCP server{plural} {}, which Orrery did not configure. Orrery refuses the \
             session rather than let calls go to a server outside its view; remove {them} from Codex's config or \
             plugins.{apps}",
            shown.join(", ")
        ),
    )
    .with_details(json!({ "agentId": agent_id, "servers": shown, "reason": "codex-mcp-unconfigured" }))
}

/// The servers an `mcpServerStatus/list` answer names that Orrery did not configure: empty when
/// every one is Orrery's. A server not listed yet (still starting) is not a problem. A protocol
/// error for an answer Orrery cannot read.
pub fn codex_foreign_mcp_servers(agent_id: &str, answer: &Value, own: &[String]) -> Result<Vec<String>> {
    let names: Option<Vec<&str>> = answer
        .as_object()
        .and_then(|answer| answer.get("data"))
        .and_then(Value::as_array)
        .and_then(|rows| rows.iter().map(|row| row.as_object()?.get("name")?.as_str()).collect());
    let Some(names) = names else {
        return Err(OrreryError::new(
            ErrorCode::AgentProtocol,
            format!(
                "agent {agent_id}: codex app-server answered mcpServerStatus/list with a shape Orrery does not know"
            ),
        )
        .with_details(json!({ "agentId": agent_id, "method": "mcpServerStatus/list" })));
    };
    Ok(names
        .into_iter()
        .filter(|name| !own.iter().any(|own| own == name))
        .map(str::to_owned)
        .collect())
}

#[cfg(test)]
mod tests {
    use orrery_vectors::Answer;

    use super::*;

    fn failed(error: OrreryError) -> Answer {
        let details = error.details().map(|details| orrery_js::json::stringify(details));
        Answer::error(Some(error.code().as_str()), error.message(), details.as_deref())
    }

    #[test]
    fn configures_the_agents_servers_as_the_typescript_does() {
        orrery_vectors::load("codex/mcp.config").check(|case| {
            let servers: Vec<McpServerConfig> = case.input();
            match codex_mcp_servers_config("codex", &servers) {
                Ok(Some(config)) => Answer::json(&config),
                Ok(None) => Answer::undefined(),
                Err(error) => failed(error),
            }
        });
    }

    #[test]
    fn reads_a_startup_report_as_the_typescript_does() {
        orrery_vectors::load("codex/mcp.startup").check(|case| {
            let params: Map<String, Value> = case.input();
            match codex_mcp_startup(&params) {
                Ok(status) => {
                    assert_eq!(params["name"], status.server);
                    assert_eq!(params["status"], status.status.as_str());
                    assert_eq!(params.get("error").and_then(Value::as_str), status.error.as_deref());
                    Answer::undefined()
                }
                Err(problem) => Answer::json(problem),
            }
        });
    }

    #[test]
    fn names_the_servers_that_are_not_orrerys_as_the_typescript_does() {
        orrery_vectors::load("codex/mcp.foreign").check(|case| {
            let own = ["files".to_owned(), "git-hub_2".to_owned()];
            match codex_foreign_mcp_servers("codex", &case.input::<Value>(), &own) {
                Ok(names) => Answer::json(&names),
                Err(error) => failed(error),
            }
        });
        orrery_vectors::load("codex/mcp.refusal").check(|case| {
            let error = codex_foreign_mcp_server("codex", &case.input::<Vec<String>>());
            let details = error.details().expect("details");
            Answer::json(&json!([error.code().as_str(), error.message(), details]))
        });
    }
}
