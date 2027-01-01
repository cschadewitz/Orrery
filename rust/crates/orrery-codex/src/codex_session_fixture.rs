//! A scripted Codex app-server for the session's tests: a host whose processes answer each request
//! by its method, and say what a test has them say.
//!
//! From the `scriptedHost` of packages/agents/test/codex-app-server-session-1157.test.ts and of
//! codex-app-server-recovery-1158.test.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::child_process::{ProcessExit, Signal};
use orrery_base::{AbortSignal, OrreryError, Promise, Resolver, Result, Subscription};
use orrery_contracts::acp::MessageStream;
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, AgentSpec, AgentStdio, ExecOptions, ExecResult, HostLayer,
    LocalHost as LocalSpec, LocalMcpCallContext, LocalMcpContent, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool,
    LocalMcpToolResult, PromptInput, PromptOptions, SpawnAgentOptions, TurnResult,
};
use orrery_hosts::local_host::LocalHost;
use orrery_js::json::{parse, stringify, to_value};
use orrery_schema::Parse;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream, ReadBuf, duplex};
use tokio::sync::mpsc;

use crate::codex_app_server_config::{CodexApprovalPolicy, CodexSandboxMode, CodexThreadPolicy};
use crate::codex_app_server_session::open_codex_app_server_session;
use crate::codex_app_server_session::options::OpenCodexAppServerSessionOptions;
use crate::codex_config_fixture::{
    ConfigRead, config_read, no_hooks, no_mcp_servers, no_requirements, verified_image, write_sandbox,
};
use crate::start::start;

/// Answers a request, or keeps silent (`None`).
type Respond = Rc<dyn Fn(&Value, &Rc<Proc>) -> Option<Value>>;

/// How a scripted app-server answers, by method. A method it has no answer for is refused as Codex
/// refuses one it does not know.
#[derive(Clone, Default)]
pub(crate) struct Answers(HashMap<String, Respond>);

impl Answers {
    pub fn on(mut self, method: &str, respond: impl Fn(&Value, &Rc<Proc>) -> Option<Value> + 'static) -> Self {
        self.0.insert(method.to_owned(), Rc::new(respond));
        self
    }

    /// Always answer `method` with `result`.
    pub fn with(self, method: &str, result: Value) -> Self {
        self.on(method, move |_, _| Some(result.clone()))
    }

    /// Never answer `method`.
    pub fn silent(self, method: &str) -> Self {
        self.on(method, |_, _| None)
    }
}

/// How a scripted process behaves beyond its answers.
#[derive(Clone, Default)]
pub(crate) struct Behavior {
    /// Its stdout can end while the process stays alive, and no signal stops it.
    pub hang: bool,
    /// Its stdout stays open when it is stopped.
    pub open_stdout: bool,
    pub stderr: String,
    /// The value of a secret it was started with.
    pub secret: Option<String>,
    /// What reading its stdout fails with once it ends, instead of ending.
    pub stdout_error: Option<String>,
}

/// A process's stdout, as [`Behavior::stdout_error`] has it end.
struct Stdout {
    pipe: Box<dyn AsyncRead + Unpin>,
    error: Option<String>,
}

impl AsyncRead for Stdout {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        std::task::ready!(Pin::new(&mut self.pipe).poll_read(cx, buf))?;
        Poll::Ready(match self.error.take_if(|_| buf.filled().len() == before) {
            Some(error) => Err(io::Error::other(error)),
            None => Ok(()),
        })
    }
}

/// One scripted app-server process.
pub(crate) struct Proc {
    pid: u32,
    behavior: Behavior,
    received: RefCell<Vec<Value>>,
    out: RefCell<Option<mpsc::UnboundedSender<String>>>,
    stdio: RefCell<Option<(DuplexStream, Box<dyn AsyncRead + Unpin>)>>,
    kills: RefCell<Vec<Signal>>,
    exited: Promise<Result<ProcessExit>>,
    exit: Resolver<Result<ProcessExit>>,
}

impl Proc {
    /// A process that answers with `answers`.
    pub fn new(pid: u32, answers: Answers, behavior: Behavior) -> Rc<Proc> {
        let (output, stdout) = duplex(1 << 20);
        Proc::over(pid, answers, behavior, output, stdout)
    }

