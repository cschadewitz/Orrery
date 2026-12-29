//! Made-up sessions of the relay, moment by moment, as in the TypeScript: rust/vectors/acp/relay.rec.mjs plays the
//! same servers, policy, person and clock, and says what each step means.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortController, AbortListener, AbortSignal, OrreryError, Promise, Resolver, Result};
use orrery_contracts::acp::{Implementation, McpServer, MessageStream, nd_json_stream};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSpec, AgentStdio, EnvValue, ExecOptions, ExecResult, HostFileSystem, HostSpec,
    LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult, ProcessExit, Signal,
    SpawnAgentOptions,
};
use orrery_js::json::{parse, stringify};
use orrery_mcp::{
    McpMessageParams, McpProtocolError, McpRelay, McpRelayContext, McpRelayDispatch, McpRelayElicitationResult,
    McpRelayOperation, McpRelayOptions, McpRelayRequest, RelayedMcpServer,
};
use orrery_testkit::agents::{Script, ScriptedHost, ScriptedProcess};
use orrery_testkit::{Lines, local_paused, settle};
use orrery_vectors::{Answer, Oracle};
use serde_json::{Value, json};
use tokio::io::AsyncWrite;
use tokio::sync::mpsc;

const INITIALIZED: &str = r#"{"protocolVersion":"2025-06-18","capabilities":{"tools":{"listChanged":true}},"serverInfo":{"name":"real","version":"3"},"instructions":"Ask s3cret things."}"#;

/// What a server's process does next.
enum Says {
    Line(String),
    End,
    Exit,
}

struct Process {
    server: String,
    /// The ids of the requests that it was sent.
    requests: Vec<Value>,
    says: mpsc::UnboundedSender<Says>,
    /// While it reads nothing.
    busy: Rc<RefCell<Option<Resolver<()>>>>,
}

/// One who waits for a step to let it go on.
struct Waiting<T> {
    settle: Resolver<Result<T>>,
    over: RefCell<Option<AbortListener>>,
}

struct Own {
    waiting: Waiting<LocalMcpToolResult>,
    committing: Rc<dyn Fn() -> Result<()>>,
}

/// All that a session's steps act on, and what everybody heard.
struct Stage {
    input: Value,
    heard: RefCell<Vec<Value>>,
    answers: RefCell<Vec<Value>>,
    asked: RefCell<Vec<AbortController>>,
    processes: RefCell<Vec<Process>>,
    spawned: Cell<u64>,
    policy: RefCell<IndexMap<String, String>>,
    held: RefCell<VecDeque<Resolver<Option<String>>>>,
    turn: RefCell<AbortController>,
    turns: Cell<u32>,
    forms: RefCell<Vec<Waiting<McpRelayElicitationResult>>>,
    own: RefCell<Vec<Own>>,
}

impl Stage {
    fn hear(&self, what: Value) {
        self.heard.borrow_mut().push(what);
    }

    /// What the policy says at `point` now: it refuses, is not done yet, or allows.
    async fn decide(self: &Rc<Self>, point: &'static str, signal: Option<AbortSignal>) -> Result<()> {
        let now = self.policy.borrow().get(point).cloned();
        let why = match now {
            Some(hold) if hold == "hold" => {
                let stage = self.clone();
                let _retired = signal.map(|signal| signal.on_abort(move |_| stage.hear(json!(["retired", point]))));
                let (released, release) = Promise::with_resolver();
                self.held.borrow_mut().push_back(release);
                released.await
            }
            now => now,
        };
        why.map_or(Ok(()), |why| Err(OrreryError::plain(why)))
    }

    /// Tells the latest process of `server`.
    fn tell(&self, server: &Value, says: Says) {
        if let Some(process) = self
            .processes
            .borrow()
            .iter()
            .rfind(|process| process.server == *server)
        {
            let _ = process.says.send(says);
        }
    }

    fn line(&self, step: &Value) {
        let mut text = step["text"].as_str().unwrap().to_owned();
        if let Some(process) = self
            .processes
            .borrow()
            .iter()
            .rfind(|process| process.server == step["server"])
            && text.contains("$id")
        {
            let requests = &process.requests;
            if requests.is_empty() {
                return;
            }
            let to = usize::try_from(step["to"].as_u64().unwrap()).unwrap() % requests.len();
            text = text.replace("$id", &stringify(&requests[requests.len() - 1 - to]));
        }
        self.tell(&step["server"], Says::Line(text));
    }
}

