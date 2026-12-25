//! The tool calls of a playbook.

use orrery_base::{Json, JsonObject, json};
use orrery_js::json::{parse, stringify};
use orrery_model::PeerPresence;

use super::playbook::{McpCall, McpTrace};
use super::rpc::RpcError;
use super::{AGENT_NAME, Agent, Session, VERSION, append, regexp};

/// What one MCP tool call answered: its text content and error flag, or a transport-level error.
enum Outcome {
    Answered {
        text: String,
        is_error: bool,
        json: Option<Json>,
    },
    Failed(Json),
}

impl Outcome {
    fn of_tool(result: &Json) -> Self {
        let content = result["content"].as_array().into_iter().flatten();
        let texts: Vec<&str> = content
            .filter(|item| item["type"] == "text")
            .filter_map(|item| item["text"].as_str())
            .collect();
        let text = texts.join("\n");
        Outcome::Answered {
            json: parse(&text).ok(),
            is_error: result["isError"] == true,
            text,
        }
    }

    fn of_error(error: &RpcError) -> Self {
        Outcome::Failed(error.describe().into())
    }

    fn failed(&self) -> bool {
        matches!(self, Outcome::Failed(_) | Outcome::Answered { is_error: true, .. })
    }

    /// Whether a `peers_list` answer has the peer that a call waits for, in the presence it waits for.
    fn has_peer(&self, label: &str, presence: Option<PeerPresence>) -> bool {
        let Outcome::Answered {
            is_error: false,
            json: Some(json),
            ..
        } = self
        else {
            return false;
        };
        json["peers"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|peer| peer["label"] == label && presence.is_none_or(|presence| peer["presence"] == presence.as_str()))
    }

    fn to_json(&self) -> Json {
        match self {
            Outcome::Failed(error) => json!({ "error": error }),
            Outcome::Answered { text, is_error, json } => {
                let mut said = json!({ "text": text });
                if *is_error {
                    said["isError"] = true.into();
                }
                if let Some(json) = json {
                    said["json"] = json.clone();
                }
                said
            }
        }
    }

    /// What the prompt log keeps of a call by default: no argument values, no answer content.
    fn metadata(&self, call: &McpCall, arguments: &Json) -> Json {
        let mut names: Vec<&String> = arguments.as_object().into_iter().flat_map(JsonObject::keys).collect();
        names.sort();
        let (outcome, bytes) = match self {
            Outcome::Failed(_) => ("error", 0),
            Outcome::Answered { is_error, .. } => {
                let bytes = stringify(&self.to_json()).len();
                (if *is_error { "is-error" } else { "ok" }, bytes)
            }
        };
        let mut said = json!({
            "server": call.server,
            "tool": call.tool,
            "argumentNames": names,
            "outcome": outcome,
        });
        if matches!(self, Outcome::Failed(error) if error == "not-declared") {
            said["notDeclared"] = true.into();
        }
        said["answerBytes"] = bytes.into();
        said
    }
}