    /// [`Proc::new`], whose stdout is the pipe from `output` to `stdout`.
    pub fn over(
        pid: u32,
        answers: Answers,
        behavior: Behavior,
        mut output: impl AsyncWrite + Unpin + 'static,
        stdout: impl AsyncRead + Unpin + 'static,
    ) -> Rc<Proc> {
        let (stdin, input) = duplex(1 << 20);
        let (out, mut lines) = mpsc::unbounded_channel::<String>();
        let (exited, exit) = Promise::with_resolver();
        let proc = Rc::new(Proc {
            pid,
            behavior,
            received: RefCell::default(),
            out: RefCell::new(Some(out)),
            stdio: RefCell::new(Some((stdin, Box::new(stdout)))),
            kills: RefCell::default(),
            exited,
            exit,
        });
        orrery_base::spawn(async move {
            while let Some(line) = lines.recv().await {
                // Nobody may be reading any more, as when a process writes after its parent has gone.
                let _ = output.write_all(line.as_bytes()).await;
            }
        });
        let peer = proc.clone();
        orrery_base::spawn(async move {
            let mut input = BufReader::new(input).lines();
            while let Ok(Some(line)) = input.next_line().await {
                let message = parse(&line).expect("a JSON line");
                peer.received.borrow_mut().push(message.clone());
                let (Some(method), Some(id)) = (message["method"].as_str(), message.get("id")) else {
                    continue;
                };
                match answers.0.get(method) {
                    None => peer.refuse(&message, -32600, &format!("unknown variant `{method}`")),
                    Some(respond) => {
                        if let Some(result) = respond(&message, &peer) {
                            peer.say(json!({ "id": id, "result": result }));
                        }
                    }
                }
            }
        });
        proc
    }

    /// Write a message, unless its stdout has ended.
    pub fn say(&self, message: Value) {
        self.say_line(&stringify(&message));
    }

    /// Write a line as it is, for one that is not a message.
    pub fn say_line(&self, line: &str) {
        if let Some(out) = &*self.out.borrow() {
            let _ = out.send(format!("{line}\n"));
        }
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.say(json!({ "method": method, "params": params }));
    }

    /// Answer the request `to`.
    pub fn answer(&self, to: &Value, result: Value) {
        self.say(json!({ "id": to["id"], "result": result }));
    }

    /// Answer the request `to` with an error.
    pub fn refuse(&self, to: &Value, code: i64, message: &str) {
        self.say(json!({ "id": to["id"], "error": { "code": code, "message": message } }));
    }

    /// Its stdout ends.
    pub fn end_stdout(&self) {
        self.out.take();
    }

    /// It exits: its stdout ends and the process is gone.
    pub fn crash(&self) {
        self.end_stdout();
        if !self.behavior.hang {
            self.exit(ProcessExit::code(1));
        }
    }

    /// The process is gone, whatever its stdout does.
    pub fn exit(&self, how: ProcessExit) {
        self.exit.resolve(Ok(how));
    }

    /// Everything it was sent.
    pub fn received(&self) -> Vec<Value> {
        self.received.borrow().clone()
    }

    /// The methods it was sent, in order.
    pub fn methods(&self) -> Vec<String> {
        let method = |m: &Value| m["method"].as_str().map(str::to_owned);
        self.received.borrow().iter().filter_map(method).collect()
    }

    /// The messages it was sent with this method.
    pub fn all(&self, method: &str) -> Vec<Value> {
        let received = self.received.borrow();
        received.iter().filter(|m| m["method"] == method).cloned().collect()
    }

    /// How many messages it was sent with this method.
    pub fn count(&self, method: &str) -> usize {
        self.all(method).len()
    }

    /// Whether it was ever sent this method.
    pub fn was_sent(&self, method: &str) -> bool {
        self.count(method) > 0
    }

    /// The params of the first message it was sent with this method.
    #[track_caller]
    pub fn params(&self, method: &str) -> Value {
        let first = self.all(method).into_iter().next();
        first.unwrap_or_else(|| panic!("{method} was never sent"))["params"].clone()
    }