/// One server's process: writes down what it is sent, and does what it is told.
async fn server(stage: Rc<Stage>, number: usize, mut script: Script, mut told: mpsc::UnboundedReceiver<Says>) {
    let (mut listens, mut ended) = (true, false);
    loop {
        let says = tokio::select! {
            biased;
            message = script.read(), if listens => {
                let Some(message) = message else {
                    listens = false;
                    continue;
                };
                stage.hear(json!(["sent", number, stringify(&message)]));
                if message.get("method").is_some() && message.get("id").is_some() {
                    stage.processes.borrow_mut()[number].requests.push(message["id"].clone());
                }
                if stage.input["opens"] != true || message["method"] != "initialize" {
                    continue;
                }
                Says::Line(format!(r#"{{"jsonrpc":"2.0","id":{},"result":{INITIALIZED}}}"#, message["id"]))
            }
            says = told.recv() => says.expect("the stage outlives its processes"),
        };
        match says {
            Says::Line(line) if !ended => script.write_line(&line).await,
            Says::Line(_) => {}
            Says::End => {
                script.end_output().await;
                ended = true;
            }
            Says::Exit => {
                script.process.exit(Ok(ProcessExit {
                    code: Some(1),
                    signal: None,
                }));
                return;
            }
        }
    }
}

/// Refuses a start that is to fail, and hears what the processes are sent for signals.
struct Host {
    stage: Rc<Stage>,
    scripted: Rc<ScriptedHost>,
}

struct Handle {
    stage: Rc<Stage>,
    number: usize,
    process: Rc<ScriptedProcess>,
    handle: Rc<dyn AgentProcessHandle>,
}

/// The process's stdin, which takes nothing while the process is busy.
struct Input {
    stdin: Box<dyn AsyncWrite + Unpin>,
    busy: Rc<RefCell<Option<Resolver<()>>>>,
    waits: Option<Promise<()>>,
}

impl AsyncWrite for Input {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<std::io::Result<usize>> {
        if self.waits.is_none() {
            let busy = self.busy.borrow().as_ref().map(Resolver::promise);
            self.waits = busy;
        }
        if let Some(waits) = &mut self.waits {
            ready!(Pin::new(waits).poll(cx));
        }
        let written = ready!(Pin::new(&mut self.stdin).poll_write(cx, bytes));
        self.waits = None;
        Poll::Ready(written)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdin).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdin).poll_shutdown(cx)
    }
}

#[async_trait(?Send)]
impl AgentHost for Host {
    fn id(&self) -> &str {
        self.scripted.id()
    }
    fn spec(&self) -> &HostSpec {
        self.scripted.spec()
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.scripted.fs()
    }
    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let env: serde_json::Map<String, Value> = agent
            .env
            .iter()
            .map(|(name, value)| match value {
                EnvValue::String(value) => (name.clone(), json!(value)),
                _ => panic!("{name} is no text"),
            })
            .collect();
        let (around, withheld) = (&options.env, &options.withheld_env);
        self.stage.hear(json!([
            "spawn",
            agent.id,
            agent.command,
            agent.args,
            env,
            options.cwd,
            around,
            withheld
        ]));
        let start = self.stage.spawned.replace(self.stage.spawned.get() + 1);
        if self.stage.input["fails"]
            .as_array()
            .unwrap()
            .iter()
            .any(|fails| *fails == start)
        {
            return Err(OrreryError::plain("no such program"));
        }
        let handle = self.scripted.spawn_agent(agent, options).await?;
        let processes = self.scripted.processes();
        Ok(Rc::new(Handle {
            stage: self.stage.clone(),
            number: processes.len() - 1,
            process: processes.last().unwrap().clone(),
            handle,
        }))
    }
    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        self.scripted.exec(command, options).await
    }
    fn join_path(&self, parts: &[&str]) -> String {
        self.scripted.join_path(parts)
    }
}

impl AgentProcessHandle for Handle {
    fn stream(&self) -> Result<MessageStream> {
        let AgentStdio { stdin, stdout } = self.handle.stdio().unwrap()?;
        let busy = self.stage.processes.borrow()[self.number].busy.clone();
        let waits = None;
        Ok(nd_json_stream(Box::new(Input { stdin, busy, waits }), stdout))
    }
    fn stdio(&self) -> Option<Result<AgentStdio>> {
        self.handle.stdio()
    }
    fn pid(&self) -> Option<u32> {
        self.handle.pid()
    }
    fn exited(&self) -> Promise<Result<ProcessExit>> {
        self.handle.exited()
    }
    fn stderr_tail(&self) -> String {
        self.handle.stderr_tail()
    }
    fn kill(&self, signal: Signal) -> Result<()> {
        if !self.process.has_exited() {
            self.stage.hear(json!(["killed", self.number, signal.as_str()]));
        }
        self.handle.kill(signal)
    }
}

