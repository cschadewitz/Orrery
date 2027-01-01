//! A deterministic ACP agent, played inside the test (`packages/testing/src/scripted-agent`). On
//! every prompt it:
//!  1. parses the Orrery deliverables block from the prompt,
//!  2. streams a few `session/update` notifications (message chunks, tool calls),
//!  3. writes each deliverable from its playbook straight to disk,
//!  4. returns `end_turn` (or `cancelled` when the client cancelled the turn; deliverables not yet
//!     written at that point are skipped).
//!
//! It keeps a small state file so per-kind counters survive across processes (Orrery opens a fresh
//! process per step by default).
//!
//! It takes the arguments and variables of the TypeScript agent, so one [`AgentSpec`] means the same
//! to both: `--playbook pb.yaml --state s.json --log prompts.jsonl --name agent`,
//! `ORRERY_PLAYBOOK_JSON`, `ORRERY_CONFIG_OPTIONS_JSON` (the playbook's `configOptions`),
//! `ORRERY_SESSION_LOG`, `ORRERY_EMBEDDED_CONTEXT=1` and `ORRERY_MCP_OVER_ACP=1`.

mod calls;
mod playbook;
mod rpc;
mod stdio_mcp;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortController, Json, JsonObject, OrreryError, Result, json};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSpec, HostLayer, ProcessExit, SessionConfigOption, SpawnAgentOptions,
};
use orrery_core::template::deliverables::parse_deliverables_block;
use orrery_core::util::frontmatter::serialize_front_matter;
use orrery_core::util::jsonl::append_jsonl;
use orrery_js::json::{from_value, parse, stringify};
use orrery_js::regexp::RegExp;
use orrery_model::secrets::literal_env;
use orrery_model::{AgentSpecSessionMode, EnvValue, PermissionPolicy};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::agents::{Script, ScriptedHost};
use playbook::{Playbook, PlaybookEntry, StopReason};
use rpc::{Peer, RpcError};
use stdio_mcp::StdioMcpClient;

/// The command of an agent that a [`ScriptedAgents`] host plays.
pub const COMMAND: &str = "orrery-scripted-agent";
const AGENT_NAME: &str = COMMAND;
const VERSION: &str = "0.1.0";

/// How a test wants its scripted agent.
#[derive(Clone, Debug, Default)]
pub struct ScriptedAgent {
    /// `scripted` unless given.
    pub id: Option<String>,
    pub playbook: Json,
    /// JSON file holding per-kind counters.
    pub state_file: Option<PathBuf>,
    /// JSONL file where every prompt is appended (for test assertions).
    pub prompt_log: Option<PathBuf>,
    /// JSONL file where every `session/new` is appended as `{cwd, mcpServers}`: each server's name,
    /// command, args and the names (never the values) of its environment variables.
    pub session_log: Option<PathBuf>,
    /// Advertise ACP `promptCapabilities.embeddedContext`, so skills can be delivered (#337).
    pub embedded_context: bool,
    /// Advertise MCP over ACP whatever the playbook says (#376).
    pub mcp_over_acp: bool,
    /// The roles of a whole team unless given.
    pub roles: Option<Vec<String>>,
    /// Session config options the agent advertises (overrides the playbook's `configOptions`).
    pub config_options: Option<Vec<SessionConfigOption>>,
    pub session_mode: Option<AgentSpecSessionMode>,
    pub permissions: PermissionPolicy,
    pub turn_timeout_ms: Option<i64>,
    pub cancel_grace_ms: Option<i64>,
}

impl ScriptedAgent {
    pub fn new(playbook: Json) -> Self {
        ScriptedAgent {
            playbook,
            ..ScriptedAgent::default()
        }
    }

