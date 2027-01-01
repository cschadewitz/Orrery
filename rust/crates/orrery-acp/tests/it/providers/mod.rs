//! What the provider guards make of a launch and a session, with the agent played in the test.

mod cline;
mod cline_acceptance;
mod copilot_acceptance;
mod copilot_acp;
mod copilot_guard;
mod gemini_acceptance;
#[cfg(unix)]
mod guarded;
mod installed;
mod made_up;
mod open_code_acceptance;
mod open_code_acp;
mod open_code_guard;
mod pi_acceptance;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_acp::providers::{Environment, FileDigest};
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Promise, Resolver, Result};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::model::{AgentSpec, LocalHost as LocalSpec, SessionConfigOption};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, ConfigOptionValue, HostLayer, OpenSession, OpenSessionOptions,
    PromptInput, PromptOptions, SessionLayer, SessionUpdateEvent, SpawnAgentOptions, TurnResult,
};
use orrery_hosts::LocalHost;
use orrery_testkit::FakeSession;
use orrery_testkit::agents::{Script, ScriptedHost};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::common::typed;

type Handler = Rc<dyn Fn(Rc<Peer>, Value) -> LocalBoxFuture<'static, ()>>;

/// An agent that is only messages: a test says what it does with each method it is sent.
pub struct Peer {
    session_id: &'static str,
    handlers: RefCell<HashMap<&'static str, Handler>>,
    received: RefCell<Vec<Value>>,
    asked: RefCell<HashMap<i64, Resolver<Value>>>,
    next_id: Cell<i64>,
    /// What the process writes; `None` closes its stdout.
    output: mpsc::UnboundedSender<Option<Value>>,
    outbox: RefCell<Option<mpsc::UnboundedReceiver<Option<Value>>>>,
}

impl Peer {
    pub fn new(session_id: &'static str) -> Rc<Self> {
        let (output, outbox) = mpsc::unbounded_channel();
        Rc::new(Peer {
            session_id,
            handlers: RefCell::default(),
            received: RefCell::default(),
            asked: RefCell::default(),
            next_id: Cell::new(9000),
            output,
            outbox: RefCell::new(Some(outbox)),
        })
    }

