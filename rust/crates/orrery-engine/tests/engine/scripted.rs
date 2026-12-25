//! `harness(…)`: an orchestrator with the shipped templates over a directory of its own, and one
//! agent, `scripted`, that answers every prompt from a playbook.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, JsonObject, Result, json, system_clock};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentSession, AgentSpec, HostFileSystem, LocalHost, OpenSessionOptions, PromptInput, TurnResult,
};
use orrery_core::template::{load_templates, parse_deliverables_block};
use orrery_core::util::frontmatter::serialize_front_matter;
use orrery_model::config::parse_orrery_config;
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_store::memory_stores;
use orrery_testkit::{FakeSession, TempWorkspace};

use crate::agents::{Machine, loud_executors};
use crate::support::{Engine, workflow};

pub struct Harness {
    pub engine: Engine,
    agent: Rc<Scripted>,
    _dir: TempWorkspace,
}

impl Harness {
    /// Over this workflow. `kinds` has the entries of each kind of artifact: the n-th one that the
    /// agent writes is the n-th entry, and the last entry again once they run out.
    pub fn new(source: &str, kinds: Json) -> Self {
        let dir = TempWorkspace::new();
        let agent = Rc::new(Scripted {
            kinds,
            written: RefCell::default(),
            prompts: RefCell::default(),
            opened: RefCell::default(),
        });
        let agents = AgentRegistry::new(system_clock());
        let host = Machine(LocalHost::new("local".to_owned()).into());
        agents.add_host(Rc::new(host)).unwrap();
        agents.add_agent(AgentSpec::parse(&spec()).unwrap()).unwrap();
        let shipped = parse_orrery_config(&json!({})).unwrap();
        let repo_root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");
        let engine = Engine::with([workflow(source)], |options| {
            options.stores = memory_stores(None);
            options.clock = None;
            options.agents = Rc::new(agents);
            options.templates = Rc::new(load_templates(&shipped.templates, repo_root).unwrap());
            options.executors = Some(loud_executors());
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(dir.path().to_str().unwrap())));
            options.session_factory = Rc::new(Sessions(agent.clone()));
        });
        Harness {
            engine,
            agent,
            _dir: dir,
        }
    }

    /// The text of each prompt so far.
    pub fn prompts(&self) -> Vec<String> {
        self.agent.prompts.borrow().clone()
    }
}

/// `scriptedAgentSpec(…)`, whose command nothing runs: its sessions are played in this process.
fn spec() -> Json {
    json!({
        "id": "scripted",
        "name": "Scripted test agent",
        "command": "scripted-agent",
        "hostId": "local",
        "roles": ["planner", "designer", "builder", "tester", "reviewer", "deployer", "decomposer"],
        "sessionMode": "per-step",
    })
}

struct Scripted {
    kinds: Json,
    /// How many artifacts of each kind it wrote, in all of its sessions.
    written: RefCell<HashMap<String, usize>>,
    prompts: RefCell<Vec<String>>,
    opened: RefCell<usize>,
}

impl Scripted {
    /// Writes every deliverable that the prompt asks for.
    async fn answer(&self, fs: Rc<dyn HostFileSystem>, input: PromptInput) -> Result<TurnResult> {
        let blocks = input.into_blocks();
        let texts: Vec<&str> = blocks.iter().filter_map(|block| block.as_text()).collect();
        let text = texts.join("\n");
        self.prompts.borrow_mut().push(text.clone());
        for wanted in parse_deliverables_block(&text)? {
            let content = self.next(&wanted.kind);
            fs.write_file(&wanted.path, &content).await?;
        }
        Ok(TurnResult::new(StopReason::EndTurn, 1))
    }

    fn next(&self, kind: &str) -> String {
        let mut written = self.written.borrow_mut();
        let n = written.entry(kind.to_owned()).or_default();
        *n += 1;
        let entries = self.kinds[kind].as_array().expect("entries of this kind");
        let entry = &entries[(*n).min(entries.len()) - 1];
        let mut data = JsonObject::from_iter([("status".to_owned(), json!("done"))]);
        if let Some(more) = entry.get("data") {
            data.extend(more.as_object().expect("front matter").clone());
        }
        let body = entry["body"].as_str().expect("a body");
        serialize_front_matter(&data, &body.replace("{n}", &n.to_string()))
    }
}

struct Sessions(Rc<Scripted>);

#[async_trait(?Send)]
impl SessionFactory for Sessions {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        *self.0.opened.borrow_mut() += 1;
        let id = format!("session-{}", self.0.opened.borrow());
        let mut session = FakeSession::new(&id, &options.agent.id);
        session.cwd = options.cwd;
        let (agent, host) = (self.0.clone(), options.host);
        session.on_prompt = Some(Box::new(move |input, _| {
            let (agent, fs) = (agent.clone(), host.fs());
            Box::pin(async move { agent.answer(fs, input).await })
        }));
        Ok(Rc::new(session))
    }
}
