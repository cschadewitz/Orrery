//! The daemon's half of the adapter: `query()` and `prewarm()`, with every callback answered here.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::child_process::{ChildOutput, ChildProcess, ChildStdin, Signal, process_env};
use orrery_base::{AbortController, AbortListener, LocalBoxFuture, OrreryError, Promise, Resolver, json, spawn};
use orrery_js::json as text;
use orrery_sys::spawn::ChildStream;
use serde_json::{Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use super::frames;
use super::options::{
    CanUseTool, Claim, ClaimOptions, ClaudeAdapterProgram, HookCallback, McpError, OnUserDialog, SdkError,
    SdkMcpServer, SdkOptions,
};
use super::relay::ClaudeRelay;
use crate::process::{OwnedClaudeProcess, SpawnOptions, SpawnRefused, spawn_in_own_group};

/// The messages this client speaks. An adapter of another version answers nothing.
const PROTOCOL: u64 = 1;
/// How long an adapter whose session is closed gets to see Claude Code out before it is ended.
const CLOSE_GRACE: Duration = Duration::from_secs(10);
/// How long an adapter may take, beside what it is asked to do in a time, before it counts as stuck.
const ADAPTER_START: Duration = Duration::from_secs(10);
/// How long an adapter gets to exit once its input has ended.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// What a query yielded.
#[derive(Clone, Debug, PartialEq)]
pub enum QueryEvent {
    Message(Value),
    End,
    Failed(SdkError),
}

/// Frames for the adapter, written in order by one task. Closed: it goes nowhere, and the adapter
/// ends.
#[derive(Clone)]
pub(super) struct Outbox(Rc<RefCell<Option<mpsc::UnboundedSender<Vec<u8>>>>>);

impl Outbox {
    pub(super) fn message(&self, message: &Value) {
        self.frame(frames::JSON, text::stringify(message).as_bytes());
    }

    pub(super) fn frame(&self, kind: u8, payload: &[u8]) {
        let Ok(frame) = frames::frame(kind, payload) else {
            // It cannot be sent, and leaving it out would leave the session waiting for ever.
            return self.close();
        };
        if let Some(sender) = &*self.0.borrow() {
            let _ = sender.send(frame);
        }
    }

    pub(super) fn is_closed(&self) -> bool {
        self.0.borrow().is_none()
    }

    fn close(&self) {
        self.0.borrow_mut().take();
    }
}

/// Where the query's events go: kept until the session listens, then handed over as they come.
enum Events {
    Kept(Vec<QueryEvent>),
    Heard(Rc<dyn Fn(QueryEvent)>),
}

struct Client {
    out: Outbox,
    process: Rc<OwnedClaudeProcess>,
    relay: RefCell<Option<ClaudeRelay>>,
    hooks: Vec<HookCallback>,
    can_use_tool: CanUseTool,
    on_user_dialog: Option<OnUserDialog>,
    mcp_servers: IndexMap<String, SdkMcpServer>,
    calls: RefCell<HashMap<u64, Resolver<Result<Value, SdkError>>>>,
    next_call: Cell<u64>,
    asks: RefCell<HashMap<u64, AbortController>>,
    events: RefCell<Events>,
    /// Whether the query has ended: nothing comes after its end.
    ended: Cell<bool>,
    parked: Resolver<Result<(), SdkError>>,
    claimed: Resolver<Result<Claim, SdkError>>,
    /// Set once the adapter has gone.
    over: Cell<bool>,
    closing: Cell<bool>,
    /// Set once the SDK ended a Claude Code that still ran: see [`Query::ended_claude_code`].
    ended_claude_code: Cell<bool>,
    abort_listener: RefCell<Option<AbortListener>>,
}

/// Starts a session, as the SDK's `query()` does: it returns at once, and a start that fails is
/// the query's failure. `prompt` messages go through [`Query::prompt`].
pub fn query(program: &ClaudeAdapterProgram, options: SdkOptions) -> Query {
    let (client, options, callbacks) = connect(program, options);
    client
        .out
        .message(&json!({ "op": "query", "options": options, "callbacks": callbacks }));
    Query(client)
}

/// Starts a parked spare, as the SDK's `prewarm()` does.
pub async fn prewarm(
    program: &ClaudeAdapterProgram,
    options: SdkOptions,
    initialize_timeout: Duration,
) -> Result<Rc<dyn SpareProcess>, SdkError> {
    let (client, options, callbacks) = connect(program, options);
    let initialize_timeout_ms = u64::try_from(initialize_timeout.as_millis()).unwrap_or(u64::MAX);
    client.out.message(&json!({
        "op": "prewarm",
        "options": options,
        "callbacks": callbacks,
        "initializeTimeoutMs": initialize_timeout_ms,
    }));
    // The adapter bounds the start itself, once it runs.
    let parked = tokio::time::timeout(initialize_timeout + ADAPTER_START, client.parked.promise());
    match parked.await.unwrap_or_else(|_| Err(SdkError::adapter_gone())) {
        Ok(()) => Ok(Rc::new(ParkedSpare {
            client,
            taken: Cell::new(false),
        })),
        Err(error) => {
            client.close();
            Err(error)
        }
    }
}

/// Starts the adapter and gives its client, with the options as the adapter reads them.
fn connect(program: &ClaudeAdapterProgram, options: SdkOptions) -> (Rc<Client>, Value, Value) {
    let mut hooks = Vec::new();
    let mut events = Map::new();
    for (event, matchers) in options.hooks {
        let matchers = matchers.into_iter().map(|m| {
            let names: Vec<Value> = m
                .hooks
                .into_iter()
                .map(|hook| {
                    hooks.push(hook);
                    Value::from((hooks.len() - 1).to_string())
                })
                .collect();
            let mut matcher = Map::new();
            if let Some(tools) = m.matcher {
                matcher.insert("matcher".to_owned(), tools.into());
            }
            if m.blocks_on_failure {
                matcher.insert("onFailure".to_owned(), "block".into());
            }
            matcher.insert("hooks".to_owned(), names.into());
            Value::Object(matcher)
        });
        events.insert(event.to_owned(), matchers.collect());
    }
    let mut callbacks = Map::new();
    callbacks.insert("hooks".to_owned(), events.into());
    let on_user_dialog = options.dialogs.map(|(kinds, answer)| {
        callbacks.insert("dialogs".to_owned(), kinds.into());
        answer
    });
    let servers = options.mcp_servers.iter().map(|(name, s)| {
        let mut server = Map::new();
        server.insert("name".to_owned(), s.name.clone().into());
        server.insert("version".to_owned(), s.version.clone().into());
        if let Some(instructions) = &s.instructions {
            server.insert("instructions".to_owned(), instructions.clone().into());
        }
        (name.clone(), Value::Object(server))
    });
    callbacks.insert("mcpServers".to_owned(), Value::Object(servers.collect()));

    let (sender, queued) = mpsc::unbounded_channel();
    let client = Rc::new(Client {
        out: Outbox(Rc::new(RefCell::new(Some(sender)))),
        process: options.process,
        relay: RefCell::new(None),
        hooks,
        can_use_tool: options.can_use_tool,
        on_user_dialog,
        mcp_servers: options.mcp_servers,
        calls: RefCell::default(),
        next_call: Cell::new(0),
        asks: RefCell::default(),
        events: RefCell::new(Events::Kept(Vec::new())),
        ended: Cell::new(false),
        parked: Promise::with_resolver().1,
        claimed: Promise::with_resolver().1,
        over: Cell::new(false),
        closing: Cell::new(false),
        ended_claude_code: Cell::new(false),
        abort_listener: RefCell::new(None),
    });
    let out = client.out.clone();
    *client.abort_listener.borrow_mut() = Some(options.abort.on_abort(move |_| out.message(&json!({ "op": "abort" }))));
    match start(program) {
        Some((child, stdin, stdout)) => {
            let input = Promise::spawn(write_frames(stdin, queued));
            spawn(run(client.clone(), child, stdout, input));
        }
        None => {
            // The caller has not seen the query yet: it learns of this as of any later failure.
            let client = client.clone();
            spawn(async move { client.gone() });
        }
    }
    (client, Value::Object(options.plain), Value::Object(callbacks))
}

fn start(program: &ClaudeAdapterProgram) -> Option<(ChildProcess, ChildStdin, ChildOutput)> {
    let env = process_env().into_iter().chain(program.env.iter().cloned());
    // A group of its own: Ctrl+C in the daemon's terminal is for the daemon, which ends this itself.
    let child = spawn_in_own_group(&program.program, &program.args, None, env, ChildStream::Pipe).ok()?;
    let (stdin, stdout) = (child.take_stdin()?, child.take_stdout()?);
    Some((child, stdin, stdout))
}

async fn write_frames(mut stdin: ChildStdin, mut queued: mpsc::UnboundedReceiver<Vec<u8>>) {
    while let Some(frame) = queued.recv().await {
        if stdin.write_all(&frame).await.is_err() {
            return;
        }
    }
}

/// Handles what the adapter says until it ends, or until it should have: `input` settles once nothing
/// more goes to it.
async fn run(client: Rc<Client>, child: ChildProcess, stdout: ChildOutput, input: Promise<()>) {
    let stuck = async {
        input.await;
        tokio::time::sleep(EXIT_GRACE).await;
    };
    tokio::select! {
        biased;
        () = hear(&client, stdout) => {}
        () = stuck => {}
    }
    client.gone();
    if tokio::time::timeout(EXIT_GRACE, child.exited()).await.is_err() {
        child.kill(Signal::KILL);
    }
}

/// Handles what the adapter says, in order.
async fn hear(client: &Rc<Client>, stdout: ChildOutput) {
    let mut stdout = tokio::io::BufReader::with_capacity(64 * 1024, stdout);
    while let Ok(Some((kind, payload))) = frames::read_frame(&mut stdout).await {
        if kind == frames::BYTES {
            if let Some(relay) = &*client.relay.borrow() {
                relay.input(payload);
            }
            continue;
        }
        let Ok(message) = text::parse_slice(&payload) else {
            break;
        };
        if client.received(message).is_none() {
            break;
        }
    }
}

impl Client {
    /// One message. `None` for one that makes no sense, after which nothing the adapter says does.
    fn received(self: &Rc<Self>, mut m: Value) -> Option<()> {
        let id = m.get("id").and_then(Value::as_u64);
        let op = m.get("op")?.as_str()?.to_owned();
        let mut take = |key: &str| m.get_mut(key).map(Value::take);
        match op.as_str() {
            "ready" => {
                if take("protocol")?.as_u64() != Some(PROTOCOL) {
                    return None;
                }
            }
            "spawn" => {
                let env = take("env")?;
                self.spawn(SpawnOptions {
                    command: take("command")?.as_str()?.to_owned(),
                    args: strings(&take("args")?)?,
                    cwd: take("cwd").and_then(|cwd| cwd.as_str().map(str::to_owned)),
                    env: env
                        .as_object()?
                        .iter()
                        .map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                        .collect::<Option<_>>()?,
                });
            }
            "stdinEnd" => {
                self.sdk_ends_claude_code();
                if let Some(relay) = &*self.relay.borrow() {
                    relay.end_input();
                }
            }
            "stdoutTaken" => {
                if let Some(relay) = &*self.relay.borrow() {
                    relay.taken(usize::try_from(take("bytes")?.as_u64()?).ok()?);
                }
            }
            "kill" => {
                self.sdk_ends_claude_code();
                self.process
                    .kill(Signal::parse(take("signal")?.as_str()?).unwrap_or(Signal::TERM));
            }
            "sdkAbort" => {
                self.sdk_ends_claude_code();
                self.process.sdk_aborted();
            }
            "message" => self.emit(QueryEvent::Message(take("message")?)),
            "end" => self.emit(QueryEvent::End),
            "failed" => self.emit(QueryEvent::Failed(SdkError::from_json(&take("error")?))),
            "parked" => self.parked.resolve(Ok(())),
            "prewarmFailed" => self.parked.resolve(Err(SdkError::from_json(&take("error")?))),
            // The first answer stands: the adapter also reports a claim the SDK would not even send.
            "claimed" => self.claimed.resolve(Ok(Claim {
                session_id: take("sessionId")?.as_str()?.to_owned(),
                cwd: take("cwd")?.as_str()?.to_owned(),
                parked_ms: take("parkedMs").and_then(|ms| ms.as_f64()),
            })),
            "claimFailed" => self.claimed.resolve(Err(SdkError::from_json(&take("error")?))),
            "result" => {
                let result = match take("error") {
                    Some(error) => Err(SdkError::from_json(&error)),
                    None => Ok(take("value").unwrap_or_default()),
                };
                if let Some(call) = self.calls.borrow_mut().remove(&id?) {
                    call.resolve(result);
                }
            }
            "ask" => self.asked(id?, m)?,
            "cancel" => {
                let ask = self.asks.borrow().get(&id?).cloned();
                if let Some(ask) = ask {
                    ask.abort_default();
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn sdk_ends_claude_code(&self) {
        // One that exited by itself the SDK also tidies up after.
        if !self.process.exit_observed() {
            self.ended_claude_code.set(true);
        }
    }

    fn spawn(&self, options: SpawnOptions) {
        // The SDK starts Claude Code as soon as it is asked for a query. Here the adapter had to start
        // first, so the query may have been closed since, and whoever closed it was told that no Claude
        // Code is left: none may start any more.
        let started = if self.closing.get() {
            Err(SpawnRefused::Refused(OrreryError::plain("the query was closed")))
        } else {
            self.process.spawn(options)
        };
        match started {
            Ok(pipes) => *self.relay.borrow_mut() = Some(ClaudeRelay::start(pipes, self.out.clone())),
            Err(refused) => {
                let code = match refused {
                    SpawnRefused::NotStarted(e) => e.code,
                    SpawnRefused::Refused(_) => "EPERM",
                };
                self.out.message(&json!({ "op": "spawnFailed", "code": code }));
            }
        }
    }

    fn asked(self: &Rc<Self>, id: u64, mut m: Value) -> Option<()> {
        let ended = AbortController::new();
        let signal = ended.signal();
        let mut take = |key: &str| m.get_mut(key).map(Value::take);
        let answer: LocalBoxFuture<'static, Result<Value, McpError>> = match take("kind")?.as_str()? {
            "hook" => {
                let hook = self.hooks.get(take("hook")?.as_str()?.parse::<usize>().ok()?)?;
                let tool_use_id = take("toolUseId").and_then(|id| id.as_str().map(str::to_owned));
                answered(hook(take("input")?, tool_use_id, signal))
            }
            "canUseTool" => {
                let tool_name = take("toolName")?.as_str()?.to_owned();
                answered((self.can_use_tool)(tool_name, take("input")?, take("context")?, signal))
            }
            "dialog" => answered((self.on_user_dialog.as_ref()?)(take("request")?, signal)),
            "mcp" => {
                let server = self.mcp_servers.get(take("server")?.as_str()?)?.tools.clone();
                let params = take("params");
                if take("method")?.as_str()? == "tools/call" {
                    let params = params?;
                    Box::pin(async move { server.call(params, signal).await })
                } else {
                    Box::pin(async move { server.list(params, signal).await })
                }
            }
            _ => return None,
        };
        self.asks.borrow_mut().insert(id, ended);
        let client = self.clone();
        spawn(async move {
            let answer = match answer.await {
                Ok(value) => json!({ "op": "answer", "id": id, "value": value }),
                Err(McpError { code, message, data }) => {
                    let mut error = json!({ "code": code, "message": message });
                    if let (Some(data), Some(error)) = (data, error.as_object_mut()) {
                        error.insert("data".to_owned(), data);
                    }
                    json!({ "op": "answer", "id": id, "error": error })
                }
            };
            client.asks.borrow_mut().remove(&id);
            client.out.message(&answer);
        });
        Some(())
    }

    fn emit(&self, event: QueryEvent) {
        if self.ended.get() {
            return;
        }
        if !matches!(event, QueryEvent::Message(_)) {
            self.ended.set(true);
        }
        let heard = match &mut *self.events.borrow_mut() {
            Events::Kept(kept) => {
                kept.push(event);
                return;
            }
            Events::Heard(listener) => listener.clone(),
        };
        if self.ended.get() {
            // Nothing comes after it, and the listener may hold the query itself.
            *self.events.borrow_mut() = Events::Kept(Vec::new());
        }
        heard(event);
    }

    async fn call(self: Rc<Self>, method: &str, args: Value) -> Result<Value, SdkError> {
        if self.over.get() {
            return Err(SdkError::adapter_gone());
        }
        let id = self.next_call.replace(self.next_call.get() + 1);
        let (answered, answer) = Promise::with_resolver();
        self.calls.borrow_mut().insert(id, answer);
        self.out
            .message(&json!({ "op": "call", "id": id, "method": method, "args": args }));
        answered.await
    }

    fn close(self: &Rc<Self>) {
        if self.closing.replace(true) {
            return;
        }
        self.out.message(&json!({ "op": "close" }));
        // The SDK sees Claude Code out over its pipes, so the adapter stays until it has gone.
        let client = self.clone();
        spawn(async move {
            if client.process.spawned() {
                let _ = tokio::time::timeout(CLOSE_GRACE, client.process.exited()).await;
            }
            client.out.close();
        });
    }

    /// The adapter has gone, and with it the SDK: everything it was asked fails, and everything it
    /// asked is called off. Claude Code loses its input, as when the SDK closes it.
    fn gone(&self) {
        self.over.set(true);
        self.out.close();
        self.abort_listener.borrow_mut().take();
        if let Some(relay) = self.relay.borrow_mut().take() {
            relay.end_input();
        }
        let asks: Vec<AbortController> = self.asks.borrow_mut().drain().map(|(_, ask)| ask).collect();
        for ask in asks {
            ask.abort_default();
        }
        let calls: Vec<_> = self.calls.borrow_mut().drain().map(|(_, call)| call).collect();
        for call in calls {
            call.resolve(Err(SdkError::adapter_gone()));
        }
        self.parked.resolve(Err(SdkError::adapter_gone()));
        self.claimed.resolve(Err(SdkError::adapter_gone()));
        self.emit(QueryEvent::Failed(SdkError::adapter_gone()));
    }
}

/// A callback that cannot fail, as the answer to an ask.
fn answered(answer: LocalBoxFuture<'static, Value>) -> LocalBoxFuture<'static, Result<Value, McpError>> {
    Box::pin(async move { Ok(answer.await) })
}

fn strings(values: &Value) -> Option<Vec<String>> {
    values
        .as_array()?
        .iter()
        .map(|v| v.as_str().map(str::to_owned))
        .collect()
}

/// A running session: the SDK's `Query`, and its streaming input.
#[derive(Clone)]
pub struct Query(Rc<Client>);

impl Query {
    /// Hears every message from the first one on, in order, and then how the query ended. A
    /// message is heard before anything Claude Code asked for after it.
    pub fn listen(&self, listener: Rc<dyn Fn(QueryEvent)>) {
        // The listener may hold the query itself, so one that has ended keeps none.
        let next = if self.0.ended.get() {
            Events::Kept(Vec::new())
        } else {
            Events::Heard(listener.clone())
        };
        let kept = std::mem::replace(&mut *self.0.events.borrow_mut(), next);
        if let Events::Kept(kept) = kept {
            for event in kept {
                listener(event);
            }
        }
    }

    /// One message for the session's input.
    pub fn prompt(&self, message: Value) {
        self.0.out.message(&json!({ "op": "prompt", "message": message }));
    }

    pub fn end_prompts(&self) {
        self.0.out.message(&json!({ "op": "promptEnd" }));
    }

    pub async fn initialization_result(&self) -> Result<Value, SdkError> {
        self.0.clone().call("initializationResult", json!([])).await
    }

    /// Whether the SDK ended Claude Code before it exited by itself. Then the SDK also says why, in a message of its
    /// own, which may come after the exit was seen. TypeScript has the SDK in its own process, and hears it first.
    pub fn ended_claude_code(&self) -> bool {
        self.0.ended_claude_code.get()
    }

    pub async fn interrupt(&self) -> Result<Value, SdkError> {
        self.0.clone().call("interrupt", json!([])).await
    }

    pub async fn set_model(&self, model: &str) -> Result<Value, SdkError> {
        self.0.clone().call("setModel", json!([model])).await
    }

    pub async fn apply_flag_settings(&self, settings: Value) -> Result<Value, SdkError> {
        self.0.clone().call("applyFlagSettings", json!([settings])).await
    }

    pub async fn set_permission_mode(&self, mode: &str) -> Result<Value, SdkError> {
        self.0.clone().call("setPermissionMode", json!([mode])).await
    }

    pub async fn stop_task(&self, task_id: &str) -> Result<Value, SdkError> {
        self.0.clone().call("stopTask", json!([task_id])).await
    }

    pub async fn reconnect_mcp_server(&self, name: &str) -> Result<Value, SdkError> {
        self.0.clone().call("reconnectMcpServer", json!([name])).await
    }

    pub async fn toggle_mcp_server(&self, name: &str, enabled: bool) -> Result<Value, SdkError> {
        self.0.clone().call("toggleMcpServer", json!([name, enabled])).await
    }

    pub async fn supported_commands(&self) -> Result<Value, SdkError> {
        self.0.clone().call("supportedCommands", json!([])).await
    }

    pub async fn get_context_usage(&self, options: Value) -> Result<Value, SdkError> {
        self.0.clone().call("getContextUsage", json!([options])).await
    }

    pub async fn mcp_server_status(&self) -> Result<Value, SdkError> {
        self.0.clone().call("mcpServerStatus", json!([])).await
    }

    pub async fn rewind_files(&self, checkpoint: &str, options: Value) -> Result<Value, SdkError> {
        self.0.clone().call("rewindFiles", json!([checkpoint, options])).await
    }

    pub fn close(&self) {
        self.0.close();
    }
}

/// A parked spare: the SDK's `SpareProcess`, which tests fake.
pub trait SpareProcess {
    /// Binds the spare to a session. Once only.
    fn claim(&self, options: ClaimOptions) -> Result<Query, SdkError>;
    /// Settles with what the spare answered the claim.
    fn claimed(&self) -> Promise<Result<Claim, SdkError>>;
    fn close(&self);
}

struct ParkedSpare {
    client: Rc<Client>,
    taken: Cell<bool>,
}

impl SpareProcess for ParkedSpare {
    fn claim(&self, options: ClaimOptions) -> Result<Query, SdkError> {
        if self.taken.replace(true) || self.client.over.get() {
            return Err(SdkError::named("Error"));
        }
        self.client.out.message(&json!({ "op": "claim", "options": options.0 }));
        Ok(Query(self.client.clone()))
    }

    fn claimed(&self) -> Promise<Result<Claim, SdkError>> {
        self.client.claimed.promise()
    }

    fn close(&self) {
        self.client.close();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::process::ClaudePipes;

    /// Past the window, Claude Code's output waits until the SDK has taken some of it.
    #[test]
    fn output_is_read_to_its_end_once_the_adapter_is_gone() {
        orrery_testkit::local(async {
            let args = ["-c", "2000000", "/dev/zero"].map(str::to_owned);
            let claude = spawn_in_own_group("head", &args, None, process_env(), ChildStream::Pipe).unwrap();
            let pipes = ClaudePipes {
                stdin: claude.take_stdin().unwrap(),
                stdout: claude.take_stdout().unwrap(),
                exit: claude.exited(),
            };
            let (sender, mut queued) = mpsc::unbounded_channel();
            let out = Outbox(Rc::new(RefCell::new(Some(sender))));
            let relay = ClaudeRelay::start(pipes, out.clone());
            let mut sent = 0;
            while sent < 256 * 1024 {
                sent += queued.recv().await.unwrap().len();
            }
            out.close();
            drop(relay);
            let exited = tokio::time::timeout(Duration::from_secs(5), claude.exited()).await;
            assert_eq!(exited.unwrap().code, Some(0));
        });
    }
}
