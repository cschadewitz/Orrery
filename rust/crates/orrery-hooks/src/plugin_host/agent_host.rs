//! Agent hosts that plugins supply. The host object, and the processes it starts, live in the plugin host;
//! what is here asks them. An agent's stdin and stdout are a stream between the two.
//!
//! An answer that is not what the method promises is an error of that call. Its text never quotes the
//! answer, which may hold a secret.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, ErrorCode, Json, OrreryError, Promise, Resolver, Result, finish, json, spawn};
use orrery_contracts::acp::MessageStream;
use orrery_contracts::acp::stream::nd_json_stream;
use orrery_contracts::agents::host::{
    AgentHost, AgentProcessHandle, AgentStdio, BoundFs, BoundReadOptions, ExecOptions, ExecResult, ExecStatus,
    HostFileSystem, HostFileTooLarge, ProcessExit, ReadBytesOptions, RemoteBoundFs, RemoteOwnedFs, RemoteOwnedTarget,
    SecretDelivery, Signal, SpawnAgentOptions, SshTransport, WorkspaceReads, WriteBytesSource,
};
use orrery_contracts::agents::{OwnedFsBinding, OwnedFsTarget};
use orrery_hosts::LocalFileSystem;
use orrery_js::buffer::from_base64;
use orrery_js::json::{from_value, to_value};
use orrery_model::{AgentSpec, HostSpec, SshHost as SshSpec};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::byte_writes::ByteWrites;
use super::client::{Answer, PluginHost};
use super::error::read_error;
use super::registered::{BoundBy, OwnHost, RegisteredHost, RegisteredRemoteOwned, RegisteredWorkspace};
use super::workspace_reads::Copies;

type Exit = Result<ProcessExit>;

/// The processes whose exit is not known yet, and those whose exit came before the answer that says they
/// were started was read.
#[derive(Default)]
struct Exits(RefCell<HashMap<u64, Resolver<Exit>>>);

thread_local! {
    /// The plugin host reports the exits of all agent hosts together, and numbers its processes across
    /// them. A daemon is one thread and starts one plugin host, so one table serves them all.
    static EXITS: Rc<Exits> = Rc::default();
}

impl Exits {
    /// The exits that `host` reports, heard from now on.
    fn heard_from(host: &PluginHost) -> Rc<Exits> {
        let exits = EXITS.with(Rc::clone);
        let heard = exits.clone();
        host.on_notify(
            "process.exited",
            Rc::new(move |params| {
                if let Some(process) = params.get("process").and_then(Json::as_u64) {
                    heard.of(process).resolve(exit_of(&params));
                }
            }),
        );
        exits
    }

    fn of(&self, process: u64) -> Resolver<Exit> {
        let mut exits = self.0.borrow_mut();
        exits
            .entry(process)
            .or_insert_with(|| Promise::with_resolver().1)
            .clone()
    }

    /// The exit of a process that `host` has just started: an error once the host is gone, for nobody
    /// can say any more what became of the process.
    fn watch(self: &Rc<Self>, host: &PluginHost, process: u64) -> Promise<Exit> {
        let exit = self.of(process);
        let promise = exit.promise();
        let host_ended = host.end();
        let exits = self.clone();
        spawn(async move {
            tokio::select! {
                biased;
                _ = exit.promise() => {}
                () = host_ended => exit.resolve(Err(gone())),
            }
            exits.0.borrow_mut().remove(&process);
        });
        promise
    }
}

fn exit_of(params: &Json) -> Exit {
    if let Some(error) = params.get("error") {
        return Err(read_error(error));
    }
    let signal = params.get("signal").and_then(Json::as_str);
    match params.get("code").unwrap_or(&Json::Null) {
        // The process is gone, also by a signal that this platform has no name for.
        Json::Null => Ok(ProcessExit {
            code: None,
            signal: signal.and_then(Signal::parse),
        }),
        code => {
            let code = code.as_i64().and_then(exit_code);
            code.map(ProcessExit::code).ok_or_else(|| misshapen("process.exited"))
        }
    }
}

/// Windows has exit codes beyond `i32`. They have the same bits here, as the standard library gives them.
fn exit_code(code: i64) -> Option<i32> {
    let unsigned = || u32::try_from(code).ok().map(u32::cast_signed);
    i32::try_from(code).ok().or_else(unsigned)
}

