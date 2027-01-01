//! Agents whose sessions the test plays, on this machine's files.

use std::any::Any;
use std::fs;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::FutureExt as _;
use orrery_base::{OrreryError, Result, node_path};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, AgentSpec, ExecOptions, ExecResult, HostFileSystem, HostSpec,
    OpenSessionOptions, ReadBytesOptions, SpawnAgentOptions, WriteBytesSource, mark_host_file_missing,
};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_run::step::{NodeExecutor, NodeExecutorRegistry, StepContext, StepOutcome};

use crate::support::executors;

/// A host with this machine's files that starts no process: the test plays its agents' sessions.
pub struct Machine(pub HostSpec);

#[async_trait(?Send)]
impl AgentHost for Machine {
    fn id(&self) -> &str {
        self.0.id()
    }

    fn spec(&self) -> &HostSpec {
        &self.0
    }

    fn fs(&self) -> Rc<dyn HostFileSystem> {
        Rc::new(Files)
    }

    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        Err(OrreryError::plain("this test starts no agent"))
    }

    async fn exec(&self, _: &str, _: ExecOptions) -> Result<ExecResult> {
        Err(OrreryError::plain("this test runs no command"))
    }

    fn join_path(&self, parts: &[&str]) -> String {
        node_path::join(parts)
    }

    fn delivers_secrets(&self) -> bool {
        true
    }
}

/// They answer at once, so a test may stop the clock.
struct Files;

fn io(error: std::io::Error) -> OrreryError {
    let missing = error.kind() == std::io::ErrorKind::NotFound;
    let error = OrreryError::plain(error.to_string());
    if missing { mark_host_file_missing(error) } else { error }
}

#[async_trait(?Send)]
impl HostFileSystem for Files {
    async fn read_file(&self, path: &str) -> Result<String> {
        fs::read_to_string(path).map_err(io)
    }

    async fn read_file_bytes(&self, _: &str, _: ReadBytesOptions) -> Result<Vec<u8>> {
        Err(OrreryError::plain("text-only fixture"))
    }

    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        self.mkdirp(&node_path::join(&[path, ".."])).await?;
        fs::write(path, content).map_err(io)
    }

    async fn write_file_bytes(&self, _: &str, _: WriteBytesSource) -> Result<()> {
        Err(OrreryError::plain("unused"))
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        Ok(Path::new(path).exists())
    }

    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        Ok(paths.iter().map(|path| Path::new(path).exists()).collect())
    }

    async fn mkdirp(&self, path: &str) -> Result<()> {
        fs::create_dir_all(path).map_err(io)
    }
}

/// Opens the sessions that a function makes.
pub struct Opening<F>(pub F);

#[async_trait(?Send)]
impl<F: Fn(OpenSessionOptions) -> Rc<dyn AgentSession>> SessionFactory for Opening<F> {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Ok((self.0)(options))
    }
}

/// A step that panics fails, as one that throws does. Its run would never end otherwise, and a test
/// whose assertion fails inside a step would wait for it.
struct Loud(Rc<dyn NodeExecutor>);

fn said(panic: &(dyn Any + Send)) -> &str {
    let text = panic.downcast_ref::<String>().map(String::as_str);
    text.or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("a panic")
}

#[async_trait(?Send)]
impl NodeExecutor for Loud {
    fn node_type(&self) -> &str {
        self.0.node_type()
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let executed = AssertUnwindSafe(self.0.execute(ctx)).catch_unwind().await;
        executed.unwrap_or_else(|panic| Err(OrreryError::plain(said(&*panic))))
    }
}

/// `registry`, with the executor of `node_type` made to fail when it panics.
pub fn failing_loudly(registry: Rc<NodeExecutorRegistry>, node_type: &str) -> Rc<NodeExecutorRegistry> {
    let executor = registry.get(node_type).expect("a registered node type");
    registry.register(Rc::new(Loud(executor)));
    registry
}

/// The executors the engine comes with.
pub fn loud_executors() -> Rc<NodeExecutorRegistry> {
    failing_loudly(executors([]), "agent")
}