    /// The answer it was given to its own request `id`: the whole message.
    pub fn reply(&self, id: impl Into<Value>) -> Option<Value> {
        let (id, received) = (id.into(), self.received.borrow());
        received
            .iter()
            .find(|m| m["id"] == id && m.get("method").is_none())
            .cloned()
    }

    /// Ask as Codex asks, and wait for the answer: its result, or the whole message when it is an
    /// error.
    pub async fn ask(&self, id: impl Into<Value>, method: &str, params: Value) -> Value {
        let id = id.into();
        self.say(json!({ "id": id, "method": method, "params": params }));
        self.replied(id).await
    }

    /// Wait for the answer to its request `id`: its result, or the whole message when it is an
    /// error.
    pub async fn replied(&self, id: impl Into<Value>) -> Value {
        let id = id.into();
        until(|| self.reply(id.clone()).is_some()).await;
        let reply = self.reply(id).expect("just seen");
        reply.get("result").cloned().unwrap_or(reply)
    }

    /// The signals it was sent.
    pub fn kills(&self) -> Vec<Signal> {
        self.kills.borrow().clone()
    }

    pub fn was_killed(&self) -> bool {
        !self.kills.borrow().is_empty()
    }
}

struct Handle(Rc<Proc>);

impl AgentProcessHandle for Handle {
    fn stream(&self) -> Result<MessageStream> {
        Err(OrreryError::plain("no ACP stream"))
    }
    fn stdio(&self) -> Option<Result<AgentStdio>> {
        let taken = self.0.stdio.take();
        let error = self.0.behavior.stdout_error.clone();
        Some(
            taken
                .map(|(stdin, pipe)| AgentStdio {
                    stdin: Box::new(stdin),
                    stdout: Box::new(Stdout { pipe, error }),
                })
                .ok_or_else(|| OrreryError::plain("the process's stdio was taken already")),
        )
    }
    fn pid(&self) -> Option<u32> {
        Some(self.0.pid)
    }
    fn exited(&self) -> Promise<Result<ProcessExit>> {
        self.0.exited.clone()
    }
    fn stderr_tail(&self) -> String {
        self.0.behavior.stderr.clone()
    }
    fn kill(&self, signal: Signal) -> Result<()> {
        self.0.kills.borrow_mut().push(signal);
        if !self.0.behavior.hang {
            if !self.0.behavior.open_stdout {
                self.0.end_stdout();
            }
            self.0.exit(ProcessExit::signal(Signal::TERM));
        }
        Ok(())
    }
    fn secret_values(&self) -> Option<Rc<IndexMap<String, String>>> {
        let secret = self.0.behavior.secret.clone()?;
        Some(Rc::new([("CODEX_TOKEN".to_owned(), secret)].into()))
    }
}

/// One start of an agent, as the host was asked for it.
#[derive(Clone)]
pub(crate) struct Spawned {
    pub agent: AgentSpec,
    pub options: SpawnAgentOptions,
}

/// One look for what a stopped command's sandbox left in the workspace (#1068).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cleared {
    pub command: String,
    /// Whether every process the host started had exited.
    pub after_every_exit: bool,
}

/// A host whose every spawn is a scripted app-server.
pub(crate) struct Scripted {
    local: Rc<dyn AgentHost>,
    procs: RefCell<Vec<Rc<Proc>>>,
    spawned: RefCell<Vec<Spawned>>,
    make: Box<dyn Fn(usize) -> Rc<Proc>>,
    cleared: RefCell<Vec<Cleared>>,
}

impl Scripted {
    /// Every process so far, in the order they were started.
    pub fn procs(&self) -> Vec<Rc<Proc>> {
        self.procs.borrow().clone()
    }

    /// The process started `n`th, counting from 0.
    #[track_caller]
    pub fn proc(&self, n: usize) -> Rc<Proc> {
        let started = self.procs.borrow().get(n).cloned();
        started.unwrap_or_else(|| panic!("process {n} was never started"))
    }

    /// The one app-server this host started.
    #[track_caller]
    pub fn peer(&self) -> Rc<Proc> {
        self.proc(0)
    }