    /// Has `handler` answer the messages with `method`, in place of what did before.
    pub fn on<W: Future<Output = ()> + 'static>(
        &self,
        method: &'static str,
        handler: impl Fn(Rc<Peer>, Value) -> W + 'static,
    ) {
        let handler: Handler = Rc::new(move |peer, message| Box::pin(handler(peer, message)));
        self.handlers.borrow_mut().insert(method, handler);
    }

    /// Answers every request for `method` with `result`.
    pub fn answers(&self, method: &'static str, result: Value) {
        self.on(method, move |peer, message| {
            peer.reply(&message, result.clone());
            async {}
        });
    }

    pub fn send(&self, message: Value) {
        // Nobody reads what a process writes after its parent has gone.
        drop(self.output.send(Some(message)));
    }

    /// Closes the process's stdout, which goes on running.
    pub fn hang_up(&self) {
        drop(self.output.send(None));
    }

    pub fn reply(&self, to: &Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": to["id"], "result": result }));
    }

    pub fn fail(&self, to: &Value, code: i64, message: &str) {
        self.send(json!({ "jsonrpc": "2.0", "id": to["id"], "error": { "code": code, "message": message } }));
    }

    pub fn update_of(&self, session_id: &str, update: Value) {
        let params = json!({ "sessionId": session_id, "update": update });
        self.send(json!({ "jsonrpc": "2.0", "method": "session/update", "params": params }));
    }

    pub fn update(&self, update: Value) {
        self.update_of(self.session_id, update);
    }

    /// A request of the agent's own, which is sent before this returns: the message that answers it.
    pub fn request(&self, method: &str, params: Value) -> Promise<Value> {
        let id = self.next_id.replace(self.next_id.get() + 1);
        let (answered, answer) = Promise::with_resolver();
        self.asked.borrow_mut().insert(id, answer);
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        answered
    }

    /// Has each turn make this request of Orrery, and end when it is answered: the answers.
    pub fn requests_in_turns(&self, method: &'static str, params: Value) -> Rc<RefCell<Vec<Value>>> {
        let answers: Rc<RefCell<Vec<Value>>> = Rc::default();
        let answered = answers.clone();
        self.on("session/prompt", move |peer, prompt| {
            let (params, answered) = (params.clone(), answered.clone());
            async move {
                let answer = peer.request(method, params).await;
                answered.borrow_mut().push(answer);
                peer.reply(&prompt, json!({ "stopReason": "end_turn" }));
            }
        });
        answers
    }

    /// Everything Orrery sent, in order.
    pub fn received(&self) -> Vec<Value> {
        self.received.borrow().clone()
    }

    /// What Orrery sent with this method.
    pub fn sent(&self, method: &str) -> Vec<Value> {
        let received = self.received.borrow();
        received.iter().filter(|m| m["method"] == method).cloned().collect()
    }

    fn receive(self: &Rc<Self>, message: Value) {
        self.received.borrow_mut().push(message.clone());
        let Some(method) = message["method"].as_str() else {
            let asked = message["id"]
                .as_i64()
                .and_then(|id| self.asked.borrow_mut().remove(&id));
            if let Some(answer) = asked {
                answer.resolve(message);
            }
            return;
        };
        let handler = self.handlers.borrow().get(method).cloned();
        if let Some(handler) = handler {
            drop(orrery_base::spawn(handler(self.clone(), message)));
        }
    }

    async fn play(self: Rc<Self>, mut script: Script) {
        let mut outbox = self.outbox.take().expect("one process at a time");
        loop {
            tokio::select! {
                message = script.read() => match message {
                    Some(message) => self.receive(message),
                    None => break,
                },
                Some(written) = outbox.recv() => match written {
                    Some(message) => script.write(message).await,
                    None => break,
                },
            }
        }
        drop(script);
        // It stays until it is told to go, as the fixtures of the TypeScript tests do.
        std::future::pending::<()>().await;
    }

    /// This machine, whose agent is this one.
    pub fn host(self: &Rc<Self>) -> Rc<PeerHost> {
        let peer = self.clone();
        Rc::new(PeerHost {
            here: Rc::new(LocalHost::new(LocalSpec::new("local".to_owned()))),
            agents: ScriptedHost::new(move |script| peer.clone().play(script)),
            spawned: RefCell::default(),
        })
    }
}

pub struct PeerHost {
    here: Rc<dyn AgentHost>,
    agents: Rc<ScriptedHost>,
    /// How each agent was started.
    pub spawned: RefCell<Vec<(AgentSpec, SpawnAgentOptions)>>,
}

impl PeerHost {
    /// The signals the agent was sent.
    pub fn signals(&self) -> Vec<&'static str> {
        let processes = self.agents.processes();
        processes.iter().flat_map(|process| process.signals()).collect()
    }
}

#[async_trait(?Send)]
impl HostLayer for PeerHost {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.here
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        self.spawned.borrow_mut().push((agent.clone(), options.clone()));
        self.agents.spawn_agent(agent, options).await
    }
}

/// A session that does nothing but remember what it was told.
pub struct Watched {
    fake: Rc<FakeSession>,
    session: Rc<dyn AgentSession>,
    options: RefCell<Vec<SessionConfigOption>>,
    pub prompts: RefCell<Vec<PromptInput>>,
    pub configured: RefCell<Vec<(String, ConfigOptionValue)>>,
    pub cancels: Cell<u32>,
    pub closes: Cell<u32>,
}

impl Watched {
    pub fn new(agent_id: &str, options: Value) -> Rc<Self> {
        let fake = Rc::new(FakeSession::new("a", agent_id));
        Rc::new(Watched {
            session: fake.clone(),
            fake,
            options: RefCell::new(typed(options)),
            prompts: RefCell::default(),
            configured: RefCell::default(),
            cancels: Cell::default(),
            closes: Cell::default(),
        })
    }

    /// The agent says that its options are these now.
    pub fn report(&self, options: Value) {
        self.options.replace(typed(options));
        self.fake.updates.emit(&SessionUpdateEvent {
            session_id: "a".to_owned(),
            raw: typed(json!({ "sessionUpdate": "config_option_update", "configOptions": [] })),
            summary: typed(json!({ "kind": "config_option_update" })),
            media: Rc::default(),
            media_omitted: Rc::default(),
            at: 0,
        });
    }
}

