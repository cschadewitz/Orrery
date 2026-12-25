//! Agents that answer from a list of turns: whoever is asked next does the next of them. From
//! rust/vectors/engine/agents.mjs.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::node_path::posix;
use orrery_base::turn::next_turn;
use orrery_base::{Clock, Json, JsonObject, OrreryError, Result, json};
use orrery_contracts::acp::{SessionUpdate, StopReason};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, CommandResult, ExecOptions, ExecResult, HostFileSystem,
    OpenSessionOptions, PromptInput, ReadBytesOptions, SessionUpdateEvent, SpawnAgentOptions, TurnDeliverable,
    TurnResult,
};
use orrery_core::util::hash::sha256;
use orrery_js::json::from_value;
use orrery_js::string::slice;
use orrery_model::{AgentSpec, HostSpec, LocalHost};
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_schema::Parse as _;
use orrery_testkit::FakeSession;
use tokio::sync::Notify;

const CANCEL_WAIT: Duration = Duration::from_millis(300);

/// The agents of an installation, which outlive its processes, and all that they heard.
pub struct Agents {
    turns: Vec<Json>,
    pub heard: RefCell<Vec<Json>>,
    files: Rc<Files>,
    asked: Cell<usize>,
    opened: Cell<usize>,
    /// The run that all others are part of.
    pub main: RefCell<String>,
    cancel: RefCell<Option<Rc<dyn Fn(String)>>>,
    me: Weak<Agents>,
}

impl Agents {
    pub fn that(turns: &Json) -> Rc<Self> {
        Rc::new_cyclic(|me| Agents {
            turns: turns.as_array().expect("turns").clone(),
            heard: RefCell::default(),
            files: Rc::default(),
            asked: Cell::default(),
            opened: Cell::default(),
            main: RefCell::default(),
            cancel: RefCell::default(),
            me: me.clone(),
        })
    }

    /// `one` has a session for each step; `two` keeps one for the run, reviews, runs commands and gives typed results.
    pub fn registry(&self, clock: Rc<dyn Clock>) -> AgentRegistry {
        let agents = AgentRegistry::new(clock);
        let spec = LocalHost::new("local".to_owned()).into();
        let files = self.files.clone();
        agents.add_host(Rc::new(Here { spec, files })).unwrap();
        for spec in [
            json!({ "id": "one", "command": "one", "roles": ["writer"] }),
            json!({ "id": "two", "command": "two", "roles": ["writer", "reviewer"], "sessionMode": "per-run" }),
        ] {
            agents.add_agent(AgentSpec::parse(&spec).unwrap()).unwrap();
        }
        agents
    }

    /// How a person cancels a run while an agent is at work.
    pub fn cancel_with(&self, cancel: impl Fn(String) + 'static) {
        self.cancel.replace(Some(Rc::new(cancel)));
    }

    fn hear(&self, what: Json) {
        self.heard.borrow_mut().push(what);
    }

    /// What both a prompt and a command begin with.
    fn next(&self, session: &FakeSession) -> Result<Json> {
        let asked = self.asked.replace(self.asked.get() + 1);
        let does = self.turns[asked % self.turns.len()].clone();
        for summary in does["says"].as_array().expect("what it says") {
            session.updates.emit(&SessionUpdateEvent {
                session_id: session.id.clone(),
                raw: SessionUpdate::agent_message(""),
                summary: from_value(summary.clone()).unwrap(),
                at: 0,
            });
        }
        if does["leaves"] == json!(true) {
            session.disconnect();
        }
        let Some(message) = does["fails"]["message"].as_str() else {
            return Ok(does);
        };
        Err(match does["fails"]["code"].as_str() {
            Some(code) => OrreryError::new(code, message),
            None => OrreryError::plain(message),
        })
    }
}

/// What the agents wrote. It is in no folder: a story's secrets are taken out of the names of folders too. Each answer
/// comes in a later turn of the event loop, as a disk's does.
#[derive(Default)]
struct Files(RefCell<HashMap<String, String>>);

impl Files {
    fn put(&self, turn: &[TurnDeliverable], writes: &[Json]) {
        for (at, deliverable) in turn.iter().enumerate() {
            if let Some(content) = writes[at % writes.len()].as_str() {
                let path = deliverable.path.clone();
                self.0.borrow_mut().insert(path, content.to_owned());
            }
        }
    }
}

#[async_trait(?Send)]
impl HostFileSystem for Files {
    async fn read_file(&self, path: &str) -> Result<String> {
        next_turn().await;
        Ok(self.0.borrow()[path].clone())
    }
    async fn read_file_bytes(&self, _: &str, _: ReadBytesOptions) -> Result<Vec<u8>> {
        unreachable!("its deliverables are text")
    }
    async fn write_file(&self, _: &str, _: &str) -> Result<()> {
        unreachable!("only agents write")
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        next_turn().await;
        Ok(self.0.borrow().contains_key(path))
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        next_turn().await;
        Ok(paths.iter().map(|path| self.0.borrow().contains_key(path)).collect())
    }
    async fn mkdirp(&self, _: &str) -> Result<()> {
        unreachable!("only agents write")
    }
}

struct Here {
    spec: HostSpec,
    files: Rc<Files>,
}