    /// Each look for what a sandbox left in the workspace.
    pub fn cleared(&self) -> Vec<Cleared> {
        self.cleared.borrow().clone()
    }

    pub fn spawns(&self) -> Vec<Spawned> {
        self.spawned.borrow().clone()
    }
}

#[async_trait(?Send)]
impl HostLayer for Scripted {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.local
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let agent = agent.clone();
        self.spawned.borrow_mut().push(Spawned { agent, options });
        let proc = (self.make)(self.procs.borrow().len());
        self.procs.borrow_mut().push(proc.clone());
        Ok(Rc::new(Handle(proc)))
    }

    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        // The one thing a session runs through a shell of `bash` (#1068). It is not run here: it
        // would read the registry of a real Codex on this machine.
        if !command.starts_with("bash -s -- ") {
            return self.local.exec(command, options).await;
        }
        self.cleared.borrow_mut().push(Cleared {
            command: command.to_owned(),
            after_every_exit: self.procs.borrow().iter().all(|proc| proc.exited.is_settled()),
        });
        Ok(ExecResult {
            code: Some(0),
            ..ExecResult::default()
        })
    }
}

pub(crate) fn local_host() -> Rc<dyn AgentHost> {
    Rc::new(LocalHost::new(LocalSpec::new("local".to_owned())))
}

/// A host whose `n`th process, counting from 0, is what `make` makes of it.
pub(crate) fn scripted_with(make: impl Fn(usize) -> Rc<Proc> + 'static) -> Rc<Scripted> {
    Rc::new(Scripted {
        local: local_host(),
        procs: RefCell::default(),
        spawned: RefCell::default(),
        make: Box::new(make),
        cleared: RefCell::default(),
    })
}

/// A host whose one agent is a scripted app-server.
pub(crate) fn scripted(answers: Answers) -> Rc<Scripted> {
    scripted_as(
        answers,
        Behavior {
            open_stdout: true,
            ..Behavior::default()
        },
    )
}

/// [`scripted`], with a process that behaves so.
pub(crate) fn scripted_as(answers: Answers, behavior: Behavior) -> Rc<Scripted> {
    scripted_with(move |_| Proc::new(4242, answers.clone(), behavior.clone()))
}

/// A host whose every start is a new scripted app-server: `script` says how the `n`th, counting
/// from 0, answers and behaves.
pub(crate) fn scripted_each(script: impl Fn(usize) -> (Answers, Behavior) + 'static) -> Rc<Scripted> {
    scripted_with(move |n| {
        let (answers, behavior) = script(n);
        Proc::new(4000 + u32::try_from(n).expect("few processes"), answers, behavior)
    })
}

pub(crate) fn cwd() -> String {
    let cwd = std::env::current_dir().expect("a working directory");
    cwd.to_str().expect("a UTF-8 path").to_owned()
}

/// `{ ...base, ...over }`.
pub(crate) fn merged(base: Value, over: Value) -> Value {
    let (Value::Object(mut base), Value::Object(over)) = (base, over) else {
        panic!("two objects")
    };
    base.extend(over);
    base.into()
}

/// What `initialize` answers.
pub(crate) fn init() -> Value {
    json!({
        "userAgent": "orrery/0.180.0 (test)",
        "codexHome": "/h/.codex",
        "platformFamily": "unix",
        "platformOs": "linux",
    })
}

pub(crate) fn models() -> Value {
    json!({
        "data": [
            {
                "model": "gpt-5.5",
                "displayName": "GPT-5.5",
                "description": "d",
                "hidden": false,
                "supportedReasoningEfforts": [
                    { "reasoningEffort": "low", "description": "" },
                    { "reasoningEffort": "high", "description": "" },
                ],
            },
            { "model": "gpt-5", "displayName": "GPT-5", "description": "", "hidden": false, "supportedReasoningEfforts": [] },
            { "model": "secret", "displayName": "S", "description": "", "hidden": true, "supportedReasoningEfforts": [] },
        ],
        "nextCursor": null,
    })
}