fn gone() -> OrreryError {
    OrreryError::new(ErrorCode::Internal, "the plugin host has ended")
}

pub(super) fn misshapen(method: &str) -> OrreryError {
    let message = format!("the plugin host answered '{method}' with something else than it promises");
    OrreryError::new(ErrorCode::Internal, message)
}

/// The value of an answer, `undefined` as `null`.
fn read<T: DeserializeOwned>(method: &str, answer: Answer) -> Result<T> {
    from_value(answer?.unwrap_or_default()).map_err(|_| misshapen(method))
}

/// The host object of a plugin. It is its file system too.
pub(super) struct Remote {
    plugins: PluginHost,
    id: String,
    bound: Option<BoundBy>,
    remote_owned: Option<RegisteredRemoteOwned>,
    pub workspace: Option<RegisteredWorkspace>,
    pub copies: Rc<Copies>,
    writes: Rc<ByteWrites>,
}

impl Remote {
    /// Ask the host's `method`. The call is sent, and carried out, whether or not the caller waits.
    pub async fn ask<T: DeserializeOwned>(&self, method: &str, mut params: Json) -> Result<T> {
        params["host"] = self.id.as_str().into();
        read(method, self.plugins.call(method, params, None).await)
    }

    /// For a method that answers nothing. What a plugin returns all the same means nothing.
    async fn tell(&self, method: &str, params: Json) -> Result<()> {
        self.ask::<serde::de::IgnoredAny>(method, params).await.map(drop)
    }
}

#[async_trait(?Send)]
impl HostFileSystem for Remote {
    async fn read_file(&self, path: &str) -> Result<String> {
        self.ask("host.fs.readFile", json!({ "path": path })).await
    }

    /// The host's own read hears of the abort; the caller is let go at once, whatever the host does.
    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        enum Read {
            Bytes(String),
            #[serde(rename_all = "camelCase")]
            TooLarge {
                max_bytes: u64,
                size: Option<u64>,
            },
        }
        let method = "host.fs.readFileBytes";
        let ReadBytesOptions { max_bytes, signal } = options;
        let signal = signal.unwrap_or_else(AbortSignal::never);
        signal.check()?;
        let params = json!({ "host": self.id, "path": path, "maxBytes": max_bytes });
        let answer = self.plugins.call(method, params, Some(&signal));
        let answer = signal.race(answer).await.map_err(|reason| reason.to_error())?;
        match read(method, answer)? {
            Read::Bytes(bytes) => Ok(from_base64(&bytes)),
            Read::TooLarge { max_bytes, size } => Err(HostFileTooLarge { max_bytes, size }.into()),
        }
    }

    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        self.tell("host.fs.writeFile", json!({ "path": path, "content": content }))
            .await
    }

    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()> {
        let (writes, plugins, id) = (self.writes.clone(), self.plugins.clone(), self.id.clone());
        finish(writes.write(plugins, id, path.to_owned(), source)).await
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        self.ask("host.fs.exists", json!({ "path": path })).await
    }

    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        let method = "host.fs.existsMany";
        let found: Vec<bool> = self.ask(method, json!({ "paths": paths })).await?;
        if found.len() == paths.len() {
            Ok(found)
        } else {
            Err(misshapen(method))
        }
    }

    async fn mkdirp(&self, path: &str) -> Result<()> {
        self.tell("host.fs.mkdirp", json!({ "path": path })).await
    }

    fn bound(&self) -> Option<&dyn BoundFs> {
        match self.bound? {
            BoundBy::Orrery => Some(&LocalFileSystem),
            BoundBy::Plugin => Some(self),
        }
    }

    fn remote_owned(&self) -> Option<&dyn RemoteOwnedFs> {
        self.remote_owned.is_some().then_some(self)
    }

    fn workspace(&self) -> Option<&dyn WorkspaceReads> {
        match self.workspace?.by {
            BoundBy::Orrery => Some(&LocalFileSystem),
            BoundBy::Plugin => Some(self),
        }
    }
}

/// A binding as TypeScript has it.
#[derive(Deserialize)]
struct Binding {
    io: String,
    exists: bool,
    anchor: String,
    identity: String,
}

fn binding_of(binding: &OwnedFsBinding) -> Json {
    let OwnedFsBinding {
        io,
        exists,
        anchor,
        identity,
    } = binding;
    json!({ "io": io, "exists": exists, "anchor": anchor, "identity": identity })
}

