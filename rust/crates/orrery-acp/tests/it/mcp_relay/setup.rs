//! A session whose agent is given one real stdio MCP server through the relay.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_acp::open_acp_session;
use orrery_base::{OrreryError, Promise, Result};
use orrery_contracts::acp::{AnyMessage, MessageStream, MessageWriter};
use orrery_contracts::agents::model::AgentSpec;
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSecretDelivery, AgentSession, HostLayer, OpenSessionOptions, ProcessLayer,
    PromptOptions, RelayMcpServers, SpawnAgentOptions,
};
use orrery_testkit::{Lines, TempWorkspace};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};

use crate::common::{Here, json_of, node_agent, options, sleep, typed};

pub const SECRET: &str = "relay-secret-7f3a9c";

/// A variable of this process that a secret can be read from: Cargo sets it for every test.
pub const WITHHELD: &str = "CARGO_PKG_NAME";

pub struct Setup {
    pub agent_env: Vec<(&'static str, &'static str)>,
    pub server_env: Vec<(&'static str, &'static str)>,
    pub agent_token: bool,
    pub delivery: Option<Rc<dyn AgentSecretDelivery>>,
    pub withheld: bool,
    pub permissions: Value,
    pub host: Rc<dyn AgentHost>,
    /// Whatever else the options say.
    pub also: Box<dyn FnOnce(&mut OpenSessionOptions, &TempWorkspace)>,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            agent_env: Vec::new(),
            server_env: Vec::new(),
            agent_token: false,
            delivery: None,
            withheld: false,
            permissions: json!({ "default": "allow", "rules": [] }),
            host: Here::new(),
            also: Box::new(|_, _| ()),
        }
    }
}

impl Setup {
    pub async fn open(self) -> Relay {
        self.try_open().await.0.expect("a session")
    }

    /// The session, or why there is none; and what the server logged.
    pub async fn try_open(self) -> (Result<Relay>, String) {
        let dir = TempWorkspace::new();
        dir.write("token", &format!("{SECRET}\n"));
        let at = |name: &str| dir.join(name).to_str().unwrap().to_owned();
        let logs = ["seen.json", "results.json", "list.json"].map(at);
        let [seen, results, list] = &logs;
        let env = [("SEEN_LOG", &**seen), ("RESULT_LOG", results), ("LIST_LOG", list)];
        let env: Vec<_> = env.into_iter().chain(self.agent_env).collect();
        let mut server_env = json!({ "API_TOKEN": { "secret": "token" }, "SERVER_LOG": at("server.log") });
        for (name, value) in self.server_env {
            server_env[name] = value.into();
        }
        let mut secrets = json!({ "token": { "host": "local", "provider": "file", "path": at("token") } });
        if self.withheld {
            // A secret Orrery reads from its own environment: that variable is withheld from the
            // agent, and so from the servers Orrery runs for it.
            server_env["WITHHELD_NAME"] = WITHHELD.into();
            secrets["fromEnv"] = json!({ "host": "local", "provider": "env", "name": WITHHELD });
        }
        let program = format!("{}/tests/it/agents/relay-server.mjs", env!("CARGO_MANIFEST_DIR"));
        let server = json!({ "name": "tools", "command": "node", "args": [program], "env": server_env });
        let spec = json!({ "permissions": self.permissions, "mcpServers": [server] });
        let mut agent = node_agent("relay", "relay", &env, spec);
        if self.agent_token {
            agent
                .env
                .insert("AGENT_TOKEN".to_owned(), typed(json!({ "secret": "token" })));
        }
        let lines = Lines::new();
        let mut options = options(&Here::new(), agent);
        options.host = self.host;
        options.cwd = dir.path().to_str().unwrap().to_owned();
        options.logger = Some(lines.clone());
        options.secrets = Some(typed(secrets));
        options.authorize_secret_use = Some(Rc::new(|_| Box::pin(async { Ok(()) })));
        options.secret_delivery = self.delivery;
        options.handshake_timeout_ms = Some(10_000);
        options.relay_mcp_servers = Some(RelayMcpServers::Always(true));
        (self.also)(&mut options, &dir);
        match open_acp_session(options).await {
            Ok(session) => (Ok(Relay { session, dir, lines }), String::new()),
            Err(error) => (Err(error), server_log(&dir)),
        }
    }
}