/// A started thread, with what `over` changes.
pub(crate) fn thread(over: Value) -> Value {
    merged(
        json!({
            "thread": { "id": "thr_1" },
            "model": "gpt-5.5",
            "modelProvider": "openai",
            "serviceTier": null,
            "disabledPluginIds": [],
            "cwd": cwd(),
            "instructionSources": [],
            "approvalPolicy": "on-request",
            "approvalsReviewer": "user",
            "sandbox": write_sandbox(),
            "reasoningEffort": "low",
        }),
        over,
    )
}

/// The config requests, answered as a stock Codex answers them (#1160).
pub(crate) fn config_answers() -> Answers {
    Answers::default()
        .with("config/read", config_read(ConfigRead::default()))
        .with("configRequirements/read", no_requirements())
        .with("hooks/list", no_hooks())
        .with("mcpServerStatus/list", no_mcp_servers())
}

/// An app-server a session opens on, logged in with an API key.
pub(crate) fn base() -> Answers {
    config_answers()
        .with("initialize", init())
        .with(
            "account/read",
            json!({ "account": { "type": "apiKey" }, "userId": null, "requiresOpenaiAuth": true }),
        )
        .with("thread/start", thread(json!({})))
        .with("model/list", models())
        .with("thread/unsubscribe", json!({ "status": "unsubscribed" }))
}

/// `setImmediate`: run `then` once what runs now is done.
pub(crate) fn later(then: impl FnOnce() + 'static) {
    orrery_base::spawn(async move { then() });
}

/// `setTimeout`.
pub(crate) fn after(ms: u64, then: impl FnOnce() + 'static) {
    orrery_base::spawn(async move {
        pause(ms).await;
        then();
    });
}

/// [`base`] with turns that end as `end` ends them, given the turn's id: `turn_1`, `turn_2`, ...
pub(crate) fn turns(end: impl Fn(&Rc<Proc>, &str) + 'static) -> Answers {
    let (n, end) = (Cell::new(0), Rc::new(end));
    base().on("turn/start", move |_, peer| {
        n.set(n.get() + 1);
        let (id, peer, end) = (format!("turn_{}", n.get()), peer.clone(), end.clone());
        let answer = in_progress(&id);
        later(move || end(&peer, &id));
        Some(answer)
    })
}

/// [`base`] with turns that each run `script`, given the turn's id, and then complete.
pub(crate) fn scripting<W: Future<Output = ()> + 'static>(script: impl Fn(Rc<Proc>, String) -> W + 'static) -> Answers {
    let n = Cell::new(0);
    base().on("turn/start", move |_, peer| {
        n.set(n.get() + 1);
        let id = format!("turn_{}", n.get());
        let answer = in_progress(&id);
        let (peer, script) = (peer.clone(), script(peer.clone(), id.clone()));
        orrery_base::spawn(async move {
            script.await;
            completed(&peer, &id);
        });
        Some(answer)
    })
}

/// [`turns`] that play `play` and then end with `status`, or go on (`"none"`). An interrupted turn
/// ends interrupted.
pub(crate) fn playing(play: impl Fn(&Rc<Proc>, &str) + 'static, status: &'static str) -> Answers {
    let ending = turns(move |peer, turn_id| {
        play(peer, turn_id);
        match status {
            "none" => {}
            "failed" => peer.notify(
                "turn/completed",
                json!({
                    "threadId": "thr_1",
                    "turn": { "id": turn_id, "status": status, "error": { "message": "model refused" } },
                }),
            ),
            _ => ended(peer, turn_id, status),
        }
    });
    ending.on("turn/interrupt", interrupted)
}

/// Answers `turn/interrupt`, and then ends the turn as interrupted.
pub(crate) fn interrupted(request: &Value, peer: &Rc<Proc>) -> Option<Value> {
    let (peer, params) = (peer.clone(), request["params"].clone());
    later(move || {
        peer.notify(
            "turn/completed",
            json!({
                "threadId": params["threadId"],
                "turn": { "id": params["turnId"], "status": "interrupted", "error": null },
            }),
        );
    });
    Some(json!({}))
}

/// What `turn/start` answers.
pub(crate) fn in_progress(turn_id: &str) -> Value {
    json!({ "turn": { "id": turn_id, "status": "inProgress" } })
}