struct Dispatch {
    stage: Rc<Stage>,
    method: &'static str,
    signal: AbortSignal,
    turn: String,
}

#[async_trait(?Send)]
impl McpRelayDispatch for Dispatch {
    fn dispatch(&self) -> Result<()> {
        self.stage.hear(json!(["dispatch", self.method]));
        let refused = self.stage.policy.borrow().get("dispatch").cloned();
        refused.map_or(Ok(()), |why| Err(OrreryError::plain(why)))
    }
    async fn recheck(&self) -> Result<()> {
        self.stage.hear(json!(["recheck", self.method]));
        self.stage.decide("recheck", None).await
    }
    fn signal(&self) -> &AbortSignal {
        &self.signal
    }
    fn turn_id(&self) -> Option<&str> {
        Some(&self.turn)
    }
}

/// Orrery's own server, whose answers the steps give.
struct OwnServer {
    stage: Rc<Stage>,
    info: LocalMcpServerInfo,
    tools: Vec<LocalMcpTool>,
}

#[async_trait(?Send)]
impl LocalMcpServer for OwnServer {
    fn name(&self) -> &str {
        "own"
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn instructions(&self) -> Option<&str> {
        Some("Orrery's own.")
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }
    fn timeout_ms(&self) -> Option<u64> {
        Some(300)
    }
    async fn call(
        &self,
        tool: &str,
        args: Value,
        signal: AbortSignal,
        context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        let stage = &self.stage;
        stage.hear(json!(["own", tool, args, context.turn_id, context.tool_call_id]));
        let at = stage.own.borrow().len();
        let (answer, settle) = Promise::with_resolver();
        let hears = stage.clone();
        stage.own.borrow_mut().push(Own {
            waiting: Waiting {
                settle,
                over: RefCell::new(Some(signal.on_abort(move |_| hears.hear(json!(["own over", at]))))),
            },
            committing: context.committing.unwrap(),
        });
        answer.await
    }
}

fn relay_of(stage: &Rc<Stage>, logger: Rc<Lines>, admitted: Promise<bool>) -> McpRelay {
    let input = &stage.input;
    let scripted = {
        let stage = stage.clone();
        ScriptedHost::new(move |script| {
            script.process.obey(match stage.input["obeys"].as_str().unwrap() {
                "every" => orrery_testkit::agents::Obeys::Every,
                "kill" => orrery_testkit::agents::Obeys::OnlyKill,
                "none" => orrery_testkit::agents::Obeys::None,
                "refuses" => orrery_testkit::agents::Obeys::Refuses,
                other => panic!("{other}"),
            });
            let (says, told) = mpsc::unbounded_channel();
            let mut processes = stage.processes.borrow_mut();
            processes.push(Process {
                server: script.agent.id.strip_prefix("mcp-").unwrap().to_owned(),
                requests: Vec::new(),
                says,
                busy: Rc::default(),
            });
            server(stage.clone(), processes.len() - 1, script, told)
        })
    };
    let tool = |name: &str, description: &str| LocalMcpTool {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: json!({ "type": "object" }).as_object().unwrap().clone(),
    };
    let own = OwnServer {
        stage: stage.clone(),
        info: LocalMcpServerInfo {
            name: "own".to_owned(),
            version: "1".to_owned(),
        },
        tools: vec![tool("note", "Writes."), tool("read", "Reads.")],
    };
    let (decides, fills_in) = (stage.clone(), stage.clone());
    McpRelay::new(McpRelayOptions {
        host: Rc::new(Host {
            stage: stage.clone(),
            scripted,
        }),
        cwd: "/work".to_owned(),
        env: Some([("PATH".to_owned(), "/bin".to_owned())].into_iter().collect()),
        withheld_env: vec!["KEY".to_owned()],
        redact: Rc::new(|text| text.replace("s3cret", "[REDACTED]")),
        servers: input["servers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap())
            .map(|name| RelayedMcpServer {
                name: name.to_owned(),
                command: format!("/bin/{name}"),
                args: vec!["--it".to_owned()],
                env: [("TOKEN".to_owned(), "s3cret".to_owned())].into_iter().collect(),
            })
            .collect(),
        local: vec![Rc::new(own)],
        admitted,
        logger,
        client_info: Implementation::new("orrery", "0.1.0"),
        authorize: Rc::new(move |call, request, context| {
            let stage = decides.clone();
            Box::pin(async move {
                let method = call.request.method();
                let (tool, arguments) = match call.request {
                    McpRelayRequest::ToolsCall { tool, arguments } => (Some(tool), arguments),
                    _ => (None, None),
                };
                stage.hear(json!(["authorize", call.server, method, tool, arguments]));
                stage.hear(json!([
                    "for",
                    call.local,
                    context.and_then(|context| context.tool_use_id)
                ]));
                stage.decide("authorize", Some(request)).await?;
                let (signal, turn) = (stage.turn.borrow().signal(), format!("turn-{}", stage.turns.get()));
                let dispatch: Rc<dyn McpRelayDispatch> = Rc::new(Dispatch {
                    stage,
                    method,
                    signal,
                    turn,
                });
                Ok(dispatch)
            })
        }),
        elicit: (input["elicit"] == true).then(|| {
            let ask: orrery_mcp::RelayElicit = Rc::new(move |form, signal, context| {
                let stage = fills_in.clone();
                let tool_use = context.and_then(|context| context.tool_use_id);
                stage.hear(json!([
                    "form",
                    form.server,
                    form.message,
                    form.requested_schema,
                    tool_use
                ]));
                let at = stage.forms.borrow().len();
                let (answer, settle) = Promise::with_resolver();
                let hears = stage.clone();
                let over = signal.on_abort(move |_| hears.hear(json!(["form over", at])));
                stage.forms.borrow_mut().push(Waiting {
                    settle,
                    over: RefCell::new(Some(over)),
                });
                Box::pin(answer)
            });
            ask
        }),
        start_timeout_ms: Some(400),
        request_timeout_ms: Some(1_000),
        exit_grace_ms: Some(50),
    })
}

/// Without the random part of a server's id.
fn nameless(value: &Value) -> Value {
    let mut text = stringify(value);
    let mut from = 0;
    while let Some(at) = text[from..].find(':').map(|at| at + from) {
        let id = text.get(at + 1..at + 37).unwrap_or_default();
        let is_id = |(i, c): (usize, char)| {
            if [8, 13, 18, 23].contains(&i) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        };
        if id.len() == 36 && id.chars().enumerate().all(is_id) {
            text.replace_range(at..at + 37, "");
        }
        from = at + 1;
        if from >= text.len() {
            break;
        }
    }
    parse(&text).unwrap()
}

fn failed(McpProtocolError { code, message, data }: McpProtocolError) -> Value {
    json!({ "failed": { "code": code, "message": message, "data": data } })
}

fn ask(stage: &Rc<Stage>, relay: &McpRelay, declared: &[McpServer], step: &Value) {
    let controller = AbortController::new();
    let signal = controller.signal();
    let at = stage.asked.borrow().len();
    stage.asked.borrow_mut().push(controller);
    stage.answers.borrow_mut().push(Value::Null);
    let text = |name: &str| step[name].as_str().map(str::to_owned);
    let (server, method) = (text("server").unwrap(), text("method").unwrap());
    let (relay, stage) = (relay.clone(), stage.clone());
    let params = step["params"].clone();
    let message = (step["over"] == true).then(|| {
        let own_id = declared.iter().find_map(|declared| match declared {
            McpServer::Acp(acp) if acp.name == server => Some(acp.server_id.clone()),
            _ => None,
        });
        McpMessageParams {
            server_id: own_id.unwrap_or_else(|| server.clone()),
            request_id: text("id").unwrap(),
            method: method.clone(),
            params: Some(params.clone()),
        }
    });
    let context = text("use").map(|tool_use| McpRelayContext {
        tool_use_id: Some(tool_use),
    });
    orrery_base::spawn(async move {
        let answer = match message {
            Some(message) => relay.handle_request(message, signal).await,
            None => {
                let params = params.as_object().cloned();
                let operation = McpRelayOperation { method, params, signal };
                let result = relay.serve(&server, operation, context).await;
                result.map(|result| json!({ "result": result }))
            }
        };
        stage.hear(json!([if answer.is_ok() { "answered" } else { "failed" }, at]));
        stage.answers.borrow_mut()[at] = nameless(&answer.unwrap_or_else(failed));
    });
}

async fn play(input: &Value) -> Value {
    let stage = Rc::new(Stage {
        input: input.clone(),
        heard: RefCell::default(),
        answers: RefCell::default(),
        asked: RefCell::default(),
        processes: RefCell::default(),
        spawned: Cell::default(),
        policy: RefCell::default(),
        held: RefCell::default(),
        turn: RefCell::new(AbortController::new()),
        turns: Cell::new(1),
        forms: RefCell::default(),
        own: RefCell::default(),
    });
    let logger = Lines::new();
    let (admitted, admit) = Promise::with_resolver();
    if let Some(now) = input["admitted"].as_bool() {
        admit.resolve(now);
    }
    let relay = relay_of(&stage, logger.clone(), admitted);
    let declared = relay.declare();
    settle().await;
    for step in input["steps"].as_array().unwrap() {
        let (what, how) = step.as_object().unwrap().iter().next().unwrap();
        stage.hear(json!([what]));
        let of = |list: usize, name: &str| {
            let at = usize::try_from(how[name].as_u64().unwrap()).unwrap();
            (list > 0).then(|| at % list)
        };
        match what.as_str() {
            "ask" => ask(&stage, &relay, &declared, how),
            "cancel" => {
                let asked = stage.asked.borrow().len();
                let controller = stage.asked.borrow()[usize::try_from(how.as_u64().unwrap()).unwrap() % asked].clone();
                controller.abort_default();
            }
            "turn" => {
                let before = stage.turn.replace(AbortController::new());
                stage.turns.set(stage.turns.get() + 1);
                before.abort_default();
            }
            "policy" => {
                let point = how[0].as_str().unwrap().to_owned();
                match how[1].as_str() {
                    Some(says) => stage.policy.borrow_mut().insert(point, says.to_owned()),
                    None => stage.policy.borrow_mut().shift_remove(&point),
                };
            }
            "release" => {
                let first = stage.held.borrow_mut().pop_front();
                if let Some(release) = first {
                    release.resolve(how.as_str().map(str::to_owned));
                }
            }
            "pass" => {
                for _ in 0..how.as_u64().unwrap().div_ceil(10) {
                    tokio::time::advance(Duration::from_millis(10)).await;
                    settle().await;
                }
            }
            "admit" => {
                admit.resolve(*how == true);
            }
            "line" => stage.line(how),
            "busy" | "reads" => {
                let processes = stage.processes.borrow();
                if let Some(process) = processes.iter().rfind(|process| process.server == *how) {
                    let mut busy = process.busy.borrow_mut();
                    if what == "busy" {
                        busy.get_or_insert_with(|| Promise::with_resolver().1);
                    } else if let Some(busy) = busy.take() {
                        busy.resolve(());
                    }
                }
            }
            "end" => stage.tell(how, Says::End),
            "exit" => stage.tell(how, Says::Exit),
            "person" => {
                let forms = stage.forms.borrow();
                if let Some(form) = of(forms.len(), "form").map(|at| &forms[at]) {
                    drop(form.over.take());
                    let answer = &how["answer"];
                    form.settle
                        .resolve(match (how["why"].as_str(), answer["action"].as_str()) {
                            (Some(why), _) => Err(OrreryError::plain(why)),
                            (_, Some("accept")) => Ok(McpRelayElicitationResult::Accept {
                                content: answer["content"].as_object().unwrap().clone(),
                            }),
                            (_, Some("decline")) => Ok(McpRelayElicitationResult::Decline),
                            _ => Ok(McpRelayElicitationResult::Cancel),
                        });
                }
            }
            "own" => {
                let own = stage.own.borrow();
                let text = how["text"].as_str().unwrap();
                if let Some(call) = of(own.len(), "call").map(|at| &own[at])
                    && !call.waiting.settle.is_settled()
                {
                    if how["does"] == "commits" {
                        stage.hear(match (call.committing)() {
                            Ok(()) => json!(["may write"]),
                            Err(error) => json!(["may not write", error.message()]),
                        });
                    } else {
                        drop(call.waiting.over.take());
                        call.waiting.settle.resolve(match how["does"].as_str().unwrap() {
                            "fails" => Err(OrreryError::plain(text)),
                            "says no" => Ok(LocalMcpToolResult::error(text)),
                            _ => Ok(LocalMcpToolResult::text(text)),
                        });
                    }
                }
            }
            "close" => {
                let (closed, stage) = (relay.close(), stage.clone());
                orrery_base::spawn(async move {
                    closed.await;
                    stage.hear(json!(["closed"]));
                });
            }
            other => panic!("no step {other}"),
        }
        settle().await;
    }
    let logs: Vec<Value> = logger
        .all()
        .into_iter()
        .map(|line| json!([line.level.as_str(), line.message, line.fields]))
        .collect();
    json!({ "heard": *stage.heard.borrow(), "answers": *stage.answers.borrow(), "logs": logs })
}

/// Those who hear something, each with what it heard in its order. Which of two hears first what follows from one step
/// is for nobody to see: a server is told that a call is over, and the agent too. Nor whether a server that is ended
/// for the session's end still gets what waited in its line, unless that asks it for something.
fn by_party(side: &Value) -> Value {
    let mut side = side.clone();
    let party = |event: &Value| match event[0].as_str().unwrap() {
        "sent" | "killed" => format!("server {}", event[1]),
        "answered" | "failed" => format!("the agent's {}", event[1]),
        "spawn" | "authorize" | "for" | "recheck" | "dispatch" | "retired" => "the policy".to_owned(),
        "form" | "form over" => "the person".to_owned(),
        other => other.to_owned(),
    };
    let heard = side["heard"].as_array_mut().unwrap();
    let is_step =
        |event: &Value| event.as_array().unwrap().len() == 1 && event[0] != "closed" && event[0] != "may write";
    let mut ending = false;
    heard.retain(|event| {
        if is_step(event) {
            ending = event[0] == "close";
        }
        let asks =
            |line: &str| line.contains(r#""method":"#) && !line.contains(r#""method":"notifications/cancelled""#);
        !ending || event[0] != "sent" || asks(event[2].as_str().unwrap())
    });
    for step in heard.chunk_by_mut(|_, next| !is_step(next)) {
        step[1..].sort_by_key(party);
    }
    side
}

/// Where the two first part, and what came before.
fn difference(ours: &Value, theirs: &Value) -> Option<String> {
    let (ours, theirs) = (by_party(ours), by_party(theirs));
    ["heard", "answers", "logs"].into_iter().find_map(|part| {
        let of = |side: &Value| -> Vec<String> { side[part].as_array().unwrap().iter().map(stringify).collect() };
        let (ours, theirs) = (of(&ours), of(&theirs));
        let at = (0..ours.len().max(theirs.len())).find(|at| ours.get(*at) != theirs.get(*at))?;
        let side = |list: &[String]| {
            list[at.min(list.len())..]
                .iter()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n    ")
        };
        let before = theirs[at.saturating_sub(8).min(theirs.len())..at.min(theirs.len())].join("\n  ");
        Some(format!(
            "{part}[{at}], after\n  {before}\n  Rust\n    {}\n  TypeScript\n    {}",
            side(&ours),
            side(&theirs)
        ))
    })
}

#[test]
fn a_session_of_the_relay_goes_as_in_the_typescript() {
    let recorded = orrery_vectors::load("acp/relay.session");
    let mut differ = Vec::new();
    for case in recorded.cases() {
        let Answer::Output(theirs) = &case.answer else {
            panic!("{}: no answer", case.name);
        };
        let input = parse(&case.input).unwrap();
        let ours = local_paused(play(&input));
        differ.extend(difference(&ours, &parse(theirs).unwrap()).map(|differs| format!("{}: {differs}", case.name)));
    }
    assert!(
        differ.is_empty(),
        "{} differ\n{}",
        differ.len(),
        differ[..differ.len().min(5)].join("\n\n")
    );
}

/// Others, played by the TypeScript while the test runs (`ORRERY_ORACLE=1`); `RELAY_SEEDS`, as `100-400`, names them.
#[test]
fn many_sessions_of_the_relay_go_as_in_the_typescript() {
    let Some(mut oracle) = Oracle::start("acp/relay") else {
        return;
    };
    let seeds = std::env::var("RELAY_SEEDS").unwrap_or_else(|_| "60-560".to_owned());
    let (from, to) = seeds.split_once('-').expect("two numbers");
    let (from, to): (u32, u32) = (from.parse().unwrap(), to.parse().unwrap());
    let mut differ = Vec::new();
    for from in (from..to).step_by(100) {
        let Answer::Output(told) = oracle.ask("many", &format!("[{from},{}]", (to - from).min(100))) else {
            panic!("no answer for {from}");
        };
        for told in parse(&told).unwrap().as_array().unwrap() {
            let ours = local_paused(play(&told["input"]));
            differ.extend(difference(&ours, &told["answer"]).map(|differs| format!("{}: {differs}", told["seed"])));
        }
    }
    assert!(
        differ.is_empty(),
        "{} differ\n{}",
        differ.len(),
        differ[..differ.len().min(5)].join("\n\n")
    );
}