fn bound_read(binding: &OwnedFsBinding, options: BoundReadOptions) -> Json {
    let given = options != BoundReadOptions::default();
    let options = present([
        ("singleLink", options.single_link.then_some(true.into())),
        ("maxBytes", options.max_bytes.map(Json::from)),
    ]);
    present([
        ("binding", Some(binding_of(binding))),
        ("options", given.then_some(options)),
    ])
}

#[async_trait(?Send)]
impl BoundFs for Remote {
    async fn read(&self, binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String> {
        self.ask("host.fs.bound.read", bound_read(binding, options)).await
    }

    async fn write(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        let params = json!({ "binding": binding_of(binding), "content": content });
        self.tell("host.fs.bound.write", params).await
    }

    async fn write_compatibility(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        let params = json!({ "binding": binding_of(binding), "content": content });
        self.tell("host.fs.bound.writeCompatibility", params).await
    }
}

/// What the host's `remoteOwned.resolve` says of a path.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Resolved {
    ok: bool,
    io: Option<String>,
    as_written: Option<String>,
    reason: Option<String>,
    bound: Option<ResolvedBound>,
}

#[derive(Deserialize)]
struct ResolvedBound {
    binding: Option<Binding>,
}

impl Resolved {
    /// `None` for a target that makes no sense. It must not pass for a path that needs no check.
    fn target(self) -> Option<RemoteOwnedTarget> {
        let target = match (self.ok, self.io, self.as_written) {
            (true, Some(io), Some(as_written)) => OwnedFsTarget::Inside { io, as_written },
            (true, ..) => return None,
            (false, ..) if self.reason.as_deref() == Some("outside") => OwnedFsTarget::Outside,
            (false, ..) => OwnedFsTarget::Unresolvable,
        };
        let binding = |Binding {
                           io,
                           exists,
                           anchor,
                           identity,
                       }| OwnedFsBinding {
            io,
            exists,
            anchor,
            identity,
        };
        let bound = self.bound.map(|bound| bound.binding.map(binding));
        Some(RemoteOwnedTarget { target, bound })
    }
}

#[async_trait(?Send)]
impl RemoteOwnedFs for Remote {
    async fn resolve(&self, path: &str, roots: &[String]) -> Result<Option<RemoteOwnedTarget>> {
        let method = "host.fs.remoteOwned.resolve";
        let resolved: Option<Resolved> = self.ask(method, json!({ "path": path, "roots": roots })).await?;
        let Some(resolved) = resolved else { return Ok(None) };
        resolved.target().map(Some).ok_or_else(|| misshapen(method))
    }

    fn helper(&self) -> Option<&dyn RemoteBoundFs> {
        self.remote_owned?.bound.then_some(self)
    }

    async fn read(&self, io: &str) -> Result<String> {
        self.ask("host.fs.remoteOwned.read", json!({ "io": io })).await
    }

    async fn write(&self, io: &str, content: &str) -> Result<()> {
        self.tell("host.fs.remoteOwned.write", json!({ "io": io, "content": content }))
            .await
    }
}

#[async_trait(?Send)]
impl RemoteBoundFs for Remote {
    async fn still_bound(&self, path: &str, binding: &OwnedFsBinding) -> Result<bool> {
        let params = json!({ "path": path, "binding": binding_of(binding) });
        self.ask("host.fs.remoteOwned.stillBound", params).await
    }

    async fn read_bound(&self, binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String> {
        self.ask("host.fs.remoteOwned.readBound", bound_read(binding, options))
            .await
    }

    async fn write_bound(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        let params = json!({ "binding": binding_of(binding), "content": content });
        self.tell("host.fs.remoteOwned.writeBound", params).await
    }
}

/// What a driver that starts its own `ssh` asks of an `SshHost` that a plugin changed.
struct PluginSsh {
    remote: Rc<Remote>,
    spec: SshSpec,
}

impl PluginSsh {
    /// Words for `ssh`. Its callers have no way to hear that there are none.
    fn ask(&self, method: &str, mut params: Json) -> Result<Vec<String>> {
        params["host"] = self.remote.id.as_str().into();
        read(method, self.remote.plugins.call_sync(method, params))
    }
}

impl SshTransport for PluginSsh {
    fn id(&self) -> &str {
        &self.remote.id
    }