/// The turn ends as completed.
pub(crate) fn completed(peer: &Rc<Proc>, turn_id: &str) {
    ended(peer, turn_id, "completed");
}

/// The turn ends with `status`.
pub(crate) fn ended(peer: &Rc<Proc>, turn_id: &str, status: &str) {
    peer.notify(
        "turn/completed",
        json!({ "threadId": "thr_1", "turn": { "id": turn_id, "status": status, "error": null } }),
    );
}

/// The agent as a config writes it, with what `more` adds.
pub(crate) fn agent(more: Value) -> AgentSpec {
    let program = std::env::current_exe().expect("this program");
    let spec = json!({ "id": "codex", "command": program, "driver": "codex-app-server" });
    AgentSpec::parse(&merged(spec, more)).expect("an agent")
}

/// What a session is opened with on `host`: on-request asks, a workspace it can write, and a Codex
/// whose image is verified.
pub(crate) fn options(host: Rc<dyn AgentHost>) -> OpenCodexAppServerSessionOptions {
    let thread = CodexThreadPolicy {
        approval_policy: CodexApprovalPolicy::OnRequest,
        sandbox: CodexSandboxMode::WorkspaceWrite,
    };
    let mut options = OpenCodexAppServerSessionOptions::new(host, agent(json!({})), cwd(), thread);
    options.overrides = verified_image();
    options
}

/// Open a session on `host`, with what `change` sets of its options.
pub(crate) async fn open(
    host: &Rc<Scripted>,
    change: impl FnOnce(&mut OpenCodexAppServerSessionOptions),
) -> Result<Rc<dyn AgentSession>> {
    let mut options = options(host.clone());
    change(&mut options);
    open_codex_app_server_session(options).await
}

/// Prompt without waiting for the turn.
pub(crate) fn prompt(session: &Rc<dyn AgentSession>, input: impl Into<PromptInput>) -> Promise<Result<TurnResult>> {
    prompt_with(session, input, PromptOptions::default())
}

/// [`prompt`], cancelled by `signal`.
pub(crate) fn prompt_until(
    session: &Rc<dyn AgentSession>,
    input: impl Into<PromptInput>,
    signal: AbortSignal,
) -> Promise<Result<TurnResult>> {
    let options = PromptOptions {
        signal: Some(signal),
        ..PromptOptions::default()
    };
    prompt_with(session, input, options)
}

pub(crate) fn prompt_with(
    session: &Rc<dyn AgentSession>,
    input: impl Into<PromptInput>,
    options: PromptOptions,
) -> Promise<Result<TurnResult>> {
    let (session, input) = (session.clone(), input.into());
    start(async move { session.prompt(input, options).await })
}

/// What a callback was called with, in order.
pub(crate) struct Seen<T>(Rc<RefCell<Vec<T>>>);

impl<T> Clone for Seen<T> {
    fn clone(&self) -> Self {
        Seen(self.0.clone())
    }
}

impl<T: Clone> Seen<T> {
    pub fn new() -> Self {
        Seen(Rc::default())
    }
    pub fn push(&self, value: T) {
        self.0.borrow_mut().push(value);
    }
    pub fn all(&self) -> Vec<T> {
        self.0.borrow().clone()
    }
    pub fn len(&self) -> usize {
        self.0.borrow().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    #[track_caller]
    pub fn at(&self, n: usize) -> T {
        let all = self.0.borrow();
        all.get(n).cloned().unwrap_or_else(|| panic!("only {} seen", all.len()))
    }
    #[track_caller]
    pub fn last(&self) -> T {
        self.0.borrow().last().cloned().expect("nothing seen")
    }
}

/// The session's updates as JSON, from now on.
pub(crate) struct Updates {
    seen: Seen<Value>,
    _listening: Subscription,
}

impl Updates {
    pub fn of(session: &Rc<dyn AgentSession>) -> Updates {
        let seen = Seen::new();
        let events = seen.clone();
        let listening = session.on_update(Box::new(move |event| events.push(to_value(&event.raw))));
        Updates {
            seen,
            _listening: listening,
        }
    }

    pub fn all(&self) -> Vec<Value> {
        self.seen.all()
    }