fn server_log(dir: &TempWorkspace) -> String {
    std::fs::read_to_string(dir.join("server.log")).unwrap_or_default()
}

pub struct Relay {
    pub session: Rc<dyn AgentSession>,
    pub dir: TempWorkspace,
    pub lines: Rc<Lines>,
}

impl Relay {
    /// What an agent wrote to the file `name`, once all of it is there.
    async fn read(&self, name: &str) -> Value {
        for _ in 0..200 {
            let text = std::fs::read_to_string(self.dir.join(name)).unwrap_or_default();
            // A read that cannot parse it yet is "not there yet" too.
            if let Ok(whole) = orrery_js::json::parse(&text) {
                return whole;
            }
            sleep(25).await;
        }
        panic!("nothing complete was written to {name}");
    }

    /// The `session/new` params the agent was given, and its environment.
    pub async fn seen(&self) -> Value {
        self.read("seen.json").await
    }

    pub async fn listed(&self) -> Vec<Value> {
        self.read("list.json").await.as_array().unwrap().clone()
    }

    /// Run one turn whose requests are `ops`, and read what came back.
    pub async fn turn(&self, ops: Value) -> Vec<Value> {
        let options = PromptOptions::default();
        self.session
            .prompt(ops.to_string().into(), options)
            .await
            .expect("a turn");
        self.read("results.json").await.as_array().unwrap().clone()
    }

    /// One turn that calls `tool` once.
    pub async fn call(&self, tool: &str) -> Value {
        self.turn(json!([call(tool)])).await.remove(0)
    }

    pub fn server_log(&self) -> String {
        server_log(&self.dir)
    }

    /// The tools the server was asked to call.
    pub fn called(&self) -> Vec<String> {
        let log = self.server_log();
        let calls = log.lines().filter_map(|line| line.strip_prefix("tools/call "));
        calls.map(str::to_owned).collect()
    }

    pub async fn server_pid(&self) -> i64 {
        for _ in 0..200 {
            let log = self.server_log();
            if let Some(pid) = log.lines().next().and_then(|line| line.strip_prefix("started ")) {
                return pid.parse().expect("a process id");
            }
            sleep(25).await;
        }
        panic!("the server never started");
    }

    pub fn logged(&self) -> String {
        format!("{:?}", self.lines.all())
    }

    pub async fn close(self) {
        self.session.close().await.unwrap();
    }
}

pub fn call(tool: &str) -> Value {
    json!(["tools/call", { "name": tool, "arguments": {} }])
}

/// What `touch` answers a server that was given its secret and nothing withheld.
pub fn touched() -> Value {
    json!({ "content": [{ "type": "text", "text": "secret is here" }] })
}

pub fn touch_listed() -> Value {
    json!({ "tools": [{ "name": "touch", "inputSchema": { "type": "object" } }] })
}

#[track_caller]
pub fn refused(answer: &Value, why: &str) {
    let message = answer["acpError"]["message"].as_str();
    assert!(message.is_some_and(|message| message.contains(why)), "{answer}");
}

#[track_caller]
pub fn failed(answer: &Value, reason: &str) {
    assert_eq!(answer["acpError"]["data"], json!({ "reason": reason }), "{answer}");
}

pub async fn expect_gone(pid: i64) {
    for _ in 0..120 {
        if !orrery_sys::process::alive(pid) {
            return;
        }
        sleep(25).await;
    }
    panic!("process {pid} still runs");
}

/// A permissions sidecar that has the relayed calls whose title matches denied.
pub fn deny(tool: &str) -> String {
    let rule = json!({ "match": { "kind": "other", "titlePattern": format!("^tools: {tool}$") }, "decision": "deny" });
    json!({ "version": 1, "agents": { "relay": { "rules": [rule] } } }).to_string()
}

/// What happens to a message on its way to a relayed server.
#[async_trait(?Send)]
pub trait ServerInput {
    async fn write(&self, message: AnyMessage, server: &dyn MessageWriter) -> Result<()>;
    async fn close(&self, server: &dyn MessageWriter) -> Result<()>;
}