    fn ssh_binary(&self) -> &str {
        &self.spec.ssh_binary
    }

    fn connect_timeout_ms(&self) -> i64 {
        self.spec.connect_timeout_ms
    }

    /// Without an answer, an option that `ssh` does not know: it says so and connects to nobody.
    fn base_args(&self) -> Vec<String> {
        self.ask("host.ssh.baseArgs", json!({}))
            .unwrap_or_else(|error| vec!["-o".to_owned(), format!("NoArguments={}", error.message())])
    }

    /// Without an answer, a command that does nothing and fails.
    fn remote_command(&self, script: &str) -> Vec<String> {
        self.ask("host.ssh.remoteCommand", json!({ "script": script }))
            .unwrap_or_else(|_| vec!["false".to_owned()])
    }
}

/// An `AgentHost` that a plugin supplied.
pub struct PluginAgentHost {
    remote: Rc<Remote>,
    registered: RegisteredHost,
    exits: Rc<Exits>,
}

impl PluginAgentHost {
    #[expect(clippy::new_ret_no_self, reason = "whoever registers it needs an `AgentHost`")]
    pub fn new(host: &PluginHost, registered: &RegisteredHost) -> Rc<dyn AgentHost> {
        Rc::new(PluginAgentHost {
            remote: Rc::new(Remote {
                plugins: host.clone(),
                id: registered.id.clone(),
                bound: registered.bound,
                remote_owned: registered.remote_owned,
                workspace: registered.workspace,
                copies: Copies::of(host),
                writes: ByteWrites::of(host),
            }),
            registered: registered.clone(),
            exits: Exits::heard_from(host),
        })
    }
}

#[derive(Deserialize)]
struct Ran {
    code: Option<i64>,
    stdout: String,
    stderr: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Started {
    process: u64,
    stream: u32,
    pid: Option<u32>,
    stdio: bool,
    secret_values: Option<IndexMap<String, String>>,
}

#[async_trait(?Send)]
impl AgentHost for PluginAgentHost {
    fn id(&self) -> &str {
        &self.registered.id
    }

    fn spec(&self) -> &HostSpec {
        &self.registered.spec
    }

    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.remote.clone()
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let method = "host.spawnAgent";
        let params = json!({ "host": self.registered.id, "agent": to_value(agent), "options": spawn_options(options) });
        let host = self.remote.plugins.clone();
        let exits = self.exits.clone();
        let answer = host.call(method, params, None);
        finish(async move {
            let answer = answer.await?.unwrap_or_default();
            let process = answer.get("process").and_then(Json::as_u64);
            let started: Started = from_value(answer).map_err(|_| {
                // Nobody will own a process whose description cannot be read.
                if let Some(process) = process {
                    host.notify("process.kill", json!({ "process": process, "signal": "SIGKILL" }));
                }
                misshapen(method)
            })?;
            let handle: Rc<dyn AgentProcessHandle> = Rc::new(PluginProcess {
                exited: exits.watch(&host, started.process),
                host,
                process: started.process,
                stream: started.stream,
                pid: started.pid,
                raw: started.stdio,
                in_use: Cell::new(None),
                secret_values: started.secret_values.map(Rc::new),
            });
            Ok(handle)
        })
        .await
    }

    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        let method = "host.exec";
        let options = present([
            ("cwd", options.cwd.map(Json::from)),
            ("stdin", options.stdin.map(Json::from)),
            ("timeoutMs", options.timeout_ms.map(Json::from)),
        ]);
        let params = json!({ "command": command, "options": options });
        let Ran { code, stdout, stderr } = self.remote.ask(method, params).await?;
        let code = code.map(|code| exit_code(code).ok_or_else(|| misshapen(method)));
        Ok(ExecResult {
            code: code.transpose()?,
            stdout,
            stderr,
        })
    }

    fn exec_status(&self) -> Option<&dyn ExecStatus> {
        self.registered.exec_status.then_some(self)
    }

    /// The callers have no way to hear that a path could not be joined. They get one that no file system
    /// takes and that says why, so that what they do next with it fails.
    fn join_path(&self, parts: &[&str]) -> String {
        let method = "host.joinPath";
        let params = json!({ "host": self.registered.id, "parts": parts });
        read(method, self.remote.plugins.call_sync(method, params))
            .unwrap_or_else(|error| format!("/\0no path: {}", error.message()))
    }

