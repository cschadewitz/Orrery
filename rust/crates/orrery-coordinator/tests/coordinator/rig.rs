//! The coordinator service over a scripted agent, with no daemon around it.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{FakeClock, Json, Result, Subscription, json};
use orrery_coordinator::coordinator_model::{CoordinatorChange, CoordinatorModel};
use orrery_coordinator::gateway::{CoordinatorGateway, CoordinatorGatewayOptions, CoordinatorInvocation};
use orrery_coordinator::service::{CoordinatorService, CoordinatorServiceConfig, CoordinatorServiceOptions};
use orrery_engine::session_slots::SessionSlots;
use orrery_model::MutationActor;
use orrery_model::coordinator::CoordinatorThread;
use orrery_testkit::TempWorkspace;

use crate::scripted::{ScriptedCoordinator, Step};
use crate::support::{START_MS, TestJournal, actor, agent_config, invoke, scripted_host, typed};

pub fn me() -> MutationActor {
    actor("laptop", "cred_1")
}

pub struct Rig {
    pub service: CoordinatorService,
    pub script: Rc<ScriptedCoordinator>,
    pub slots: SessionSlots,
    pub journal: Rc<TestJournal>,
    /// The configuration in force.
    pub config: Rc<RefCell<CoordinatorServiceConfig>>,
    /// The methods the gateway asked the daemon.
    pub asked: Rc<RefCell<Vec<String>>>,
    pub changes: Rc<RefCell<Vec<CoordinatorChange>>>,
    _changes: Subscription,
    _dir: TempWorkspace,
}

/// What a test sets of a rig before it starts.
pub struct Parts {
    pub turns: Vec<Vec<Step>>,
    pub config: CoordinatorServiceConfig,
    pub journal: Option<Rc<TestJournal>>,
    pub clock: FakeClock,
    pub answer: fn(&CoordinatorInvocation) -> Result<Json>,
    pub retention: bool,
    pub summary_timeout_ms: u64,
    /// The model the agent says it runs.
    pub model: Option<&'static str>,
}

impl Default for Parts {
    fn default() -> Self {
        Parts {
            turns: vec![vec![Step::Say("ok".to_owned())]],
            config: agent_config(),
            journal: None,
            clock: FakeClock::at(START_MS),
            answer: |_| Ok(json!({ "runs": [] })),
            retention: true,
            summary_timeout_ms: 60_000,
            model: None,
        }
    }
}

impl Parts {
    pub fn start(self) -> Rig {
        let journal = self.journal.unwrap_or_else(|| TestJournal::new(&self.clock));
        let mut script = ScriptedCoordinator::default();
        script.model = self.model;
        script.turns.replace(self.turns);
        let script = Rc::new(script);
        let slots = SessionSlots::default();
        let dir = TempWorkspace::new();
        let asked = Rc::new(RefCell::new(Vec::new()));
        let (told, answer) = (asked.clone(), self.answer);
        let gateway = CoordinatorGateway::new(CoordinatorGatewayOptions::new(invoke(async move |call| {
            told.borrow_mut().push(call.method.clone());
            answer(&call)
        })));
        let config = Rc::new(RefCell::new(self.config));
        let now = config.clone();
        let service = CoordinatorService::new(CoordinatorServiceOptions {
            host: Some(scripted_host(&script, slots.clone(), dir.path())),
            clock: Rc::new(self.clock),
            update_interval_ms: 1,
            cancel_grace_ms: 200,
            retention: self.retention,
            summary_timeout_ms: self.summary_timeout_ms,
            ..CoordinatorServiceOptions::new(
                journal.clone(),
                Rc::new(gateway),
                Rc::new(move || Some(now.borrow().clone())),
            )
        });
        let changes = Rc::new(RefCell::new(Vec::new()));
        let heard = changes.clone();
        let source = service.changes_for(Rc::new(|| Some(me())));
        let listening = source.on_change(move |change| heard.borrow_mut().push(change.clone()));
        Rig {
            service,
            script,
            slots,
            journal,
            config,
            asked,
            changes,
            _changes: listening,
            _dir: dir,
        }
    }
}

impl Rig {
    pub async fn open(&self) -> String {
        let opened = self.service.open(typed(json!({})), Some(&me())).await;
        opened.unwrap().thread.id
    }

    /// Start a turn. Answers its id.
    pub async fn send(&self, thread: &str, text: &str) -> String {
        let params = typed(json!({ "threadId": thread, "text": text }));
        let sent = self.service.send(params, Some(&me())).await.unwrap();
        sent.turn_id.expect("a turn")
    }

    pub async fn settled(&self, thread: &str) {
        for _ in 0..1000 {
            if self.thread(thread).await.running_turn.is_none() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the turn still runs");
    }

    /// A whole turn. Answers its id.
    pub async fn turn(&self, thread: &str, text: &str) -> String {
        let turn = self.send(thread, text).await;
        self.settled(thread).await;
        turn
    }

    pub async fn thread(&self, id: &str) -> CoordinatorThread {
        self.journal.thread(id).await
    }

    pub fn closed(&self) -> Vec<bool> {
        let records = self.script.records.borrow();
        records.iter().map(|record| record.closed.get()).collect()
    }
}