#[async_trait(?Send)]
impl SessionLayer for Watched {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }
    async fn prompt(&self, input: PromptInput, _: PromptOptions) -> Result<TurnResult> {
        self.prompts.borrow_mut().push(input);
        Ok(TurnResult::new(StopReason::EndTurn, 1))
    }
    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        self.configured.borrow_mut().push((config_id.to_owned(), value));
        Ok(self.options.borrow().clone())
    }
    async fn cancel(&self) -> Result<()> {
        self.cancels.set(self.cancels.get() + 1);
        Ok(())
    }
    async fn close(&self) -> Result<()> {
        self.closes.set(self.closes.get() + 1);
        Ok(())
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        self.options.borrow().clone()
    }
}

type Opened = Rc<RefCell<Vec<OpenSessionOptions>>>;

/// Opens a session with these options that does nothing, and remembers with what it was opened.
pub fn opens(agent_id: &'static str, options: Value) -> (OpenSession, Opened) {
    let opened = Opened::default();
    let asked = opened.clone();
    let open: OpenSession = Rc::new(move |with| {
        asked.borrow_mut().push(with);
        let session: Rc<dyn AgentSession> = Watched::new(agent_id, options.clone());
        Box::pin(async move { Ok(session) })
    });
    (open, opened)
}

/// Says that every file has this digest, and how often it was asked.
pub fn digest(sha256: &str) -> (FileDigest, Rc<Cell<u32>>) {
    let asked = Rc::new(Cell::new(0));
    let (count, sha256) = (asked.clone(), sha256.to_owned());
    let digest: FileDigest = Rc::new(move |_| {
        count.set(count.get() + 1);
        let sha256 = sha256.clone();
        Box::pin(async move { Ok(sha256) })
    });
    (digest, asked)
}

pub fn variables<const N: usize>(variables: [(&str, &str); N]) -> IndexMap<String, String> {
    variables
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// A daemon with this environment, whatever runs the tests.
pub fn environment<const N: usize>(ambient: [(&str, &str); N]) -> Environment {
    let ambient = variables(ambient);
    Rc::new(move || ambient.clone())
}

pub const NONE: [String; 0] = [];

pub fn text(path: impl AsRef<Path>) -> String {
    path.as_ref().to_str().expect("a path in UTF-8").to_owned()
}

#[cfg(unix)]
pub fn chmod(path: impl AsRef<Path>, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("a mode");
}

#[cfg(unix)]
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) {
    std::os::unix::fs::symlink(target, link).expect("a link");
}

pub fn mkdir(path: impl AsRef<Path>) {
    std::fs::create_dir_all(path).expect("a directory");
}

/// `outcome` of the message that answers a permission request.
pub fn outcome(answer: &Value) -> Value {
    answer["result"]["outcome"].clone()
}

/// `outcome` of each of these answers.
pub fn outcomes(answers: &RefCell<Vec<Value>>) -> Vec<Value> {
    answers.borrow().iter().map(outcome).collect()
}

pub fn chosen(option_id: &str) -> Value {
    json!({ "outcome": "selected", "optionId": option_id })
}

/// The error of a start or a call that must not succeed.
#[track_caller]
pub fn refused<T>(result: Result<T>) -> OrreryError {
    result.err().expect("a refusal")
}

#[track_caller]
pub fn assert_refused<T>(result: Result<T>, code: ErrorCode) {
    let error = refused(result);
    assert!(error.is(code), "{error:?}");
}

#[track_caller]
pub fn assert_refused_with<T>(result: Result<T>, code: ErrorCode, text: &str) {
    let error = refused(result);
    assert!(error.is(code), "{error:?}");
    assert!(error.message().contains(text), "{text:?} is not in {error:?}");
}

/// Whether one of `problems` has `text` in it.
#[track_caller]
pub fn assert_says(problems: &[String], text: &str) {
    assert!(
        problems.iter().any(|problem| problem.contains(text)),
        "nothing about {text:?} in {problems:#?}"
    );
}
