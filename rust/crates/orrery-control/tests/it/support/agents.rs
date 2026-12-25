//! An agent registry over hosts that start nothing, and the model of `agents.list` and `agents.ping`.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{FakeClock, Json, OrreryError, Result, json};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, ExecOptions, ExecResult, HostFileSystem, OpenSessionOptions,
    SessionLayer, SpawnAgentOptions,
};
use orrery_engine::session_slots::SessionSlots;
use orrery_model::{AgentSpec, HostSpec, SessionConfigOption};
use orrery_protocol::AgentsPingParams;
use orrery_reads::{AgentModel, AgentModelOptions};
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_schema::Parse;
use orrery_store::memory_stores;
use orrery_testkit::FakeSession;

use super::runs::{Runs, options};

pub const HANDSHAKE_MS: i64 = 250;

struct Host(HostSpec);

#[async_trait(?Send)]
impl AgentHost for Host {
    fn id(&self) -> &str {
        self.0.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.0
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        unimplemented!()
    }
    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        unimplemented!()
    }
    async fn exec(&self, _: &str, _: ExecOptions) -> Result<ExecResult> {
        unimplemented!()
    }
    fn join_path(&self, _: &[&str]) -> String {
        unimplemented!()
    }
}

/// A session that advertises these options and notes when it is closed.
struct Advertising {
    inner: Rc<dyn AgentSession>,
    options: Vec<SessionConfigOption>,
    closed: Rc<RefCell<Vec<String>>>,
}

#[async_trait(?Send)]
impl SessionLayer for Advertising {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.inner
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        self.options.clone()
    }
    async fn close(&self) -> Result<()> {
        self.closed.borrow_mut().push(self.inner.agent_id().to_owned());
        Ok(())
    }
}

/// Opens sessions that cost `HANDSHAKE_MS` on the clock.
pub struct Sessions {
    clock: FakeClock,
    /// The models each agent advertises, as (id, name).
    pub models: RefCell<Vec<(&'static str, Json)>>,
    /// What every handshake fails with.
    pub fails: RefCell<Option<OrreryError>>,
    /// The agents whose sessions were closed, in order.
    pub closed: Rc<RefCell<Vec<String>>>,
}

#[async_trait(?Send)]
impl SessionFactory for Sessions {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        if let Some(error) = self.fails.borrow().clone() {
            return Err(error);
        }
        self.clock.advance(HANDSHAKE_MS);
        let id = &options.agent.id;
        let models = self.models.borrow();
        let advertised = models.iter().filter(|(agent, _)| agent == id);
        let options = advertised.map(|(_, models)| {
            let option = json!({
                "type": "select", "id": "model", "name": "Model", "category": "model",
                "currentValue": models[0]["value"], "options": models,
            });
            orrery_js::json::from_value(option).unwrap()
        });
        Ok(Rc::new(Advertising {
            inner: Rc::new(FakeSession::new(&format!("sess_{id}"), id)),
            options: options.collect(),
            closed: self.closed.clone(),
        }))
    }
}

pub struct Agents {
    pub registry: Rc<AgentRegistry>,
    pub model: AgentModel,
    pub sessions: Rc<Sessions>,
}

impl Agents {
    /// Two agents on this computer, and one on a host over ssh.
    pub fn new() -> Self {
        let clock = FakeClock::new();
        let registry = Rc::new(AgentRegistry::new(Rc::new(clock.clone())));
        for host in [
            json!({ "id": "local", "type": "local" }),
            json!({ "id": "build-box", "type": "ssh", "host": "build-box.internal" }),
        ] {
            registry
                .add_host(Rc::new(Host(HostSpec::parse(&host).unwrap())))
                .unwrap();
        }
        let sessions = Rc::new(Sessions {
            clock: clock.clone(),
            models: RefCell::default(),
            fails: RefCell::default(),
            closed: Rc::default(),
        });
        let mut options = options(memory_stores(None), []);
        options.agents = registry.clone();
        options.clock = Some(Rc::new(clock));
        let model = AgentModel::new(AgentModelOptions {
            orchestrator: Runs::new(options),
            session_factory: Rc::new({
                let sessions = sessions.clone();
                move || sessions.clone()
            }),
            session_slots: SessionSlots::default(),
            logger: None,
            reads: None,
            clock: None,
            pools: None,
            remote_cap: None,
        });
        let agents = Agents {
            registry,
            model,
            sessions,
        };
        agents.add(json!({ "id": "builder", "command": "x", "hostId": "local", "roles": ["build"] }));
        agents.add(json!({ "id": "reviewer", "command": "y", "hostId": "local" }));
        agents.add(json!({ "id": "remote", "command": "z", "hostId": "build-box", "roles": ["build"] }));
        agents
    }

    pub fn add(&self, spec: Json) {
        self.registry.add_agent(AgentSpec::parse(&spec).unwrap()).unwrap();
    }

    /// `agents.list`.
    pub async fn list(&self) -> Json {
        orrery_js::json::to_value(&self.model.agents_list(false).await.unwrap())
    }

    /// One agent's row in `agents.list`.
    pub async fn row(&self, id: &str) -> Json {
        let listed = self.list().await;
        let rows = listed["agents"].as_array().unwrap();
        rows.iter().find(|row| row["id"] == id).unwrap().clone()
    }

    /// `agents.ping`.
    pub async fn ping(&self, params: Json) -> Json {
        let params = AgentsPingParams::parse(&params).unwrap();
        orrery_js::json::to_value(&self.model.ping(&params).await.unwrap())
    }
}