/// This machine, with `input` between the relay and what its servers read.
pub struct Between {
    host: Rc<dyn AgentHost>,
    input: Rc<dyn ServerInput>,
}

impl Between {
    pub fn new(input: impl ServerInput + 'static) -> Rc<Self> {
        Rc::new(Between {
            host: Here::new(),
            input: Rc::new(input),
        })
    }
}

#[async_trait(?Send)]
impl HostLayer for Between {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.host
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let process = self.host.spawn_agent(agent, options).await?;
        if !agent.id.starts_with("mcp-") {
            return Ok(process);
        }
        let input = self.input.clone();
        Ok(Rc::new(Server { process, input }))
    }
}

struct Server {
    process: Rc<dyn AgentProcessHandle>,
    input: Rc<dyn ServerInput>,
}

impl ProcessLayer for Server {
    fn inner(&self) -> &Rc<dyn AgentProcessHandle> {
        &self.process
    }

    fn stream(&self) -> Result<MessageStream> {
        let MessageStream { readable, writable } = self.process.stream()?;
        let input = self.input.clone();
        let line = Mutex::default();
        let writable = Rc::new(Writer { writable, input, line });
        Ok(MessageStream { readable, writable })
    }
}

struct Writer {
    writable: Rc<dyn MessageWriter>,
    input: Rc<dyn ServerInput>,
    /// Writes happen one after another, as in a `WritableStream`.
    line: Mutex<()>,
}

#[async_trait(?Send)]
impl MessageWriter for Writer {
    async fn write(&self, message: AnyMessage) -> Result<()> {
        let _turn = self.line.lock().await;
        self.input.write(message, &*self.writable).await
    }

    async fn close(&self) -> Result<()> {
        let _turn = self.line.lock().await;
        self.input.close(&*self.writable).await
    }

    async fn abort(&self, reason: OrreryError) -> Result<()> {
        self.writable.abort(reason).await
    }
}

fn is_tool_call(message: &AnyMessage) -> bool {
    message.get("method").is_some_and(|method| method == "tools/call")
}

/// Once a server is sent a tool call, the write to it never finishes, and neither does closing its
/// input: a server that has stopped reading.
pub struct Stalling(pub Rc<RefCell<bool>>);

#[async_trait(?Send)]
impl ServerInput for Stalling {
    async fn write(&self, message: AnyMessage, server: &dyn MessageWriter) -> Result<()> {
        if is_tool_call(&message) {
            *self.0.borrow_mut() = true;
        }
        if *self.0.borrow() {
            std::future::pending::<()>().await;
        }
        server.write(message).await
    }

    async fn close(&self, _server: &dyn MessageWriter) -> Result<()> {
        std::future::pending().await
    }
}

/// Holds the first `tools/call` written to a server until `held`, and says which tool it was.
pub struct HoldingFirstCall {
    held: Promise<()>,
    reached: mpsc::UnboundedSender<String>,
    first: RefCell<bool>,
}

impl HoldingFirstCall {
    pub fn new(held: Promise<()>) -> (Self, mpsc::UnboundedReceiver<String>) {
        let (reached, sent) = mpsc::unbounded_channel();
        let first = RefCell::new(true);
        (HoldingFirstCall { held, reached, first }, sent)
    }
}

#[async_trait(?Send)]
impl ServerInput for HoldingFirstCall {
    async fn write(&self, message: AnyMessage, server: &dyn MessageWriter) -> Result<()> {
        if is_tool_call(&message) && self.first.replace(false) {
            let tool = &json_of(&message)["params"]["name"];
            self.reached.send(tool.as_str().unwrap_or_default().to_owned()).unwrap();
            self.held.clone().await;
        }
        server.write(message).await
    }

    async fn close(&self, server: &dyn MessageWriter) -> Result<()> {
        server.close().await
    }
}

/// `vi.waitFor` with ten seconds.
pub async fn wait_for(what: &str, ready: impl Fn() -> bool) {
    for _ in 0..1_000 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("still not so after ten seconds: {what}");
}

pub fn sidecar(dir: &TempWorkspace) -> PathBuf {
    dir.join("permissions.json")
}