    /// `scriptedAgentSpec(options)`: an agent that a [`ScriptedAgents`] host starts.
    pub fn spec(&self) -> AgentSpec {
        let path = |file: &Path| file.to_str().expect("a path in UTF-8").to_owned();
        let mut args = Vec::new();
        for (flag, file) in [("--state", &self.state_file), ("--log", &self.prompt_log)] {
            if let Some(file) = file {
                args.extend([flag.to_owned(), path(file)]);
            }
        }
        let mut env = IndexMap::new();
        let mut set = |name: &str, value: String| env.insert(name.to_owned(), EnvValue::String(value));
        if !self.playbook.is_null() {
            set("ORRERY_PLAYBOOK_JSON", stringify(&self.playbook));
        }
        if let Some(options) = &self.config_options {
            set("ORRERY_CONFIG_OPTIONS_JSON", stringify(options));
        }
        if let Some(log) = &self.session_log {
            set("ORRERY_SESSION_LOG", path(log));
        }
        if self.embedded_context {
            set("ORRERY_EMBEDDED_CONTEXT", "1".to_owned());
        }
        if self.mcp_over_acp {
            set("ORRERY_MCP_OVER_ACP", "1".to_owned());
        }
        let team = [
            "planner",
            "designer",
            "builder",
            "tester",
            "reviewer",
            "deployer",
            "decomposer",
        ];
        let id = self.id.clone().unwrap_or_else(|| "scripted".to_owned());
        let mut spec = AgentSpec::new(id, self.permissions.clone());
        spec.name = Some("Scripted test agent".to_owned());
        spec.command = COMMAND.to_owned();
        spec.args = args;
        spec.env = env;
        spec.roles = self.roles.clone().unwrap_or_else(|| team.map(str::to_owned).into());
        spec.session_mode = self.session_mode.unwrap_or(spec.session_mode);
        spec.turn_timeout_ms = self.turn_timeout_ms.unwrap_or(spec.turn_timeout_ms);
        spec.cancel_grace_ms = self.cancel_grace_ms.unwrap_or(spec.cancel_grace_ms);
        spec
    }
}

/// A host that plays the scripted agent wherever an agent names it, and starts every other one.
pub struct ScriptedAgents {
    host: Rc<dyn AgentHost>,
    played: Rc<ScriptedHost>,
}

impl ScriptedAgents {
    pub fn on(host: impl AgentHost + 'static) -> Rc<Self> {
        Rc::new(ScriptedAgents {
            host: Rc::new(host),
            played: ScriptedHost::new(play),
        })
    }

    /// The scripted agents it played.
    pub fn played(&self) -> &ScriptedHost {
        &self.played
    }
}

#[async_trait(?Send)]
impl HostLayer for ScriptedAgents {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.host
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let host: &dyn AgentHost = if agent.command == COMMAND {
            &*self.played
        } else {
            &*self.host
        };
        host.spawn_agent(agent, options).await
    }
}

/// The agent's process, for a [`ScriptedHost`] of the test's own.
pub async fn play(script: Script) {
    let Script {
        process,
        agent: spec,
        options,
        mut input,
        output,
    } = script;
    let agent = match Agent::of(&spec, options, Peer::new(Box::new(output))) {
        Ok(agent) => Rc::new(agent),
        Err(error) => {
            process.write_stderr(&format!("scripted agent failed: {}\n", error.message()));
            return process.exit(Ok(ProcessExit {
                code: Some(1),
                signal: None,
            }));
        }
    };
    // Whatever it still does ends with the process: the set aborts it when dropped.
    let mut running = JoinSet::new();
    loop {
        tokio::select! {
            line = input.next_line() => match line {
                Ok(Some(line)) => agent.hear(parse(&line).expect("a JSON line"), &mut running),
                _ => break,
            },
            Some(done) = running.join_next() => done.expect("a handler that does not panic"),
        }
    }
}

struct Agent {
    playbook: Playbook,
    /// The environment of its process.
    env: IndexMap<String, String>,
    cwd: String,
    state_file: Option<String>,
    prompt_log: Option<String>,
    session_log: Option<String>,
    embedded_context: bool,
    mcp_over_acp: bool,
    name: String,
    client: Peer,
    /// How many MCP requests it has made.
    requests: Cell<u64>,
    sessions: RefCell<HashMap<String, Rc<Session>>>,
}