    /// The updates of this kind.
    pub fn kind(&self, kind: &str) -> Vec<Value> {
        let mut all = self.seen.all();
        all.retain(|update| update["sessionUpdate"] == kind);
        all
    }
}

/// Wait until Codex started its `n`th turn, counting from 1, and the session knows its id.
pub(crate) async fn started(peer: &Rc<Proc>, n: usize) {
    until(|| peer.count("turn/start") == n).await;
    settle().await;
}

/// Let what is on its way arrive.
pub(crate) async fn settle() {
    pause(20).await;
}

pub(crate) async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

pub(crate) use orrery_testkit::until;

/// Whether `actual` has all that `expected` says (`toMatchObject`): an object may have more fields,
/// and an array matches one of its length.
fn holds(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => expected
            .iter()
            .all(|(key, value)| actual.get(key).is_some_and(|at| holds(at, value))),
        (Value::Array(actual), Value::Array(expected)) => {
            actual.len() == expected.len() && actual.iter().zip(expected).all(|(a, e)| holds(a, e))
        }
        _ => actual == expected,
    }
}

/// `expect(actual).toMatchObject(expected)`.
#[track_caller]
pub(crate) fn assert_has(actual: &Value, expected: Value) {
    assert!(holds(actual, &expected), "{actual:#}\nhas not all of\n{expected:#}");
}

/// The first of `all` that has all that `expected` says.
#[track_caller]
pub(crate) fn find(all: &[Value], expected: Value) -> Value {
    let found = all.iter().find(|one| holds(one, &expected));
    found
        .unwrap_or_else(|| panic!("none has {expected:#}\nin {:#}", Value::from(all.to_vec())))
        .clone()
}

/// An error as `{ code, message, details }`.
pub(crate) fn error_json(error: &OrreryError) -> Value {
    json!({ "code": error.code().as_str(), "message": error.message(), "details": error.details() })
}

/// Why it failed.
#[track_caller]
pub(crate) fn failure<T>(result: Result<T>) -> OrreryError {
    match result {
        Ok(_) => panic!("it did not fail"),
        Err(error) => error,
    }
}

/// `await expect(work).rejects.toMatchObject(expected)`.
#[track_caller]
pub(crate) fn assert_fails<T>(result: Result<T>, expected: Value) {
    assert_has(&error_json(&failure(result)), expected);
}

#[track_caller]
pub(crate) fn assert_contains(text: &str, part: &str) {
    assert!(text.contains(part), "{text:?} does not contain {part:?}");
}

/// A server of the engine's, as a stand-in: one tool, which answers with what it was called with.
struct Engines {
    info: LocalMcpServerInfo,
    tools: Vec<LocalMcpTool>,
}

#[async_trait(?Send)]
impl LocalMcpServer for Engines {
    fn name(&self) -> &str {
        &self.info.name
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }
    async fn call(
        &self,
        tool: &str,
        args: Value,
        signal: AbortSignal,
        context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        let (turn, call) = (context.turn_id, context.tool_call_id);
        let said = json!([tool, args, signal.aborted(), turn, call]);
        let mut result = LocalMcpToolResult::text(stringify(&said));
        result.content.push(LocalMcpContent::Text { text: "and".into() });
        result.is_error = args.get("fail").map(|_| true);
        Ok(result)
    }
}

pub(crate) fn peers() -> Rc<dyn LocalMcpServer> {
    let schema = json!({"type": "object", "properties": {"to": {"type": "string"}}});
    engines("orrery-peers", "peer_send", "Sends", &schema)
}

/// The engine's `orrery-memory` server, the same stand-in.
pub(crate) fn memory() -> Rc<dyn LocalMcpServer> {
    engines("orrery-memory", "memory_search", "memory", &json!({"type": "object"}))
}

fn engines(server: &str, tool: &str, description: &str, schema: &Value) -> Rc<dyn LocalMcpServer> {
    Rc::new(Engines {
        info: LocalMcpServerInfo {
            name: server.into(),
            version: "1".into(),
        },
        tools: vec![LocalMcpTool {
            name: tool.into(),
            description: description.into(),
            input_schema: schema.as_object().cloned().expect("an object"),
        }],
    })
}
