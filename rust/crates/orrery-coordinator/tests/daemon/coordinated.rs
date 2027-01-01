//! A daemon with the coordinator service on it, over the runs of [`Fixture::runs`]: a scripted agent on
//! this machine, the owner's credential, and one of a second person. The `setup` the TypeScript suites of
//! the service each have.

use std::rc::Rc;
use std::time::Duration;

use orrery_auth::principal::PresetName;
use orrery_base::{Clock, Json, json, system_clock};
use orrery_contracts::agents::AgentRegistry;
use orrery_coordinator::host::CoordinatorHostOptions;
use orrery_coordinator::transport::in_process_tool_transport;
use orrery_engine::session_slots::SessionSlots;
use orrery_hosts::LocalHost;
use orrery_model::{AgentSpec, LocalHost as LocalSpec};
use orrery_protocol::generated::coordinator::{CoordinatorThreadResult, CoordinatorThreadView};
use orrery_schema::Parse;
use orrery_server::{CoordinatorSection, CoordinatorServiceSource, CoordinatorSource};
use orrery_store::{CoordinatorJournal, CoordinatorJournalOptions, InMemoryCoordinatorJournal};
use orrery_testkit::TempWorkspace;

use crate::daemon::{Answer, Daemon, Parts};
use crate::fixture::Fixture;
use crate::scripted::{Factory, ScriptedCoordinator, Step};
use crate::support::{AGENT, agent_config};

/// What a coordinator service under test is made of.
pub struct Service {
    /// The agent: what it says, and the sessions it was opened for.
    pub script: Rc<ScriptedCoordinator>,
    /// The `coordinator:` section.
    pub section: CoordinatorSection,
    pub slots: SessionSlots,
    pub journal: Rc<dyn CoordinatorJournal>,
    /// The service's clock. A journal has a clock of its own: give both the same.
    pub clock: Rc<dyn Clock>,
    /// What else the suite's service has, set on its source just before the daemon takes it.
    pub with: Option<Box<dyn FnOnce(&mut CoordinatorServiceSource)>>,
}

impl Service {
    /// One whose agent plays `turns`, the last one for every later prompt.
    pub fn playing(turns: Vec<Vec<Step>>) -> Self {
        Self::of(ScriptedCoordinator::playing(turns))
    }

    pub fn of(script: Rc<ScriptedCoordinator>) -> Self {
        Service {
            script,
            section: CoordinatorSection {
                service: agent_config(),
                approvals: None,
            },
            slots: SessionSlots::default(),
            journal: Rc::new(InMemoryCoordinatorJournal::in_memory(
                CoordinatorJournalOptions::default(),
            )),
            clock: system_clock(),
            with: None,
        }
    }

    /// The service as a daemon takes it. Each thread's scratch directory is in `scratch`.
    fn source(self, scratch: &TempWorkspace) -> CoordinatorSource {
        let host = CoordinatorHostOptions {
            session_factory: Rc::new(Factory(self.script)),
            agents: Rc::new(|| Rc::new(agents())),
            slots: self.slots,
            scratch_root: scratch.path().to_str().unwrap().to_owned(),
            transport: in_process_tool_transport(),
            logger: None,
        };
        let section = self.section;
        let mut source = CoordinatorServiceSource {
            host: Some(host),
            clock: self.clock,
            update_interval_ms: Some(5),
            cancel_grace_ms: Some(200),
            ..CoordinatorServiceSource::new(self.journal, Rc::new(move || Some(section.clone())))
        };
        if let Some(with) = self.with {
            with(&mut source);
        }
        CoordinatorSource::Service(Box::new(source))
    }
}

/// The scripted agent, on this machine.
fn agents() -> AgentRegistry {
    let agents = AgentRegistry::default();
    let host = LocalHost::new(LocalSpec::new("local".to_owned()));
    agents.add_host(Rc::new(host)).unwrap();
    let agent = json!({ "id": AGENT, "command": "scripted-coordinator" });
    agents.add_agent(AgentSpec::parse(&agent).unwrap()).unwrap();
    agents
}

pub struct Coordinated {
    pub daemon: Daemon,
    /// The token of `laptop`, whose threads these are.
    pub owner: String,
    /// The token of `desk`, a second person with the grant.
    pub other: String,
    _scratch: TempWorkspace,
}

impl Coordinated {
    pub async fn start(service: Service) -> Self {
        Self::over(Parts::over(Fixture::runs().await), service).await
    }

    pub async fn over(parts: Parts, service: Service) -> Self {
        let scratch = TempWorkspace::new();
        let coordinator = Some(service.source(&scratch));
        let daemon = Daemon::start(Parts { coordinator, ..parts }).await;
        Coordinated {
            owner: daemon.issue("laptop", PresetName::Owner).await.token,
            other: daemon.issue("desk", PresetName::Owner).await.token,
            daemon,
            _scratch: scratch,
        }
    }

    /// What the owner is answered.
    pub async fn call(&self, method: &str, params: Json) -> Answer {
        self.daemon.call(&self.owner, method, params).await
    }

    /// What the second person is answered.
    pub async fn call_as_other(&self, method: &str, params: Json) -> Answer {
        self.daemon.call(&self.other, method, params).await
    }

    /// A new thread of the owner.
    pub async fn open(&self) -> String {
        let opened = self.call("coordinator.threads.open", json!({})).await.unwrap();
        CoordinatorThreadResult::parse(&opened).unwrap().thread.id
    }

    /// The owner's thread, as the first page of it.
    pub async fn thread(&self, id: &str) -> CoordinatorThreadView {
        let read = self.call("coordinator.threads.get", json!({ "threadId": id })).await;
        CoordinatorThreadResult::parse(&read.unwrap()).unwrap().thread
    }

    /// Say `text` in the thread. Answers the turn it starts.
    pub async fn send(&self, id: &str, text: &str) -> String {
        let params = json!({ "threadId": id, "text": text });
        let sent = self.call("coordinator.send", params).await.unwrap();
        sent["turnId"].as_str().expect("a turn").to_owned()
    }

    /// Say `text`, and wait for the turn it starts to end.
    pub async fn turn(&self, id: &str, text: &str) -> String {
        let turn = self.send(id, text).await;
        self.turn_ended(id).await;
        turn
    }

    /// Wait until no turn of the thread is running, for at most five seconds.
    pub async fn turn_ended(&self, id: &str) {
        let ended = async {
            while self.thread(id).await.running_turn.is_some() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(5), ended).await;
        waited.expect("a turn of the thread is still running after five seconds");
    }
}