struct Session {
    id: String,
    cwd: String,
    turns: Cell<usize>,
    /// This turn's. Aborted by `session/cancel`: it wakes a sleeping turn, ends its MCP call in
    /// flight, and is checked before every write so a cancelled turn stops early.
    turn: RefCell<AbortController>,
    /// This session's copy of the playbook's config options.
    config_options: RefCell<Vec<Json>>,
    /// The servers Orrery declared over ACP (`{ type: "acp" }`), by name.
    acp_servers: HashMap<String, String>,
    /// The stdio servers `session/new` declared and this agent started (`stdioMcp`), by name.
    stdio_servers: HashMap<String, StdioMcpClient>,
    /// What the last `peers_list` answered: label to id.
    peers: RefCell<HashMap<String, String>>,
    /// The message ids the last `inbox_read` answered.
    received: RefCell<Vec<String>>,
    /// The last `inbox_read` answer's receipt, for `inbox_ack`.
    receipt: RefCell<Option<String>>,
}

impl Session {
    fn cancelled(&self) -> bool {
        self.turn.borrow().signal().aborted()
    }

    /// Sleep that returns early when the session is cancelled.
    async fn sleep(&self, ms: u64) {
        let cancelled = self.turn.borrow().signal();
        if ms > 0 {
            drop(cancelled.race(tokio::time::sleep(Duration::from_millis(ms))).await);
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
struct State {
    counts: BTreeMap<String, usize>,
}

/// Placeholders' values for one deliverable.
struct Written<'a> {
    kind: &'a str,
    path: &'a str,
    n: usize,
    prompt: &'a str,
    answer: &'a str,
}

type Handled = std::result::Result<Json, RpcError>;

impl Agent {
    fn of(spec: &AgentSpec, options: SpawnAgentOptions, client: Peer) -> Result<Self> {
        let mut env = literal_env(&spec.env);
        env.extend(options.env.unwrap_or_default());
        let argument = |flag: &str| {
            let at = spec.args.iter().position(|arg| arg == flag)?;
            spec.args.get(at + 1).cloned()
        };
        let mut playbook: Playbook = match (env.get("ORRERY_PLAYBOOK_JSON"), argument("--playbook")) {
            (Some(text), _) => read(parse(text).map_err(OrreryError::foreign)?)?,
            (None, Some(file)) => {
                let text = std::fs::read_to_string(file).map_err(OrreryError::foreign)?;
                read(orrery_yaml::parse(&text)?)?
            }
            (None, None) => Playbook::default(),
        };
        if let Some(options) = env.get("ORRERY_CONFIG_OPTIONS_JSON") {
            playbook.config_options = Some(read(parse(options).map_err(OrreryError::foreign)?)?);
        }
        let on = |name: &str| env.get(name).is_some_and(|value| value == "1");
        Ok(Agent {
            embedded_context: on("ORRERY_EMBEDDED_CONTEXT"),
            mcp_over_acp: on("ORRERY_MCP_OVER_ACP") || playbook.mcp_over_acp,
            session_log: env.get("ORRERY_SESSION_LOG").cloned(),
            state_file: argument("--state"),
            prompt_log: argument("--log"),
            name: argument("--name").unwrap_or_else(|| AGENT_NAME.to_owned()),
            cwd: options.cwd,
            playbook,
            env,
            client,
            requests: Cell::default(),
            sessions: RefCell::default(),
        })
    }

    /// One message from the client. What takes time goes on beside the next messages.
    fn hear(self: &Rc<Self>, message: Json, running: &mut JoinSet<()>) {
        let Some(method) = message["method"].as_str() else {
            return self.client.answered(&message);
        };
        let params = &message["params"];
        if message.get("id").is_none() {
            if method == "session/cancel"
                && let Some(session) = self.session(params)
            {
                session.turn.borrow().abort_default();
            }
            return;
        }
        let agent = self.clone();
        match method {
            "session/prompt" => {
                // The turn begins as the message arrives, so a cancel right behind it finds the turn.
                let session = self.session(params);
                if let Some(session) = &session {
                    session.turns.set(session.turns.get() + 1);
                    session.turn.replace(AbortController::new());
                }
                running.spawn_local(async move {
                    let turn = match session {
                        Some(session) => agent.prompt(&session, &message["params"]["prompt"]).await,
                        None => Err(unknown_session(&message["params"])),
                    };
                    let answer = turn.map(|reason| json!({ "stopReason": reason }));
                    agent.client.reply(&message["id"], answer).await;
                });
            }
            _ => {
                running.spawn_local(async move {
                    let params = &message["params"];
                    let answer = match message["method"].as_str() {
                        Some("initialize") => Ok(agent.initialize()),
                        Some("authenticate") => Ok(json!({})),
                        Some("session/new") => agent.new_session(params).await,
                        Some("session/set_config_option") => agent.set_config_option(params),
                        _ => Err(RpcError {
                            code: Some(-32601),
                            message: "Method not found".to_owned(),
                            data: json!({ "method": message["method"] }),
                        }),
                    };
                    agent.client.reply(&message["id"], answer).await;
                });
            }
        }
    }

    fn session(&self, params: &Json) -> Option<Rc<Session>> {
        self.sessions.borrow().get(params["sessionId"].as_str()?).cloned()
    }

    fn initialize(&self) -> Json {
        let mut capabilities = json!({ "loadSession": false });
        if self.mcp_over_acp {
            capabilities["mcpCapabilities"] = json!({ "acp": true });
        }
        if self.embedded_context {
            capabilities["promptCapabilities"] = json!({ "embeddedContext": true });
        }
        json!({
            "protocolVersion": 1,
            "agentCapabilities": capabilities,
            "agentInfo": { "name": self.name, "version": VERSION },
        })
    }

    async fn new_session(&self, params: &Json) -> Handled {
        static SESSIONS: AtomicU64 = AtomicU64::new(1);
        let servers = params["mcpServers"].as_array().cloned().unwrap_or_default();
        let (stdio_servers, outcomes) = if self.playbook.stdio_mcp {
            self.start_stdio_servers(&servers).await
        } else {
            Default::default()
        };
        let over_acp = |server: &Json| server["type"] == "acp";
        if let Some(log) = &self.session_log {
            let declared = servers.iter().map(|server| {
                let mut said = json!({ "name": server["name"] });
                if over_acp(server) {
                    said["type"] = "acp".into();
                }
                if let Some(command) = server.get("command") {
                    let env = server["env"].as_array().into_iter().flatten();
                    said["command"] = command.clone();
                    said["args"] = server["args"].clone();
                    said["env"] = env.map(|variable| variable["name"].clone()).collect();
                }
                said
            });
            let mut line = json!({ "cwd": params["cwd"], "mcpServers": declared.collect::<Json>() });
            // How starting each stdio server went (`started`, or why not).
            if self.playbook.stdio_mcp {
                line["stdio"] = Json::Object(outcomes);
            }
            append(log, &line)?;
        }
        let id = format!("scripted-session-{}", SESSIONS.fetch_add(1, Ordering::Relaxed));
        let text = |value: &Json| value.as_str().unwrap_or_default().to_owned();
        let session = Session {
            id: id.clone(),
            cwd: text(&params["cwd"]),
            turns: Cell::default(),
            turn: RefCell::new(AbortController::new()),
            config_options: RefCell::new(self.playbook.config_options.clone().unwrap_or_default()),
            acp_servers: servers
                .iter()
                .filter(|server| over_acp(server))
                .map(|server| (text(&server["name"]), text(&server["serverId"])))
                .collect(),
            stdio_servers,
            peers: RefCell::default(),
            received: RefCell::default(),
            receipt: RefCell::default(),
        };
        self.sessions.borrow_mut().insert(id.clone(), Rc::new(session));
        let mut answer = json!({ "sessionId": id });
        if let Some(options) = &self.playbook.config_options {
            answer["configOptions"] = json!(options);
        }
        Ok(answer)
    }

    /// Start each stdio server `session/new` declared, initialize it and list its tools, as an agent
    /// without MCP over ACP does when a session starts (`stdioMcp`). One that fails to start is left
    /// out: a call to it is then `not-declared`. Every one is stopped when this agent's process ends.
    async fn start_stdio_servers(&self, servers: &[Json]) -> (HashMap<String, StdioMcpClient>, JsonObject) {
        let mut started = HashMap::new();
        let mut outcomes = JsonObject::new();
        for server in servers {
            let (Some(name), Some(command)) = (server["name"].as_str(), server["command"].as_str()) else {
                continue;
            };
            let text = |value: &Json| value.as_str().unwrap_or_default().to_owned();
            let args = server["args"].as_array().into_iter().flatten().map(text).collect();
            let declared = server["env"].as_array().into_iter().flatten();
            let declared = declared.map(|variable| (text(&variable["name"]), text(&variable["value"])));
            let env = self.env.clone().into_iter().chain(declared).collect();
            let client = match StdioMcpClient::new(command, args, env) {
                Ok(client) => client,
                Err(error) => {
                    outcomes.insert(name.to_owned(), format!("failed: {error}").into());
                    continue;
                }
            };
            let outcome = match tokio::time::timeout(Duration::from_secs(20), client.start()).await {
                Ok(Ok(tools)) => {
                    started.insert(name.to_owned(), client);
                    format!("started: {tools} tools")
                }
                Ok(Err(error)) => format!("failed: {}", error.describe()),
                Err(_) => "failed: cancelled".to_owned(),
            };
            outcomes.insert(name.to_owned(), outcome.into());
        }
        (started, outcomes)
    }

    /// Update one option's `currentValue` and answer with the full list, as ACP requires. The set is
    /// appended to the prompt log as `{sessionId, configId, value}` so a test can assert it arrived.
    /// An unknown option, a value the select does not offer, or a type mismatch is refused.
    fn set_config_option(&self, params: &Json) -> Handled {
        let session = self.session(params).ok_or_else(|| unknown_session(params))?;
        let (config_id, value) = (&params["configId"], &params["value"]);
        let mut options = session.config_options.borrow_mut();
        let Some(option) = options.iter_mut().find(|option| option["id"] == *config_id) else {
            return Err(RpcError::invalid_params(
                json!({ "configId": config_id, "reason": "unknown config option" }),
            ));
        };
        if option["type"] == "boolean" {
            if !value.is_boolean() {
                return Err(RpcError::invalid_params(
                    json!({ "configId": config_id, "reason": "expected a boolean" }),
                ));
            }
        } else if !value.is_string() || !offers(option, value) {
            return Err(RpcError::invalid_params(
                json!({ "configId": config_id, "value": value, "reason": "value not offered" }),
            ));
        }
        option["currentValue"] = value.clone();
        if let Some(log) = &self.prompt_log {
            let set = json!({ "sessionId": session.id, "configId": config_id, "value": value });
            append(log, &set)?;
        }
        Ok(json!({ "configOptions": *options }))
    }

    async fn update(&self, session: &Session, update: Json) {
        let params = json!({ "sessionId": session.id, "update": update });
        self.client.notify("session/update", params).await;
    }

    async fn say(&self, session: &Session, text: String) {
        let content = json!({ "type": "text", "text": text });
        self.update(
            session,
            json!({ "sessionUpdate": "agent_message_chunk", "content": content }),
        )
        .await;
    }

    async fn prompt(&self, session: &Session, prompt: &Json) -> std::result::Result<StopReason, RpcError> {
        let blocks = prompt.as_array().map(Vec::as_slice).unwrap_or_default();
        let texts: Vec<String> = blocks
            .iter()
            .map(|block| match block["type"].as_str() {
                Some("text") => block["text"].as_str().unwrap_or_default().to_owned(),
                other => format!("[{}]", other.unwrap_or_default()),
            })
            .collect();
        let text = texts.join("\n");
        if let Some(log) = &self.prompt_log {
            let resources = blocks.iter().filter(|block| block["type"] == "resource").map(|block| {
                let mut said = json!({ "uri": block["resource"]["uri"] });
                if let Some(text) = block["resource"].get("text") {
                    said["text"] = text.clone();
                }
                said
            });
            let resources: Vec<Json> = resources.collect();
            let mut line = json!({
                "sessionId": session.id,
                "turn": session.turns.get(),
                "cwd": session.cwd,
                "text": text,
            });
            if !resources.is_empty() {
                line["resources"] = resources.into();
            }
            append(log, &line)?;
        }
        self.say(session, format!("{}\n", self.playbook.greeting)).await;
        let calls = self.playbook.turn_calls.get(session.turns.get() - 1);
        // A failed `stopOnError` call ends the turn here: no deliverable is written after it.
        if let Some(calls) = calls
            && !self.mcp_calls(session, calls).await?
        {
            if session.cancelled() {
                self.say(session, "Turn cancelled by the client during a tool call.\n".to_owned())
                    .await;
                return Ok(StopReason::Cancelled);
            }
            let stopped = "A turn-level tool call failed; stopping this turn.\n";
            self.say(session, stopped.to_owned()).await;
            return Ok(StopReason::EndTurn);
        }
        let deliverables =
            parse_deliverables_block(&text).map_err(|error| RpcError::internal(error.message().to_owned()))?;
        if deliverables.is_empty() {
            let nothing = "No deliverables block found; nothing to do.\n";
            self.say(session, nothing.to_owned()).await;
            return Ok(StopReason::EndTurn);
        }
        // Keep read, selection, awaited deliverable work and commit in one transaction. Reserving
        // counts before the work would consume entries on errors/cancellation. A process that is
        // killed lets go, whatever it was waiting for.
        let _held = match &self.state_file {
            Some(file) => Some(Held::lock(file).await?),
            None => None,
        };
        let mut state = self.load_state();
        let mut reason = StopReason::EndTurn;
        for deliverable in &deliverables {
            let (kind, path) = (&deliverable.kind, &deliverable.path);
            let n = state.counts.get(kind).copied().unwrap_or_default() + 1;
            let entry = self.pick(kind, n);
            if entry.hang {
                // A deadlocked agent: no response, no reaction to `session/cancel`. Only a kill ends
                // this.
                self.say(session, format!("Hanging on {kind} (playbook says hang).\n"))
                    .await;
                std::future::pending::<()>().await;
            }
            self.switch(session, entry).await;
            session.sleep(entry.delay_ms.unwrap_or(self.playbook.delay_ms)).await;
            let called = self.mcp_calls(session, &entry.mcp_calls).await?;
            if session.cancelled() {
                // Leave the counter alone: the entry was never consumed, so a follow-up turn replays
                // it.
                let cancelled = format!("Turn cancelled by the client before writing {kind}.\n");
                self.say(session, cancelled).await;
                reason = StopReason::Cancelled;
                break;
            }
            state.counts.insert(kind.clone(), n);
            if !called {
                self.say(session, format!("A tool call for {kind} failed; not writing it.\n"))
                    .await;
                continue;
            }
            let mut written = Written {
                kind,
                path,
                n,
                prompt: &text,
                answer: "",
            };
            if let Some(say) = &entry.say {
                let said = self.substitute(say, &written, entry);
                self.say(session, format!("{said}\n")).await;
            }
            if entry.skip {
                self.say(session, format!("Skipping {kind} (playbook says skip).\n"))
                    .await;
                continue;
            }
            let call = format!("write-{kind}-{n}");
            let started = json!({
                "sessionUpdate": "tool_call",
                "toolCallId": call,
                "title": format!("Write {kind} to {path}"),
                "kind": "edit",
                "status": "in_progress",
                "locations": [{ "path": path }],
            });
            self.update(session, started).await;
            let ended =
                |status: &str| json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "status": status });
            let answer = self.elicited(session, entry, &call).await;
            written.answer = &answer;
            if entry.ask_permission && !self.permitted(session, entry, path, &call).await? {
                self.update(session, ended("failed")).await;
                self.say(session, format!("Permission denied for {path}.\n")).await;
                continue;
            }
            let (content, length) = match &entry.file {
                Some(file) => {
                    let bytes = std::fs::read(Path::new(&self.cwd).join(file)).map_err(failed)?;
                    let length = format!("{} bytes", bytes.len());
                    (bytes, length)
                }
                None => {
                    let text = self.render(entry, &written);
                    let length = format!("{} chars", text.encode_utf16().count());
                    (text.into_bytes(), length)
                }
            };
            let file = Path::new(&self.cwd).join(path);
            write(&file, &content)?;
            self.update(session, ended("completed")).await;
            self.say(session, format!("Wrote {kind} ({length}) to {path}\n")).await;
            reason = entry.stop_reason.unwrap_or(reason);
        }
        if let Some(file) = &self.state_file {
            write(Path::new(file), stringify(&state))?;
        }
        Ok(reason)
    }