#[async_trait(?Send)]
impl AgentHost for Here {
    fn id(&self) -> &str {
        self.spec.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.spec
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.files.clone()
    }
    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        unreachable!("these agents are no programs")
    }
    async fn exec(&self, _: &str, _: ExecOptions) -> Result<ExecResult> {
        unreachable!("nothing runs a command here")
    }
    fn join_path(&self, parts: &[&str]) -> String {
        posix::join(parts)
    }
}

fn shown(deliverable: &TurnDeliverable) -> Json {
    let mut shown = json!({ "kind": deliverable.kind, "path": deliverable.path, "required": deliverable.required });
    if let Some(name) = &deliverable.name {
        shown["name"] = json!(name);
    }
    shown
}

#[async_trait(?Send)]
impl SessionFactory for Agents {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.opened.set(self.opened.get() + 1);
        let (id, agent) = (format!("session-{}", self.opened.get()), options.agent.id.clone());
        self.hear(json!(["open", id, agent, options.read_only, options.output_schema]));
        let agents = self.me.upgrade().expect("the agents");
        let cancelled = Rc::new(Notify::new());
        let session = Rc::new_cyclic(|me: &Weak<FakeSession>| {
            let mut session = FakeSession::new(&id, &agent);
            session.structured_output = agent == "two";
            session.code_review = agent == "two";
            session.on_prompt = Some({
                let (me, agents, cancelled) = (me.clone(), agents.clone(), cancelled.clone());
                Box::new(move |input, options| {
                    let (session, agents, cancelled) = (me.upgrade().unwrap(), agents.clone(), cancelled.clone());
                    Box::pin(async move {
                        let PromptInput::Text(text) = input else {
                            panic!("a prompt that is no text")
                        };
                        let turn = options.turn.expect("a step's turn");
                        let deliverables: Vec<Json> = turn.deliverables.iter().map(shown).collect();
                        let (review, schema) = (&options.review, &options.output_schema);
                        let id = &session.id;
                        agents.hear(json!([
                            "prompt",
                            id,
                            text,
                            review,
                            schema,
                            turn.follow_up,
                            deliverables
                        ]));
                        let does = agents.next(&session)?;
                        agents.files.put(&turn.deliverables, does["writes"].as_array().unwrap());
                        let mut stop = does["stop"].as_str().unwrap();
                        if let Some(of) = does["cancels"].as_str() {
                            let main = agents.main.borrow().clone();
                            let run_id = if of == "main" { main } else { turn.run_id.clone() };
                            let cancel = agents.cancel.borrow().clone().expect("a process");
                            cancel(run_id);
                            stop = "cancelled";
                        }
                        if does["waits"] == json!(true)
                            && tokio::time::timeout(CANCEL_WAIT, cancelled.notified()).await.is_ok()
                        {
                            stop = "cancelled";
                        }
                        Ok(TurnResult {
                            final_answer: does["answer"].as_str().map(str::to_owned),
                            ..TurnResult::new(StopReason::from(stop), 5)
                        })
                    })
                })
            });
            session.on_cancel = Some(Box::new(move || cancelled.notify_one()));
            session.on_close = Some({
                let (me, agents) = (me.clone(), agents.clone());
                Box::new(move || {
                    let session = me.upgrade().unwrap();
                    agents.hear(json!(["close", session.id]));
                    session.disconnect();
                    Ok(())
                })
            });
            if agent == "two" {
                let me = me.clone();
                session.on_command = Some(Box::new(move |command, options| {
                    let (session, agents) = (me.upgrade().unwrap(), agents.clone());
                    Box::pin(async move {
                        let task = options.turn.expect("a step's turn").task.clone();
                        agents.hear(json!(["command", session.id, command, task]));
                        let ran = agents.next(&session)?["ran"].clone();
                        let text = |name: &str| ran[name].as_str().unwrap_or_default().to_owned();
                        Ok(match ran["exitCode"].as_i64() {
                            Some(exit_code) => CommandResult::Ran {
                                exit_code,
                                stdout: text("stdout"),
                                stderr: text("stderr"),
                                duration_ms: 5,
                            },
                            None => CommandResult::Denied {
                                decision: text("decision"),
                                duration_ms: 5,
                            },
                        })
                    })
                }));
            }
            session
        });
        Ok(session)
    }
}

/// The events with the prompt that a turn's record names in place of its hash and its beginning: these hold ids, and
/// the beginning may end in the middle of one.
pub fn with_prompts(events: &mut [Json], heard: &[Json]) {
    let sent = heard.iter().filter(|heard| heard[0] == json!("prompt"));
    let sent: HashMap<String, &str> = sent
        .map(|heard| heard[2].as_str().unwrap())
        .map(|text| (sha256(text), text))
        .collect();
    for event in events {
        if event["type"] != json!("agent.turn.started") {
            continue;
        }
        let payload: &mut JsonObject = event["payload"].as_object_mut().unwrap();
        let hash = payload.shift_remove("promptHash").unwrap();
        let Some(preview) = payload.shift_remove("promptPreview") else {
            continue;
        };
        let preview = preview.as_str().unwrap();
        let of = match sent.get(hash.as_str().unwrap()) {
            Some(text) => json!(slice(text, 0, Some(400)) == preview),
            None if preview.starts_with("command: ") || preview.starts_with("code review: ") => json!(preview),
            None => continue,
        };
        payload.insert("promptPreview".to_owned(), of);
    }
}