    fn delivers_secrets(&self) -> bool {
        self.registered.delivers_secrets
    }

    fn is_local_host(&self) -> bool {
        self.registered.own == Some(OwnHost::Local)
    }

    fn ssh_transport(&self) -> Option<Rc<dyn SshTransport>> {
        match &self.registered.spec {
            HostSpec::Ssh(spec) if self.registered.own == Some(OwnHost::Ssh) => Some(Rc::new(PluginSsh {
                remote: self.remote.clone(),
                spec: spec.clone(),
            })),
            _ => None,
        }
    }
}

#[async_trait(?Send)]
impl ExecStatus for PluginAgentHost {
    async fn exec_status(&self, command: &str, timeout_ms: i64) -> Result<Option<i32>> {
        let method = "host.execStatus";
        let params = json!({ "command": command, "timeoutMs": timeout_ms });
        let code: Option<i64> = self.remote.ask(method, params).await?;
        code.map(|code| exit_code(code).ok_or_else(|| misshapen(method)))
            .transpose()
    }
}

fn spawn_options(options: SpawnAgentOptions) -> Json {
    let delivery = |SecretDelivery { id, source, env }| json!({ "id": id, "source": to_value(&source), "env": env });
    let secrets = options.secrets;
    present([
        ("cwd", Some(options.cwd.into())),
        ("env", options.env.as_ref().map(to_value)),
        (
            "secrets",
            secrets.map(|secrets| secrets.into_iter().map(delivery).collect()),
        ),
        ("withheldEnv", options.withheld_env.map(Json::from)),
    ])
}

/// An object of the fields that are there.
fn present<const N: usize>(fields: [(&str, Option<Json>); N]) -> Json {
    let fields = fields.into_iter();
    fields.filter_map(|(name, value)| Some((name, value?))).collect()
}

/// A process that a plugin's host started.
struct PluginProcess {
    host: PluginHost,
    process: u64,
    stream: u32,
    pid: Option<u32>,
    /// Whether the plugin's handle can give its stdio as it is.
    raw: bool,
    /// What the stdio was taken as.
    in_use: Cell<Option<&'static str>>,
    exited: Promise<Exit>,
    secret_values: Option<Rc<IndexMap<String, String>>>,
}

impl PluginProcess {
    fn take(&self, purpose: &'static str) -> Result<AgentStdio> {
        if let Some(purpose) = self.in_use.get() {
            let message = format!("agent process stdio is already in use as {purpose}");
            return Err(OrreryError::plain(message));
        }
        self.in_use.set(Some(purpose));
        Ok(AgentStdio {
            stdin: Box::new(self.host.write_stream(self.stream)),
            stdout: Box::new(self.host.read_stream(self.stream)),
        })
    }
}

impl AgentProcessHandle for PluginProcess {
    /// For a handle without `stdio` the plugin host puts one message a line on the stream itself.
    fn stream(&self) -> Result<MessageStream> {
        let AgentStdio { stdin, stdout } = self.take("an ACP stream")?;
        Ok(nd_json_stream(stdin, stdout))
    }

    fn stdio(&self) -> Option<Result<AgentStdio>> {
        self.raw.then(|| self.take("raw stdio"))
    }

    fn pid(&self) -> Option<u32> {
        self.pid
    }

    fn exited(&self) -> Promise<Exit> {
        self.exited.clone()
    }

    /// A tail that cannot be had is replaced by the reason: it is read to find out what went wrong.
    fn stderr_tail(&self) -> String {
        let method = "process.stderrTail";
        read(method, self.host.call_sync(method, json!({ "process": self.process })))
            .unwrap_or_else(|error| error.message().to_owned())
    }

    fn kill(&self, signal: Signal) -> Result<()> {
        if matches!(self.exited.peek(), Some(Ok(_))) {
            return Ok(());
        }
        if self.host.ended() {
            return Err(gone());
        }
        let params = json!({ "process": self.process, "signal": signal.as_str() });
        self.host.notify("process.kill", params);
        Ok(())
    }

    fn secret_values(&self) -> Option<Rc<IndexMap<String, String>>> {
        self.secret_values.clone()
    }
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        if self.in_use.get().is_none() {
            // Nobody can read the output any more, and the process must not wait for that.
            drop(self.host.read_stream(self.stream));
        }
    }
}