    fn load_state(&self) -> State {
        let text = self
            .state_file
            .as_ref()
            .and_then(|file| std::fs::read_to_string(file).ok());
        text.and_then(|text| from_value(parse(&text).ok()?).ok())
            .unwrap_or_default()
    }

    fn pick(&self, kind: &str, n: usize) -> &PlaybookEntry {
        let entries = self.playbook.kinds.get(kind).map(Vec::as_slice).unwrap_or_default();
        entries.get(n - 1).or(entries.last()).unwrap_or(&self.playbook.default)
    }

    /// Change one of the session's own options, as an agent that switches its model by itself.
    async fn switch(&self, session: &Session, entry: &PlaybookEntry) {
        let Some(set) = &entry.set_config else { return };
        let options = {
            let mut options = session.config_options.borrow_mut();
            let Some(option) = options.iter_mut().find(|option| option["id"] == *set.config_id) else {
                return;
            };
            if (option["type"] == "boolean" && set.value.is_boolean())
                || (option["type"] == "select" && set.value.is_string())
            {
                option["currentValue"] = set.value.clone();
            }
            options.clone()
        };
        let update = json!({ "sessionUpdate": "config_option_update", "configOptions": options });
        self.update(session, update).await;
    }

    /// The answer to the entry's question, as JSON, or `error:<code>`.
    async fn elicited(&self, session: &Session, entry: &PlaybookEntry, call: &str) -> String {
        let Some(ask) = &entry.elicit else {
            return String::new();
        };
        let mut params = json!({
            "sessionId": session.id,
            "toolCallId": call,
            "mode": ask.mode.as_deref().unwrap_or("form"),
            "message": ask.message,
        });
        if let Some(url) = &ask.url {
            params["url"] = url.clone().into();
        }
        if let Some(schema) = &ask.requested_schema {
            params["requestedSchema"] = schema.clone();
        }
        match self.client.request("elicitation/create", params, None).await {
            Ok(answer) => stringify(&answer),
            Err(error) => match error.code {
                Some(code) => format!("error:{code}"),
                None => "error:unknown".to_owned(),
            },
        }
    }

