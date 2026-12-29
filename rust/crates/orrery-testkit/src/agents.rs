//! A host whose processes are played in the test: agents and MCP servers that speak JSON lines.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{LocalBoxFuture, OrreryError, Promise, Resolver, Result};
use orrery_contracts::acp::{MessageStream, nd_json_stream};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSpec, AgentStdio, ExecOptions, ExecResult, HostFileSystem, HostSpec, LocalHost,
    ProcessExit, Signal, SpawnAgentOptions,
};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf, duplex, split};

/// The process's own side of its stdin and stdout.
pub struct Script {
    /// The process as its host sees it.
    pub process: Rc<ScriptedProcess>,
    pub agent: AgentSpec,
    pub options: SpawnAgentOptions,
    pub(crate) input: Lines<BufReader<ReadHalf<DuplexStream>>>,
    pub(crate) output: WriteHalf<DuplexStream>,
}

impl Script {
    /// The next message it is sent, or `None` once its stdin closes.
    pub async fn read(&mut self) -> Option<Value> {
        let line = self.input.next_line().await.ok()??;
        Some(orrery_js::json::parse(&line).expect("a JSON line"))
    }

    /// The next message that has this method, passing over others.
    pub async fn read_method(&mut self, method: &str) -> Value {
        loop {
            let message = self.read().await.expect("a message before the end");
            if message["method"] == method {
                return message;
            }
        }
    }

    pub async fn write(&mut self, message: Value) {
        self.write_line(&orrery_js::json::stringify(&message)).await;
    }

    /// A line as it is, for one that is not a message.
    pub async fn write_line(&mut self, line: &str) {
        let line = format!("{line}\n");
        // Nobody may be reading any more, as when a process writes after its parent has gone.
        let _ = self.output.write_all(line.as_bytes()).await;
    }

    /// Close its stdout and go on.
    pub async fn end_output(&mut self) {
        let _ = self.output.shutdown().await;
    }

    /// Answer the request `to` with `result`.
    pub async fn answer(&mut self, to: &Value, result: Value) {
        self.write(serde_json::json!({ "jsonrpc": "2.0", "id": to["id"], "result": result }))
            .await;
    }
}

type Play = Rc<dyn Fn(Script) -> LocalBoxFuture<'static, ()>>;

/// Starts a script for each agent it is asked to spawn. A script that returns is a process that
/// exits; one that is sent a signal it does not ignore is dropped where it stands.
pub struct ScriptedHost {
    spec: HostSpec,
    play: Play,
    processes: RefCell<Vec<Rc<ScriptedProcess>>>,
}

impl ScriptedHost {
    pub fn new<W: Future<Output = ()> + 'static>(play: impl Fn(Script) -> W + 'static) -> Rc<Self> {
        Rc::new(ScriptedHost {
            spec: LocalHost::new("local".to_owned()).into(),
            play: Rc::new(move |script| Box::pin(play(script))),
            processes: RefCell::default(),
        })
    }

    /// Every process so far, in the order they were spawned.
    pub fn processes(&self) -> Vec<Rc<ScriptedProcess>> {
        self.processes.borrow().clone()
    }
}

/// Which signals end a scripted process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Obeys {
    Every,
    OnlyKill,
    /// It is told, and goes on.
    None,
    /// Sending it one fails.
    Refuses,
}

pub struct ScriptedProcess {
    pid: u32,
    stdio: RefCell<Option<DuplexStream>>,
    exited: Promise<Result<ProcessExit>>,
    exit: Resolver<Result<ProcessExit>>,
    killed: tokio::sync::Notify,
    signals: RefCell<Vec<&'static str>>,
    obeys: Cell<Obeys>,
    stderr: RefCell<String>,
}

impl ScriptedProcess {
    /// The signals it was sent.
    pub fn signals(&self) -> Vec<&'static str> {
        self.signals.borrow().clone()
    }

    pub fn has_exited(&self) -> bool {
        self.exited.is_settled()
    }

    pub fn obey(&self, signals: Obeys) {
        self.obeys.set(signals);
    }

    /// What its host sees of its exit from now on, whatever its script still does.
    pub fn exit(&self, how: Result<ProcessExit>) {
        self.exit.resolve(how);
    }

    pub fn write_stderr(&self, text: &str) {
        self.stderr.borrow_mut().push_str(text);
    }

    fn take(&self) -> Result<DuplexStream> {
        self.stdio
            .take()
            .ok_or_else(|| OrreryError::plain("the process's stdio was taken already"))
    }
}

impl AgentProcessHandle for ScriptedProcess {
    fn stream(&self) -> Result<MessageStream> {
        let (input, output) = split(self.take()?);
        Ok(nd_json_stream(Box::new(output), Box::new(input)))
    }
    fn stdio(&self) -> Option<Result<AgentStdio>> {
        Some(self.take().map(|stdio| {
            let (stdout, stdin) = split(stdio);
            AgentStdio {
                stdin: Box::new(stdin),
                stdout: Box::new(stdout),
            }
        }))
    }
    fn pid(&self) -> Option<u32> {
        Some(self.pid)
    }
    fn exited(&self) -> Promise<Result<ProcessExit>> {
        self.exited.clone()
    }
    fn stderr_tail(&self) -> String {
        self.stderr.borrow().clone()
    }
    fn kill(&self, signal: Signal) -> Result<()> {
        if self.has_exited() {
            return Ok(());
        }
        self.signals.borrow_mut().push(signal.as_str());
        let ends = match self.obeys.get() {
            Obeys::Every => true,
            Obeys::OnlyKill => signal == Signal::KILL,
            Obeys::None => false,
            Obeys::Refuses => return Err(OrreryError::plain("signal refused")),
        };
        if ends {
            self.exit.resolve(Ok(ProcessExit {
                code: None,
                signal: Some(signal),
            }));
            self.killed.notify_one();
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentHost for ScriptedHost {
    fn id(&self) -> &str {
        self.spec.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.spec
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        unimplemented!("a scripted host has no files")
    }
    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let (ours, own) = duplex(1 << 20);
        let (exited, exit) = Promise::with_resolver();
        let mut processes = self.processes.borrow_mut();
        let process = Rc::new(ScriptedProcess {
            pid: 1_000_000 + u32::try_from(processes.len()).unwrap_or(0),
            stdio: RefCell::new(Some(ours)),
            exited,
            exit,
            killed: tokio::sync::Notify::new(),
            signals: RefCell::default(),
            obeys: Cell::new(Obeys::Every),
            stderr: RefCell::default(),
        });
        processes.push(process.clone());
        let (input, output) = split(own);
        let played = (self.play)(Script {
            process: process.clone(),
            agent: agent.clone(),
            options,
            input: BufReader::new(input).lines(),
            output,
        });
        let running = process.clone();
        orrery_base::spawn(async move {
            tokio::select! {
                () = running.killed.notified() => {}
                () = played => running.exit.resolve(Ok(ProcessExit { code: Some(0), signal: None })),
            }
        });
        Ok(process)
    }
    async fn exec(&self, _command: &str, _options: ExecOptions) -> Result<ExecResult> {
        unimplemented!("a scripted host runs no commands")
    }
    fn join_path(&self, parts: &[&str]) -> String {
        orrery_base::node_path::posix::join(parts)
    }
}
