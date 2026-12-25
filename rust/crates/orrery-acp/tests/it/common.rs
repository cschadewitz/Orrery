use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_acp::open_acp_session;
use orrery_base::{Promise, Resolver, Result};
use orrery_contracts::agents::model::{AgentSpec, LocalHost as LocalSpec};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, HostLayer, OpenSessionOptions, PermissionInvocation, PromptOptions,
    SpawnAgentOptions, TurnResult,
};
use orrery_hosts::LocalHost;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// This machine as a host that remembers what it spawned.
pub struct Here {
    host: Rc<dyn AgentHost>,
    pub processes: RefCell<Vec<Rc<dyn AgentProcessHandle>>>,
}

impl Here {
    pub fn new() -> Rc<Self> {
        Rc::new(Here {
            host: Rc::new(LocalHost::new(LocalSpec::new("local".to_owned()))),
            processes: RefCell::default(),
        })
    }

    /// The one agent it runs.
    pub fn process(&self) -> Rc<dyn AgentProcessHandle> {
        self.processes.borrow().first().expect("an agent").clone()
    }
}

#[async_trait(?Send)]
impl HostLayer for Here {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.host
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let process = self.host.spawn_agent(agent, options).await?;
        self.processes.borrow_mut().push(process.clone());
        Ok(process)
    }
}

/// The value of a type that has a schema, written as JSON.
#[track_caller]
pub fn typed<T: DeserializeOwned>(value: Value) -> T {
    orrery_js::json::from_value(value).expect("a value of this type")
}

pub fn json_of<T: Serialize>(value: &T) -> Value {
    orrery_js::json::to_value(value)
}

/// `AgentSpecSchema.parse(spec)`: what `spec` leaves out has its default.
pub fn agent(spec: Value) -> AgentSpec {
    let mut whole = json_of(&AgentSpec::new(String::new(), Default::default()));
    for (key, value) in spec.as_object().expect("an agent") {
        match (whole.get_mut(key), value) {
            (Some(Value::Object(defaults)), Value::Object(given)) => defaults.extend(given.clone()),
            _ => whole[key] = value.clone(),
        }
    }
    typed(whole)
}

/// An agent that is the Node program `program` of `agents/`; `spec` is what else its configuration says.
pub fn node_agent(id: &str, program: &str, env: &[(&str, &str)], mut spec: Value) -> AgentSpec {
    spec["id"] = id.into();
    spec["command"] = "node".into();
    spec["args"] = vec![format!("{}/tests/it/agents/{program}.mjs", env!("CARGO_MANIFEST_DIR"))].into();
    spec["env"] = env
        .iter()
        .map(|(name, value)| ((*name).to_owned(), Value::from(*value)))
        .collect::<serde_json::Map<_, _>>()
        .into();
    agent(spec)
}

pub fn repository() -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    root.canonicalize().expect("the repository")
}

/// `scriptedAgentSpec`: the repository's scripted agent, from its sources, with `env` as the
/// options that builder turns into environment variables.
pub fn scripted_agent(env: &[(&str, &str)], args: &[&str]) -> AgentSpec {
    let root = repository();
    let at = |path: &str| root.join(path).to_str().expect("a path in UTF-8").to_owned();
    let mut spec = node_agent("scripted", "", env, serde_json::json!({}));
    spec.args = vec![
        at("node_modules/tsx/dist/cli.mjs"),
        "--tsconfig".to_owned(),
        at("tsconfig.json"),
        at("packages/testing/src/scripted-agent/main.ts"),
    ];
    spec.args.extend(args.iter().map(|arg| (*arg).to_owned()));
    spec
}

pub fn options(host: &Rc<Here>, agent: AgentSpec) -> OpenSessionOptions {
    let cwd = std::env::current_dir().expect("a directory");
    OpenSessionOptions::new(host.clone(), agent, cwd.to_str().expect("a path in UTF-8"))
}

pub async fn open(options: OpenSessionOptions) -> Rc<dyn AgentSession> {
    open_acp_session(options).await.expect("a session")
}

pub async fn sleep(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// What `work` settles with within `ms`, or `None`: it is still pending.
pub async fn settled<T>(ms: u64, work: impl Future<Output = T>) -> Option<T> {
    tokio::time::timeout(Duration::from_millis(ms), work).await.ok()
}

/// An ask for a permission that a test answers when it wants to.
pub struct Wait {
    pub answer: Resolver<Result<Option<String>>>,
    pub invocation: PermissionInvocation,
}

pub type Waits = Rc<RefCell<Vec<Wait>>>;

/// Has every ask of a session wait for the test.
pub fn asks_wait(options: &mut OpenSessionOptions) -> Waits {
    let waits = Waits::default();
    let asked = waits.clone();
    options.ask_permission = Some(Rc::new(move |_, invocation, _| {
        let (answered, answer) = Promise::with_resolver();
        let invocation = invocation.expect("an invocation");
        asked.borrow_mut().push(Wait { answer, invocation });
        Box::pin(answered)
    }));
    waits
}

pub type Turn = tokio::task::JoinHandle<Result<TurnResult>>;

/// A turn that runs while the test goes on.
pub fn turn(session: &Rc<dyn AgentSession>, text: &str, options: PromptOptions) -> Turn {
    let (session, text) = (session.clone(), text.to_owned());
    orrery_base::spawn(async move { session.prompt(text.into(), options).await })
}