impl Agent {
    /// Makes `calls` in order over MCP over ACP, logging each with what came back. A call to a server
    /// Orrery did not declare is logged as `{ error: "not-declared" }` and sends nothing. Answers
    /// false when a call that says `stopOnError` failed, or when the turn was cancelled (which also
    /// aborts the call in flight).
    pub(super) async fn mcp_calls(&self, session: &Session, calls: &[McpCall]) -> Result<bool, RpcError> {
        for call in calls {
            if session.cancelled() {
                return Ok(false);
            }
            let mut unresolved = Vec::new();
            let arguments = self.resolved(&Json::Object(call.arguments.clone()), session, &mut unresolved);
            let mut outcome = self.once(session, call, &arguments).await;
            session.remember(&call.tool, &outcome);
            // `untilPeer` (and `untilPresence`): ask again until that peer has registered (and has that
            // presence), within a bound.
            let mut waited = 0;
            while let Some(peer) = &call.until_peer
                && waited < 30_000
                && !outcome.has_peer(peer, call.until_presence)
                && !matches!(outcome, Outcome::Failed(_))
                && !session.cancelled()
            {
                session.sleep(100).await;
                waited += 100;
                outcome = self.once(session, call, &arguments).await;
                session.remember(&call.tool, &outcome);
            }
            if let Some(log) = &self.prompt_log {
                let mut said = match self.playbook.mcp_trace {
                    McpTrace::Metadata => outcome.metadata(call, &arguments),
                    McpTrace::Full => {
                        let mut said = json!({ "server": call.server, "tool": call.tool, "arguments": arguments });
                        if let (Json::Object(said), Json::Object(outcome)) = (&mut said, outcome.to_json()) {
                            said.extend(outcome);
                        }
                        said
                    }
                };
                // Placeholders that found nothing (`peer:<label>`, `var:NAME`): a fixture error to
                // fix, not a value worth hiding. Logged in both modes.
                if !unresolved.is_empty() {
                    said["unresolved"] = unresolved.into();
                }
                let line = json!({ "sessionId": session.id, "turn": session.turns.get(), "mcpCall": said });
                append(log, &line)?;
            }
            if session.cancelled() || (outcome.failed() && call.stop_on_error) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn once(&self, session: &Session, call: &McpCall, arguments: &Json) -> Outcome {
        let cancelled = session.turn.borrow().signal();
        let Some(server) = session.acp_servers.get(&call.server) else {
            let Some(stdio) = session.stdio_servers.get(&call.server) else {
                return Outcome::Failed("not-declared".into());
            };
            return match stdio.call_tool(&call.tool, arguments.clone(), &cancelled).await {
                Ok(answer) => Outcome::of_tool(&answer),
                Err(error) => Outcome::of_error(&error),
            };
        };
        let request = self.requests.replace(self.requests.get() + 1);
        let params = json!({
            "serverId": server,
            "requestId": format!("mcp-request:{request}"),
            "method": "tools/call",
            "params": {
                "name": call.tool,
                "arguments": arguments,
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientCapabilities": {},
                    "io.modelcontextprotocol/clientInfo": { "name": AGENT_NAME, "version": VERSION },
                },
            },
        });
        match self.client.request("mcp/message", params, Some(&cancelled)).await {
            Ok(answer) => match (answer.get("result"), answer.get("error")) {
                (Some(result), _) => Outcome::of_tool(result),
                (None, Some(error)) => Outcome::Failed(error.clone()),
                (None, None) => Outcome::Failed("Invalid MCP-over-ACP response carrier".into()),
            },
            Err(error) => Outcome::of_error(&error),
        }
    }

    /// The call's arguments with `{peer:<label>}`, `"{received}"`, `"{receipt}"` and `{var:NAME}`
    /// filled in. A placeholder that finds nothing becomes `unknown-peer:<label>` /
    /// `unknown-var:NAME` (sent as is, so the call stays deterministic) and is added to `unresolved`
    /// for the log.
    fn resolved(&self, value: &Json, session: &Session, unresolved: &mut Vec<String>) -> Json {
        match value {
            Json::String(text) if text == "{received}" => json!(*session.received.borrow()),
            Json::String(text) if text == "{receipt}" => {
                let receipt = session.receipt.borrow().clone();
                if receipt.is_none() {
                    unresolved.push("receipt".to_owned());
                }
                receipt.unwrap_or_else(|| "unknown-receipt".to_owned()).into()
            }
            Json::String(text) => {
                let peers = session.peers.borrow();
                let filled = regexp(r"\{peer:([^}]+)\}").replace_with(text, |found| {
                    let label = found.get(1).unwrap_or_default();
                    peers.get(label).cloned().unwrap_or_else(|| {
                        unresolved.push(format!("peer:{label}"));
                        format!("unknown-peer:{label}")
                    })
                });
                let filled = regexp(r"\{var:([A-Za-z_][A-Za-z0-9_]*)\}").replace_with(&filled, |found| {
                    let name = found.get(1).unwrap_or_default();
                    self.playbook.vars.get(name).cloned().unwrap_or_else(|| {
                        unresolved.push(format!("var:{name}"));
                        format!("unknown-var:{name}")
                    })
                });
                filled.into()
            }
            Json::Array(items) => {
                let mut all = Vec::new();
                for item in items {
                    if item == "{received}" {
                        all.extend(session.received.borrow().iter().cloned().map(Json::from));
                    } else {
                        all.push(self.resolved(item, session, unresolved));
                    }
                }
                all.into()
            }
            Json::Object(fields) => fields
                .iter()
                .map(|(name, value)| (name.clone(), self.resolved(value, session, unresolved)))
                .collect(),
            other => other.clone(),
        }
    }
}

impl Session {
    /// Keeps what later placeholders resolve from: the peers by label, the ids last received.
    fn remember(&self, tool: &str, outcome: &Outcome) {
        let Outcome::Answered {
            is_error: false,
            json: Some(json),
            ..
        } = outcome
        else {
            return;
        };
        if tool == "peers_list"
            && let Some(peers) = json["peers"].as_array()
        {
            let known = peers.iter().filter_map(|peer| {
                let (label, id) = (peer["label"].as_str()?, peer["id"].as_str()?);
                Some((label.to_owned(), id.to_owned()))
            });
            self.peers.replace(known.collect());
        }
        if tool == "inbox_read"
            && let Some(messages) = json["messages"].as_array()
        {
            let ids = messages.iter().filter_map(|message| message["message_id"].as_str());
            self.received.replace(ids.map(str::to_owned).collect());
            self.receipt.replace(json["receipt"].as_str().map(str::to_owned));
        }
    }
}