    async fn permitted(
        &self,
        session: &Session,
        entry: &PlaybookEntry,
        path: &str,
        call: &str,
    ) -> std::result::Result<bool, RpcError> {
        let path = entry.permission_path.as_deref().unwrap_or(path);
        let params = json!({
            "sessionId": session.id,
            "toolCall": {
                "toolCallId": call,
                "title": format!("Write {path}"),
                "kind": "edit",
                "locations": [{ "path": path }],
            },
            "options": [
                { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                { "optionId": "deny", "name": "Deny", "kind": "reject_once" },
            ],
        });
        let answer = self.client.request("session/request_permission", params, None).await?;
        let outcome = &answer["outcome"];
        Ok(outcome["outcome"] == "selected" && outcome["optionId"] == "allow")
    }

    fn substitute(&self, text: &str, written: &Written<'_>, entry: &PlaybookEntry) -> String {
        let extracted = entry.extract.as_deref().and_then(|pattern| {
            let found = regexp(pattern).exec(written.prompt)?;
            found.get(1).map(str::to_owned)
        });
        let filled = regexp(r"\{(kind|path|n|prompt|extract|answer)\}").replace_with(text, |found| {
            match found.get(1).unwrap_or_default() {
                "kind" => written.kind.to_owned(),
                "path" => written.path.to_owned(),
                "n" => written.n.to_string(),
                "prompt" => written.prompt.to_owned(),
                "answer" => written.answer.to_owned(),
                _ => extracted.clone().unwrap_or_default(),
            }
        });
        regexp(r"\{env:([A-Za-z_][A-Za-z0-9_]*)\}").replace_with(&filled, |found| {
            let name = found.get(1).unwrap_or_default();
            let own = self.env.get(name).cloned();
            own.or_else(|| std::env::var(name).ok()).unwrap_or_default()
        })
    }

    fn render(&self, entry: &PlaybookEntry, written: &Written<'_>) -> String {
        if let Some(content) = &entry.content {
            return self.substitute(content, written, entry);
        }
        let generated = format!(
            "# {}\n\nGenerated by the scripted agent (occurrence {}).\n",
            written.kind, written.n
        );
        let body = self.substitute(entry.body.as_deref().unwrap_or(&generated), written, entry);
        let mut data = JsonObject::new();
        data.insert("status".to_owned(), "done".into());
        data.extend(entry.data.clone().unwrap_or_default());
        serialize_front_matter(&data, &body)
    }
}

fn read<T: DeserializeOwned>(value: Json) -> Result<T> {
    from_value(value).map_err(OrreryError::foreign)
}

fn unknown_session(params: &Json) -> RpcError {
    RpcError::invalid_params(json!({ "sessionId": params["sessionId"], "reason": "unknown session" }))
}

/// Whether a select offers `value`, in a group or not.
fn offers(option: &Json, value: &Json) -> bool {
    let choices = option["options"].as_array().into_iter().flatten();
    choices
        .flat_map(|choice| match choice["options"].as_array() {
            Some(group) => group.iter().collect(),
            None => vec![choice],
        })
        .any(|choice| choice["value"] == *value)
}

fn regexp(pattern: &str) -> RegExp {
    RegExp::new(pattern, "g").expect("a regular expression")
}

fn failed(error: std::io::Error) -> RpcError {
    RpcError::internal(error.to_string())
}

fn write(file: &Path, content: impl AsRef<[u8]>) -> std::result::Result<(), RpcError> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    std::fs::write(file, content).map_err(failed)
}

fn append(log: &str, line: &Json) -> std::result::Result<(), RpcError> {
    if let Some(parent) = Path::new(log).parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    append_jsonl(log, line).map_err(|error| RpcError::internal(error.message().to_owned()))
}

/// The state file's lock, a directory beside it, which goes when its holder does.
struct Held(PathBuf);

impl Held {
    async fn lock(file: &str) -> std::result::Result<Self, RpcError> {
        if let Some(parent) = Path::new(file).parent() {
            std::fs::create_dir_all(parent).map_err(failed)?;
        }
        let lock = PathBuf::from(format!("{file}.lock"));
        loop {
            match std::fs::create_dir(&lock) {
                Ok(()) => return Ok(Held(lock)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(error) => return Err(failed(error)),
            }
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        drop(std::fs::remove_dir(&self.0));
    }
}
